use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows_sys::Win32::Media::Audio::{
    HWAVEIN, WAVEFORMATEX, WAVEHDR, WAVE_FORMAT_PCM, WAVE_MAPPER, waveInAddBuffer, waveInClose,
    waveInOpen, waveInPrepareHeader, waveInReset, waveInStart, waveInStop, waveInUnprepareHeader,
};
use windows_sys::Win32::Media::Multimedia::mciSendStringW;
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

const SAMPLE_RATE: u32 = 16_000;
const BLOCK_SAMPLES: usize = 1_600; // 100 ms
const BLOCK_BYTES: usize = BLOCK_SAMPLES * 2;
const VOICE_NAME: &str = "en-US-AriaNeural";

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn mci_send(cmd: &str) -> String {
    let wide = to_wide(cmd);
    let mut buf = [0u16; 256];
    unsafe {
        mciSendStringW(wide.as_ptr(), buf.as_mut_ptr(), 255, std::ptr::null_mut());
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

fn block_rms(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples.iter().map(|&s| (s as f64) * (s as f64)).sum();
    (sum_sq / samples.len() as f64).sqrt() as f32
}

pub fn record_phrase(
    stop_flag: &AtomicBool,
    audio_level: &AtomicU32,
    max_wait_s: f32,
) -> Option<Vec<i16>> {
    let fmt = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 1,
        nSamplesPerSec: SAMPLE_RATE,
        nAvgBytesPerSec: SAMPLE_RATE * 2,
        nBlockAlign: 2,
        wBitsPerSample: 16,
        cbSize: 0,
    };

    let mut hwi: HWAVEIN = std::ptr::null_mut();
    let rc = unsafe { waveInOpen(&mut hwi, WAVE_MAPPER, &fmt, 0, 0, 0) };
    if rc != 0 || hwi.is_null() {
        return None;
    }

    const NUM_BUFS: usize = 4;
    let mut raw_bufs: Vec<Vec<u8>> = (0..NUM_BUFS).map(|_| vec![0u8; BLOCK_BYTES]).collect();
    let mut hdrs: Vec<WAVEHDR> = raw_bufs
        .iter_mut()
        .map(|b| WAVEHDR {
            lpData: b.as_mut_ptr(),
            dwBufferLength: BLOCK_BYTES as u32,
            dwBytesRecorded: 0,
            dwUser: 0,
            dwFlags: 0,
            dwLoops: 0,
            lpNext: std::ptr::null_mut(),
            reserved: 0,
        })
        .collect();

    unsafe {
        for h in hdrs.iter_mut() {
            waveInPrepareHeader(hwi, h, std::mem::size_of::<WAVEHDR>() as u32);
            waveInAddBuffer(hwi, h, std::mem::size_of::<WAVEHDR>() as u32);
        }
        waveInStart(hwi);
    }

    let mut idx = 0usize;
    let mut read_block = |stop: &AtomicBool| -> Option<Vec<i16>> {
        let hdr_ptr = &mut hdrs[idx] as *mut WAVEHDR;
        let t0 = Instant::now();
        unsafe {
            while ((*hdr_ptr).dwFlags & 0x0000_0001) == 0 {
                if stop.load(Ordering::Relaxed) || t0.elapsed() > Duration::from_secs(2) {
                    return None;
                }
                thread::sleep(Duration::from_millis(12));
            }
            let bytes_rec = ((*hdr_ptr).dwBytesRecorded as usize).min(BLOCK_BYTES);
            let mut out = Vec::with_capacity(bytes_rec / 2);
            for chunk in raw_bufs[idx][..bytes_rec].chunks_exact(2) {
                out.push(i16::from_le_bytes([chunk[0], chunk[1]]));
            }
            (*hdr_ptr).dwFlags &= !0x0000_0001;
            waveInAddBuffer(hwi, hdr_ptr, std::mem::size_of::<WAVEHDR>() as u32);
            idx = (idx + 1) % NUM_BUFS;
            Some(out)
        }
    };

    // Discard first block (mechanical F8 click), then calibrate ambient noise
    let _ = read_block(stop_flag);
    let mut amb_vals = [120.0f32; 2];
    for slot in amb_vals.iter_mut() {
        if let Some(blk) = read_block(stop_flag) {
            *slot = block_rms(&blk);
        }
    }
    let ambient = amb_vals[0].min(amb_vals[1]).max(120.0);
    let threshold = (ambient * 2.1).clamp(240.0, 900.0);

    let max_wait_chunks = (max_wait_s * 10.0) as usize;
    let max_total_chunks = 250usize;
    let mut chunks: Vec<Vec<i16>> = Vec::new();
    let mut speech_started = false;
    let mut silence_chunks = 0usize;
    let mut waited_chunks = 0usize;

    while chunks.len() < max_total_chunks && !stop_flag.load(Ordering::Relaxed) {
        let Some(blk) = read_block(stop_flag) else {
            break;
        };
        let rms = block_rms(&blk);
        let lvl = ((rms - ambient * 0.6) / 1800.0).clamp(0.0, 1.0);
        audio_level.store(lvl.to_bits(), Ordering::Relaxed);

        if !speech_started {
            if rms > threshold {
                speech_started = true;
                chunks.push(blk);
                silence_chunks = 0;
            } else {
                chunks.push(blk);
                if chunks.len() > 2 {
                    chunks.remove(0);
                }
                waited_chunks += 1;
                if waited_chunks >= max_wait_chunks {
                    break;
                }
            }
        } else {
            chunks.push(blk);
            if rms < threshold * 0.65 {
                silence_chunks += 1;
                if silence_chunks >= 18 {
                    break;
                }
            } else {
                silence_chunks = 0;
            }
        }
    }

    audio_level.store(0.0f32.to_bits(), Ordering::Relaxed);
    unsafe {
        waveInStop(hwi);
        waveInReset(hwi);
        for h in hdrs.iter_mut() {
            waveInUnprepareHeader(hwi, h, std::mem::size_of::<WAVEHDR>() as u32);
        }
        waveInClose(hwi);
    }

    if !speech_started || chunks.len() < 3 || stop_flag.load(Ordering::Relaxed) {
        return None;
    }

    let mut all = Vec::with_capacity(chunks.len() * BLOCK_SAMPLES);
    for c in chunks {
        all.extend_from_slice(&c);
    }
    Some(all)
}

/// Fast short-answer mic capture for Pilot confirmation (yes/no/cancel/stop).
/// Starts buffering immediately with zero startup discard, triggers `on_speech_start`
/// as soon as voice energy crosses threshold, and finalizes after 400ms of trailing silence.
pub fn record_short_answer<F>(
    stop_flag: &AtomicBool,
    audio_level: &AtomicU32,
    max_wait_s: f32,
    on_speech_start: F,
    partial_tx: Option<mpsc::Sender<Vec<i16>>>,
) -> Option<Vec<i16>>
where
    F: Fn(),
{
    let fmt = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 1,
        nSamplesPerSec: SAMPLE_RATE,
        nAvgBytesPerSec: SAMPLE_RATE * 2,
        nBlockAlign: 2,
        wBitsPerSample: 16,
        cbSize: 0,
    };

    let mut hwi: HWAVEIN = std::ptr::null_mut();
    let rc = unsafe { waveInOpen(&mut hwi, WAVE_MAPPER, &fmt, 0, 0, 0) };
    if rc != 0 || hwi.is_null() {
        return None;
    }

    const NUM_BUFS: usize = 4;
    let mut raw_bufs: Vec<Vec<u8>> = (0..NUM_BUFS).map(|_| vec![0u8; BLOCK_BYTES]).collect();
    let mut hdrs: Vec<WAVEHDR> = raw_bufs
        .iter_mut()
        .map(|b| WAVEHDR {
            lpData: b.as_mut_ptr(),
            dwBufferLength: BLOCK_BYTES as u32,
            dwBytesRecorded: 0,
            dwUser: 0,
            dwFlags: 0,
            dwLoops: 0,
            lpNext: std::ptr::null_mut(),
            reserved: 0,
        })
        .collect();

    unsafe {
        for h in hdrs.iter_mut() {
            waveInPrepareHeader(hwi, h, std::mem::size_of::<WAVEHDR>() as u32);
            waveInAddBuffer(hwi, h, std::mem::size_of::<WAVEHDR>() as u32);
        }
        waveInStart(hwi);
    }

    let mut idx = 0usize;
    let mut read_block = |stop: &AtomicBool| -> Option<Vec<i16>> {
        let hdr_ptr = &mut hdrs[idx] as *mut WAVEHDR;
        let t0 = Instant::now();
        unsafe {
            while ((*hdr_ptr).dwFlags & 0x0000_0001) == 0 {
                if stop.load(Ordering::Relaxed) || t0.elapsed() > Duration::from_secs(2) {
                    return None;
                }
                thread::sleep(Duration::from_millis(10));
            }
            let bytes_rec = ((*hdr_ptr).dwBytesRecorded as usize).min(BLOCK_BYTES);
            let mut out = Vec::with_capacity(bytes_rec / 2);
            for chunk in raw_bufs[idx][..bytes_rec].chunks_exact(2) {
                out.push(i16::from_le_bytes([chunk[0], chunk[1]]));
            }
            (*hdr_ptr).dwFlags &= !0x0000_0001;
            waveInAddBuffer(hwi, hdr_ptr, std::mem::size_of::<WAVEHDR>() as u32);
            idx = (idx + 1) % NUM_BUFS;
            Some(out)
        }
    };

    let mut ambient = 140.0f32;
    let mut threshold = 260.0f32;
    let max_wait_chunks = (max_wait_s * 10.0).max(5.0) as usize;
    let max_speech_chunks = 30usize; // 3.0s cap for short answers
    let mut chunks: Vec<Vec<i16>> = Vec::new();
    let mut speech_started = false;
    let mut speech_chunks = 0usize;
    let mut silence_chunks = 0usize;
    let mut waited_chunks = 0usize;
    let mut partial_sent = false;

    while speech_chunks < max_speech_chunks && !stop_flag.load(Ordering::Relaxed) {
        let Some(blk) = read_block(stop_flag) else {
            break;
        };
        let rms = block_rms(&blk);
        if !speech_started {
            if waited_chunks == 0 {
                ambient = rms.max(110.0).min(420.0);
                threshold = (ambient * 1.9).clamp(220.0, 780.0);
            } else {
                ambient = ambient * 0.9 + rms.min(ambient * 1.4) * 0.1;
                threshold = (ambient * 1.9).clamp(220.0, 780.0);
            }
        }
        let lvl = ((rms - ambient * 0.6) / 1800.0).clamp(0.0, 1.0);
        audio_level.store(lvl.to_bits(), Ordering::Relaxed);

        if !speech_started {
            chunks.push(blk);
            if rms > threshold {
                speech_started = true;
                speech_chunks = 1;
                silence_chunks = 0;
                on_speech_start();
            } else {
                if chunks.len() > 2 {
                    chunks.remove(0);
                }
                waited_chunks += 1;
                if waited_chunks >= max_wait_chunks {
                    break;
                }
            }
        } else {
            chunks.push(blk);
            speech_chunks += 1;
            if !partial_sent && speech_chunks >= 7 {
                partial_sent = true;
                if let Some(ref tx) = partial_tx {
                    let mut snap = Vec::with_capacity(chunks.len() * BLOCK_SAMPLES);
                    for c in &chunks {
                        snap.extend_from_slice(c);
                    }
                    let _ = tx.send(snap);
                }
            }
            if rms < threshold * 0.65 {
                silence_chunks += 1;
                if silence_chunks >= 4 {
                    break;
                }
            } else {
                silence_chunks = 0;
            }
        }
    }

    audio_level.store(0.0f32.to_bits(), Ordering::Relaxed);
    unsafe {
        waveInStop(hwi);
        waveInReset(hwi);
        for h in hdrs.iter_mut() {
            waveInUnprepareHeader(hwi, h, std::mem::size_of::<WAVEHDR>() as u32);
        }
        waveInClose(hwi);
    }

    if !speech_started || chunks.len() < 2 || stop_flag.load(Ordering::Relaxed) {
        return None;
    }

    let mut all = Vec::with_capacity(chunks.len() * BLOCK_SAMPLES);
    for c in chunks {
        all.extend_from_slice(&c);
    }
    Some(all)
}

