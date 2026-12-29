//! Audio processing: parametric EQ, stereo widening, bass enhancement,
//! compression and convolution. All processing is 64-bit float internally on
//! interleaved stereo blocks.
use crate::config::{EffectsConfig, EqBand, EqConfig};
use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex, ComplexToReal};
use std::f64::consts::PI;
use std::sync::Arc;

#[derive(Clone, Copy, Default, Debug)]
pub struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

impl Biquad {
    /// RBJ audio-EQ-cookbook filters.
    pub fn design(kind: &str, freq: f64, gain_db: f64, q: f64, rate: f64) -> Biquad {
        let freq = freq.clamp(10.0, rate * 0.49);
        let q = q.max(0.05);
        let a = 10f64.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq / rate;
        let (sn, cs) = w0.sin_cos();
        let alpha = sn / (2.0 * q);
        let (b0, b1, b2, a0, a1, a2) = match kind {
            "lowshelf" => {
                let sa = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) - (a - 1.0) * cs + sa),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cs),
                    a * ((a + 1.0) - (a - 1.0) * cs - sa),
                    (a + 1.0) + (a - 1.0) * cs + sa,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cs),
                    (a + 1.0) + (a - 1.0) * cs - sa,
                )
            }
            "highshelf" => {
                let sa = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) + (a - 1.0) * cs + sa),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cs),
                    a * ((a + 1.0) + (a - 1.0) * cs - sa),
                    (a + 1.0) - (a - 1.0) * cs + sa,
                    2.0 * ((a - 1.0) - (a + 1.0) * cs),
                    (a + 1.0) - (a - 1.0) * cs - sa,
                )
            }
            "lowpass" => ((1.0 - cs) / 2.0, 1.0 - cs, (1.0 - cs) / 2.0, 1.0 + alpha, -2.0 * cs, 1.0 - alpha),
            "highpass" => ((1.0 + cs) / 2.0, -(1.0 + cs), (1.0 + cs) / 2.0, 1.0 + alpha, -2.0 * cs, 1.0 - alpha),
            _ => (1.0 + alpha * a, -2.0 * cs, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * cs, 1.0 - alpha / a),
        };
        Biquad { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0 }
    }

    /// Magnitude response in dB at `freq`.
    pub fn response_db(&self, freq: f64, rate: f64) -> f64 {
        let w = 2.0 * PI * freq / rate;
        let z1 = Complex::new(w.cos(), -w.sin());
        let z2 = z1 * z1;
        let num = Complex::new(self.b0, 0.0) + z1 * self.b1 + z2 * self.b2;
        let den = Complex::new(1.0, 0.0) + z1 * self.a1 + z2 * self.a2;
        20.0 * (num.norm() / den.norm()).max(1e-12).log10()
    }
}

#[derive(Clone, Copy, Default)]
struct BqState {
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}

