/*
 * Mothtune decoder shim: a small, stable C interface over FFmpeg.
 *
 * Output is always interleaved 32-bit float stereo at the requested rate
 * (or the native rate when out_rate == 0). Encoder delay / padding
 * (LAME, iTunes edit lists, Opus pre-skip) is handled by FFmpeg itself,
 * which is what makes gapless playback sample-accurate.
 */
#include <libavformat/avformat.h>
#include <libavcodec/avcodec.h>
#include <libswresample/swresample.h>
#include <libavutil/opt.h>
#include <libavutil/channel_layout.h>
#include <string.h>
#include <stdlib.h>
#include <stdio.h>
#ifdef _WIN32
#include <errno.h>
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#endif

typedef struct nd_info {
    int sample_rate;   /* source sample rate */
    int channels;      /* source channel count */
    int bits;          /* bits per sample (0 if not meaningful, e.g. lossy) */
    long long bitrate; /* bits per second (container or stream) */
    double duration;   /* seconds */
    int out_rate;      /* rate of the PCM delivered by nd_read */
    char codec[48];
    char format[48];
} nd_info;

typedef struct nd_dec {
    AVFormatContext *fmt;
    AVCodecContext *cc;
    SwrContext *swr;
    AVPacket *pkt;
    AVFrame *frm;
    int stream;
    int out_rate;
    int eof_demux;
    int eof_decoder;
    int eof_swr;
    /* pending output fifo (stereo float frames) */
    float *buf;
    int buf_cap;   /* frames */
    int buf_len;   /* frames */
    int buf_pos;   /* frames */
    /* accurate seeking */
    int seeking;
    double seek_target;
    nd_info info;
#ifdef _WIN32
    /* custom file IO opened with FILE_SHARE_DELETE so the file can be
       replaced by the metadata editor while it is playing */
    void *file_handle;
    AVIOContext *avio;
#endif
} nd_dec;

static void set_err(char *err, int errlen, const char *msg, int code) {
    if (!err || errlen <= 0) return;
    if (code) {
        char e[128];
        av_strerror(code, e, sizeof e);
        snprintf(err, errlen, "%s: %s", msg, e);
    } else {
        snprintf(err, errlen, "%s", msg);
    }
}

static int setup_swr(nd_dec *d) {
    if (d->swr) swr_free(&d->swr);
    AVChannelLayout in_layout;
    if (d->cc->ch_layout.order == AV_CHANNEL_ORDER_UNSPEC || d->cc->ch_layout.nb_channels == 0) {
        av_channel_layout_default(&in_layout, d->cc->ch_layout.nb_channels > 0 ? d->cc->ch_layout.nb_channels : 2);
    } else {
        av_channel_layout_copy(&in_layout, &d->cc->ch_layout);
    }
    AVChannelLayout out_layout = AV_CHANNEL_LAYOUT_STEREO;
    int r = swr_alloc_set_opts2(&d->swr, &out_layout, AV_SAMPLE_FMT_FLT, d->out_rate,
                                &in_layout, d->cc->sample_fmt, d->cc->sample_rate, 0, NULL);
    av_channel_layout_uninit(&in_layout);
    if (r < 0) return r;
    if (d->out_rate != d->cc->sample_rate) {
        /* prefer the SoX resampler (very high quality) when FFmpeg has it */
        if (av_opt_set_int(d->swr, "resampler", SWR_ENGINE_SOXR, 0) < 0)
            av_opt_set_int(d->swr, "filter_size", 64, 0);
        av_opt_set_int(d->swr, "precision", 28, 0);
    }
    /* no automatic clipping, no dither: keep float precision */
    r = swr_init(d->swr);
    if (r < 0 && d->out_rate != d->cc->sample_rate) {
        /* this FFmpeg build has no SoX resampler: use the built-in one */
        av_opt_set_int(d->swr, "resampler", SWR_ENGINE_SWR, 0);
        av_opt_set_int(d->swr, "filter_size", 64, 0);
        r = swr_init(d->swr);
    }
    return r;
}

static int ensure_cap(nd_dec *d, int frames) {
    if (d->buf_pos > 0 && d->buf_pos == d->buf_len) { d->buf_pos = d->buf_len = 0; }
    if (d->buf_pos > 0 && d->buf_len + frames > d->buf_cap) {
        memmove(d->buf, d->buf + (size_t)d->buf_pos * 2, (size_t)(d->buf_len - d->buf_pos) * 2 * sizeof(float));
        d->buf_len -= d->buf_pos;
        d->buf_pos = 0;
    }
    if (d->buf_len + frames > d->buf_cap) {
        int ncap = d->buf_cap ? d->buf_cap : 8192;
        while (ncap < d->buf_len + frames) ncap *= 2;
        float *nb = realloc(d->buf, (size_t)ncap * 2 * sizeof(float));
        if (!nb) return -1;
        d->buf = nb;
        d->buf_cap = ncap;
    }
    return 0;
}

