use serde::{Deserialize, Serialize};
use std::f32::consts::PI;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceProfileConfig {
    #[serde(default = "default_wake_word")]
    pub wake_word: String,
    #[serde(default)]
    pub wake_word_enabled: bool,
    #[serde(default)]
    pub voice_id_enabled: bool,
    #[serde(default)]
    pub embedding: Vec<f32>,
    #[serde(default = "default_threshold")]
    pub similarity_threshold: f32,
    #[serde(default)]
    pub hide_from_screenshots: bool,
    #[serde(default = "default_weather_intensity")]
    pub weather_intensity: f32,
    #[serde(default = "default_cursor_on")]
    pub assistant_cursor_enabled: bool,
    #[serde(default = "default_true")]
    pub pilot_safety_enabled: bool,
    #[serde(default = "default_true")]
    pub local_ai_enabled: bool,
    #[serde(default)]
    pub phone_companion_enabled: bool,
    #[serde(default)]
    pub phone_paired_token: String,
}

fn default_weather_intensity() -> f32 {
    1.0
}

fn default_cursor_on() -> bool {
    true
}

fn default_true() -> bool {
    true
}

fn default_wake_word() -> String {
    "glass".to_string()
}

fn default_threshold() -> f32 {
    0.79
}

impl Default for VoiceProfileConfig {
    fn default() -> Self {
        Self {
            wake_word: default_wake_word(),
            wake_word_enabled: false,
            voice_id_enabled: false,
            embedding: Vec::new(),
            similarity_threshold: default_threshold(),
            hide_from_screenshots: false,
            weather_intensity: 1.0,
            assistant_cursor_enabled: true,
            pilot_safety_enabled: true,
            local_ai_enabled: true,
            phone_companion_enabled: false,
            phone_paired_token: String::new(),
        }
    }
}

fn profile_path(base: &Path) -> PathBuf {
    base.join("voice_profile.json")
}

pub fn load_voice_profile(base: Option<&Path>) -> VoiceProfileConfig {
    let Some(dir) = base else {
        return VoiceProfileConfig::default();
    };
    let Ok(raw) = fs::read_to_string(profile_path(dir)) else {
        return VoiceProfileConfig::default();
    };
    let clean = raw.trim_start_matches('\u{feff}').trim();
    serde_json::from_str::<VoiceProfileConfig>(clean).unwrap_or_default()
}

pub fn save_voice_profile(base: &Path, cfg: &VoiceProfileConfig) -> Result<(), String> {
    fs::create_dir_all(base).map_err(|e| format!("Failed to create folder: {e}"))?;
    let json = serde_json::to_string_pretty(cfg)
        .map_err(|e| format!("Failed to serialize voice profile: {e}"))?;
    fs::write(profile_path(base), json).map_err(|e| format!("Failed to write voice_profile.json: {e}"))
}

pub fn delete_voiceprint(base: &Path) -> Result<(), String> {
    let mut cfg = load_voice_profile(Some(base));
    cfg.voice_id_enabled = false;
    cfg.embedding.clear();
    save_voice_profile(base, &cfg)
}

fn goertzel_mag(frame: &[f32], freq_hz: f32, sample_rate: f32) -> f32 {
    let k = (0.5 + (frame.len() as f32 * freq_hz) / sample_rate).floor();
    let omega = (2.0 * PI * k) / frame.len() as f32;
    let coeff = 2.0 * omega.cos();
    let mut q1 = 0.0f32;
    let mut q2 = 0.0f32;
    for &x in frame {
        let q0 = coeff * q1 - q2 + x;
        q2 = q1;
        q1 = q0;
    }
    (q1 * q1 + q2 * q2 - q1 * q2 * coeff).max(0.0).sqrt()
}

fn estimate_pitch_norm(frame: &[f32], sample_rate: f32) -> f32 {
    // Autocorrelation over 70 Hz .. 350 Hz (lags 45..228 at 16kHz)
    let min_lag = (sample_rate / 350.0) as usize;
    let max_lag = ((sample_rate / 70.0) as usize).min(frame.len() / 2);
    if max_lag <= min_lag {
        return 0.0;
    }
    let mut best_lag = min_lag;
    let mut best_corr = 0.0f32;
    for lag in min_lag..=max_lag {
        let mut sum = 0.0f32;
        for i in 0..(frame.len() - lag) {
            sum += frame[i] * frame[i + lag];
        }
        if sum > best_corr {
            best_corr = sum;
            best_lag = lag;
        }
    }
    let hz = sample_rate / best_lag as f32;
    ((hz - 70.0) / 280.0).clamp(0.0, 1.0)
}

