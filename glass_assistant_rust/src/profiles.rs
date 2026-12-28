use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

pub const FROZEN_DEFAULT_UI_RHAI: &str = include_str!("../ui.rhai");
const REG_KEY: &str = r"HKCU\Software\GlassAssistantRust";
const REG_VAL: &str = "DataDir";

#[derive(Deserialize)]
pub struct ProfileActionSpec {
    pub action: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Serialize, Deserialize)]
struct ProfileMeta {
    name: String,
}

pub fn get_user_data_dir() -> Option<PathBuf> {
    if let Ok(env_dir) = std::env::var("GLASS_RUST_USER_DIR") {
        let trimmed = env_dir.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let out = Command::new("reg.exe")
        .args(["query", REG_KEY, "/v", REG_VAL])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    for line in stdout.lines() {
        if line.contains(REG_VAL) && line.contains("REG_SZ") {
            if let Some(idx) = line.find("REG_SZ") {
                let val = line[idx + 6..].trim();
                if !val.is_empty() {
                    return Some(PathBuf::from(val));
                }
            }
        }
    }
    None
}

pub fn set_user_data_dir(dir: &Path) -> bool {
    if std::env::var("GLASS_RUST_USER_DIR")
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false)
    {
        return true;
    }
    let s = dir.to_string_lossy().to_string();
    Command::new("reg.exe")
        .args(["add", REG_KEY, "/v", REG_VAL, "/t", "REG_SZ", "/d", &s, "/f"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map(|st| st.success())
        .unwrap_or(false)
}

pub fn prompt_folder_picker(prompt_title: &str) -> Option<PathBuf> {
    let escaped = prompt_title.replace('\'', "''");
    let ps = format!(
        r#"
Add-Type -AssemblyName System.Windows.Forms
[System.Windows.Forms.Application]::EnableVisualStyles()
$f = New-Object System.Windows.Forms.Form
$f.TopMost = $true
$f.ShowInTaskbar = $false
$f.WindowState = 'Minimized'
$dlg = New-Object System.Windows.Forms.FolderBrowserDialog
$dlg.Description = '{escaped}'
$dlg.ShowNewFolderButton = $true
if ($dlg.ShowDialog($f) -eq [System.Windows.Forms.DialogResult]::OK) {{
    Write-Output $dlg.SelectedPath
}}
$f.Dispose()
"#
    );
    let utf16: Vec<u8> = ps.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    let enc = base64::engine::general_purpose::STANDARD.encode(&utf16);
    let out = Command::new("powershell")
        .args(["-NoProfile", "-STA", "-EncodedCommand", &enc])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let chosen = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if chosen.is_empty() {
        None
    } else {
        Some(PathBuf::from(chosen))
    }
}

pub fn profile_slug(name: &str) -> String {
    let mut s = String::new();
    let mut prev_us = false;
    for ch in name.trim().to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            s.push(ch);
            prev_us = false;
        } else if !prev_us && !s.is_empty() {
            s.push('_');
            prev_us = true;
        }
    }
    let trimmed = s.trim_matches('_').to_string();
    if trimmed.is_empty() {
        "custom".to_string()
    } else {
        trimmed
    }
}

pub fn append_history(base: &Path, kind: &str, detail: &str) {
    let _ = fs::create_dir_all(base);
    let path = base.join("history.jsonl");
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
        let rec = serde_json::json!({
            "ts": now.to_string(),
            "kind": kind,
            "detail": detail,
        });
        let _ = writeln!(f, "{rec}");
    }
}

