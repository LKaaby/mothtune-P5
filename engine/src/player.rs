//! Playback engine.
//!
//! * The **producer thread** owns the audio device. It decodes, applies
//!   ReplayGain, crossfades, runs the effect chain and fills the ring buffer.
//!   Track boundaries are sample-exact: the next file is opened the moment the
//!   current one ends (gapless), or mixed in early (crossfade).
//! * The **status thread** reads how many frames the device has actually
//!   played and maps that onto "segments" (which track occupied which range of
//!   output frames). This drives the position display, track-change events and
//!   play counting, which therefore measure real listening time only.
use crate::ctx::Ctx;
use crate::db::now;
use crate::dsp::Chain;
use crate::output::{self, Shared};
use crate::queue::{Origin, Pick, Queue};
use crossbeam_channel::{Receiver, Sender};
use parking_lot::Mutex;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How often the threads look around: a phone's processor should sleep instead.
const PHONE: bool = cfg!(target_os = "android");
const FULL_WAIT: Duration = Duration::from_millis(if PHONE { 60 } else { 4 });
const STATUS_TICK: Duration = Duration::from_millis(if PHONE { 200 } else { 50 });
const VIZ_OFF_TICK: Duration = Duration::from_millis(if PHONE { 2000 } else { 150 });
const SUSPENDED_WAIT: Duration = Duration::from_millis(100);
/// Paused this long, the output is stopped (where the platform can).
const SUSPEND_AFTER: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
pub struct TrackInfo {
    pub file_id: i64,
    pub path: PathBuf,
    pub folder: String,
    pub uuid: Option<String>,
    pub duration: f64,
    pub rg: [Option<f64>; 4],
}

#[derive(Debug, Clone)]
struct Segment {
    pick: Pick,
    info: TrackInfo,
    start: u64,     // output frame index where this segment begins
    src_pos: f64,   // track position (s) at `start`
    session: u64,
    rate: u32,
}

#[derive(Default)]
struct Timeline {
    segments: VecDeque<Segment>,
    pushed: u64,
    ended: bool,
    signal: Vec<String>,
    out_rate: u32,
    device: String,
    source_info: Option<crate::ffi::StreamInfo>,
}

enum Cmd {
    Play { pick: Pick, pos: f64 },
    Seek(f64),
    Stop,
    Reconfigure,
}

pub struct Player {
    ctx: Arc<Ctx>,
    tx: Sender<Cmd>,
    pub queue: Arc<Mutex<Queue>>,
    shared: Arc<Shared>,
    timeline: Arc<Mutex<Timeline>>,
    /// Resume point restored at startup (nothing loaded in the producer yet).
    resume: Mutex<Option<(Pick, f64)>>,
    queue_dirty: Arc<std::sync::atomic::AtomicBool>,
    last_state: Mutex<Value>,
    viz_bands: std::sync::atomic::AtomicUsize,
}

struct Track {
    pick: Pick,
    dec: crate::ffi::Decoder,
    info: TrackInfo,
    frames: u64,
    total: u64,
    gain: f64,
    fade_in: Option<(u64, u64)>,
}

pub fn load_track(c: &rusqlite::Connection, file_id: i64) -> Option<TrackInfo> {
    c.query_row(
        "SELECT path, folder, uuid, COALESCE(duration,0), rg_track_gain, rg_track_peak, rg_album_gain, rg_album_peak FROM files WHERE id=?1",
        [file_id],
        |r| {
            Ok(TrackInfo {
                file_id,
                path: PathBuf::from(r.get::<_, String>(0)?),
                folder: r.get(1)?,
                uuid: r.get(2)?,
                duration: r.get(3)?,
                rg: [r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?],
            })
        },
    )
    .optional()
    .ok()
    .flatten()
}

fn rg_gain(cfg: &crate::config::EngineConfig, rg: &[Option<f64>; 4]) -> f64 {
    if !cfg.replaygain_enabled {
        return 1.0;
    }
    let (g, p) = if cfg.replaygain_mode == "track" {
        (rg[0].or(rg[2]), rg[1].or(rg[3]))
    } else {
        (rg[2].or(rg[0]), rg[3].or(rg[1]))
    };
    let db = match g {
        Some(g) => g + cfg.replaygain_preamp,
        None => cfg.replaygain_fallback,
    };
    let mut lin = 10f64.powf(db / 20.0);
    if cfg.replaygain_prevent_clip {
        if let Some(p) = p.filter(|p| *p > 0.0) {
            lin = lin.min(1.0 / p);
        }
    }
    lin
}

