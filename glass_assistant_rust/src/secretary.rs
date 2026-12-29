use chrono::Local;
use image::imageops::FilterType;
use serde::{Deserialize, Serialize};
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::time::Duration;
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

pub const THUMB_W: u32 = 104;
pub const THUMB_H: u32 = 64;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reminder {
    pub id: u64,
    pub text: String,
    pub due: String,
    pub done: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Note {
    pub id: u64,
    pub text: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SecretaryStore {
    #[serde(default)]
    pub next_id: u64,
    #[serde(default)]
    pub reminders: Vec<Reminder>,
    #[serde(default)]
    pub notes: Vec<Note>,
}

#[derive(Debug, Clone)]
pub struct NewsItem {
    pub title: String,
    pub source: String,
    pub summary: String,
    pub link: String,
    pub is_video: bool,
    pub thumb_rgb: Option<Vec<u8>>,
}

fn store_path(base: &Path) -> std::path::PathBuf {
    base.join("secretary.json")
}

pub fn load_store(base: &Path) -> SecretaryStore {
    let p = store_path(base);
    let Ok(raw) = fs::read_to_string(p) else {
        return SecretaryStore::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn save_store(base: &Path, store: &SecretaryStore) -> Result<(), String> {
    fs::create_dir_all(base).map_err(|e| format!("Failed to create folder: {e}"))?;
    let json = serde_json::to_string_pretty(store)
        .map_err(|e| format!("Failed to serialize secretary data: {e}"))?;
    fs::write(store_path(base), json).map_err(|e| format!("Failed to write secretary.json: {e}"))
}

pub fn add_reminder(base: &Path, text: &str, due: &str) -> Result<String, String> {
    let clean = text.trim();
    if clean.is_empty() {
        return Err("Reminder text was empty.".to_string());
    }
    let mut store = load_store(base);
    store.next_id += 1;
    let due_str = if due.trim().is_empty() {
        "today".to_string()
    } else {
        due.trim().to_string()
    };
    store.reminders.push(Reminder {
        id: store.next_id,
        text: clean.to_string(),
        due: due_str.clone(),
        done: false,
        created_at: Local::now().format("%Y-%m-%d %I:%M %p").to_string(),
    });
    save_store(base, &store)?;
    Ok(format!("Got it. Reminder saved: {clean} ({due_str})."))
}

pub fn complete_reminder(base: &Path, query: &str) -> Result<String, String> {
    let mut store = load_store(base);
    let q = query.trim().to_lowercase();
    let mut matched = None;
    for r in store.reminders.iter_mut().filter(|r| !r.done) {
        if q.is_empty() || r.text.to_lowercase().contains(&q) {
            r.done = true;
            matched = Some(r.text.clone());
            break;
        }
    }
    if let Some(txt) = matched {
        save_store(base, &store)?;
        Ok(format!("Marked reminder done: {txt}."))
    } else {
        Ok("I couldn't find an active matching reminder.".to_string())
    }
}

pub fn list_reminders_text(base: Option<&Path>) -> String {
    let Some(dir) = base else {
        return "You have no reminders saved yet.".to_string();
    };
    let store = load_store(dir);
    let active: Vec<&Reminder> = store.reminders.iter().filter(|r| !r.done).collect();
    if active.is_empty() {
        return "You have no active reminders right now.".to_string();
    }
    let items: Vec<String> = active
        .iter()
        .take(5)
        .map(|r| format!("{} ({})", r.text, r.due))
        .collect();
    format!("You have {} reminders: {}.", active.len(), items.join(", "))
}

pub fn add_note(base: &Path, text: &str) -> Result<String, String> {
    let clean = text.trim();
    if clean.is_empty() {
        return Err("Note text was empty.".to_string());
    }
    let mut store = load_store(base);
    store.next_id += 1;
    store.notes.push(Note {
        id: store.next_id,
        text: clean.to_string(),
        created_at: Local::now().format("%Y-%m-%d %I:%M %p").to_string(),
    });
    save_store(base, &store)?;
    Ok(format!("Note saved: {clean}."))
}

pub fn list_notes_text(base: Option<&Path>) -> String {
    let Some(dir) = base else {
        return "You have no notes saved yet.".to_string();
    };
    let store = load_store(dir);
    if store.notes.is_empty() {
        return "You have no notes saved yet.".to_string();
    }
    let recent: Vec<String> = store
        .notes
        .iter()
        .rev()
        .take(4)
        .map(|n| n.text.clone())
        .collect();
    format!("Your recent notes: {}.", recent.join("; "))
}

pub fn fetch_weather_summary() -> Option<String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(3))
        .build();
    let resp = agent
        .get("https://wttr.in/?format=%C+%t")
        .set("User-Agent", "curl/8.0")
        .call()
        .ok()?;
    let txt = resp.into_string().ok()?;
    let clean = txt.trim();
    if clean.is_empty() || clean.contains('<') || clean.len() > 60 {
        None
    } else {
        Some(clean.to_string())
    }
}

pub fn build_morning_briefing(base: Option<&Path>) -> String {
    let today = Local::now().format("%A, %B %-d").to_string();
    let weather_part = match fetch_weather_summary() {
        Some(w) => format!(" Weather is {w}."),
        None => String::new(),
    };
    let rem_part = match base {
        Some(dir) => {
            let store = load_store(dir);
            let active: Vec<&Reminder> = store.reminders.iter().filter(|r| !r.done).collect();
            if active.is_empty() {
                " You have no pending reminders.".to_string()
            } else {
                let list: Vec<String> = active
                    .iter()
                    .take(3)
                    .map(|r| format!("{} ({})", r.text, r.due))
                    .collect();
                format!(" Reminders: {}.", list.join(", "))
            }
        }
        None => " No reminders saved yet.".to_string(),
    };
    let cal_part = match fetch_calendar_events(base, false) {
        Ok(evs) if !evs.is_empty() => {
            let list: Vec<String> = evs.iter().take(3).map(|e| format!("{} at {}", e.title, e.time_str)).collect();
            format!(" Calendar today: {}.", list.join(", "))
        }
        Ok(_) => " Calendar is clear today.".to_string(),
        Err(_) => String::new(),
    };
    let mail_part = match fetch_unread_emails(base, 3) {
        Ok(mails) if !mails.is_empty() => {
            let imp = mails.iter().filter(|m| m.important).count();
            if imp > 0 {
                format!(" You have {} recent emails ({} marked important).", mails.len(), imp)
            } else {
                format!(" You have {} recent emails, latest from {}.", mails.len(), mails[0].sender)
            }
        }
        _ => String::new(),
    };
    let (news_items, _) = fetch_today_news(1);
    let news_part = news_items
        .first()
        .map(|n| format!(" Top headline: {}.", n.title))
        .unwrap_or_default();
    format!("Good morning. Today is {today}.{weather_part}{cal_part}{mail_part}{rem_part}{news_part} Anything you want to tackle first?")
}

pub fn build_eod_recap(base: Option<&Path>) -> String {
    let Some(dir) = base else {
        return "End of day recap: you have no reminders or notes saved yet. Anything to note for tomorrow?".to_string();
    };
    let store = load_store(dir);
    let done_cnt = store.reminders.iter().filter(|r| r.done).count();
    let pending: Vec<String> = store
        .reminders
        .iter()
        .filter(|r| !r.done)
        .take(3)
        .map(|r| r.text.clone())
        .collect();
    let today_prefix = Local::now().format("%Y-%m-%d").to_string();
    let today_notes = store
        .notes
        .iter()
        .filter(|n| n.created_at.starts_with(&today_prefix))
        .count();
    let pending_txt = if pending.is_empty() {
        "none pending".to_string()
    } else {
        format!("still pending: {}", pending.join(", "))
    };
    format!(
        "Here is your recap. {done_cnt} reminders completed, {pending_txt}, and {today_notes} notes taken today. Want to add anything for tomorrow?"
    )
}

pub fn secretary_context_for_brain(base: Option<&Path>) -> String {
    let Some(dir) = base else {
        return "Secretary storage: no save folder chosen yet.".to_string();
    };
    let store = load_store(dir);
    let active: Vec<String> = store
        .reminders
        .iter()
        .filter(|r| !r.done)
        .take(5)
        .map(|r| format!("- {} ({})", r.text, r.due))
        .collect();
    let notes: Vec<String> = store
        .notes
        .iter()
        .rev()
        .take(4)
        .map(|n| format!("- {}", n.text))
        .collect();
    format!(
        "Secretary data in {}:\nActive reminders:\n{}\nRecent notes:\n{}",
        dir.display(),
        if active.is_empty() {
            "(none)".to_string()
        } else {
            active.join("\n")
        },
        if notes.is_empty() {
            "(none)".to_string()
        } else {
            notes.join("\n")
        }
    )
}

fn decode_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&#x27;", "'")
        .replace("&nbsp;", " ")
}

fn strip_cdata_and_tags(raw: &str) -> String {
    let s = raw.trim();
    let s = s
        .strip_prefix("<![CDATA[")
        .and_then(|x| x.strip_suffix("]]>"))
        .unwrap_or(s);
    let decoded = decode_entities(s);
    let mut out = String::with_capacity(decoded.len());
    let mut in_tag = false;
    for ch in decoded.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn extract_tag(block: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}");
    let start = block.find(&open)?;
    let after_open = &block[start + open.len()..];
    let gt = after_open.find('>')?;
    let content_start = &after_open[gt + 1..];
    let close = format!("</{tag}>");
    let end = content_start.find(&close)?;
    Some(strip_cdata_and_tags(&content_start[..end]))
}

fn extract_attr_url(block: &str, tag_prefix: &str) -> Option<String> {
    let mut search_from = 0usize;
    while let Some(pos) = block[search_from..].find(tag_prefix) {
        let abs = search_from + pos;
        let sub = &block[abs..];
        let end = sub.find('>').unwrap_or(sub.len());
        let tag_str = &sub[..end];
        if let Some(u_pos) = tag_str.find("url=\"") {
            let rest = &tag_str[u_pos + 5..];
            if let Some(q) = rest.find('"') {
                let url = decode_entities(&rest[..q]);
                if url.starts_with("http") {
                    return Some(url);
                }
            }
        }
        search_from = abs + tag_prefix.len();
    }
    None
}

fn fetch_thumb_rgb(agent: &ureq::Agent, url: &str) -> Option<Vec<u8>> {
    let resp = agent.get(url).call().ok()?;
    let mut bytes = Vec::new();
    use std::io::Read;
    resp.into_reader().take(2_000_000).read_to_end(&mut bytes).ok()?;
    let img = image::load_from_memory(&bytes).ok()?;
    let resized = img.resize_to_fill(THUMB_W, THUMB_H, FilterType::Triangle);
    Some(resized.to_rgb8().into_raw())
}

pub fn fetch_today_news(limit: usize) -> (Vec<NewsItem>, String) {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(5))
        .build();
    let feeds = [
        ("BBC News", "https://feeds.bbci.co.uk/news/rss.xml"),
        ("NPR News", "https://feeds.npr.org/1001/rss.xml"),
        ("Google News", "https://news.google.com/rss?hl=en-US&gl=US&ceid=US:en"),
    ];
    let mut items = Vec::new();
    let mut sources_used = Vec::new();

    for (source_name, url) in feeds {
        if items.len() >= limit {
            break;
        }
        let Ok(resp) = agent
            .get(url)
            .set("User-Agent", "Mozilla/5.0 GlassAssistant/1.0")
            .call()
        else {
            continue;
        };
        let Ok(xml) = resp.into_string() else {
            continue;
        };
        let mut added_from_source = 0usize;
        for chunk in xml.split("<item>").skip(1) {
            if items.len() >= limit || added_from_source >= 4 {
                break;
            }
            let block = chunk.split("</item>").next().unwrap_or(chunk);
            let Some(title) = extract_tag(block, "title") else {
                continue;
            };
            let Some(link) = extract_tag(block, "link") else {
                continue;
            };
            if title.is_empty() || !link.starts_with("http") {
                continue;
            }
            let summary = extract_tag(block, "description")
                .unwrap_or_default()
                .chars()
                .take(140)
                .collect::<String>();
            let item_source = extract_tag(block, "source").unwrap_or_else(|| source_name.to_string());
            let thumb_url = extract_attr_url(block, "<media:thumbnail")
                .or_else(|| extract_attr_url(block, "<media:content"))
                .or_else(|| extract_attr_url(block, "<enclosure"));
            let is_video = link.contains("/av/")
                || link.contains("/video")
                || link.contains("youtube.com")
                || link.contains("youtu.be")
                || block.contains("video/");
            let thumb_rgb = thumb_url
                .as_deref()
                .and_then(|u| fetch_thumb_rgb(&agent, u));

            items.push(NewsItem {
                title,
                source: item_source,
                summary,
                link,
                is_video,
                thumb_rgb,
            });
            added_from_source += 1;
        }
        if added_from_source > 0 {
            sources_used.push(source_name.to_string());
        }
    }

    let source_label = if sources_used.is_empty() {
        "none (offline)".to_string()
    } else {
        sources_used.join(" + ")
    };
    (items, source_label)
}