pub fn active_profile_name() -> String {
    let Some(base) = get_user_data_dir() else {
        return "default".to_string();
    };
    fs::read_to_string(base.join("active_profile.txt"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "default".to_string())
}

fn save_active_profile_name(base: &Path, name: &str) {
    let _ = fs::create_dir_all(base);
    let _ = fs::write(base.join("active_profile.txt"), name.trim());
}

/// On startup: auto-load latest customization / last-used profile; if none, frozen default.
pub fn load_startup_ui_source() -> String {
    let Some(base) = get_user_data_dir() else {
        return FROZEN_DEFAULT_UI_RHAI.to_string();
    };
    let custom_ui = base.join("ui.rhai");
    if custom_ui.exists() {
        if let Ok(src) = fs::read_to_string(&custom_ui) {
            if !src.trim().is_empty() {
                return src;
            }
        }
    }
    let active = active_profile_name();
    if !active.eq_ignore_ascii_case("default") {
        let slug = profile_slug(&active);
        let p_rhai = base.join("profiles").join(format!("{slug}.rhai"));
        if let Ok(src) = fs::read_to_string(p_rhai) {
            if !src.trim().is_empty() {
                return src;
            }
        }
    }
    FROZEN_DEFAULT_UI_RHAI.to_string()
}

pub fn save_working_customization(base: &Path, ui_src: &str, detail: &str) -> Result<(), String> {
    fs::create_dir_all(base).map_err(|e| format!("Failed to create folder: {e}"))?;
    fs::write(base.join("ui.rhai"), ui_src).map_err(|e| format!("Failed to save ui.rhai: {e}"))?;
    append_history(base, "edit", detail);
    Ok(())
}

pub fn save_profile(base: &Path, name: &str, ui_src: &str) -> Result<String, String> {
    let clean_name = name
        .trim()
        .trim_matches(|c| matches!(c, '.' | ',' | '!' | '?' | '-'))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let final_name = if clean_name.is_empty() || clean_name.eq_ignore_ascii_case("default") {
        format!("custom {}", chrono::Local::now().format("%H%M"))
    } else {
        clean_name
    };
    let pdir = base.join("profiles");
    fs::create_dir_all(&pdir).map_err(|e| format!("Failed to create profiles dir: {e}"))?;
    let slug = profile_slug(&final_name);
    fs::write(pdir.join(format!("{slug}.rhai")), ui_src)
        .map_err(|e| format!("Failed to save profile script: {e}"))?;
    let meta = serde_json::to_string_pretty(&ProfileMeta {
        name: final_name.clone(),
    })
    .unwrap_or_default();
    fs::write(pdir.join(format!("{slug}.meta.json")), meta)
        .map_err(|e| format!("Failed to save profile meta: {e}"))?;
    fs::write(base.join("ui.rhai"), ui_src)
        .map_err(|e| format!("Failed to update working ui.rhai: {e}"))?;
    save_active_profile_name(base, &final_name);
    append_history(base, "profile_save", &final_name);
    Ok(final_name)
}

pub fn switch_profile(query: &str) -> Result<(String, String), String> {
    let q = query
        .trim()
        .to_lowercase()
        .trim_matches(|c| matches!(c, '.' | ',' | '!' | '?' | '-'))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");

    if q.is_empty() || q.contains("default") {
        if let Some(base) = get_user_data_dir() {
            save_active_profile_name(&base, "default");
            let _ = fs::remove_file(base.join("ui.rhai"));
        }
        return Ok((
            FROZEN_DEFAULT_UI_RHAI.to_string(),
            "Switched back to default.".to_string(),
        ));
    }

    let Some(base) = get_user_data_dir() else {
        return Err("You don't have any saved profiles yet.".to_string());
    };
    let pdir = base.join("profiles");
    if !pdir.exists() {
        return Err("You don't have any saved profiles yet.".to_string());
    }

    let mut matched: Option<(String, PathBuf)> = None;
    if let Ok(entries) = fs::read_dir(&pdir) {
        let mut metas: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("json"))
            .collect();
        metas.sort();
        for mp in metas {
            let Ok(raw) = fs::read_to_string(&mp) else {
                continue;
            };
            let Ok(meta) = serde_json::from_str::<ProfileMeta>(&raw) else {
                continue;
            };
            let pl = meta.name.to_lowercase();
            if pl == q || pl.contains(&q) || q.contains(&pl) {
                let stem = mp
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .trim_end_matches(".meta");
                let rhai_path = pdir.join(format!("{stem}.rhai"));
                if rhai_path.exists() {
                    matched = Some((meta.name, rhai_path));
                    break;
                }
            }
        }
    }

    let Some((target_name, rhai_path)) = matched else {
        return Err(format!("I couldn't find a profile called {query}."));
    };

    let src = fs::read_to_string(&rhai_path)
        .map_err(|e| format!("Could not read profile {target_name}: {e}"))?;
    let _ = fs::write(base.join("ui.rhai"), &src);
    save_active_profile_name(&base, &target_name);
    Ok((src, format!("Switched to {target_name}.")))
}

pub fn discard_unsaved() -> (String, String) {
    let active = active_profile_name();
    match switch_profile(&active) {
        Ok((src, _)) => (
            src,
            format!("Discarded unsaved changes and went back to {active}."),
        ),
        Err(_) => (
            FROZEN_DEFAULT_UI_RHAI.to_string(),
            "Discarded unsaved changes and went back to default.".to_string(),
        ),
    }
}

pub fn reset_to_default() -> (String, String) {
    if let Some(base) = get_user_data_dir() {
        append_history(&base, "reset", "default");
        save_active_profile_name(&base, "default");
        let _ = fs::remove_file(base.join("ui.rhai"));
    }
    (
        FROZEN_DEFAULT_UI_RHAI.to_string(),
        "Reset back to the default UI.".to_string(),
    )
}

pub fn list_profiles_text() -> String {
    let mut names = vec!["default".to_string()];
    if let Some(base) = get_user_data_dir() {
        let pdir = base.join("profiles");
        if pdir.exists() {
            if let Ok(entries) = fs::read_dir(&pdir) {
                let mut metas: Vec<PathBuf> = entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("json"))
                    .collect();
                metas.sort();
                for mp in metas {
                    if let Ok(raw) = fs::read_to_string(&mp) {
                        if let Ok(meta) = serde_json::from_str::<ProfileMeta>(&raw) {
                            names.push(meta.name);
                        }
                    }
                }
            }
        }
    }
    if names.len() == 1 {
        return "You only have the default profile so far.".to_string();
    }
    format!(
        "Your profiles are {}. Currently using {}.",
        names.join(", "),
        active_profile_name()
    )
}

pub fn move_save_location(new_dir: &Path) -> Result<String, String> {
    let old_dir = get_user_data_dir();
    fs::create_dir_all(new_dir).map_err(|e| format!("Failed to create new folder: {e}"))?;
    if let Some(ref old) = old_dir {
        if old != new_dir && old.exists() {
            copy_dir_all(old, new_dir).map_err(|e| format!("Failed to move files: {e}"))?;
        }
    }
    if !set_user_data_dir(new_dir) {
        return Err("Could not save new folder location.".to_string());
    }
    if let Some(ref old) = old_dir {
        if old != new_dir && old.exists() {
            let _ = fs::remove_dir_all(old);
        }
    }
    Ok(format!(
        "Moved your customizations to {}.",
        new_dir.display()
    ))
}

fn copy_dir_all(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let dst_path = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &dst_path)?;
        } else {
            fs::copy(entry.path(), dst_path)?;
        }
    }
    Ok(())
}
