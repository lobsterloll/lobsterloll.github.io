use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::{copy_nonoverlapping, null_mut};
use std::time::UNIX_EPOCH;
use windows_sys::Win32::Graphics::Gdi::BITMAPINFOHEADER;
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
use windows_sys::Win32::UI::Shell::DragQueryFileW;

const CF_UNICODETEXT: u32 = 13;
const CF_DIB: u32 = 8;
const CF_HDROP: u32 = 15;

pub enum ClipboardData {
    Text(String),
    Files(Vec<String>),
    ImagePath(PathBuf),
    Empty,
}

#[derive(Clone, Debug)]
pub struct FileMatch {
    pub name: String,
    pub path: String,
    pub modified_secs: u64,
    pub size_bytes: u64,
}

pub fn looks_like_password_or_secret(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return false;
    }
    let low = t.to_lowercase();
    for pfx in ["aiza", "sk-", "ghp_", "github_pat_", "akia", "-----begin"] {
        if low.contains(pfx) {
            return true;
        }
    }
    for kv in ["password=", "passwd=", "secret=", "api_key=", "token="] {
        if low.contains(kv) {
            return true;
        }
    }
    // Single token >= 12 chars with no whitespace and >= 3 character classes
    if !t.chars().any(|c| c.is_whitespace()) && t.len() >= 12 && t.len() <= 128 {
        let has_up = t.chars().any(|c| c.is_ascii_uppercase());
        let has_lo = t.chars().any(|c| c.is_ascii_lowercase());
        let has_dig = t.chars().any(|c| c.is_ascii_digit());
        let has_sym = t.chars().any(|c| c.is_ascii_punctuation());
        let classes = (has_up as u8) + (has_lo as u8) + (has_dig as u8) + (has_sym as u8);
        if classes >= 3 && !t.starts_with("http://") && !t.starts_with("https://") && !t.contains('\\') {
            return true;
        }
    }
    false
}

pub fn read_clipboard(runtime_dir: &Path) -> ClipboardData {
    unsafe {
        if OpenClipboard(null_mut()) == 0 {
            return ClipboardData::Empty;
        }

        // 1. Check files (CF_HDROP)
        let hdrop = GetClipboardData(CF_HDROP);
        if !hdrop.is_null() {
            let count = DragQueryFileW(hdrop as _, u32::MAX, null_mut(), 0);
            if count > 0 {
                let mut files = Vec::new();
                for i in 0..count.min(20) {
                    let len = DragQueryFileW(hdrop as _, i, null_mut(), 0);
                    if len > 0 {
                        let mut buf = vec![0u16; (len + 1) as usize];
                        DragQueryFileW(hdrop as _, i, buf.as_mut_ptr(), len + 1);
                        let s = String::from_utf16_lossy(&buf[..len as usize]);
                        if !s.is_empty() {
                            files.push(s);
                        }
                    }
                }
                CloseClipboard();
                if !files.is_empty() {
                    return ClipboardData::Files(files);
                }
            }
        }

        // 2. Check image (CF_DIB)
        let hdib = GetClipboardData(CF_DIB);
        if !hdib.is_null() {
            let ptr = GlobalLock(hdib as _) as *const u8;
            if !ptr.is_null() {
                let bih = &*(ptr as *const BITMAPINFOHEADER);
                let w = bih.biWidth;
                let h_raw = bih.biHeight;
                let h = h_raw.abs();
                let bpp = bih.biBitCount;
                if w > 0 && h > 0 && w <= 4096 && h <= 4096 && (bpp == 24 || bpp == 32) {
                    let top_down = h_raw < 0;
                    let hdr_sz = bih.biSize as usize;
                    let px_ptr = ptr.add(hdr_sz);
                    let row_stride = (((w as usize * bpp as usize) + 31) / 32) * 4;
                    let mut rgb = vec![0u8; (w as usize) * (h as usize) * 3];
                    let bytes_per_px = (bpp / 8) as usize;
                    for y in 0..h as usize {
                        let src_y = if top_down { y } else { (h as usize) - 1 - y };
                        let row = std::slice::from_raw_parts(px_ptr.add(src_y * row_stride), w as usize * bytes_per_px);
                        for x in 0..w as usize {
                            let si = x * bytes_per_px;
                            let di = (y * w as usize + x) * 3;
                            rgb[di] = row[si + 2];
                            rgb[di + 1] = row[si + 1];
                            rgb[di + 2] = row[si];
                        }
                    }
                    let _ = GlobalUnlock(hdib as _);
                    CloseClipboard();
                    if let Some(img) = image::RgbImage::from_raw(w as u32, h as u32, rgb) {
                        let out_path = runtime_dir.join("clipboard_img.jpg");
                        if img.save(&out_path).is_ok() {
                            return ClipboardData::ImagePath(out_path);
                        }
                    }
                    return ClipboardData::Empty;
                }
                let _ = GlobalUnlock(hdib as _);
            }
        }

        // 3. Check Unicode text (CF_UNICODETEXT)
        let htxt = GetClipboardData(CF_UNICODETEXT);
        if !htxt.is_null() {
            let ptr = GlobalLock(htxt as _) as *const u16;
            if !ptr.is_null() {
                let mut len = 0usize;
                while *ptr.add(len) != 0 && len < 262_144 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(ptr, len);
                let text = String::from_utf16_lossy(slice);
                let _ = GlobalUnlock(htxt as _);
                CloseClipboard();
                if !text.trim().is_empty() {
                    return ClipboardData::Text(text);
                }
                return ClipboardData::Empty;
            }
        }

        CloseClipboard();
        ClipboardData::Empty
    }
}

