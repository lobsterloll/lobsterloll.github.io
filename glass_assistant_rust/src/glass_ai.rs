// Glass AI local lane — drop-in module for glass_assistant_rust.
// No external crates. Loads glass_ai.bin (GLAI1) exported from the
// PyTorch checkpoint; featurization matches model.py exactly
// (verified 16/16 parity in Python against predict.py, 2026-12-30).
//
// Route rule: local only if confidence >= threshold AND intent != ask_gemini
// AND no negation word present. "dont open chrome" scores open_app 0.9989
// in the current checkpoint, so the negation guard is load-bearing:
// negated commands always go to Gemini.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub struct GlassAi {
    bag: Vec<f32>, // 8192 x 256
    ln_w: Vec<f32>,
    ln_b: Vec<f32>,
    w1: Vec<f32>,
    b1: Vec<f32>, // 256x256, 256
    w2: Vec<f32>,
    b2: Vec<f32>, // 128x256, 128
    w3: Vec<f32>,
    b3: Vec<f32>, // 32x128, 32
    pub intents: Vec<String>,
    pub temperature: f32,
    pub threshold: f32,
}

#[derive(Debug, Clone)]
pub struct Prediction {
    pub intent: String,
    pub confidence: f32,
    pub route_local: bool, // false => send to Gemini as today
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LocalSlots {
    pub app: Option<String>,
    pub widget: Option<String>,
    pub position: Option<String>,
    pub duration: Option<String>,
    pub volume: Option<i32>,
}

const OFF: &[&str] = &[
    "off", "away", "stop", "close", "disable", "deactivate", "hide", "dismiss", "quit", "exit",
    "kill", "shut", "end", "sleep", "begone", "remove", "clear",
];
const ON: &[&str] = &[
    "on", "open", "enable", "activate", "start", "launch", "show", "bring", "wake", "listen",
    "listening",
];
const NEG: &[&str] = &["dont", "not", "never", "no", "cant", "wont"];

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn feature_dict(text: &str) -> HashMap<String, f32> {
    let cleaned: String = text
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == ' ' { c } else { ' ' })
        .collect();
    let words: Vec<&str> = cleaned.split_whitespace().collect();
    let mut feats: HashMap<String, f32> = HashMap::new();
    let mut add = |feats: &mut HashMap<String, f32>, f: String, w: f32| {
        *feats.entry(f).or_insert(0.0) += w;
    };
    for w in &words {
        add(&mut feats, w.to_string(), 2.0);
    }
    for pair in words.windows(2) {
        add(&mut feats, format!("{}_{}", pair[0], pair[1]), 1.6);
    }
    for tri in words.windows(3) {
        add(&mut feats, format!("{}_{}_{}", tri[0], tri[1], tri[2]), 1.2);
    }
    if let (Some(first), Some(last)) = (words.first(), words.last()) {
        add(&mut feats, format!("FIRST_{first}"), 1.0);
        add(&mut feats, format!("LAST_{last}"), 1.0);
    }
    if words.iter().any(|w| OFF.contains(w)) {
        add(&mut feats, "__OFF__".into(), 2.5);
    }
    if words.iter().any(|w| ON.contains(w)) {
        add(&mut feats, "__ON__".into(), 2.5);
    }
    if words.iter().any(|w| NEG.contains(w)) {
        add(&mut feats, "__NEG__".into(), 2.5);
    }
    for w in &words {
        let p = format!("#{w}#");
        for n in [3usize, 4] {
            if p.len() >= n {
                for j in 0..=(p.len() - n) {
                    add(&mut feats, p[j..j + n].to_string(), 0.35);
                }
            }
        }
    }
    feats
}

fn read_tensors(data: &[u8]) -> Result<Vec<Vec<f32>>, String> {
    if data.len() < 8 || &data[0..5] != b"GLAI1" {
        return Err("bad GLAI1 header".into());
    }
    let mut off = 8usize;
    let mut out = Vec::new();
    let u32_at = |data: &[u8], off: usize| -> Result<u32, String> {
        data.get(off..off + 4)
            .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
            .ok_or_else(|| "truncated tensor header".to_string())
    };
    while off < data.len() {
        let ndim = u32_at(data, off)? as usize;
        let numel = u32_at(data, off + 4)? as usize;
        off += 8 + 4 * ndim;
        let bytes = data
            .get(off..off + 4 * numel)
            .ok_or("truncated tensor data")?;
        out.push(
            bytes
                .chunks_exact(4)
                .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect(),
        );
        off += 4 * numel;
    }
    Ok(out)
}