fn remove_tag_blocks(html: &str, tag: &str) -> String {
    let open_pat = format!("<{tag}");
    let close_pat = format!("</{tag}>");
    let lower = html.to_lowercase();
    let mut out = String::with_capacity(html.len());
    let mut pos = 0usize;
    while let Some(rel_start) = lower[pos..].find(&open_pat) {
        let start = pos + rel_start;
        out.push_str(&html[pos..start]);
        if let Some(rel_end) = lower[start..].find(&close_pat) {
            pos = start + rel_end + close_pat.len();
        } else {
            pos = html.len();
            break;
        }
    }
    if pos < html.len() {
        out.push_str(&html[pos..]);
    }
    out
}

pub fn fetch_article_text(url: &str, fallback_summary: &str) -> String {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(6))
        .build();
    let Ok(resp) = agent
        .get(url)
        .set("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) GlassAssistant/1.0")
        .call()
    else {
        return format!(
            "{}\n\n(Full article could not be loaded offline. Use 'Open in Browser' if needed.)",
            if fallback_summary.is_empty() { "Summary unavailable." } else { fallback_summary }
        );
    };
    let Ok(raw_html) = resp.into_string() else {
        return fallback_summary.to_string();
    };

    let mut cleaned = raw_html;
    for tag in ["script", "style", "noscript", "svg", "nav", "footer", "header", "aside"] {
        cleaned = remove_tag_blocks(&cleaned, tag);
    }

    let lower = cleaned.to_lowercase();
    let scope = if let Some(a0) = lower.find("<article") {
        let a1 = lower[a0..].find("</article>").map(|x| a0 + x).unwrap_or(cleaned.len());
        &cleaned[a0..a1]
    } else if let Some(m0) = lower.find("<main") {
        let m1 = lower[m0..].find("</main>").map(|x| m0 + x).unwrap_or(cleaned.len());
        &cleaned[m0..m1]
    } else {
        cleaned.as_str()
    };

    let mut paras = Vec::new();
    let mut pos = 0usize;
    let scope_low = scope.to_lowercase();
    while let Some(rel) = scope_low[pos..].find("<p") {
        let p_start = pos + rel;
        let Some(gt) = scope[p_start..].find('>') else {
            break;
        };
        let content_start = p_start + gt + 1;
        let Some(rel_end) = scope_low[content_start..].find("</p>") else {
            break;
        };
        let inner = &scope[content_start..content_start + rel_end];
        let text = strip_cdata_and_tags(inner);
        let low_t = text.to_lowercase();
        let is_junk = text.len() < 32
            || low_t.contains("cookie")
            || low_t.contains("javascript")
            || low_t.contains("sign up for")
            || low_t.contains("subscribe to")
            || low_t.contains("all rights reserved");
        if !is_junk {
            paras.push(text);
            if paras.len() >= 18 {
                break;
            }
        }
        pos = content_start + rel_end + 4;
    }

    if paras.is_empty() {
        format!(
            "{}\n\n(Could not extract full article text from this page. Use 'Open in Browser' if you want to view the site.)",
            if fallback_summary.is_empty() { "No article preview available." } else { fallback_summary }
        )
    } else {
        paras.join("\n\n")
    }
}

