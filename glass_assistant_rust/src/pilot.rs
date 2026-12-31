use crate::brain::BrainAction;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RiskyAssessment {
    pub summary: String,
    pub category: &'static str,
    pub is_credential_block: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmDecision {
    Yes,
    No,
    Unclear,
}

pub fn pilot_log_path() -> PathBuf {
    let dir = std::env::temp_dir().join("glass_assistant_rust_agy");
    let _ = fs::create_dir_all(&dir);
    dir.join("pilot.log")
}

pub fn log_pilot_event(line: &str) {
    let p = pilot_log_path();
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(p) {
        let now = chrono::Local::now().format("%H:%M:%S%.3f");
        let _ = writeln!(f, "[{now}] {line}");
    }
}

pub fn parse_confirm_answer(transcript: &str) -> ConfirmDecision {
    let low = transcript
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c.is_whitespace() { c } else { ' ' })
        .collect::<String>();
    let cleaned = low.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() {
        return ConfirmDecision::Unclear;
    }
    if matches!(
        cleaned.as_str(),
        "no" | "nope" | "nah" | "stop" | "cancel" | "cancel that" | "dont" | "do not" | "abort" | "never mind" | "nevermind"
    ) || cleaned.starts_with("no ")
        || cleaned.contains("cancel")
        || cleaned.contains("stop")
    {
        return ConfirmDecision::No;
    }
    if matches!(
        cleaned.as_str(),
        "yes" | "yeah" | "yep" | "yup" | "do it" | "go ahead" | "confirm" | "proceed" | "ok" | "okay" | "sure" | "please do"
    ) || cleaned.starts_with("yes ")
        || cleaned.contains("go ahead")
        || cleaned.contains("do it")
    {
        return ConfirmDecision::Yes;
    }
    ConfirmDecision::Unclear
}

fn extract_target_hint(context_text: &str, actions: &[BrainAction]) -> Option<String> {
    for a in actions {
        let t = a.target.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
        let l = a.label.trim();
        if !l.is_empty() {
            return Some(l.to_string());
        }
    }
    const EXTS: &[&str] = &[
        ".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".txt", ".md", ".pdf", ".doc", ".docx",
        ".xls", ".xlsx", ".zip", ".rar", ".7z", ".exe", ".msi", ".bat", ".ps1", ".py", ".rs",
        ".json", ".csv", ".mp3", ".mp4", ".wav",
    ];
    for raw in context_text.split_whitespace() {
        let tok = raw.trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | '.' | ';' | ':' | '(' | ')' | '[' | ']'));
        let low = tok.to_lowercase();
        if EXTS.iter().any(|ext| low.ends_with(ext)) && tok.len() > 4 {
            return Some(tok.to_string());
        }
    }
    None
}