impl Player {
    pub fn new(ctx: Arc<Ctx>) -> Arc<Player> {
        let (tx, rx) = crossbeam_channel::unbounded();
        let vol = { let c = ctx.cfg.read(); if c.muted { 0.0 } else { c.volume } };
        let shared = output::new_shared(perceptual(vol) as f32);
        let mut q: Queue = crate::db::get_setting(&ctx.db.lock(), "queue").and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
        let resume_pos = crate::db::get_setting(&ctx.db.lock(), "resume_pos").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let resume = q.now.map(|(o, e)| (Pick { origin: o, entry: e }, resume_pos));
        let p = Arc::new(Player {
            ctx,
            tx,
            queue: Arc::new(Mutex::new(q)),
            shared,
            timeline: Arc::new(Mutex::new(Timeline::default())),
            resume: Mutex::new(resume),
            queue_dirty: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            last_state: Mutex::new(Value::Null),
            viz_bands: std::sync::atomic::AtomicUsize::new(48),
        });
        let pp = p.clone();
        std::thread::Builder::new().name("producer".into()).spawn(move || pp.producer(rx)).unwrap();
        let ps = p.clone();
        std::thread::Builder::new().name("status".into()).spawn(move || ps.status_loop()).unwrap();
        let pv = p.clone();
        std::thread::Builder::new().name("viz".into()).spawn(move || pv.viz_loop()).unwrap();
        p
    }

    /// Turns the spectrum feed ("viz.frame" events, ~30/s) on or off.
    pub fn set_viz(&self, on: bool, bands: usize) {
        self.viz_bands.store(bands.clamp(8, 128), Ordering::Relaxed);
        self.shared.viz_on.store(on, Ordering::Relaxed);
    }