pub fn write_clipboard_text(text: &str) -> Result<(), String> {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = wide.len() * 2;
    unsafe {
        if OpenClipboard(null_mut()) == 0 {
            return Err("Could not open clipboard.".to_string());
        }
        if EmptyClipboard() == 0 {
            CloseClipboard();
            return Err("Could not clear clipboard.".to_string());
        }
        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
        if hmem.is_null() {
            CloseClipboard();
            return Err("Could not allocate clipboard memory.".to_string());
        }
        let dst = GlobalLock(hmem) as *mut u16;
        if dst.is_null() {
            CloseClipboard();
            return Err("Could not lock clipboard memory.".to_string());
        }
        copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
        let _ = GlobalUnlock(hmem);
        if SetClipboardData(CF_UNICODETEXT, hmem as _).is_null() {
            CloseClipboard();
            return Err("Could not set clipboard text.".to_string());
        }
        CloseClipboard();
    }
    Ok(())
}

fn search_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(home) = std::env::var("USERPROFILE") {
        let hp = PathBuf::from(home);
        for sub in ["Desktop", "Documents", "Downloads", "Pictures"] {
            let p = hp.join(sub);
            if p.is_dir() {
                roots.push(p);
            }
        }
    }
    let gh = PathBuf::from(r"D:\github");
    if gh.is_dir() {
        roots.push(gh);
    }
    roots
}

fn parse_search_query(query: &str) -> (Vec<String>, Option<String>, bool) {
    let low = query
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' || c == ' ' { c } else { ' ' })
        .collect::<String>();
    let stop = [
        "find", "where", "is", "my", "that", "the", "a", "an", "file", "files", "search", "for",
        "locate", "show", "me", "called", "named", "recent", "latest", "newest", "last",
    ];
    let exts = ["png", "jpg", "jpeg", "gif", "webp", "pdf", "docx", "doc", "txt", "md", "rs", "py", "zip", "csv", "json", "mp4", "mp3"];
    let want_recent = low.contains("recent") || low.contains("latest") || low.contains("newest") || low.contains("that ");

    let mut ext_filter: Option<String> = None;
    let mut tokens = Vec::new();
    for raw in low.split_whitespace() {
        let t = raw.trim_start_matches('.');
        if t.is_empty() || stop.contains(&t) {
            continue;
        }
        if exts.contains(&t) && ext_filter.is_none() {
            ext_filter = Some(t.to_string());
        } else if let Some(dot) = t.rfind('.') {
            let ext = &t[dot + 1..];
            if exts.contains(&ext) {
                ext_filter = Some(ext.to_string());
                let stem = &t[..dot];
                if !stem.is_empty() {
                    tokens.push(stem.to_string());
                }
                continue;
            }
            tokens.push(t.to_string());
        } else {
            tokens.push(t.to_string());
        }
    }
    (tokens, ext_filter, want_recent)
}