pub fn classify_risky_actions(context_text: &str, actions: &[BrainAction]) -> Option<RiskyAssessment> {
    if actions.is_empty() {
        return None;
    }
    let u = context_text.to_lowercase();

    // 1. Credential / password typing guard (never auto-type passwords/codes)
    let cred_words = [
        "password",
        "passcode",
        "pin code",
        "otp",
        "2fa",
        "verification code",
        "security code",
        "cvv",
        "credit card",
        "ssn",
        "api key",
    ];
    for a in actions {
        if a.kind.eq_ignore_ascii_case("type") {
            let t = a.text.to_lowercase();
            if cred_words.iter().any(|w| u.contains(w) || t.contains(w)) {
                return Some(RiskyAssessment {
                    summary: "enter a password or security code".to_string(),
                    category: "credential_block",
                    is_credential_block: true,
                });
            }
        }
    }

    let hint = extract_target_hint(context_text, actions);

    // 2. Inspect each action + user/goal context for risky operations
    for a in actions {
        let kind = a.kind.to_lowercase();
        let target = a.target.to_lowercase();
        let label = a.label.to_lowercase();
        let text = a.text.to_lowercase();
        let keys_joined = a.keys.join("+").to_lowercase();
        let has_delete_key = a
            .keys
            .iter()
            .any(|k| matches!(k.trim().to_lowercase().as_str(), "delete" | "del"));

        // Delete files / empty recycle bin
        if has_delete_key
            || (keys_joined.contains("shift") && keys_joined.contains("delete"))
            || label.contains("empty recycle bin")
            || label.contains("delete")
            || text.contains("del ")
            || text.contains("rm -rf")
            || text.contains("remove-item")
            || text.contains("rmdir")
            || u.contains("delete ")
            || u.contains("delete this")
            || u.contains("remove file")
            || u.contains("trash")
            || u.contains("empty recycle bin")
            || u.contains("empty the recycle bin")
        {
            let summary = if u.contains("recycle bin") || label.contains("recycle bin") {
                "empty the Recycle Bin".to_string()
            } else if let Some(ref h) = hint {
                format!("delete {h}")
            } else if kind == "click" && a.x_1000 >= 0 && a.y_1000 >= 0 {
                format!("delete the item at ({}, {})", a.x_1000, a.y_1000)
            } else if has_delete_key {
                "press Delete on the selected item".to_string()
            } else {
                "delete the selected file or folder".to_string()
            };
            return Some(RiskyAssessment {
                summary,
                category: "delete",
                is_credential_block: false,
            });
        }

        // Shutdown / restart / sleep / sign out
        if text.contains("shutdown")
            || target.contains("shutdown")
            || label.contains("shut down")
            || label.contains("restart")
            || u.contains("shut down")
            || u.contains("shutdown")
            || u.contains("restart my pc")
            || u.contains("restart the computer")
            || u.contains("sleep my pc")
            || u.contains("put my pc to sleep")
        {
            return Some(RiskyAssessment {
                summary: "shut down, restart, or sleep your PC".to_string(),
                category: "power",
                is_credential_block: false,
            });
        }

        // Format / diskpart / system settings / registry
        if text.contains("format ")
            || text.contains("diskpart")
            || target.contains("ms-settings:")
            || target.contains("regedit")
            || target.contains("control.exe")
            || text.contains("reg delete")
            || text.contains("reg add")
            || u.contains("format ")
            || u.contains("change system settings")
            || u.contains("system settings")
        {
            return Some(RiskyAssessment {
                summary: if target.contains("ms-settings:") || u.contains("settings") {
                    format!("open or change system settings ({})", a.target)
                } else {
                    "modify system or disk settings".to_string()
                },
                category: "system_settings",
                is_credential_block: false,
            });
        }

        // Uninstall / downloaded installers
        if label.contains("uninstall")
            || target.contains("appwiz.cpl")
            || text.contains("msiexec")
            || u.contains("uninstall")
        {
            return Some(RiskyAssessment {
                summary: "uninstall an application".to_string(),
                category: "uninstall",
                is_credential_block: false,
            });
        }
        if kind == "open"
            && (target.ends_with(".msi")
                || (target.contains("downloads") && target.ends_with(".exe"))
                || target.contains("installer")
                || target.contains("setup.exe"))
        {
            return Some(RiskyAssessment {
                summary: format!("run installer {}", a.target),
                category: "installer",
                is_credential_block: false,
            });
        }

        // Kill processes / close with unsaved work
        if text.contains("taskkill")
            || text.contains("stop-process")
            || keys_joined == "alt+f4"
            || u.contains("kill process")
            || u.contains("force close")
            || (u.contains("close") && u.contains("unsaved"))
        {
            return Some(RiskyAssessment {
                summary: "close or kill an application/process".to_string(),
                category: "close_or_kill",
                is_credential_block: false,
            });
        }

        // Buying / paying / sending messages
        if label.contains("buy")
            || label.contains("purchase")
            || label.contains("checkout")
            || label.contains("place order")
            || label.contains("pay")
            || label.contains("send")
            || u.contains("buy ")
            || u.contains("purchase ")
            || u.contains("checkout")
            || u.contains("pay ")
            || u.contains("send message")
            || u.contains("send email")
        {
            return Some(RiskyAssessment {
                summary: if label.contains("send") || u.contains("send") {
                    "send a message or email".to_string()
                } else {
                    "complete a purchase or payment".to_string()
                },
                category: "purchase_or_send",
                is_credential_block: false,
            });
        }
    }

    None
}