    /// Spectrum analyser: FFT of the most recent output samples, reduced to
    /// log-spaced bands (30 Hz – 16 kHz) scaled to 0..255.
    fn viz_loop(self: Arc<Self>) {
        const N: usize = 2048;
        let mut planner = realfft::RealFftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(N);
        let mut input = fft.make_input_vec();
        let mut spec = fft.make_output_vec();
        let window: Vec<f32> = (0..N).map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / (N - 1) as f32).cos()).collect();
        let norm = 2.0 / window.iter().sum::<f32>();
        let mut silent_sent = true;
        let mut last_pos = usize::MAX;
        loop {
            if !self.shared.viz_on.load(Ordering::Relaxed) {
                silent_sent = true;
                std::thread::sleep(VIZ_OFF_TICK);
                continue;
            }
            std::thread::sleep(Duration::from_millis(33));
            let bands = self.viz_bands.load(Ordering::Relaxed);
            let rate = self.timeline.lock().out_rate;
            let paused = self.shared.paused.load(Ordering::Relaxed);
            let pos = self.shared.viz_pos.load(Ordering::Acquire);
            // no new samples: the output is idle (stopped, device gone)
            let stale = pos == last_pos;
            last_pos = pos;
            if paused || rate == 0 || stale {
                if !silent_sent {
                    silent_sent = true;
                    self.ctx.event("viz.frame", json!({"b": vec![0u8; bands]}));
                }
                continue;
            }
            silent_sent = false;
            let len = output::VIZ_LEN;
            for i in 0..N {
                let idx = (pos + len - N + i) % len;
                input[i] = f32::from_bits(self.shared.viz_buf[idx].load(Ordering::Relaxed)) * window[i];
            }
            if fft.process(&mut input, &mut spec).is_err() {
                continue;
            }
            let fmax = (rate as f32 * 0.5 * 0.95).min(16000.0);
            let fmin = 30.0f32;
            let bin_hz = rate as f32 / N as f32;
            let mut out = Vec::with_capacity(bands);
            for b in 0..bands {
                let f_lo = fmin * (fmax / fmin).powf(b as f32 / bands as f32);
                let f_hi = fmin * (fmax / fmin).powf((b + 1) as f32 / bands as f32);
                let k_lo = ((f_lo / bin_hz).floor() as usize).clamp(1, spec.len() - 1);
                let k_hi = ((f_hi / bin_hz).ceil() as usize).clamp(k_lo, spec.len() - 1);
                let mut m = 0.0f32;
                for c in &spec[k_lo..=k_hi] {
                    m = m.max(c.norm());
                }
                let fc = (f_lo * f_hi).sqrt();
                // +3 dB/octave tilt so a typical mix looks balanced across the range
                let db = 20.0 * (m * norm + 1e-9).log10() + 3.0 * (fc / 1000.0).log2();
                out.push((((db + 66.0) / 66.0).clamp(0.0, 1.0) * 255.0) as u8);
            }
            self.ctx.event("viz.frame", json!({"b": out}));
        }
    }

    // ------------------------------------------------------------------ API

    pub fn play_pick(&self, pick: Pick, pos: f64) {
        *self.resume.lock() = None;
        self.queue.lock().commit(pick);
        self.mark_queue_dirty();
        self.shared.paused.store(false, Ordering::Relaxed);
        let _ = self.tx.send(Cmd::Play { pick, pos });
    }

    pub fn play_source(&self, label: &str, files: &[i64], start: usize) {
        let pick = self.queue.lock().set_source(label, files, start);
        if let Some(p) = pick {
            self.play_pick(p, 0.0);
        }
    }

    pub fn play_entry(&self, origin: Origin, id: u64) -> bool {
        let pick = self.queue.lock().find(origin, id);
        match pick {
            Some(p) => {
                self.play_pick(p, 0.0);
                true
            }
            None => false,
        }
    }

    pub fn toggle(&self) {
        if self.shared.paused.load(Ordering::Relaxed) {
            self.resume_play();
        } else {
            self.pause();
        }
    }

    pub fn pause(&self) {
        self.shared.paused.store(true, Ordering::Relaxed);
        self.emit_state(true);
    }

    pub fn resume_play(&self) {
        let pending = self.resume.lock().take();
        if let Some((pick, pos)) = pending {
            self.play_pick(pick, pos);
            return;
        }
        let idle = self.timeline.lock().segments.is_empty();
        if idle {
            // nothing loaded: start from the queue/source
            let n = self.queue.lock().peek_next(true);
            if let Some(p) = n {
                self.play_pick(p, 0.0);
            }
            return;
        }
        self.shared.paused.store(false, Ordering::Relaxed);
        self.emit_state(true);
    }

    pub fn next(&self) {
        let n = self.queue.lock().peek_next(true);
        match n {
            Some(p) => self.play_pick(p, 0.0),
            None => self.stop(),
        }
    }

    pub fn prev(&self) {
        // restart the track if we are more than 3 s in
        if self.position().map(|p| p > 3.0).unwrap_or(false) {
            self.seek(0.0);
            return;
        }
        let p = self.queue.lock().peek_prev();
        match p {
            Some(p) => self.play_pick(p, 0.0),
            None => self.seek(0.0),
        }
    }

    pub fn seek(&self, pos: f64) {
        if let Some(r) = self.resume.lock().as_mut() {
            r.1 = pos;
            self.emit_state(true);
            return;
        }
        let _ = self.tx.send(Cmd::Seek(pos.max(0.0)));
    }

    pub fn stop(&self) {
        let _ = self.tx.send(Cmd::Stop);
    }

    pub fn set_volume(&self) {
        let c = self.ctx.cfg.read();
        let v = if c.muted { 0.0 } else { c.volume };
        self.shared.set_volume(perceptual(v) as f32);
    }

    /// Sleep timer: turns the sound down (1 = normal) without touching the settings.
    pub fn set_fade(&self, level: f64) {
        let c = self.ctx.cfg.read();
        let v = if c.muted { 0.0 } else { c.volume };
        self.shared.set_volume((perceptual(v) * level.clamp(0.0, 1.0)) as f32);
    }

    pub fn reconfigure(&self) {
        self.set_volume();
        let _ = self.tx.send(Cmd::Reconfigure);
    }

    pub fn mark_queue_dirty(&self) {
        self.queue_dirty.store(true, Ordering::Relaxed);
    }

    pub fn position(&self) -> Option<f64> {
        let tl = self.timeline.lock();
        let consumed = self.shared.consumed.load(Ordering::Acquire);
        current_segment(&tl, consumed).map(|s| s.src_pos + (consumed.saturating_sub(s.start)) as f64 / s.rate as f64)
    }

    pub fn state(&self) -> Value {
        let tl = self.timeline.lock();
        let consumed = self.shared.consumed.load(Ordering::Acquire);
        let q = self.queue.lock();
        let paused = self.shared.paused.load(Ordering::Relaxed);
        let cfg = self.ctx.cfg.read();
        let (file_id, entry, origin, pos, dur) = match current_segment(&tl, consumed) {
            Some(s) => (
                Some(s.info.file_id),
                Some(s.pick.entry.id),
                Some(s.pick.origin),
                s.src_pos + consumed.saturating_sub(s.start) as f64 / s.rate as f64,
                s.info.duration,
            ),
            None => match &*self.resume.lock() {
                Some((p, pos)) => {
                    let dur: f64 = self
                        .ctx
                        .db
                        .lock()
                        .query_row("SELECT COALESCE(duration,0) FROM files WHERE id=?1", [p.entry.file_id], |r| r.get(0))
                        .unwrap_or(0.0);
                    (Some(p.entry.file_id), Some(p.entry.id), Some(p.origin), *pos, dur)
                }
                None => (None, None, None, 0.0, 0.0),
            },
        };
        let playing = !paused && file_id.is_some() && !tl.segments.is_empty();
        json!({
            "file_id": file_id,
            "entry_id": entry,
            "origin": origin,
            "position": pos,
            "duration": dur,
            "playing": playing,
            "paused": paused,
            "shuffle": q.shuffle,
            "repeat": q.repeat,
            "end": q.end,
            "volume": cfg.volume,
            "muted": cfg.muted,
            "source_label": q.source_label,
            "signal": {
                "out_rate": tl.out_rate,
                "device": tl.device,
                "dsp": tl.signal,
                "source": tl.source_info,
                "replaygain": cfg.replaygain_enabled,
                "volume_100": (cfg.volume - 1.0).abs() < 1e-6 && !cfg.muted,
            }
        })
    }

    fn emit_state(&self, force: bool) {
        let mut s = self.state();
        // position changes continuously; compare without it
        let mut cmp = s.clone();
        cmp["position"] = Value::Null;
        let mut last = self.last_state.lock();
        if force || *last != cmp {
            *last = cmp;
            drop(last);
            s["ts"] = json!(now_ms());
            self.ctx.event("player.state", s);
        }
    }

    pub fn queue_view(&self) -> Value {
        let q = self.queue.lock();
        let qo = q.queue.order();
        let ni = q.queue.next_index();
        let now_id = q.now.filter(|n| n.0 == Origin::Queue).map(|n| n.1.id);
        let entries: Vec<Value> = qo
            .iter()
            .enumerate()
            .map(|(i, e)| json!({"id": e.id, "file_id": e.file_id, "played": i < ni && Some(e.id) != now_id, "current": Some(e.id) == now_id}))
            .collect();
        let so = q.source.order();
        let si = q.source.next_index();
        let snow = q.now.filter(|n| n.0 == Origin::Source).map(|n| n.1.id);
        let upcoming: Vec<Value> = so.iter().skip(si).take(200).map(|e| json!({"id": e.id, "file_id": e.file_id})).collect();
        json!({
            "entries": entries,
            "source_label": q.source_label,
            "source_upcoming": upcoming,
            "source_total": so.len(),
            "source_current": snow,
            "shuffle": q.shuffle,
            "repeat": q.repeat,
            "end": q.end,
        })
    }

    // ------------------------------------------------------------- producer

    fn producer(self: Arc<Self>, rx: Receiver<Cmd>) {
        let mut out: Option<(output::Output, rtrb::Producer<f32>)> = None;
        let mut cur: Option<Track> = None;
        let mut incoming: Option<Track> = None;
        let mut gap_left: u64 = 0;
        let mut session: u64 = 0;
        let mut ir_cache = None;
        let mut chain: Option<Chain> = None;
        let mut buf = vec![0f32; 2048];
        let mut buf2 = vec![0f32; 2048];
        let mut mix = vec![0f64; 2048];
        let conn = self.ctx.conn().expect("db");
        let mut last_open_try = Instant::now() - Duration::from_secs(10);
        let mut last_dev_check = Instant::now();
        let mut paused_since: Option<Instant> = None;

        loop {
            // Follow the system default output (or switch back to a configured device that
            // has reappeared) while something is open. Polling avoids depending on
            // platform-specific hotplug callbacks and works the same on Windows and Linux.
            if last_dev_check.elapsed() >= Duration::from_millis(500) {
                last_dev_check = Instant::now();
                if !self.shared.device_error.load(Ordering::Relaxed) {
                    if let Some(current) = out.as_ref() {
                        let requested = self.ctx.cfg.read().output_device.clone();
                        if output::target_changed(&current.0, &requested) {
                            self.shared.device_error.store(true, Ordering::Relaxed);
                            last_open_try = Instant::now() - Duration::from_secs(10);
                        }
                    }
                }
            }
            // (re)open the output device when needed
            if out.is_none() || self.shared.device_error.load(Ordering::Relaxed) {
                if last_open_try.elapsed() > Duration::from_secs(2) {
                    last_open_try = Instant::now();
                    let resume_at = self.position();
                    out = None;
                    let dev = self.ctx.cfg.read().output_device.clone();
                    match output::open(&dev, self.shared.clone()) {
                        Ok(o) => {
                            self.shared.device_error.store(false, Ordering::Relaxed);
                            self.shared.consumed.store(0, Ordering::Release);
                            {
                                let mut tl = self.timeline.lock();
                                tl.out_rate = o.0.rate;
                                tl.device = o.0.device_name.clone();
                                tl.pushed = 0;
                                tl.segments.clear();
                            }
                            chain = None;
                            // restart what was playing at the same spot
                            if let (Some(t), Some(pos)) = (cur.take(), resume_at) {
                                let q = self.queue.lock().now;
                                if let Some((o2, e)) = q {
                                    let _ = t;
                                    out = Some(o);
                                    incoming = None;
                                    self.start_track(&conn, &mut out, &mut cur, Pick { origin: o2, entry: e }, pos, &mut session, true);
                                    continue;
                                }
                            }
                            out = Some(o);
                        }
                        Err(e) => {
                            self.ctx.event("player.error", json!({"message": format!("audio device: {e}")}));
                        }
                    }
                }
                if out.is_none() {
                    // still drain commands so the UI stays responsive
                    if let Ok(cmd) = rx.recv_timeout(Duration::from_millis(200)) {
                        if let Cmd::Stop = cmd {
                            cur = None;
                        }
                    }
                    continue;
                }
            }
            let rate = out.as_ref().map(|o| o.0.rate).unwrap_or(48000);
            if chain.is_none() {
                let cfg = self.ctx.cfg.read().clone();
                let c = Chain::new(&cfg.eq, &cfg.fx, rate, &mut ir_cache);
                self.timeline.lock().signal = c.description.clone();
                chain = Some(c);
            }

            // stop the device while paused, start it again before anything is played
            if self.shared.paused.load(Ordering::Relaxed) {
                if paused_since.get_or_insert_with(Instant::now).elapsed() > SUSPEND_AFTER {
                    if let Some(o) = out.as_mut() {
                        o.0.set_running(false);
                    }
                }
            } else {
                paused_since = None;
                if let Some(o) = out.as_mut() {
                    o.0.set_running(true);
                }
            }

            // commands
            let idle = cur.is_none() && gap_left == 0;
            let cmd = if idle { rx.recv_timeout(Duration::from_millis(250)).ok() } else { rx.try_recv().ok() };
            if let Some(cmd) = cmd {
                paused_since = None; // `flush` may have started the device
                match cmd {
                    Cmd::Play { pick, pos } => {
                        incoming = None;
                        gap_left = 0;
                        self.flush(&mut out);
                        self.start_track(&conn, &mut out, &mut cur, pick, pos, &mut session, true);
                    }
                    Cmd::Seek(pos) => {
                        if let Some(t) = cur.as_mut() {
                            if incoming.take().is_some() {
                                // seeking during a crossfade: stay on the outgoing track
                                self.queue.lock().commit(t.pick);
                            }
                            gap_left = 0;
                            self.flush(&mut out);
                            if t.dec.seek(pos) {
                                t.frames = (pos * rate as f64) as u64;
                                t.fade_in = None;
                                let mut tl = self.timeline.lock();
                                let pushed = tl.pushed;
                                let seg = Segment {
                                    pick: t.pick,
                                    info: t.info.clone(),
                                    start: pushed,
                                    src_pos: pos,
                                    session,
                                    rate,
                                };
                                tl.segments.push_back(seg);
                            }
                        }
                        self.emit_state(true);
                    }
                    Cmd::Stop => {
                        cur = None;
                        incoming = None;
                        gap_left = 0;
                        self.flush(&mut out);
                        self.shared.paused.store(true, Ordering::Relaxed);
                        {
                            let mut q = self.queue.lock();
                            q.now = None;
                        }
                        self.emit_state(true);
                    }
                    Cmd::Reconfigure => {
                        chain = None;
                        let cfg = self.ctx.cfg.read().clone();
                        if let Some(t) = cur.as_mut() {
                            t.gain = rg_gain(&cfg, &t.info.rg);
                        }
                        if let Some(t) = incoming.as_mut() {
                            t.gain = rg_gain(&cfg, &t.info.rg);
                        }
                        // Output choice changes (including back to "System default") require reopening.
                        let dev = cfg.output_device.clone();
                        if out.as_ref().map(|o| output::target_changed(&o.0, &dev)).unwrap_or(false) {
                            self.shared.device_error.store(true, Ordering::Relaxed);
                            last_open_try = Instant::now() - Duration::from_secs(10);
                        }
                    }
                }
                continue;
            }

            // wait for room in the ring buffer
            let block = 1024usize;
            let room = out.as_ref().map(|o| o.1.slots()).unwrap_or(0) / 2;
            if room < block {
                let on = out.as_ref().map(|o| o.0.running()).unwrap_or(false);
                std::thread::sleep(if on { FULL_WAIT } else { SUSPENDED_WAIT });
                continue;
            }

            // silence between tracks when gapless is disabled
            if gap_left > 0 {
                let n = (gap_left as usize).min(block);
                mix[..n * 2].iter_mut().for_each(|s| *s = 0.0);
                self.push(&mut out, &mix[..n * 2]);
                gap_left -= n as u64;
                continue;
            }

            let Some(t) = cur.as_mut() else { continue };
            let n = match t.dec.read(&mut buf[..block * 2]) {
                Ok(n) => n,
                Err(_) => 0,
            };
            if n == 0 {
                // end of track: continue into the crossfading track or the next one
                if let Some(inc) = incoming.take() {
                    cur = Some(inc);
                    continue;
                }
                let cfg = self.ctx.cfg.read().clone();
                let next = self.queue.lock().peek_next(false);
                cur = None;
                match next {
                    Some(p) => {
                        if !cfg.gapless && cfg.gap_seconds > 0.0 {
                            gap_left = (cfg.gap_seconds * rate as f64) as u64;
                        }
                        self.queue.lock().commit(p);
                        self.mark_queue_dirty();
                        // the gap (if any) is pushed before the next segment starts
                        if gap_left > 0 {
                            let g = gap_left as usize;
                            let zeros = vec![0f64; g.min(rate as usize * 10) * 2];
                            self.push_blocking(&mut out, &zeros, &rx);
                            gap_left = 0;
                        }
                        self.start_track(&conn, &mut out, &mut cur, p, 0.0, &mut session, false);
                    }
                    None => {
                        self.timeline.lock().ended = true;
                    }
                }
                continue;
            }
            for i in 0..n * 2 {
                mix[i] = buf[i] as f64 * t.gain;
            }
            if let Some((p, len)) = t.fade_in {
                for f in 0..n {
                    let x = ((p + f as u64) as f64 / len as f64).min(1.0);
                    let g = (x * std::f64::consts::FRAC_PI_2).sin();
                    mix[f * 2] *= g;
                    mix[f * 2 + 1] *= g;
                }
                t.fade_in = if p + (n as u64) >= len { None } else { Some((p + n as u64, len)) };
            }
            t.frames += n as u64;

            // crossfade
            let cfg_xf = {
                let c = self.ctx.cfg.read();
                (c.crossfade_enabled, c.crossfade_seconds, c.crossfade_skip_same_folder)
            };
            if cfg_xf.0 && incoming.is_none() && t.total > 0 {
                let xf = (cfg_xf.1 * rate as f64) as u64;
                let remaining = t.total.saturating_sub(t.frames);
                if xf > 0 && remaining <= xf && remaining > 0 {
                    let next = self.queue.lock().peek_next(false);
                    if let Some(p) = next {
                        let same_folder = load_track(&conn, p.entry.file_id).map(|i| i.folder == t.info.folder).unwrap_or(false);
                        if !(cfg_xf.2 && same_folder) {
                            let mut tmp = None;
                            self.queue.lock().commit(p);
                            self.mark_queue_dirty();
                            // segment boundary: the incoming track starts now
                            self.start_track(&conn, &mut out, &mut tmp, p, 0.0, &mut session, false);
                            if let Some(mut inc) = tmp {
                                inc.fade_in = Some((0, remaining));
                                incoming = Some(inc);
                            }
                        }
                    }
                }
            }
            if let Some(inc) = incoming.as_mut() {
                let total_out = t.total.max(t.frames);
                let n2 = inc.dec.read(&mut buf2[..n * 2]).unwrap_or(0);
                let (p, len) = inc.fade_in.unwrap_or((0, 1));
                for f in 0..n {
                    let rem = total_out.saturating_sub(t.frames - n as u64 + f as u64) as f64;
                    let x_out = (rem / len as f64).clamp(0.0, 1.0);
                    let g_out = (x_out * std::f64::consts::FRAC_PI_2).sin();
                    let x_in = ((p + f as u64) as f64 / len as f64).min(1.0);
                    let g_in = (x_in * std::f64::consts::FRAC_PI_2).sin();
                    let (il, ir) = if f < n2 { (buf2[f * 2] as f64 * inc.gain, buf2[f * 2 + 1] as f64 * inc.gain) } else { (0.0, 0.0) };
                    mix[f * 2] = mix[f * 2] * g_out + il * g_in;
                    mix[f * 2 + 1] = mix[f * 2 + 1] * g_out + ir * g_in;
                }
                inc.frames += n2 as u64;
                inc.fade_in = if p + (n as u64) >= len { None } else { Some((p + n as u64, len)) };
            }
            if let Some(c) = chain.as_mut() {
                c.process(&mut mix[..n * 2]);
            }
            self.push(&mut out, &mix[..n * 2]);
        }
    }

    fn push(&self, out: &mut Option<(output::Output, rtrb::Producer<f32>)>, data: &[f64]) {
        if let Some((_, prod)) = out.as_mut() {
            let n = data.len().min(prod.slots());
            if let Ok(mut chunk) = prod.write_chunk_uninit(n) {
                let (a, b) = chunk.as_mut_slices();
                let la = a.len();
                for (i, s) in a.iter_mut().enumerate() {
                    s.write(data[i] as f32);
                }
                for (i, s) in b.iter_mut().enumerate() {
                    s.write(data[la + i] as f32);
                }
                unsafe { chunk.commit_all() };
            }
            self.timeline.lock().pushed += (n / 2) as u64;
        }
    }

    fn push_blocking(&self, out: &mut Option<(output::Output, rtrb::Producer<f32>)>, data: &[f64], _rx: &Receiver<Cmd>) {
        let mut off = 0;
        while off < data.len() {
            let room = out.as_ref().map(|o| o.1.slots()).unwrap_or(0) & !1;
            if room == 0 {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            let n = room.min(data.len() - off);
            self.push(out, &data[off..off + n]);
            off += n;
        }
    }

    /// Drops everything buffered but not yet heard.
    fn flush(&self, out: &mut Option<(output::Output, rtrb::Producer<f32>)>) {
        let Some(o) = out.as_mut() else { return };
        o.0.set_running(true); // the device side empties the buffer
        let req = self.shared.flush_req.fetch_add(1, Ordering::AcqRel) + 1;
        let t0 = Instant::now();
        while self.shared.flush_ack.load(Ordering::Acquire) < req && t0.elapsed() < Duration::from_millis(500) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut tl = self.timeline.lock();
        tl.pushed = self.shared.consumed.load(Ordering::Acquire);
        tl.segments.clear();
        tl.ended = false;
    }

    #[allow(clippy::too_many_arguments)]
    fn start_track(
        &self,
        conn: &rusqlite::Connection,
        out: &mut Option<(output::Output, rtrb::Producer<f32>)>,
        cur: &mut Option<Track>,
        pick: Pick,
        pos: f64,
        session: &mut u64,
        _manual: bool,
    ) {
        let rate = out.as_ref().map(|o| o.0.rate).unwrap_or(48000);
        let mut pick = pick;
        // skip over unplayable files (a few at most) instead of stopping
        for _attempt in 0..20 {
            let info = load_track(conn, pick.entry.file_id);
            let opened = info.as_ref().and_then(|i| crate::ffi::Decoder::open(&i.path, rate).ok().map(|d| (d, i.clone())));
            match opened {
                Some((mut dec, info)) => {
                    if pos > 0.0 {
                        dec.seek(pos);
                    }
                    let cfg = self.ctx.cfg.read().clone();
                    let dur = if dec.info.duration > 0.0 { dec.info.duration } else { info.duration };
                    let mut info = info;
                    info.duration = dur;
                    *session += 1;
                    let mut tl = self.timeline.lock();
                    tl.ended = false;
                    tl.source_info = Some(dec.info.clone());
                    let start = tl.pushed;
                    tl.segments.push_back(Segment { pick, info: info.clone(), start, src_pos: pos, session: *session, rate });
                    drop(tl);
                    *cur = Some(Track {
                        pick,
                        gain: rg_gain(&cfg, &info.rg),
                        total: (dur * rate as f64) as u64,
                        frames: (pos * rate as f64) as u64,
                        dec,
                        info,
                        fade_in: None,
                    });
                    return;
                }
                None => {
                    let path = info.map(|i| i.path.to_string_lossy().to_string()).unwrap_or_default();
                    self.ctx.event("player.error", json!({"message": "Cannot play this file", "path": path, "file_id": pick.entry.file_id}));
                    let next = {
                        let mut q = self.queue.lock();
                        let n = q.peek_next(true);
                        if let Some(n) = n {
                            q.commit(n);
                        }
                        n
                    };
                    match next {
                        Some(n) if n.entry.id != pick.entry.id => pick = n,
                        _ => {
                            *cur = None;
                            self.timeline.lock().ended = true;
                            return;
                        }
                    }
                }
            }
        }
    }

    // --------------------------------------------------------------- status

    fn status_loop(self: Arc<Self>) {
        let conn = self.ctx.conn().expect("db");
        let mut last_consumed = self.shared.consumed.load(Ordering::Acquire);
        // per-session accumulated listening (frames) and counted flag
        let mut sessions: HashMap<u64, (u64, bool)> = HashMap::new();
        let mut cur_session: Option<u64> = None;
        let mut last_emit = Instant::now();
        let mut last_save = Instant::now();
        let mut was_ended = false;
        loop {
            std::thread::sleep(STATUS_TICK);
            let consumed = self.shared.consumed.load(Ordering::Acquire);
            let (segs, ended, pushed) = {
                let tl = self.timeline.lock();
                (tl.segments.clone(), tl.ended, tl.pushed)
            };
            if consumed < last_consumed {
                last_consumed = consumed; // device reopened
            }
            // attribute newly played frames to the segments they belong to
            if consumed > last_consumed && !segs.is_empty() {
                for (i, s) in segs.iter().enumerate() {
                    let end = segs.get(i + 1).map(|n| n.start).unwrap_or(u64::MAX);
                    let a = last_consumed.max(s.start);
                    let b = consumed.min(end);
                    if b > a {
                        let acc = sessions.entry(s.session).or_insert((0, false));
                        acc.0 += b - a;
                        let thr = self.ctx.cfg.read().playcount_threshold.clamp(0.01, 1.0);
                        let need = (s.info.duration * thr * s.rate as f64) as u64;
                        if !acc.1 && s.info.duration > 0.0 && acc.0 >= need {
                            acc.1 = true;
                            record_play(&conn, &s.info);
                            self.ctx.event("stats.play", json!({"file_id": s.info.file_id}));
                        }
                    }
                }
            }
            last_consumed = consumed;

            // track change (became audible)
            let cs = current_segment_vec(&segs, consumed);
            if let Some(s) = cs {
                if cur_session != Some(s.session) {
                    cur_session = Some(s.session);
                    let _ = conn.execute("INSERT INTO history(file_id, ts) VALUES(?1, ?2)", params![s.info.file_id, now()]);
                    // trim old segments
                    let mut tl = self.timeline.lock();
                    while tl.segments.len() > 1 && tl.segments[1].start <= consumed {
                        tl.segments.pop_front();
                    }
                    drop(tl);
                    sessions.retain(|k, _| *k + 8 >= s.session);
                    self.emit_state(true);
                    self.ctx.event("queue.changed", json!({}));
                }
            }
            // end of playback once everything buffered has been heard
            let is_ended = ended && consumed >= pushed;
            if is_ended && !was_ended {
                self.shared.paused.store(true, Ordering::Relaxed);
                {
                    let mut tl = self.timeline.lock();
                    tl.segments.clear();
                }
                cur_session = None;
                self.queue.lock().now = None;
                self.mark_queue_dirty();
                self.emit_state(true);
                self.ctx.event("queue.changed", json!({}));
            }
            was_ended = is_ended;

            if last_emit.elapsed() > Duration::from_millis(500) {
                last_emit = Instant::now();
                let playing = !self.shared.paused.load(Ordering::Relaxed);
                if playing {
                    self.emit_state(true);
                } else {
                    self.emit_state(false);
                }
            }
            if last_save.elapsed() > Duration::from_secs(5) || self.queue_dirty.swap(false, Ordering::Relaxed) {
                last_save = Instant::now();
                let q = serde_json::to_value(&*self.queue.lock()).unwrap_or_default();
                let _ = crate::db::set_setting(&conn, "queue", &q);
                let pos = self.position().or_else(|| self.resume.lock().map(|r| r.1)).unwrap_or(0.0);
                let _ = crate::db::set_setting(&conn, "resume_pos", &json!(pos));
            }
        }
    }
}

