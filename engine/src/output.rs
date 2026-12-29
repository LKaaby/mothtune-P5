//! Audio output: cpal on the desktop (WASAPI shared mode on Windows, ALSA/PipeWire
//! on Linux), AAudio on Android.
//!
//! The real-time callback only copies samples from a lock-free ring buffer,
//! applies a smoothed gain (volume, pause/resume ramps) and counts the frames
//! that actually reached the device. That counter is the single source of truth
//! for "how much was really heard" (play counting, position display).
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

pub struct Shared {
    pub consumed: AtomicU64,
    pub paused: AtomicBool,
    volume: AtomicU32,
    pub flush_req: AtomicU64,
    pub flush_ack: AtomicU64,
    pub underruns: AtomicU64,
    pub device_error: AtomicBool,
    /// Visualizer tap: when on, the callback copies what it sends to the
    /// device (mono, before volume) into this ring. Lock-free.
    pub viz_on: AtomicBool,
    pub viz_buf: Box<[AtomicU32]>,
    pub viz_pos: AtomicUsize,
}

pub const VIZ_LEN: usize = 8192;

impl Shared {
    pub fn set_volume(&self, v: f32) {
        self.volume.store(v.to_bits(), Ordering::Relaxed);
    }
    fn volume(&self) -> f32 {
        f32::from_bits(self.volume.load(Ordering::Relaxed))
    }
}

#[cfg_attr(target_os = "android", path = "output_android.rs")]
#[cfg_attr(not(target_os = "android"), path = "output_cpal.rs")]
mod backend;
pub use backend::{list_devices, open, target_changed, Output};

/// Audio buffered between the decoder thread and the device. A phone wakes up
/// less often with more of it; pausing and seeking do not wait for it.
const BUFFER_MS: usize = if cfg!(target_os = "android") { 1500 } else { 350 };

/// The device side: turns the ring buffer into what the device plays. Runs on
/// the real-time audio thread: no locks, no allocation.
struct Renderer {
    cons: rtrb::Consumer<f32>,
    sh: Arc<Shared>,
    /// smoothed (pause/resume ramp)
    gain: f32,
    vol: f32,
    ramp: f32,
    ch: usize,
}

impl Renderer {
    fn new(sh: Arc<Shared>, rate: u32, channels: u16) -> (rtrb::Producer<f32>, Renderer) {
        let (prod, cons) = rtrb::RingBuffer::<f32>::new(rate as usize * 2 * BUFFER_MS / 1000);
        let vol = sh.volume();
        // ~12 ms fades: no clicks on pause/seek
        (prod, Renderer { cons, sh, gain: 0.0, vol, ramp: 1.0 / (rate as f32 * 0.012), ch: channels as usize })
    }

    fn fill(&mut self, data: &mut [f32]) {
        let req = self.sh.flush_req.load(Ordering::Acquire);
        if req != self.sh.flush_ack.load(Ordering::Relaxed) {
            let n = self.cons.slots();
            if let Ok(chunk) = self.cons.read_chunk(n) {
                chunk.commit_all();
            }
            self.gain = 0.0;
            self.sh.flush_ack.store(req, Ordering::Release);
        }
        let paused = self.sh.paused.load(Ordering::Relaxed);
        let target_vol = self.sh.volume();
        let frames = data.len() / self.ch;
        let mut played = 0u64;
        let viz = self.sh.viz_on.load(Ordering::Relaxed);
        let mut vpos = self.sh.viz_pos.load(Ordering::Relaxed);
        for f in 0..frames {
            let out = &mut data[f * self.ch..(f + 1) * self.ch];
            let target = if paused { 0.0 } else { 1.0 };
            if self.gain < target {
                self.gain = (self.gain + self.ramp).min(1.0);
            } else if self.gain > target {
                self.gain = (self.gain - self.ramp).max(0.0);
            }
            self.vol += (target_vol - self.vol) * 0.002;
            if paused && self.gain <= 0.0 {
                out.iter_mut().for_each(|s| *s = 0.0);
                if viz {
                    self.sh.viz_buf[vpos % VIZ_LEN].store(0f32.to_bits(), Ordering::Relaxed);
                    vpos = vpos.wrapping_add(1);
                }
                continue;
            }
            if self.cons.slots() >= 2 {
                let l = self.cons.pop().unwrap_or(0.0);
                let r = self.cons.pop().unwrap_or(0.0);
                if viz {
                    self.sh.viz_buf[vpos % VIZ_LEN].store(((l + r) * 0.5 * self.gain).to_bits(), Ordering::Relaxed);
                    vpos = vpos.wrapping_add(1);
                }
                let g = self.gain * self.vol;
                let (l, r) = ((l * g).clamp(-1.0, 1.0), (r * g).clamp(-1.0, 1.0));
                if self.ch == 1 {
                    out[0] = (l + r) * 0.5;
                } else {
                    out[0] = l;
                    out[1] = r;
                    for s in out.iter_mut().skip(2) {
                        *s = 0.0;
                    }
                }
                played += 1;
            } else {
                out.iter_mut().for_each(|s| *s = 0.0);
                if viz {
                    // silence (stopped / between tracks) must reach the analyser too
                    self.sh.viz_buf[vpos % VIZ_LEN].store(0f32.to_bits(), Ordering::Relaxed);
                    vpos = vpos.wrapping_add(1);
                }
                if !paused {
                    self.sh.underruns.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        self.sh.consumed.fetch_add(played, Ordering::Release);
        if viz {
            self.sh.viz_pos.store(vpos, Ordering::Release);
        }
    }
}

pub fn new_shared(volume: f32) -> Arc<Shared> {
    Arc::new(Shared {
        consumed: AtomicU64::new(0),
        paused: AtomicBool::new(true),
        volume: AtomicU32::new(volume.to_bits()),
        flush_req: AtomicU64::new(0),
        flush_ack: AtomicU64::new(0),
        underruns: AtomicU64::new(0),
        device_error: AtomicBool::new(false),
        viz_on: AtomicBool::new(false),
        viz_buf: (0..VIZ_LEN).map(|_| AtomicU32::new(0)).collect::<Vec<_>>().into_boxed_slice(),
        viz_pos: AtomicUsize::new(0),
    })
}