fn resolve_user_stt_key() -> Option<String> {
    if let Ok(k) = std::env::var("GLASS_GOOGLE_STT_KEY") {
        let trimmed = k.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    if let Some(dir) = crate::profiles::get_user_data_dir() {
        let key_file = dir.join("stt_key.txt");
        if let Ok(raw) = fs::read_to_string(key_file) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

pub fn transcribe_windows_offline(samples: &[i16]) -> Option<String> {
    let wav_path = std::env::temp_dir().join("glass_assistant_rust_stt.wav");
    let data_bytes = (samples.len() * 2) as u32;
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // Mono
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        wav.extend_from_slice(&s.to_le_bytes());
    }
    fs::write(&wav_path, &wav).ok()?;

    let escaped = wav_path.to_string_lossy().replace('\'', "''");
    let ps = format!(
        r#"
Add-Type -AssemblyName System.Speech
$eng = New-Object System.Speech.Recognition.SpeechRecognitionEngine
$eng.LoadGrammar((New-Object System.Speech.Recognition.DictationGrammar))
$eng.SetInputToWaveFile('{escaped}')
$res = $eng.Recognize()
$eng.Dispose()
if ($res -ne $null -and $res.Text) {{ Write-Output $res.Text }}
"#
    );
    let out = Command::new("powershell")
        .args(["-NoProfile", "-Command", &ps])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let _ = fs::remove_file(&wav_path);
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() { None } else { Some(text) }
}

pub fn transcribe_wake_offline(samples: &[i16], wake_word: &str) -> Option<String> {
    let wav_path = std::env::temp_dir().join("glass_assistant_rust_wake.wav");
    let data_bytes = (samples.len() * 2) as u32;
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        wav.extend_from_slice(&s.to_le_bytes());
    }
    fs::write(&wav_path, &wav).ok()?;

    let escaped = wav_path.to_string_lossy().replace('\'', "''");
    let ww = wake_word.trim().replace('\'', "''");
    let ps = format!(
        r#"
Add-Type -AssemblyName System.Speech
$eng = New-Object System.Speech.Recognition.SpeechRecognitionEngine
$choices = New-Object System.Speech.Recognition.Choices @('{ww}', 'hey {ww}', 'hi {ww}', 'ok {ww}', 'okay {ww}', 'hello {ww}')
$gb = New-Object System.Speech.Recognition.GrammarBuilder $choices
$g1 = New-Object System.Speech.Recognition.Grammar $gb
$g1.Priority = 127
$g1.Weight = 1.0
$dict = New-Object System.Speech.Recognition.DictationGrammar
$dict.Weight = 0.15
$eng.LoadGrammar($g1)
$eng.LoadGrammar($dict)
$eng.SetInputToWaveFile('{escaped}')
$res = $eng.Recognize()
$eng.Dispose()
if ($res -ne $null -and $res.Text) {{ Write-Output $res.Text }}
"#
    );
    let out = Command::new("powershell")
        .args(["-NoProfile", "-Command", &ps])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let _ = fs::remove_file(&wav_path);
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() { None } else { Some(text) }
}

fn transcribe_python_sr(pcm: &[u8]) -> Option<String> {
    let pcm_path = std::env::temp_dir().join("glass_assistant_rust_stt.pcm");
    fs::write(&pcm_path, pcm).ok()?;
    let escaped = pcm_path.to_string_lossy().replace('\\', "\\\\").replace('\'', "\\'");
    let py_code = format!(
        "import speech_recognition as sr; \
         raw = open('{escaped}', 'rb').read(); \
         r = sr.Recognizer(); \
         print(r.recognize_google(sr.AudioData(raw, 16000, 2)).strip())"
    );
    let out = Command::new("python")
        .args(["-c", &py_code])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok();
    let _ = fs::remove_file(&pcm_path);
    let out = out?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() { None } else { Some(text) }
}

pub fn transcribe_google(samples: &[i16]) -> Option<String> {
    if samples.is_empty() {
        return None;
    }
    let mut pcm = Vec::with_capacity(samples.len() * 2);
    for &s in samples {
        pcm.extend_from_slice(&s.to_le_bytes());
    }
    if let Some(key) = resolve_user_stt_key() {
        let url = format!(
            "https://www.google.com/speech-api/v2/recognize?client=chromium&lang=en-US&key={key}"
        );
        if let Ok(resp) = ureq::post(&url)
            .set("Content-Type", "audio/l16; rate=16000")
            .timeout(Duration::from_secs(10))
            .send_bytes(&pcm)
        {
            if let Ok(body) = resp.into_string() {
                for line in body.lines() {
                    let trimmed = line.trim();
                    if !trimmed.starts_with('{') {
                        continue;
                    }
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) {
                        if let Some(t) = v
                            .get("result")
                            .and_then(|r| r.as_array())
                            .and_then(|arr| arr.first())
                            .and_then(|item| item.get("alternative"))
                            .and_then(|alt| alt.as_array())
                            .and_then(|arr| arr.first())
                            .and_then(|best| best.get("transcript"))
                            .and_then(|s| s.as_str())
                        {
                            let clean = t.trim();
                            if !clean.is_empty() {
                                return Some(clean.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    if let Some(txt) = transcribe_python_sr(&pcm) {
        return Some(txt);
    }
    transcribe_windows_offline(samples)
}

pub fn split_sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = text.chars().collect();
    for (i, &ch) in chars.iter().enumerate() {
        cur.push(ch);
        let is_end = matches!(ch, '.' | '!' | '?');
        let next_space = chars.get(i + 1).map(|c| c.is_whitespace()).unwrap_or(true);
        if is_end && next_space {
            let trimmed = cur.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_string());
            }
            cur.clear();
        }
    }
    let rem = cur.trim();
    if !rem.is_empty() {
        out.push(rem.to_string());
    }
    if out.is_empty() && !text.trim().is_empty() {
        out.push(text.trim().to_string());
    }
    out
}

struct EdgeTtsWorker {
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl EdgeTtsWorker {
    fn spawn() -> Option<Self> {
        let py_code = r#"
import sys, asyncio, edge_tts
async def run_one(voice, path, text):
    await edge_tts.Communicate(text, voice, rate="+12%").save(path)
for line in sys.stdin:
    line = line.rstrip("\r\n")
    if not line:
        continue
    parts = line.split("\t", 2)
    if len(parts) != 3:
        print("ERR", flush=True)
        continue
    voice, path, text = parts
    try:
        asyncio.run(run_one(voice, path, text))
        print("OK", flush=True)
    except Exception:
        print("ERR", flush=True)
"#;
        let mut child = Command::new("python")
            .args(["-u", "-c", py_code])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .ok()?;
        let stdin = child.stdin.take()?;
        let stdout = BufReader::new(child.stdout.take()?);
        Some(Self {
            _child: child,
            stdin,
            stdout,
        })
    }

    fn synth(&mut self, voice: &str, path: &Path, text: &str) -> bool {
        let clean = text.replace(['\t', '\r', '\n'], " ");
        if writeln!(self.stdin, "{voice}\t{}\t{clean}", path.to_string_lossy()).is_err() {
            return false;
        }
        if self.stdin.flush().is_err() {
            return false;
        }
        let mut resp = String::new();
        if self.stdout.read_line(&mut resp).is_err() {
            return false;
        }
        resp.trim() == "OK" && path.exists()
    }
}

pub struct VoiceSpeaker {
    temp_dir: PathBuf,
    counter: AtomicU32,
    worker: Mutex<Option<EdgeTtsWorker>>,
}

impl VoiceSpeaker {
    pub fn new() -> Self {
        let temp_dir = std::env::temp_dir().join("glass_assistant_rust");
        let _ = fs::create_dir_all(&temp_dir);
        let worker = EdgeTtsWorker::spawn();
        Self {
            temp_dir,
            counter: AtomicU32::new(0),
            worker: Mutex::new(worker),
        }
    }

    pub fn synth_edge_tts(&self, text: &str, idx: u32) -> Option<PathBuf> {
        let mp3_path = self.temp_dir.join(format!("tts_{}.mp3", idx % 16));
        {
            let mut guard = self.worker.lock().unwrap();
            if guard.is_none() {
                *guard = EdgeTtsWorker::spawn();
            }
            if let Some(w) = guard.as_mut() {
                if w.synth(VOICE_NAME, &mp3_path, text) {
                    return Some(mp3_path);
                }
                *guard = None;
            }
        }
        let status = Command::new("python")
            .args([
                "-m",
                "edge_tts",
                "--voice",
                VOICE_NAME,
                "--rate=+12%",
                "--text",
                text,
                "--write-media",
                &mp3_path.to_string_lossy(),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .ok()?;
        if status.success() && mp3_path.exists() {
            Some(mp3_path)
        } else {
            None
        }
    }

    fn play_mp3_blocking<F: FnMut(f32)>(
        &self,
        mp3_path: &Path,
        est_words: f32,
        stop_flag: &AtomicBool,
        audio_level: &AtomicU32,
        mut on_progress: F,
    ) {
        let ms_now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let alias = format!("tts_{ms_now}");
        mci_send(&format!(
            "open \"{}\" type mpegvideo alias {}",
            mp3_path.to_string_lossy(),
            alias
        ));
        mci_send(&format!("set {alias} time format milliseconds"));
        let total_ms = mci_send(&format!("status {alias} length"))
            .trim()
            .parse::<f32>()
            .unwrap_or(0.0);
        mci_send(&format!("play {alias}"));
        on_progress(0.01);

        let est_total_s = (est_words * 0.36).max(0.6);
        let t0 = Instant::now();
        while !stop_flag.load(Ordering::Relaxed) {
            let mode = mci_send(&format!("status {alias} mode"))
                .trim()
                .to_lowercase();
            if mode != "playing" {
                break;
            }
            if total_ms > 0.0 {
                if let Ok(pos_ms) = mci_send(&format!("status {alias} position"))
                    .trim()
                    .parse::<f32>()
                {
                    on_progress((pos_ms / total_ms).clamp(0.01, 1.0));
                }
            } else {
                on_progress((t0.elapsed().as_secs_f32() / est_total_s).clamp(0.01, 0.98));
            }
            let t = t0.elapsed().as_secs_f32();
            let pulse = (0.35 + 0.35 * (t * 7.2).sin().abs() + 0.2 * (t * 11.3).cos().abs()).min(1.0);
            audio_level.store(pulse.to_bits(), Ordering::Relaxed);
            thread::sleep(Duration::from_millis(35));
        }
        if stop_flag.load(Ordering::Relaxed) {
            mci_send(&format!("stop {alias}"));
        }
        mci_send(&format!("close {alias}"));
    }

    fn fallback_windows_tts(&self, text: &str) {
        let safe = text.replace('\'', "''");
        let ps = format!(
            "Add-Type -AssemblyName System.Speech; $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; $s.Speak('{safe}')"
        );
        let _ = Command::new("powershell")
            .args(["-NoProfile", "-Command", &ps])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }

    pub fn speak_streamed<F: FnMut(f32)>(
        self: &Arc<Self>,
        text: &str,
        stop_flag: &AtomicBool,
        audio_level: &AtomicU32,
        mut on_progress: F,
    ) {
        let cleaned = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if cleaned.is_empty() {
            return;
        }
        let sentences = split_sentences(&cleaned);
        let total_words = cleaned.split_whitespace().count().max(1) as f32;

        if sentences.len() <= 1 {
            let idx = self.counter.fetch_add(1, Ordering::Relaxed) + 1;
            if let Some(p) = self.synth_edge_tts(&sentences[0], idx) {
                if !stop_flag.load(Ordering::Relaxed) {
                    self.play_mp3_blocking(&p, total_words, stop_flag, audio_level, |lp| {
                        on_progress(lp)
                    });
                }
            } else if !stop_flag.load(Ordering::Relaxed) {
                self.fallback_windows_tts(&cleaned);
            }
            audio_level.store(0.0f32.to_bits(), Ordering::Relaxed);
            if !stop_flag.load(Ordering::Relaxed) {
                on_progress(1.0);
            }
            return;
        }

        // Pipeline sentence 1 immediately while sentences 2..N synthesize in background
        let base_idx = self.counter.fetch_add(sentences.len() as u32, Ordering::Relaxed) + 1;
        let (tx, rx) = mpsc::channel::<(usize, Option<PathBuf>)>();
        let sp_bg = Arc::clone(self);
        let sents_bg = sentences.clone();
        let stop_bg = Arc::new(AtomicBool::new(false));
        let stop_bg_cl = Arc::clone(&stop_bg);

        thread::spawn(move || {
            for (i, sent) in sents_bg.iter().enumerate().skip(1) {
                if stop_bg_cl.load(Ordering::Relaxed) {
                    break;
                }
                let p = sp_bg.synth_edge_tts(sent, base_idx + i as u32);
                if tx.send((i, p)).is_err() {
                    break;
                }
            }
        });

        let mut cum_words = 0.0f32;
        for (i, sent) in sentences.iter().enumerate() {
            if stop_flag.load(Ordering::Relaxed) {
                stop_bg.store(true, Ordering::Relaxed);
                break;
            }
            let sent_words = sent.split_whitespace().count().max(1) as f32;
            let mp3_opt = if i == 0 {
                self.synth_edge_tts(sent, base_idx)
            } else {
                let mut found = None;
                while let Ok((got_i, p)) = rx.recv() {
                    if got_i == i {
                        found = p;
                        break;
                    }
                }
                found
            };

            if stop_flag.load(Ordering::Relaxed) {
                stop_bg.store(true, Ordering::Relaxed);
                break;
            }

            if let Some(mp3) = mp3_opt {
                self.play_mp3_blocking(&mp3, sent_words, stop_flag, audio_level, |lp| {
                    on_progress(((cum_words + lp * sent_words) / total_words).min(1.0));
                });
            } else {
                self.fallback_windows_tts(sent);
            }
            cum_words += sent_words;
            if !stop_flag.load(Ordering::Relaxed) {
                on_progress((cum_words / total_words).min(1.0));
            }
        }
        stop_bg.store(true, Ordering::Relaxed);
        audio_level.store(0.0f32.to_bits(), Ordering::Relaxed);
        if !stop_flag.load(Ordering::Relaxed) {
            on_progress(1.0);
        }
    }
}