#[derive(serde::Deserialize)]
struct Manifest {
    intents: Vec<String>,
    temperature: f32,
    threshold: f32,
}

impl GlassAi {
    /// intents/temperature/threshold come from glass_ai.json (manifest).
    pub fn load(
        bin_path: &str,
        intents: Vec<String>,
        temperature: f32,
        threshold: f32,
    ) -> Result<Self, String> {
        let data = fs::read(bin_path).map_err(|e| e.to_string())?;
        let mut t = read_tensors(&data)?.into_iter();
        let mut next = || t.next().ok_or_else(|| "missing tensor".to_string());
        Ok(Self {
            bag: next()?,
            ln_w: next()?,
            ln_b: next()?,
            w1: next()?,
            b1: next()?,
            w2: next()?,
            b2: next()?,
            w3: next()?,
            b3: next()?,
            intents,
            temperature,
            threshold,
        })
    }

    pub fn load_from_dir(dir: &Path) -> Result<Self, String> {
        let manifest_path = dir.join("glass_ai.json");
        let bin_path = dir.join("glass_ai.bin");
        let raw = fs::read_to_string(&manifest_path)
            .map_err(|e| format!("manifest read error ({}): {e}", manifest_path.display()))?;
        let m: Manifest = serde_json::from_str(&raw)
            .map_err(|e| format!("manifest parse error: {e}"))?;
        let bin_str = bin_path.to_string_lossy().to_string();
        Self::load(&bin_str, m.intents, m.temperature, m.threshold)
    }

    pub fn load_beside_exe() -> Option<Self> {
        let exe = std::env::current_exe().ok()?;
        let dir = exe.parent()?;
        match Self::load_from_dir(dir) {
            Ok(ai) => {
                log_glass_ai_event(&format!(
                    "loaded dir=\"{}\" intents={} temp={} threshold={}",
                    dir.display(),
                    ai.intents.len(),
                    ai.temperature,
                    ai.threshold
                ));
                Some(ai)
            }
            Err(e) => {
                log_glass_ai_event(&format!(
                    "load_skipped dir=\"{}\" reason=\"{e}\"",
                    dir.display()
                ));
                None
            }
        }
    }

    pub fn predict(&self, text: &str) -> Prediction {
        let feats = feature_dict(text);
        let norm = feats.values().map(|v| v * v).sum::<f32>().sqrt().max(1e-9);
        let mut x = vec![0f32; 256];
        for (f, v) in &feats {
            let idx = (crc32(f.as_bytes()) % 8192) as usize;
            let w = v / norm;
            for j in 0..256 {
                x[j] += self.bag[idx * 256 + j] * w;
            }
        }
        // LayerNorm (eps 1e-5, biased variance — matches PyTorch)
        let mean = x.iter().sum::<f32>() / 256.0;
        let var = x.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / 256.0;
        let denom = (var + 1e-5).sqrt();
        for j in 0..256 {
            x[j] = (x[j] - mean) / denom * self.ln_w[j] + self.ln_b[j];
        }
        let linear_relu = |inp: &[f32], w: &[f32], b: &[f32]| -> Vec<f32> {
            (0..b.len())
                .map(|i| {
                    let s: f32 = (0..inp.len()).map(|j| w[i * inp.len() + j] * inp[j]).sum();
                    (s + b[i]).max(0.0)
                })
                .collect()
        };
        let h = linear_relu(&x, &self.w1, &self.b1);
        let h = linear_relu(&h, &self.w2, &self.b2);
        let n = self.b3.len();
        let logits: Vec<f32> = (0..n)
            .map(|i| (0..h.len()).map(|j| self.w3[i * h.len() + j] * h[j]).sum::<f32>() + self.b3[i])
            .collect();
        let scaled: Vec<f32> = logits.iter().map(|l| l / self.temperature).collect();
        let max = scaled.iter().cloned().fold(f32::MIN, f32::max);
        let exps: Vec<f32> = scaled.iter().map(|l| (l - max).exp()).collect();
        let sum: f32 = exps.iter().sum();
        let (best, &p) = exps
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .unwrap();
        let confidence = p / sum;
        let intent = self
            .intents
            .get(best)
            .cloned()
            .unwrap_or_else(|| "ask_gemini".into());
        let no_apos = text.to_lowercase().replace('\'', "");
        let negated = no_apos
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|w| NEG.contains(&w));
        let compound_open_close = matches!(intent.as_str(), "open_app" | "close_app")
            && is_compound_command(text);
        Prediction {
            route_local: confidence >= self.threshold
                && intent != "ask_gemini"
                && !negated
                && !compound_open_close,
            intent,
            confidence,
        }
    }
}