/// Computes a 20-D L2-normalized acoustic voiceprint from 16kHz i16 PCM audio.
pub fn extract_embedding(samples: &[i16]) -> Option<Vec<f32>> {
    const FRAME_LEN: usize = 400; // 25ms @ 16kHz
    const HOP: usize = 200;
    const BANDS: [f32; 16] = [
        110.0, 160.0, 220.0, 300.0, 400.0, 520.0, 680.0, 880.0, 1120.0, 1400.0, 1750.0, 2150.0,
        2600.0, 3100.0, 3550.0, 3950.0,
    ];
    if samples.len() < FRAME_LEN * 2 {
        return None;
    }

    let mut acc = [0.0f32; 20];
    let mut voiced_frames = 0usize;
    let mut frame = vec![0.0f32; FRAME_LEN];

    let mut pos = 0usize;
    while pos + FRAME_LEN <= samples.len() {
        let mut sq_sum = 0.0f32;
        let mut zcr = 0usize;
        for i in 0..FRAME_LEN {
            let v = samples[pos + i] as f32;
            sq_sum += v * v;
            frame[i] = v / 32768.0;
            if i > 0 && ((samples[pos + i - 1] >= 0) != (samples[pos + i] >= 0)) {
                zcr += 1;
            }
        }
        let rms = (sq_sum / FRAME_LEN as f32).sqrt();
        if rms >= 180.0 {
            voiced_frames += 1;
            let mut band_vals = [0.0f32; 16];
            let mut band_sum = 0.0f32;
            let mut weighted_freq = 0.0f32;
            for (bi, &freq) in BANDS.iter().enumerate() {
                let m = (goertzel_mag(&frame, freq, 16000.0) + 1e-4).ln().max(-8.0) + 8.0;
                band_vals[bi] = m;
                band_sum += m;
                weighted_freq += m * freq;
            }
            let band_mean = band_sum / 16.0;
            for bi in 0..16 {
                acc[bi] += band_vals[bi] - band_mean;
            }
            let pitch = estimate_pitch_norm(&frame, 16000.0);
            let zcr_norm = (zcr as f32 / FRAME_LEN as f32).clamp(0.0, 1.0);
            let centroid = if band_sum > 0.0 {
                (weighted_freq / band_sum / 4000.0).clamp(0.0, 1.0)
            } else {
                0.0
            };
            acc[16] += (pitch - 0.5) * 6.0;
            acc[17] += (zcr_norm - 0.15) * 6.0;
            acc[18] += (centroid - 0.35) * 6.0;
            acc[19] += ((rms / 4000.0).clamp(0.0, 1.0) - 0.3) * 2.0;
        }
        pos += HOP;
    }

    if voiced_frames < 3 {
        return None;
    }
    for v in &mut acc {
        *v /= voiced_frames as f32;
    }
    let norm = acc.iter().map(|v| v * v).sum::<f32>().sqrt();
    if norm <= 1e-5 {
        return None;
    }
    Some(acc.iter().map(|v| v / norm).collect())
}

pub fn average_embeddings(embeddings: &[Vec<f32>]) -> Option<Vec<f32>> {
    if embeddings.is_empty() {
        return None;
    }
    let dim = embeddings[0].len();
    if dim == 0 {
        return None;
    }
    let mut avg = vec![0.0f32; dim];
    let mut cnt = 0usize;
    for emb in embeddings {
        if emb.len() != dim {
            continue;
        }
        for (i, v) in emb.iter().enumerate() {
            avg[i] += v;
        }
        cnt += 1;
    }
    if cnt == 0 {
        return None;
    }
    for v in &mut avg {
        *v /= cnt as f32;
    }
    let norm = avg.iter().map(|v| v * v).sum::<f32>().sqrt();
    if norm <= 1e-5 {
        return None;
    }
    Some(avg.iter().map(|v| v / norm).collect())
}

pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    a.iter().zip(b.iter()).map(|(x, y)| x * y).sum()
}

pub fn matches_voiceprint(samples: &[i16], cfg: &VoiceProfileConfig) -> bool {
    if !cfg.voice_id_enabled || cfg.embedding.is_empty() {
        return true;
    }
    let Some(emb) = extract_embedding(samples) else {
        return false;
    };
    cosine_similarity(&emb, &cfg.embedding) >= cfg.similarity_threshold
}

pub fn match_wake_word(transcript: &str, wake_word: &str) -> Option<String> {
    let low = transcript
        .trim()
        .to_lowercase()
        .trim_matches(|c: char| matches!(c, '.' | ',' | '!' | '?' | '-'))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let ww = wake_word.trim().to_lowercase();
    if ww.is_empty() || low.is_empty() {
        return None;
    }
    for prefix in [
        format!("hey {ww}"),
        format!("ok {ww}"),
        format!("okay {ww}"),
        ww.clone(),
    ] {
        if low == prefix {
            return Some(String::new());
        }
        if let Some(rest) = low.strip_prefix(&(prefix.clone() + " ")) {
            return Some(rest.trim().to_string());
        }
    }
    if ww == "glass" {
        for alias in ["hey class", "hey grass", "hey gloss", "a glass", "ok class", "okay class"] {
            if low == alias {
                return Some(String::new());
            }
            if let Some(rest) = low.strip_prefix(&(alias.to_string() + " ")) {
                return Some(rest.trim().to_string());
            }
        }
    }
    if low.contains(&ww) {
        return Some(String::new());
    }
    None
}