pub fn open_url_in_browser(url: &str) {
    if !url.starts_with("http") {
        return;
    }
    let _ = Command::new("cmd")
        .args(["/c", "start", "", url])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GoogleAccountConfig {
    #[serde(default)]
    pub gmail_email: String,
    #[serde(default)]
    pub gmail_app_password: String,
    #[serde(default)]
    pub calendar_ics_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmailSummary {
    pub sender: String,
    pub subject: String,
    pub gist: String,
    pub important: bool,
}

#[derive(Debug, Clone)]
pub struct CalendarEvent {
    pub title: String,
    pub time_str: String,
}

pub fn load_google_config(base: Option<&Path>) -> Option<GoogleAccountConfig> {
    let dir = base?;
    let p = dir.join("google_account.json");
    let raw = fs::read_to_string(p).ok()?;
    let clean = raw.trim_start_matches('\u{feff}').trim();
    serde_json::from_str::<GoogleAccountConfig>(clean).ok()
}

fn clean_app_password(raw: &str) -> String {
    raw.chars().filter(|c| !c.is_whitespace()).collect()
}

pub fn ensure_google_config_template(base: &Path) -> std::path::PathBuf {
    let p = base.join("google_account.json");
    if !p.exists() {
        let tpl = serde_json::to_string_pretty(&GoogleAccountConfig::default()).unwrap_or_default();
        let _ = fs::write(&p, tpl);
    }
    p
}

pub fn fetch_unread_emails(base: Option<&Path>, limit: usize) -> Result<Vec<EmailSummary>, String> {
    let Some(cfg) = load_google_config(base) else {
        return Err("not_connected".to_string());
    };
    if cfg.gmail_email.trim().is_empty() || cfg.gmail_app_password.trim().is_empty() {
        return Err("not_connected".to_string());
    }

    let py_code = r#"
import os, sys, json, imaplib, email, re, html
from email.header import decode_header
from email.utils import parseaddr

def dec(val):
    if not val: return ""
    parts = decode_header(val)
    out = []
    for p, enc in parts:
        if isinstance(p, bytes):
            out.append(p.decode(enc or "utf-8", errors="replace"))
        else:
            out.append(str(p))
    return " ".join("".join(out).split())

def clean_snippet(raw_text):
    t = re.sub(r"(?is)<(script|style)[^>]*>.*?</\1>", " ", raw_text)
    t = re.sub(r"(?is)<[^>]+>", " ", t)
    t = html.unescape(t)
    lines = []
    for ln in t.splitlines():
        s = ln.strip()
        if not s: continue
        if s.startswith("--") and len(s) > 10 and " " not in s: continue
        if re.match(r"(?i)^(content-type|content-transfer-encoding|content-disposition|mime-version):", s): continue
        lines.append(s)
    return " ".join(" ".join(lines).split())[:110]

user = os.environ.get("GLASS_GMAIL_USER", "")
pwd = os.environ.get("GLASS_GMAIL_PASS", "")
limit = int(os.environ.get("GLASS_GMAIL_LIMIT", "5"))
M = imaplib.IMAP4_SSL("imap.gmail.com", 993)
M.login(user, pwd)
M.select("INBOX", readonly=True)
typ, data = M.search(None, "UNSEEN")
ids = data[0].split() if data and data[0] else []
if not ids:
    typ, data = M.search(None, "ALL")
    ids = data[0].split() if data and data[0] else []
ids = ids[-limit:][::-1]
res = []
for mid in ids:
    typ, msg_data = M.fetch(mid, "(BODY.PEEK[HEADER.FIELDS (FROM SUBJECT CONTENT-TYPE)] BODY.PEEK[TEXT]<0.4096>)")
    hdr_bytes = b""
    text_bytes = b""
    for part in msg_data:
        if isinstance(part, tuple) and len(part) > 1:
            tag = part[0].upper() if isinstance(part[0], (bytes, bytearray)) else b""
            if b"HEADER" in tag:
                hdr_bytes += part[1]
            elif b"TEXT" in tag:
                text_bytes += part[1]
    hdr_msg = email.message_from_bytes(hdr_bytes)
    from_raw = dec(hdr_msg.get("From", ""))
    disp_name, addr = parseaddr(from_raw)
    sender = (disp_name or addr or from_raw or "Unknown").strip()
    subj = (dec(hdr_msg.get("Subject", "")) or "(No subject)").strip()

    full_raw = hdr_bytes.rstrip(b"\r\n") + b"\r\n\r\n" + text_bytes
    msg = email.message_from_bytes(full_raw)
    plain_body = ""
    html_body = ""
    if msg.is_multipart():
        for part in msg.walk():
            ctype = part.get_content_type()
            cs = part.get_content_charset() or "utf-8"
            if ctype == "text/plain" and not plain_body:
                plain_body = (part.get_payload(decode=True) or b"").decode(cs, errors="replace")
            elif ctype == "text/html" and not html_body:
                html_body = (part.get_payload(decode=True) or b"").decode(cs, errors="replace")
    else:
        cs = msg.get_content_charset() or "utf-8"
        raw_p = (msg.get_payload(decode=True) or b"").decode(cs, errors="replace")
        if msg.get_content_type() == "text/html":
            html_body = raw_p
        else:
            plain_body = raw_p

    gist = clean_snippet(plain_body or html_body or text_bytes.decode("utf-8", errors="replace"))
    low = (sender + " " + subj + " " + gist).lower()
    imp = any(k in low for k in ["security", "alert", "verify", "verification", "urgent", "password", "bank", "invoice", "sign-in"])
    res.append({"sender": sender[:60], "subject": subj[:80], "gist": gist, "important": imp})
M.logout()
print(json.dumps(res))
"#;
    let clean_pass = clean_app_password(&cfg.gmail_app_password);
    let out = Command::new("python")
        .args(["-c", py_code])
        .env("GLASS_GMAIL_USER", cfg.gmail_email.trim())
        .env("GLASS_GMAIL_PASS", &clean_pass)
        .env("GLASS_GMAIL_LIMIT", limit.to_string())
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Failed to run mail check: {e}"))?;
    if !out.status.success() {
        return Err("Gmail login failed. Check your App Password in google_account.json.".to_string());
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    serde_json::from_str::<Vec<EmailSummary>>(stdout.trim())
        .map_err(|_| "Could not parse Gmail response.".to_string())
}

pub fn send_gmail(base: &Path, to: &str, subject: &str, body: &str) -> Result<String, String> {
    let Some(cfg) = load_google_config(Some(base)) else {
        return Err("Gmail is not connected yet.".to_string());
    };
    if cfg.gmail_email.trim().is_empty() || cfg.gmail_app_password.trim().is_empty() {
        return Err("Gmail credentials are missing in google_account.json.".to_string());
    }
    let py_code = r#"
import os, smtplib
from email.message import EmailMessage
msg = EmailMessage()
msg["From"] = os.environ["GLASS_GMAIL_USER"]
msg["To"] = os.environ["GLASS_MAIL_TO"]
msg["Subject"] = os.environ["GLASS_MAIL_SUBJ"]
msg.set_content(os.environ["GLASS_MAIL_BODY"])
with smtplib.SMTP_SSL("smtp.gmail.com", 465, timeout=10) as s:
    s.login(os.environ["GLASS_GMAIL_USER"], os.environ["GLASS_GMAIL_PASS"])
    s.send_message(msg)
print("SENT")
"#;
    let clean_pass = clean_app_password(&cfg.gmail_app_password);
    let out = Command::new("python")
        .args(["-c", py_code])
        .env("GLASS_GMAIL_USER", cfg.gmail_email.trim())
        .env("GLASS_GMAIL_PASS", &clean_pass)
        .env("GLASS_MAIL_TO", to.trim())
        .env("GLASS_MAIL_SUBJ", subject.trim())
        .env("GLASS_MAIL_BODY", body.trim())
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Failed to send email: {e}"))?;
    if out.status.success() {
        Ok(format!("Email sent to {to}."))
    } else {
        Err("Failed to send email. Check Gmail credentials.".to_string())
    }
}

pub fn fetch_calendar_events(base: Option<&Path>, tomorrow: bool) -> Result<Vec<CalendarEvent>, String> {
    let Some(cfg) = load_google_config(base) else {
        return Err("not_connected".to_string());
    };
    let url = cfg.calendar_ics_url.trim();
    if url.is_empty() || !url.starts_with("http") {
        return Err("not_connected".to_string());
    }
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(6))
        .build();
    let resp = agent
        .get(url)
        .call()
        .map_err(|_| "Could not fetch your Google Calendar feed.".to_string())?;
    let ics = resp
        .into_string()
        .map_err(|_| "Could not read calendar feed.".to_string())?;

    let target_date = if tomorrow {
        (Local::now() + chrono::Duration::days(1)).format("%Y%m%d").to_string()
    } else {
        Local::now().format("%Y%m%d").to_string()
    };

    // Unfold RFC 5545 folded lines (CRLF/LF followed by space or tab)
    let unfolded = ics.replace("\r\n ", "").replace("\r\n\t", "").replace("\n ", "").replace("\n\t", "");
    let mut events = Vec::new();
    for block in unfolded.split("BEGIN:VEVENT").skip(1) {
        let ev = block.split("END:VEVENT").next().unwrap_or(block);
        let mut summary = String::new();
        let mut dtstart = String::new();
        for line in ev.lines() {
            let l = line.trim();
            if let Some(rest) = l.strip_prefix("SUMMARY:") {
                summary = rest.trim().replace("\\,", ",").replace("\\n", " ");
            } else if l.starts_with("DTSTART") {
                if let Some((_, val)) = l.split_once(':') {
                    dtstart = val.trim().to_string();
                }
            }
        }
        if summary.is_empty() || dtstart.is_empty() {
            continue;
        }
        let (ev_date, time_str) = if dtstart.ends_with('Z') && dtstart.len() >= 15 {
            if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(&dtstart[..15], "%Y%m%dT%H%M%S") {
                let local_dt = chrono::DateTime::<chrono::Utc>::from_naive_utc_and_offset(naive, chrono::Utc)
                    .with_timezone(&Local);
                (
                    local_dt.format("%Y%m%d").to_string(),
                    local_dt.format("%I:%M %p").to_string().trim_start_matches('0').to_string(),
                )
            } else {
                (dtstart[..8].to_string(), "All day".to_string())
            }
        } else if dtstart.len() >= 15 && dtstart.as_bytes()[8] == b'T' {
            if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(&dtstart[..15], "%Y%m%dT%H%M%S") {
                (
                    naive.format("%Y%m%d").to_string(),
                    naive.format("%I:%M %p").to_string().trim_start_matches('0').to_string(),
                )
            } else {
                (dtstart[..8].to_string(), dtstart[9..13].to_string())
            }
        } else if dtstart.len() >= 8 {
            (dtstart[..8].to_string(), "All day".to_string())
        } else {
            continue;
        };
        if ev_date != target_date {
            continue;
        }
        events.push(CalendarEvent {
            title: summary,
            time_str,
        });
    }
    Ok(events)
}