void nd_close(void *h) {
    nd_dec *d = h;
    if (!d) return;
    if (d->swr) swr_free(&d->swr);
    if (d->cc) avcodec_free_context(&d->cc);
    if (d->fmt) avformat_close_input(&d->fmt);
#ifdef _WIN32
    if (d->avio) {
        av_freep(&d->avio->buffer);
        avio_context_free(&d->avio);
    }
    if (d->file_handle) CloseHandle((HANDLE)d->file_handle);
#endif
    if (d->pkt) av_packet_free(&d->pkt);
    if (d->frm) av_frame_free(&d->frm);
    free(d->buf);
    free(d);
}

#ifdef _WIN32
static int win_read(void *opaque, uint8_t *buf, int buf_size) {
    HANDLE h = (HANDLE)opaque;
    DWORD got = 0;
    if (!ReadFile(h, buf, (DWORD)buf_size, &got, NULL)) {
        DWORD e = GetLastError();
        if (e == ERROR_HANDLE_EOF) return AVERROR_EOF;
        return AVERROR(EIO);
    }
    return got == 0 ? AVERROR_EOF : (int)got;
}

static int64_t win_seek(void *opaque, int64_t offset, int whence) {
    HANDLE h = (HANDLE)opaque;
    if (whence & AVSEEK_SIZE) {
        LARGE_INTEGER sz;
        if (!GetFileSizeEx(h, &sz)) return AVERROR(EIO);
        return (int64_t)sz.QuadPart;
    }
    whence &= ~AVSEEK_FORCE;
    DWORD method;
    switch (whence) {
    case SEEK_SET: method = FILE_BEGIN; break;
    case SEEK_CUR: method = FILE_CURRENT; break;
    case SEEK_END: method = FILE_END; break;
    default: return AVERROR(EINVAL);
    }
    LARGE_INTEGER pos;
    pos.QuadPart = offset;
    if (!SetFilePointerEx(h, pos, &pos, method)) return AVERROR(EIO);
    return (int64_t)pos.QuadPart;
}

/* Opens the input through a custom AVIOContext. The CRT/FFmpeg default file
   handle does not allow delete sharing on Windows, so replacing a playing file
   during a tag edit would fail with a sharing violation. */
static int open_input_shared(nd_dec *d, const char *path) {
    int n = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, NULL, 0);
    if (n <= 0) return AVERROR(EINVAL);
    wchar_t *w = (wchar_t *)malloc((size_t)n * sizeof(wchar_t));
    if (!w) return AVERROR(ENOMEM);
    if (MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, w, n) == 0) {
        free(w);
        return AVERROR(EINVAL);
    }
    HANDLE h = CreateFileW(w, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    DWORD open_err = GetLastError();
    free(w);
    if (h == INVALID_HANDLE_VALUE) {
        if (open_err == ERROR_FILE_NOT_FOUND || open_err == ERROR_PATH_NOT_FOUND) return AVERROR(ENOENT);
        if (open_err == ERROR_ACCESS_DENIED) return AVERROR(EACCES);
        return AVERROR(EIO);
    }
    unsigned char *buf = (unsigned char *)av_malloc(65536);
    if (!buf) { CloseHandle(h); return AVERROR(ENOMEM); }
    AVIOContext *avio = avio_alloc_context(buf, 65536, 0, (void *)h, win_read, NULL, win_seek);
    if (!avio) { av_free(buf); CloseHandle(h); return AVERROR(ENOMEM); }
    AVFormatContext *fmt = avformat_alloc_context();
    if (!fmt) {
        av_free(buf);
        avio_context_free(&avio);
        CloseHandle(h);
        return AVERROR(ENOMEM);
    }
    fmt->pb = avio;
    fmt->flags |= AVFMT_FLAG_CUSTOM_IO;
    int r = avformat_open_input(&fmt, NULL, NULL, NULL);
    if (r < 0) {
        av_freep(&avio->buffer);
        avio_context_free(&avio);
        CloseHandle(h);
        return r;
    }
    d->fmt = fmt;
    d->avio = avio;
    d->file_handle = (void *)h;
    return 0;
}
#endif

