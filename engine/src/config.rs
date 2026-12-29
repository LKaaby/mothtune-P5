//! Engine configuration (persisted as JSON in the settings table).
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EqBand {
    pub kind: String, // peak | lowshelf | highshelf | lowpass | highpass
    pub freq: f64,
    pub gain: f64,
    pub q: f64,
    pub enabled: bool,
}
impl Default for EqBand {
    fn default() -> Self {
        EqBand { kind: "peak".into(), freq: 1000.0, gain: 0.0, q: 1.0, enabled: true }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EqConfig {
    pub enabled: bool,
    pub preamp: f64,
    pub bands: Vec<EqBand>,
    pub preset: String,
}
impl Default for EqConfig {
    fn default() -> Self {
        let freqs = [32.0, 64.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];
        EqConfig {
            enabled: false,
            preamp: 0.0,
            preset: "Flat".into(),
            bands: freqs
                .iter()
                .enumerate()
                .map(|(i, f)| EqBand {
                    kind: if i == 0 { "lowshelf".into() } else if i == freqs.len() - 1 { "highshelf".into() } else { "peak".into() },
                    freq: *f,
                    gain: 0.0,
                    q: 1.0,
                    enabled: true,
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EffectsConfig {
    pub widen_enabled: bool,
    pub widen_amount: f64, // 0..2 (1 = unchanged)
    pub bass_enabled: bool,
    pub bass_gain: f64,    // dB
    pub bass_freq: f64,    // Hz
    pub bass_harmonics: f64, // 0..1
    pub comp_enabled: bool,
    pub comp_threshold: f64, // dBFS
    pub comp_ratio: f64,
    pub comp_attack: f64,  // ms
    pub comp_release: f64, // ms
    pub comp_makeup: f64,  // dB
    pub conv_enabled: bool,
    pub conv_path: String,
    pub conv_mix: f64,     // 0..1 wet
    pub conv_gain: f64,    // dB
}
impl Default for EffectsConfig {
    fn default() -> Self {
        EffectsConfig {
            widen_enabled: false,
            widen_amount: 1.3,
            bass_enabled: false,
            bass_gain: 4.0,
            bass_freq: 90.0,
            bass_harmonics: 0.2,
            comp_enabled: false,
            comp_threshold: -18.0,
            comp_ratio: 3.0,
            comp_attack: 10.0,
            comp_release: 150.0,
            comp_makeup: 3.0,
            conv_enabled: false,
            conv_path: String::new(),
            conv_mix: 1.0,
            conv_gain: 0.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EngineConfig {
    /// Tag (TagLib property name) holding the track UUID. Default: ALBUM.
    pub uuid_tag: String,
    /// Only accept values that look like a UUID (8-4-4-4-12 hex).
    pub uuid_strict: bool,
    /// Fraction of track duration that must actually be heard to count a play.
    pub playcount_threshold: f64,
    pub gapless: bool,
    /// Silence inserted between tracks when gapless is disabled (seconds).
    pub gap_seconds: f64,
    pub crossfade_enabled: bool,
    pub crossfade_seconds: f64,
    /// Skip crossfade between consecutive tracks of the same folder.
    pub crossfade_skip_same_folder: bool,
    pub replaygain_enabled: bool,
    pub replaygain_mode: String, // track | album
    pub replaygain_preamp: f64,
    pub replaygain_fallback: f64, // dB applied to files without RG info
    pub replaygain_prevent_clip: bool,
    pub volume: f64,
    pub muted: bool,
    pub speed: f64,
    pub eq: EqConfig,
    pub fx: EffectsConfig,
    /// Use cover.jpg / folder.jpg when a file has no embedded artwork (display only).
    pub folder_art_fallback: bool,
    pub rescan_interval_min: u64,
    pub output_device: String,
}

impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig {
            uuid_tag: "ALBUM".into(),
            uuid_strict: true,
            playcount_threshold: 0.30,
            gapless: true,
            gap_seconds: 0.5,
            crossfade_enabled: false,
            crossfade_seconds: 4.0,
            crossfade_skip_same_folder: true,
            replaygain_enabled: false,
            replaygain_mode: "album".into(),
            replaygain_preamp: 0.0,
            replaygain_fallback: 0.0,
            replaygain_prevent_clip: true,
            // a phone has volume keys; anything below full would only make it quieter
            volume: if cfg!(target_os = "android") { 1.0 } else { 0.8 },
            muted: false,
            speed: 1.0,
            eq: EqConfig::default(),
            fx: EffectsConfig::default(),
            folder_art_fallback: true,
            rescan_interval_min: 0,
            output_device: String::new(),
        }
    }
}

pub fn looks_like_uuid(s: &str) -> bool {
    let s = s.trim().trim_start_matches('{').trim_end_matches('}');
    let parts: Vec<&str> = s.split('-').collect();
    let lens = [8, 4, 4, 4, 12];
    if parts.len() == 5 {
        return parts.iter().zip(lens).all(|(p, l)| p.len() == l && p.chars().all(|c| c.is_ascii_hexdigit()));
    }
    s.len() == 32 && s.chars().all(|c| c.is_ascii_hexdigit())
}
