/* Mothtune output shim for Android: a stereo float stream over AAudio. */
#include <aaudio/AAudio.h>
#include <stdio.h>
#include <stdlib.h>

typedef void (*na_render)(void *user, float *data, int frames);
typedef void (*na_error)(void *user);

typedef struct {
    AAudioStream *s;
    na_render render;
    na_error error;
    void *user;
} na_out;

static aaudio_data_callback_result_t on_data(AAudioStream *s, void *u, void *data, int32_t frames) {
    na_out *o = u;
    (void)s;
    o->render(o->user, data, frames);
    return AAUDIO_CALLBACK_RESULT_CONTINUE;
}

/* The device went away (e.g. headphones unplugged). The stream must not be
   closed from here; the player notices the flag and opens a new one. */
static void on_error(AAudioStream *s, void *u, aaudio_result_t e) {
    na_out *o = u;
    (void)s;
    (void)e;
    o->error(o->user);
}

void na_close(void *h) {
    na_out *o = h;
    if (!o) return;
    if (o->s) {
        /* let a running callback finish before its data goes away */
        aaudio_stream_state_t next = AAUDIO_STREAM_STATE_UNINITIALIZED;
        if (AAudioStream_requestStop(o->s) == AAUDIO_OK)
            AAudioStream_waitForStateChange(o->s, AAUDIO_STREAM_STATE_STOPPING, &next, 300 * 1000000LL);
        AAudioStream_close(o->s);
    }
    free(o);
}

void *na_open(na_render render, na_error error, void *user, int *rate, char *err, int errlen) {
    AAudioStreamBuilder *b = NULL;
    na_out *o = calloc(1, sizeof *o);
    if (!o) return NULL;
    o->render = render;
    o->error = error;
    o->user = user;
    aaudio_result_t r = AAudio_createStreamBuilder(&b);
    if (r == AAUDIO_OK) {
        AAudioStreamBuilder_setFormat(b, AAUDIO_FORMAT_PCM_FLOAT);
        AAudioStreamBuilder_setChannelCount(b, 2);
        AAudioStreamBuilder_setSharingMode(b, AAUDIO_SHARING_MODE_SHARED);
        AAudioStreamBuilder_setPerformanceMode(b, AAUDIO_PERFORMANCE_MODE_POWER_SAVING);
        AAudioStreamBuilder_setUsage(b, AAUDIO_USAGE_MEDIA);
        AAudioStreamBuilder_setContentType(b, AAUDIO_CONTENT_TYPE_MUSIC);
        AAudioStreamBuilder_setDataCallback(b, on_data, o);
        AAudioStreamBuilder_setErrorCallback(b, on_error, o);
        r = AAudioStreamBuilder_openStream(b, &o->s);
        AAudioStreamBuilder_delete(b);
    }
    if (r != AAUDIO_OK) {
        snprintf(err, errlen, "%s", AAudio_convertResultToText(r));
        o->s = NULL;
        na_close(o);
        return NULL;
    }
    *rate = AAudioStream_getSampleRate(o->s);
    return o;
}

int na_run(void *h, int on) {
    na_out *o = h;
    aaudio_result_t r = on ? AAudioStream_requestStart(o->s) : AAudioStream_requestPause(o->s);
    return r == AAUDIO_OK ? 0 : -1;
}