void *nd_open(const char *path, int out_rate, char *err, int errlen) {
    av_log_set_level(AV_LOG_ERROR);
    nd_dec *d = calloc(1, sizeof *d);
    if (!d) return NULL;
#ifdef _WIN32
    int r = open_input_shared(d, path);
#else
    int r = avformat_open_input(&d->fmt, path, NULL, NULL);
#endif
    if (r < 0) { set_err(err, errlen, "open", r); nd_close(d); return NULL; }
    r = avformat_find_stream_info(d->fmt, NULL);
    if (r < 0) { set_err(err, errlen, "stream info", r); nd_close(d); return NULL; }
    const AVCodec *codec = NULL;
    d->stream = av_find_best_stream(d->fmt, AVMEDIA_TYPE_AUDIO, -1, -1, &codec, 0);
    if (d->stream < 0 || !codec) { set_err(err, errlen, "no audio stream", d->stream); nd_close(d); return NULL; }
    for (unsigned i = 0; i < d->fmt->nb_streams; i++)
        if ((int)i != d->stream) d->fmt->streams[i]->discard = AVDISCARD_ALL;
    AVStream *st = d->fmt->streams[d->stream];
    d->cc = avcodec_alloc_context3(codec);
    avcodec_parameters_to_context(d->cc, st->codecpar);
    d->cc->pkt_timebase = st->time_base;
    r = avcodec_open2(d->cc, codec, NULL);
    if (r < 0) { set_err(err, errlen, "codec open", r); nd_close(d); return NULL; }
    d->out_rate = out_rate > 0 ? out_rate : d->cc->sample_rate;
    r = setup_swr(d);
    if (r < 0) { set_err(err, errlen, "resampler", r); nd_close(d); return NULL; }
    d->pkt = av_packet_alloc();
    d->frm = av_frame_alloc();

    nd_info *in = &d->info;
    in->sample_rate = d->cc->sample_rate;
    in->channels = d->cc->ch_layout.nb_channels;
    in->bits = st->codecpar->bits_per_raw_sample;
    if (in->bits == 0) {
        switch (d->cc->sample_fmt) {
        case AV_SAMPLE_FMT_S16: case AV_SAMPLE_FMT_S16P:
            if (strstr(codec->name, "pcm") || strstr(codec->name, "flac") || strstr(codec->name, "alac") || strstr(codec->name, "ape") || strstr(codec->name, "wavpack"))
                in->bits = 16;
            break;
        default: break;
        }
        if (in->bits == 0 && strstr(codec->name, "pcm")) in->bits = st->codecpar->bits_per_coded_sample;
        if (strstr(codec->name, "dsd")) in->bits = 1;
    }
    in->bitrate = st->codecpar->bit_rate > 0 ? st->codecpar->bit_rate : d->fmt->bit_rate;
    if (st->duration != AV_NOPTS_VALUE && st->duration > 0)
        in->duration = st->duration * av_q2d(st->time_base);
    else if (d->fmt->duration != AV_NOPTS_VALUE)
        in->duration = d->fmt->duration / (double)AV_TIME_BASE;
    in->out_rate = d->out_rate;
    snprintf(in->codec, sizeof in->codec, "%s", codec->name);
    snprintf(in->format, sizeof in->format, "%s", d->fmt->iformat->name);
    if (in->bitrate <= 0 && in->duration > 0) {
        int64_t sz = avio_size(d->fmt->pb);
        if (sz > 0) in->bitrate = (long long)(sz * 8 / in->duration);
    }
    return d;
}

int nd_info_get(void *h, nd_info *out) {
    nd_dec *d = h;
    if (!d || !out) return -1;
    *out = d->info;
    return 0;
}

/* push converted samples of one decoded frame (or a flush) into the fifo */
static int convert_into(nd_dec *d, const uint8_t **in, int in_samples, double frame_start) {
    int out_max = swr_get_out_samples(d->swr, in_samples);
    if (out_max <= 0) return 0;
    if (ensure_cap(d, out_max) < 0) return AVERROR(ENOMEM);
    uint8_t *outp = (uint8_t *)(d->buf + (size_t)d->buf_len * 2);
    int got = swr_convert(d->swr, &outp, out_max, in, in_samples);
    if (got < 0) return got;
    if (d->seeking && in) {
        /* drop the part of this frame that lies before the seek target */
        double end = frame_start + (double)in_samples / d->cc->sample_rate;
        if (end <= d->seek_target) {
            got = 0;
        } else {
            int drop = (int)((d->seek_target - frame_start) * d->out_rate);
            if (drop > 0 && drop < got) {
                memmove(outp, outp + (size_t)drop * 2 * sizeof(float), (size_t)(got - drop) * 2 * sizeof(float));
                got -= drop;
            }
            d->seeking = 0;
        }
    }
    d->buf_len += got;
    return got;
}