fn current_segment(tl: &Timeline, consumed: u64) -> Option<&Segment> {
    tl.segments.iter().rev().find(|s| s.start <= consumed).or(tl.segments.front())
}

fn current_segment_vec(segs: &VecDeque<Segment>, consumed: u64) -> Option<&Segment> {
    segs.iter().rev().find(|s| s.start <= consumed)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Perceptual volume curve (slider 0..1 -> amplitude).
pub fn perceptual(v: f64) -> f64 {
    let v = v.clamp(0.0, 1.0);
    v * v * v
}

/// Records one counted play, dated to the moment the threshold was reached.
pub fn record_play(c: &rusqlite::Connection, t: &TrackInfo) {
    let ts = now();
    let local = chrono::Local::now();
    let day = local.format("%Y-%m-%d").to_string();
    let month = local.format("%Y-%m").to_string();
    let _ = c.execute(
        "INSERT INTO plays(file_id, uuid, ts, day, month) VALUES(?1,?2,?3,?4,?5)",
        params![t.file_id, t.uuid, ts, day, month],
    );
    let identity = c
        .query_row("SELECT identity FROM files WHERE id=?1", [t.file_id], |r| r.get::<_, String>(0))
        .unwrap_or_else(|_| format!("f:{}", t.file_id));
    let _ = c.execute(
        "INSERT INTO counts(identity,total,last_played) VALUES(?1,1,?2) ON CONFLICT(identity) DO UPDATE SET total=total+1, last_played=?2",
        params![identity, ts],
    );
}