impl BqState {
    #[inline]
    fn run(&mut self, f: &Biquad, x: f64) -> f64 {
        let y = f.b0 * x + f.b1 * self.x1 + f.b2 * self.x2 - f.a1 * self.y1 - f.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

pub fn eq_filters(bands: &[EqBand], rate: f64) -> Vec<Biquad> {
    bands
        .iter()
        .filter(|b| b.enabled)
        .filter(|b| !(b.kind == "peak" || b.kind.ends_with("shelf")) || b.gain.abs() > 0.001)
        .map(|b| Biquad::design(&b.kind, b.freq, b.gain, b.q, rate))
        .collect()
}

/// Frequency response of an EQ configuration (for the UI curve).
pub fn eq_curve(eq: &EqConfig, points: usize) -> Vec<(f64, f64)> {
    let rate = 48000.0;
    let filters = eq_filters(&eq.bands, rate);
    (0..points)
        .map(|i| {
            let f = 20.0 * (1000f64).powf(i as f64 / (points - 1) as f64);
            let db: f64 = eq.preamp + filters.iter().map(|b| b.response_db(f, rate)).sum::<f64>();
            (f, db)
        })
        .collect()
}

pub struct Equalizer {
    filters: Vec<Biquad>,
    state: Vec<[BqState; 2]>,
    preamp: f64,
}

impl Equalizer {
    pub fn new(cfg: &EqConfig, rate: f64) -> Self {
        let filters = eq_filters(&cfg.bands, rate);
        let state = vec![[BqState::default(); 2]; filters.len()];
        Equalizer { filters, state, preamp: 10f64.powf(cfg.preamp / 20.0) }
    }
    pub fn process(&mut self, buf: &mut [f64]) {
        for fr in buf.chunks_exact_mut(2) {
            for ch in 0..2 {
                let mut x = fr[ch] * self.preamp;
                for (f, s) in self.filters.iter().zip(self.state.iter_mut()) {
                    x = s[ch].run(f, x);
                }
                fr[ch] = x;
            }
        }
    }
}

/// Feed-forward RMS compressor with soft knee.
struct Compressor {
    env: f64,
    threshold: f64,
    ratio: f64,
    att: f64,
    rel: f64,
    makeup: f64,
}

impl Compressor {
    fn new(c: &EffectsConfig, rate: f64) -> Self {
        Compressor {
            env: 0.0,
            threshold: c.comp_threshold,
            ratio: c.comp_ratio.max(1.0),
            att: (-1.0 / (c.comp_attack.max(0.1) * 0.001 * rate)).exp(),
            rel: (-1.0 / (c.comp_release.max(1.0) * 0.001 * rate)).exp(),
            makeup: 10f64.powf(c.comp_makeup / 20.0),
        }
    }
    fn process(&mut self, buf: &mut [f64]) {
        let knee = 6.0;
        for fr in buf.chunks_exact_mut(2) {
            let p = fr[0].abs().max(fr[1].abs());
            let coef = if p > self.env { self.att } else { self.rel };
            self.env = coef * self.env + (1.0 - coef) * p;
            let lvl = 20.0 * self.env.max(1e-9).log10();
            let over = lvl - self.threshold;
            let gr_db = if over <= -knee / 2.0 {
                0.0
            } else if over >= knee / 2.0 {
                over * (1.0 - 1.0 / self.ratio)
            } else {
                let x = over + knee / 2.0;
                (1.0 - 1.0 / self.ratio) * x * x / (2.0 * knee)
            };
            let g = 10f64.powf(-gr_db / 20.0) * self.makeup;
            fr[0] *= g;
            fr[1] *= g;
        }
    }
}

/// Bass enhancement: low shelf plus gentle harmonic generation from the low band,
/// which helps small headphones/speakers reproduce perceived bass.
struct Bass {
    shelf: Biquad,
    lp: Biquad,
    hp: Biquad,
    s: [BqState; 2],
    l: [BqState; 2],
    h: [BqState; 2],
    harm: f64,
}

impl Bass {
    fn new(c: &EffectsConfig, rate: f64) -> Self {
        Bass {
            shelf: Biquad::design("lowshelf", c.bass_freq, c.bass_gain, 0.7, rate),
            lp: Biquad::design("lowpass", c.bass_freq * 1.5, 0.0, 0.707, rate),
            hp: Biquad::design("highpass", c.bass_freq * 0.6, 0.0, 0.707, rate),
            s: Default::default(),
            l: Default::default(),
            h: Default::default(),
            harm: c.bass_harmonics.clamp(0.0, 1.0),
        }
    }
    fn process(&mut self, buf: &mut [f64]) {
        for fr in buf.chunks_exact_mut(2) {
            for ch in 0..2 {
                let x = fr[ch];
                let mut y = self.s[ch].run(&self.shelf, x);
                if self.harm > 0.0 {
                    let low = self.l[ch].run(&self.lp, x);
                    let sat = (low * 3.0).tanh() / 3.0 - low;
                    y += self.harm * self.h[ch].run(&self.hp, sat) * 2.0;
                }
                fr[ch] = y;
            }
        }
    }
}

/// Uniformly partitioned FFT convolution (stereo IR, or mono IR used for both channels).
pub struct Convolver {
    block: usize,
    parts: usize,
    ir_fft: [Vec<Vec<Complex<f64>>>; 2],
    fdl: [Vec<Vec<Complex<f64>>>; 2],
    fdl_pos: usize,
    input: [Vec<f64>; 2],
    dry_q: [std::collections::VecDeque<f64>; 2],
    out_q: [std::collections::VecDeque<f64>; 2],
    in_fill: usize,
    fwd: Arc<dyn RealToComplex<f64>>,
    inv: Arc<dyn ComplexToReal<f64>>,
    mix: f64,
    gain: f64,
}

impl Convolver {
    pub fn new(ir: &[[f64; 2]], block: usize, mix: f64, gain_db: f64) -> Convolver {
        let n = block * 2;
        let mut planner = RealFftPlanner::<f64>::new();
        let fwd = planner.plan_fft_forward(n);
        let inv = planner.plan_fft_inverse(n);
        let parts = ir.len().div_ceil(block).max(1);
        let mut ir_fft: [Vec<Vec<Complex<f64>>>; 2] = [vec![], vec![]];
        for ch in 0..2 {
            for p in 0..parts {
                let mut tbuf = vec![0.0; n];
                for i in 0..block {
                    if let Some(s) = ir.get(p * block + i) {
                        tbuf[i] = s[ch];
                    }
                }
                let mut spec = fwd.make_output_vec();
                fwd.process(&mut tbuf, &mut spec).ok();
                ir_fft[ch].push(spec);
            }
        }
        let bins = n / 2 + 1;
        Convolver {
            block,
            parts,
            ir_fft,
            fdl: [vec![vec![Complex::new(0.0, 0.0); bins]; parts], vec![vec![Complex::new(0.0, 0.0); bins]; parts]],
            fdl_pos: 0,
            input: [vec![0.0; n], vec![0.0; n]],
            dry_q: [std::collections::VecDeque::from(vec![0.0; block]), std::collections::VecDeque::from(vec![0.0; block])],
            out_q: [std::collections::VecDeque::from(vec![0.0; block]), std::collections::VecDeque::from(vec![0.0; block])],
            in_fill: 0,
            fwd,
            inv,
            mix: mix.clamp(0.0, 1.0),
            gain: 10f64.powf(gain_db / 20.0),
        }
    }

    fn run_block(&mut self) {
        let n = self.block * 2;
        let bins = n / 2 + 1;
        for ch in 0..2 {
            // input buffer holds [previous block | current block]
            let mut t = self.input[ch].clone();
            let mut spec = self.fwd.make_output_vec();
            self.fwd.process(&mut t, &mut spec).ok();
            self.fdl[ch][self.fdl_pos] = spec;
            let mut acc = vec![Complex::new(0.0, 0.0); bins];
            for p in 0..self.parts {
                let idx = (self.fdl_pos + self.parts - p) % self.parts;
                let x = &self.fdl[ch][idx];
                let h = &self.ir_fft[ch][p];
                for k in 0..bins {
                    acc[k] += x[k] * h[k];
                }
            }
            let mut out = vec![0.0; n];
            self.inv.process(&mut acc, &mut out).ok();
            let scale = 1.0 / n as f64;
            // overlap-save: keep second half
            for i in 0..self.block {
                self.out_q[ch].push_back(out[self.block + i] * scale);
            }
            // shift input
            let (a, b) = self.input[ch].split_at_mut(self.block);
            a.copy_from_slice(b);
        }
        self.fdl_pos = (self.fdl_pos + 1) % self.parts;
    }

    pub fn process(&mut self, buf: &mut [f64]) {
        for fr in buf.chunks_exact_mut(2) {
            for ch in 0..2 {
                self.input[ch][self.block + self.in_fill] = fr[ch];
            }
            self.in_fill += 1;
            if self.in_fill == self.block {
                self.in_fill = 0;
                self.run_block();
            }
            for ch in 0..2 {
                let wet = self.out_q[ch].pop_front().unwrap_or(0.0) * self.gain;
                // the dry path is delayed by the same block latency as the wet path
                self.dry_q[ch].push_back(fr[ch]);
                let dry = self.dry_q[ch].pop_front().unwrap_or(0.0);
                fr[ch] = wet * self.mix + dry * (1.0 - self.mix);
            }
        }
    }
}

pub fn load_ir(path: &str, rate: u32) -> anyhow::Result<Vec<[f64; 2]>> {
    let mut d = crate::ffi::Decoder::open(std::path::Path::new(path), rate)?;
    let mut out = vec![];
    let mut buf = vec![0f32; 8192];
    loop {
        let n = d.read(&mut buf)?;
        if n == 0 {
            break;
        }
        for i in 0..n {
            out.push([buf[i * 2] as f64, buf[i * 2 + 1] as f64]);
        }
        if out.len() > rate as usize * 6 {
            break; // cap impulse responses at 6 s
        }
    }
    Ok(out)
}

/// The full effect chain, rebuilt whenever its configuration changes.
pub struct Chain {
    eq: Option<Equalizer>,
    widen: Option<f64>,
    bass: Option<Bass>,
    comp: Option<Compressor>,
    conv: Option<Convolver>,
    pub description: Vec<String>,
}

impl Chain {
    pub fn new(eq: &EqConfig, fx: &EffectsConfig, rate: u32, ir_cache: &mut Option<(String, u32, Vec<[f64; 2]>)>) -> Chain {
        let r = rate as f64;
        let mut desc = vec![];
        let eqp = if eq.enabled {
            desc.push(format!("Parametric EQ ({} bands)", eq.bands.iter().filter(|b| b.enabled).count()));
            Some(Equalizer::new(eq, r))
        } else {
            None
        };
        let bass = if fx.bass_enabled {
            desc.push("Bass enhancement".into());
            Some(Bass::new(fx, r))
        } else {
            None
        };
        let widen = if fx.widen_enabled {
            desc.push("Stereo widening".into());
            Some(fx.widen_amount)
        } else {
            None
        };
        let comp = if fx.comp_enabled {
            desc.push("Compressor".into());
            Some(Compressor::new(fx, r))
        } else {
            None
        };
        let mut conv = None;
        if fx.conv_enabled && !fx.conv_path.is_empty() {
            let need = !matches!(ir_cache, Some((p, rr, _)) if *p == fx.conv_path && *rr == rate);
            if need {
                *ir_cache = load_ir(&fx.conv_path, rate).ok().map(|ir| (fx.conv_path.clone(), rate, ir));
            }
            if let Some((_, _, ir)) = ir_cache {
                desc.push("Convolution".into());
                conv = Some(Convolver::new(ir, 1024, fx.conv_mix, fx.conv_gain));
            }
        }
        Chain { eq: eqp, widen, bass, comp, conv, description: desc }
    }

    pub fn is_empty(&self) -> bool {
        self.description.is_empty()
    }

    pub fn process(&mut self, buf: &mut [f64]) {
        if let Some(e) = &mut self.eq {
            e.process(buf);
        }
        if let Some(b) = &mut self.bass {
            b.process(buf);
        }
        if let Some(w) = self.widen {
            for fr in buf.chunks_exact_mut(2) {
                let m = (fr[0] + fr[1]) * 0.5;
                let s = (fr[0] - fr[1]) * 0.5 * w;
                fr[0] = m + s;
                fr[1] = m - s;
            }
        }
        if let Some(c) = &mut self.conv {
            c.process(buf);
        }
        if let Some(c) = &mut self.comp {
            c.process(buf);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn peak_filter_gain_at_center() {
        let b = Biquad::design("peak", 1000.0, 6.0, 1.0, 48000.0);
        assert!((b.response_db(1000.0, 48000.0) - 6.0).abs() < 0.05);
        assert!(b.response_db(20.0, 48000.0).abs() < 0.2);
    }
    #[test]
    fn convolution_identity() {
        // a unit impulse IR must reproduce the input (after one block of latency)
        let ir = vec![[1.0, 1.0]];
        let mut c = Convolver::new(&ir, 64, 1.0, 0.0);
        let input: Vec<f64> = (0..512).map(|i| ((i as f64) * 0.1).sin()).collect();
        let mut buf: Vec<f64> = input.iter().flat_map(|x| [*x, *x]).collect();
        c.process(&mut buf);
        for i in 64..512 {
            assert!((buf[i * 2] - input[i - 64]).abs() < 1e-9, "sample {i}");
        }
    }
}