/* decode until the fifo has something or EOF */
static int fill(nd_dec *d) {
    AVStream *st = d->fmt->streams[d->stream];
    while (d->buf_len - d->buf_pos <= 0) {
        if (d->eof_swr) return 0;
        int r = avcodec_receive_frame(d->cc, d->frm);
        if (r == 0) {
            double start = 0;
            int64_t ts = d->frm->best_effort_timestamp;
            if (ts != AV_NOPTS_VALUE) start = ts * av_q2d(st->time_base);
            if (d->seeking && ts == AV_NOPTS_VALUE) d->seeking = 0;
            r = convert_into(d, (const uint8_t **)d->frm->extended_data, d->frm->nb_samples, start);
            av_frame_unref(d->frm);
            if (r < 0) return r;
            continue;
        }
        if (r == AVERROR_EOF) {
            d->eof_decoder = 1;
            /* flush the resampler */
            r = convert_into(d, NULL, 0, 0);
            d->eof_swr = 1;
            if (r < 0) return r;
            continue;
        }
        if (r != AVERROR(EAGAIN)) {
            /* corrupt frame: skip it rather than aborting the track */
            continue;
        }
        if (d->eof_demux) {
            avcodec_send_packet(d->cc, NULL);
            continue;
        }
        r = av_read_frame(d->fmt, d->pkt);
        if (r < 0) {
            d->eof_demux = 1;
            avcodec_send_packet(d->cc, NULL);
            continue;
        }
        if (d->pkt->stream_index == d->stream) {
            int s = avcodec_send_packet(d->cc, d->pkt);
            if (s < 0 && s != AVERROR(EAGAIN) && s != AVERROR_INVALIDDATA) {
                av_packet_unref(d->pkt);
                return s;
            }
        }
        av_packet_unref(d->pkt);
    }
    return d->buf_len - d->buf_pos;
}

/* read up to max_frames stereo frames; returns frames read, 0 at end, <0 on error */
int nd_read(void *h, float *out, int max_frames) {
    nd_dec *d = h;
    int done = 0;
    while (done < max_frames) {
        int avail = d->buf_len - d->buf_pos;
        if (avail <= 0) {
            int r = fill(d);
            if (r < 0) return done > 0 ? done : r;
            if (r == 0) break;
            avail = d->buf_len - d->buf_pos;
        }
        int n = avail < max_frames - done ? avail : max_frames - done;
        memcpy(out + (size_t)done * 2, d->buf + (size_t)d->buf_pos * 2, (size_t)n * 2 * sizeof(float));
        d->buf_pos += n;
        done += n;
    }
    return done;
}

int nd_seek(void *h, double seconds) {
    nd_dec *d = h;
    if (seconds < 0) seconds = 0;
    AVStream *st = d->fmt->streams[d->stream];
    int64_t ts = (int64_t)(seconds / av_q2d(st->time_base));
    int r = avformat_seek_file(d->fmt, d->stream, INT64_MIN, ts, ts, AVSEEK_FLAG_BACKWARD);
    if (r < 0) r = av_seek_frame(d->fmt, d->stream, ts, AVSEEK_FLAG_BACKWARD | AVSEEK_FLAG_ANY);
    if (r < 0) return r;
    avcodec_flush_buffers(d->cc);
    setup_swr(d);
    d->buf_len = d->buf_pos = 0;
    d->eof_demux = d->eof_decoder = d->eof_swr = 0;
    d->seeking = 1;
    d->seek_target = seconds;
    return 0;
}

/*
 * Hash of the compressed audio payload (demuxed packets, no decoding).
 * Tag edits must never change it; the metadata writer verifies this before
 * replacing the original file. Returns 0 on success.
 */
int nd_packet_hash(const char *path, unsigned long long *out_hash, long long *out_packets) {
    AVFormatContext *fmt = NULL;
    int r = avformat_open_input(&fmt, path, NULL, NULL);
    if (r < 0) return r;
    r = avformat_find_stream_info(fmt, NULL);
    if (r < 0) { avformat_close_input(&fmt); return r; }
    int s = av_find_best_stream(fmt, AVMEDIA_TYPE_AUDIO, -1, -1, NULL, 0);
    if (s < 0) { avformat_close_input(&fmt); return s; }
    AVPacket *pkt = av_packet_alloc();
    unsigned long long h = 1469598103934665603ULL; /* FNV-1a 64 */
    long long n = 0;
    while (av_read_frame(fmt, pkt) >= 0) {
        if (pkt->stream_index == s) {
            for (int i = 0; i < pkt->size; i++) { h ^= pkt->data[i]; h *= 1099511628211ULL; }
            n++;
        }
        av_packet_unref(pkt);
    }
    av_packet_free(&pkt);
    avformat_close_input(&fmt);
    *out_hash = h;
    *out_packets = n;
    return 0;
}