pub fn is_compound_command(text: &str) -> bool {
    let low = format!(" {} ", text.to_lowercase());
    for kw in [
        " and ", " then ", ". ", ", ", " inside ", " search ", " click ", " type ", " scroll ",
    ] {
        if low.contains(kw) {
            return true;
        }
    }
    false
}

pub fn extract_slots(intent: &str, text: &str) -> LocalSlots {
    let mut slots = LocalSlots::default();
    let low = text
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == ' ' { c } else { ' ' })
        .collect::<String>();
    let words: Vec<&str> = low.split_whitespace().collect();

    if matches!(intent, "open_app" | "close_app") {
        let triggers = [
            "open", "launch", "start", "run", "close", "quit", "exit", "kill", "up",
        ];
        if let Some(pos) = words.iter().rposition(|w| triggers.contains(w)) {
            let tail: Vec<&str> = words[pos + 1..]
                .iter()
                .copied()
                .filter(|w| !matches!(*w, "the" | "app" | "application" | "program" | "please" | "for" | "me"))
                .collect();
            if !tail.is_empty() {
                slots.app = Some(tail.join(" "));
            }
        }
    }

    if matches!(intent, "move_widget" | "close_widget" | "email" | "news" | "calculator" | "timer") {
        for w in ["news", "email", "mail", "calculator", "calc", "timer", "notes", "note", "weather"] {
            if words.contains(&w) {
                slots.widget = Some(match w {
                    "mail" => "email",
                    "calc" => "calculator",
                    "note" => "notes",
                    other => other,
                }.to_string());
                break;
            }
        }
    }

    if intent == "move_widget" {
        for pos_phrase in [
            "top right",
            "top left",
            "bottom right",
            "bottom left",
            "center",
            "middle",
            "left",
            "right",
            "top",
            "bottom",
        ] {
            if low.contains(pos_phrase) {
                slots.position = Some(pos_phrase.to_string());
                break;
            }
        }
    }

    if intent == "timer" {
        for (i, w) in words.iter().enumerate() {
            if let Ok(num) = w.parse::<u32>() {
                let unit = words.get(i + 1).copied().unwrap_or("m");
                let suffix = if unit.starts_with("sec") {
                    "s"
                } else if unit.starts_with("hour") || unit.starts_with("hr") {
                    "h"
                } else {
                    "m"
                };
                slots.duration = Some(format!("{num}{suffix}"));
                break;
            }
        }
    }

    if intent == "volume_set" {
        for w in &words {
            if let Ok(v) = w.parse::<i32>() {
                slots.volume = Some(v.clamp(0, 100));
                break;
            }
        }
    }

    slots
}

pub fn glass_ai_log_path() -> PathBuf {
    let dir = std::env::temp_dir().join("glass_assistant_rust_agy");
    let _ = fs::create_dir_all(&dir);
    dir.join("glass_ai.log")
}

pub fn log_glass_ai_event(line: &str) {
    let p = glass_ai_log_path();
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(p) {
        let now = chrono::Local::now().format("%H:%M:%S%.3f");
        let _ = writeln!(f, "[{now}] {line}");
    }
}