fn walk_dir_limited(
    dir: &Path,
    depth: usize,
    tokens: &[String],
    ext_filter: Option<&str>,
    out: &mut Vec<(i32, FileMatch)>,
) {
    if depth > 5 || out.len() >= 150 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let name_low = name.to_lowercase();
        if path.is_dir() {
            if matches!(
                name_low.as_str(),
                "target" | "node_modules" | ".git" | "$recycle.bin" | "appdata" | ".venv" | "__pycache__"
            ) {
                continue;
            }
            walk_dir_limited(&path, depth + 1, tokens, ext_filter, out);
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase())
            .unwrap_or_default();
        if let Some(ef) = ext_filter {
            if ext != ef {
                continue;
            }
        }
        let mut score = if ext_filter.is_some() && tokens.is_empty() { 10 } else { 0 };
        let mut matched_all = true;
        for tok in tokens {
            if name_low == *tok {
                score += 100;
            } else if name_low.contains(tok.as_str()) {
                score += 40;
            } else {
                matched_all = false;
                break;
            }
        }
        if !matched_all || score == 0 {
            continue;
        }
        let meta = entry.metadata().ok();
        let modified_secs = meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let size_bytes = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        out.push((
            score,
            FileMatch {
                name,
                path: path.to_string_lossy().to_string(),
                modified_secs,
                size_bytes,
            },
        ));
    }
}

pub fn search_files(query: &str, max_results: usize) -> Vec<FileMatch> {
    search_files_in_roots(query, &search_roots(), max_results)
}

pub fn search_files_in_roots(query: &str, roots: &[PathBuf], max_results: usize) -> Vec<FileMatch> {
    let (tokens, ext_filter, want_recent) = parse_search_query(query);
    if tokens.is_empty() && ext_filter.is_none() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for r in roots {
        walk_dir_limited(r, 0, &tokens, ext_filter.as_deref(), &mut hits);
    }
    hits.sort_by(|a, b| {
        if want_recent {
            b.1.modified_secs.cmp(&a.1.modified_secs).then(b.0.cmp(&a.0))
        } else {
            b.0.cmp(&a.0).then(b.1.modified_secs.cmp(&a.1.modified_secs))
        }
    });
    let mut seen = std::collections::HashSet::new();
    let mut res = Vec::new();
    for (_, m) in hits {
        if seen.insert(m.path.clone()) {
            res.push(m);
            if res.len() >= max_results {
                break;
            }
        }
    }
    res
}

pub fn get_explorer_selected_file() -> Option<String> {
    let ps = r#"$s = New-Object -ComObject Shell.Application; foreach ($w in $s.Windows()) { try { $sel = $w.Document.SelectedItems(); if ($sel -and $sel.Count -gt 0) { Write-Output $sel.Item(0).Path; break } } catch {} }"#;
    let out = Command::new("powershell")
        .args(["-NoProfile", "-Command", ps])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let path = String::from_utf8_lossy(&out.stdout).lines().next()?.trim().to_string();
    if path.is_empty() { None } else { Some(path) }
}

pub fn read_file_for_summary(path: &Path) -> Result<String, String> {
    let meta = fs::metadata(path).map_err(|e| format!("Could not read file: {e}"))?;
    if meta.len() > 5 * 1024 * 1024 {
        return Err("That file is too large to summarize directly.".to_string());
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase())
        .unwrap_or_default();

    if ext == "docx" {
        let p_str = path.to_string_lossy().replace('\'', "''");
        let ps = format!(
            "Add-Type -AssemblyName System.IO.Compression.FileSystem; $z = [System.IO.Compression.ZipFile]::OpenRead('{p_str}'); $e = $z.GetEntry('word/document.xml'); if ($e) {{ $sr = New-Object System.IO.StreamReader($e.Open()); $xml = $sr.ReadToEnd(); $sr.Close(); $txt = ($xml -replace '<[^>]+>', ' ') -replace '\\s+', ' '; Write-Output $txt }}; $z.Dispose()"
        );
        let out = Command::new("powershell")
            .args(["-NoProfile", "-Command", &ps])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|_| "Could not read that docx file.".to_string())?;
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if s.is_empty() {
            return Err("Could not extract text from that docx file.".to_string());
        }
        return Ok(s.chars().take(12_000).collect());
    }

    if ext == "pdf" {
        if let Ok(out) = Command::new("pdftotext")
            .args([path.to_string_lossy().as_ref(), "-"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if s.len() > 40 {
                    return Ok(s.chars().take(12_000).collect());
                }
            }
        }
        return Err("That PDF is binary or scanned, so I can't summarize its text directly.".to_string());
    }

    let bytes = fs::read(path).map_err(|e| format!("Could not read file: {e}"))?;
    if bytes.iter().take(2048).any(|&b| b == 0) {
        return Err("That file is binary, so I can't summarize it as text.".to_string());
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| "That file is binary or not UTF-8 text.".to_string())?;
    if text.trim().is_empty() {
        return Err("That file is empty.".to_string());
    }
    Ok(text.chars().take(12_000).collect())
}
