#![windows_subsystem = "windows"]

mod actions;
mod brain;
mod camera;
mod fast_lane;
mod profiles;
mod secretary;
mod tray;
mod ui_script;
mod voice;
mod voice_id;
mod webview_host;

use brain::{AntigravityBrain, ScreenMode};
use camera::CameraManager;
use fast_lane::FastOutcome;
use std::ffi::c_void;
use std::fs;
use std::ptr::{copy_nonoverlapping, null, null_mut};
use tray::TrayIcon;
use ui_script::{DrawCmd, UiConfig, UiProgram};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use voice::VoiceSpeaker;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, BitBlt,
    CLEARTYPE_QUALITY, CombineRgn, CreateCompatibleDC, CreateDIBSection, CreateFontW,
    CreateRectRgn, DIB_RGB_COLORS, DT_LEFT, DT_NOPREFIX, DT_TOP, DT_WORDBREAK, DeleteDC,
    DeleteObject, DrawTextW, FW_BOLD, GetDC, HBITMAP, HDC, HFONT, HGDIOBJ, HRGN, RGN_OR,
    ReleaseDC, SRCCOPY, SelectObject, SetBkMode, SetTextColor, SetWindowRgn, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE, VK_F8};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetSystemMetrics, HTTRANSPARENT, LWA_ALPHA, MSG, PostQuitMessage, RegisterClassW,
    SM_CXSCREEN, SM_CYSCREEN, SPI_GETWORKAREA, SW_HIDE, SW_SHOWNA, SWP_NOACTIVATE,
    SWP_NOZORDER, SetLayeredWindowAttributes, SetTimer, SetWindowDisplayAffinity, SetWindowPos,
    ShowWindow, SystemParametersInfoW, TranslateMessage, ULW_ALPHA, UpdateLayeredWindow,
    WDA_EXCLUDEFROMCAPTURE, WM_COMMAND, WM_DESTROY, WM_DISPLAYCHANGE, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST, WM_RBUTTONUP, WM_SETTINGCHANGE,
    WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE,
};

const WM_MOUSELEAVE_MSG: u32 = 0x02A3;

fn query_overlay_work_area() -> (i32, i32, i32, i32) {
    unsafe {
        let scr_w = GetSystemMetrics(SM_CXSCREEN).max(640);
        let scr_h = GetSystemMetrics(SM_CYSCREEN).max(480);
        let mut wa: RECT = std::mem::zeroed();
        if SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut wa as *mut RECT as *mut c_void, 0) != 0
            && wa.right > wa.left
            && wa.bottom > wa.top
        {
            let x = wa.left;
            let y = wa.top;
            let w = (wa.right - wa.left).max(640);
            let mut h = (wa.bottom - wa.top).max(480);
            // If taskbar is auto-hidden (work area == full monitor), keep 1px shorter so
            // Windows Shell never classifies the topmost popup as fullscreen.
            if x == 0 && y == 0 && w >= scr_w && h >= scr_h {
                h = (scr_h - 1).max(480);
            }
            return (x, y, w, h);
        }
        (0, 0, scr_w, (scr_h - 1).max(480))
    }
}

const TEXT_BOX_W: i32 = 480;
const TEXT_BOX_H: i32 = 520;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SessionMode {
    Idle,
    Listening,
    Thinking,
    Speaking,
}

const DEFAULT_UI_RHAI: &str = profiles::FROZEN_DEFAULT_UI_RHAI;

fn load_ui_program() -> UiProgram {
    let src = profiles::load_startup_ui_source();
    if let Ok(prog) = UiProgram::compile_and_validate(&src) {
        return prog;
    }
    UiProgram::compile_and_validate(DEFAULT_UI_RHAI).expect("default ui.rhai must compile")
}

fn validate_ui_rhai_edits(edits: &[brain::CodeEdit], base_src: &str) -> Result<UiProgram, String> {
    if edits.is_empty() {
        return Err("No edits provided.".to_string());
    }
    for e in edits {
        if e.file.trim() != "ui.rhai" {
            return Err(format!(
                "Only ui.rhai may be edited; core file '{}' is locked.",
                e.file
            ));
        }
        if e.target.is_empty() {
            return Err("Edit target snippet cannot be empty.".to_string());
        }
    }
    let mut candidate = base_src.to_string();
    for e in edits {
        if !candidate.contains(&e.target) {
            return Err("Target snippet not found in ui.rhai.".to_string());
        }
        candidate = candidate.replacen(&e.target, &e.replacement, 1);
    }
    UiProgram::compile_and_validate(&candidate)
}

fn ensure_save_folder_interactive(
    speaker: &Arc<VoiceSpeaker>,
    stop_flag: &AtomicBool,
    audio_level: &AtomicU32,
) -> Option<std::path::PathBuf> {
    if let Some(dir) = profiles::get_user_data_dir() {
        return Some(dir);
    }
    speaker.speak_streamed(
        "Where should I save your customizations? Please pick a folder.",
        stop_flag,
        audio_level,
        |_| {},
    );
    let chosen = profiles::prompt_folder_picker("Where should I save your customizations?")?;
    if profiles::set_user_data_dir(&chosen) {
        Some(chosen)
    } else {
        None
    }
}

fn log_ui_edit_rejection(runtime_dir: &std::path::Path, edits: &[brain::CodeEdit], err_msg: &str) {
    use std::io::Write;
    let log_path = runtime_dir.join("ui_edit.log");
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(log_path) {
        let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
        let _ = writeln!(f, "[{now}] REJECTED: {err_msg}\n  edits={edits:?}");
    }
}

fn apply_or_repair_ui_edits(
    brain: &AntigravityBrain,
    user_text: &str,
    initial_edits: &[brain::CodeEdit],
    initial_reply: String,
    base_ui_src: &str,
    screen_mode: ScreenMode,
    camera_active: bool,
    cam_file: Option<&str>,
    cancel: Option<&AtomicBool>,
) -> Result<(UiProgram, String), String> {
    let mut current_edits = initial_edits.to_vec();
    let mut current_reply = initial_reply;

    for attempt in 0..=2 {
        match validate_ui_rhai_edits(&current_edits, base_ui_src) {
            Ok(prog) => return Ok((prog, current_reply)),
            Err(err_msg) => {
                log_ui_edit_rejection(brain.runtime_dir(), &current_edits, &err_msg);
                if attempt == 2 {
                    return Err(
                        "Sorry, I couldn't update the UI right now, so I kept your current layout."
                            .to_string(),
                    );
                }
                let repair_prompt = format!(
                    "Your previous ui.rhai edit for \"{user_text}\" was rejected with validator error: {err_msg}. \
                     Fix the ui.rhai code_edits so ui_config() and ui_draw(s) compile and run cleanly. \
                     Do not edit any other file."
                );
                let retry = brain.ask(
                    &repair_prompt,
                    screen_mode,
                    "",
                    "",
                    "",
                    "",
                    false,
                    camera_active,
                    cam_file,
                    base_ui_src,
                    "",
                    cancel,
                );
                if retry.code_edits.is_empty() {
                    return Err(
                        "Sorry, I couldn't update the UI right now, so I kept your current layout."
                            .to_string(),
                    );
                }
                current_edits = retry.code_edits;
                current_reply = retry.reply;
            }
        }
    }
    Err("Sorry, I couldn't update the UI right now, so I kept your current layout.".to_string())
}

#[derive(Clone)]
struct EmailDraft {
    to: String,
    subject: String,
    body: String,
}

struct SharedState {
    mode: SessionMode,
    screen_mode: ScreenMode,
    title_text: String,
    display_text: String,
    active_goal: String,
    active_plan: String,
    active_progress: String,
    unfinished_goal: String,
    unfinished_plan: String,
    text_dirty: bool,
    fade_at: Option<Instant>,
    post_speech_fade_ms: u64,
    pending_ui_src: Option<String>,
    current_ui_src: String,
    pending_save_profile: bool,
    pending_email_draft: Option<EmailDraft>,
    voice_profile: voice_id::VoiceProfileConfig,
    wake_pending_cmd: Option<String>,
    wake_orb_flash_until: Option<Instant>,
    news_items: Vec<secretary::NewsItem>,
    news_source_label: String,
    news_open: bool,
    news_dirty: bool,
    audio_level: Arc<AtomicU32>,
    stop_flag: Arc<AtomicBool>,
    session_gen: Arc<AtomicU64>,
    paused_media_ids: Vec<String>,
    fallback_prev_mute: Option<i32>,
    brain: Arc<AntigravityBrain>,
    speaker: Arc<VoiceSpeaker>,
    camera: Arc<CameraManager>,
}

impl SharedState {
    fn new() -> Self {
        let initial_prog = load_ui_program();
        Self {
            mode: SessionMode::Idle,
            screen_mode: ScreenMode::Auto,
            title_text: String::new(),
            display_text: String::new(),
            active_goal: String::new(),
            active_plan: String::new(),
            active_progress: String::new(),
            unfinished_goal: String::new(),
            unfinished_plan: String::new(),
            text_dirty: false,
            fade_at: None,
            post_speech_fade_ms: initial_prog.config.post_speech_fade_ms,
            pending_ui_src: None,
            current_ui_src: initial_prog.src,
            pending_save_profile: false,
            pending_email_draft: None,
            voice_profile: voice_id::load_voice_profile(profiles::get_user_data_dir().as_deref()),
            wake_pending_cmd: None,
            wake_orb_flash_until: None,
            news_items: Vec::new(),
            news_source_label: String::new(),
            news_open: false,
            news_dirty: false,
            audio_level: Arc::new(AtomicU32::new(0.0f32.to_bits())),
            stop_flag: Arc::new(AtomicBool::new(false)),
            session_gen: Arc::new(AtomicU64::new(0)),
            paused_media_ids: Vec::new(),
            fallback_prev_mute: None,
            brain: Arc::new(AntigravityBrain::new()),
            speaker: Arc::new(VoiceSpeaker::new()),
            camera: Arc::new(CameraManager::new()),
        }
    }
}

fn apply_camera_privacy_on_idle(camera: &CameraManager) {
    if camera.is_active() && !camera.keep_camera_on() {
        camera.stop();
    }
}

fn detect_screen_mode_voice(text: &str) -> Option<(ScreenMode, &'static str)> {
    let cleaned = fast_lane::clean_phrase(text);
    if matches!(
        cleaned.as_str(),
        "vision on" | "allow screen" | "screen vision on"
    ) {
        return Some((ScreenMode::Always, "Screen vision is on."));
    }
    if matches!(
        cleaned.as_str(),
        "vision off" | "screen vision off" | "stop watching my screen" | "stop seeing my screen"
    ) {
        return Some((ScreenMode::Off, "Screen vision is off."));
    }
    if matches!(cleaned.as_str(), "vision auto" | "screen vision auto") {
        return Some((ScreenMode::Auto, "Screen vision is on auto."));
    }
    None
}

fn detect_ui_mode_voice(text: &str) -> Option<(bool, &'static str)> {
    let cleaned = fast_lane::clean_phrase(text);
    if matches!(
        cleaned.as_str(),
        "pixel mode"
            | "pixel ui"
            | "use pixel ui"
            | "use pixel mode"
            | "enable pixel mode"
            | "switch to pixel mode"
            | "switch to pixel ui"
            | "turn on pixel mode"
    ) {
        return Some((true, "Switched to pixel UI mode."));
    }
    if matches!(
        cleaned.as_str(),
        "default mode"
            | "default ui"
            | "normal mode"
            | "classic mode"
            | "use default ui"
            | "use default mode"
            | "switch to default mode"
            | "switch to default ui"
            | "disable pixel mode"
            | "turn off pixel mode"
    ) {
        return Some((false, "Switched back to default UI mode."));
    }
    None
}

fn set_pixel_ui_in_source(src: &str, enable: bool) -> String {
    let val = if enable { "true" } else { "false" };
    if src.contains("pixel_ui: false") {
        return src.replacen("pixel_ui: false", &format!("pixel_ui: {val}"), 1);
    }
    if src.contains("pixel_ui: true") {
        return src.replacen("pixel_ui: true", &format!("pixel_ui: {val}"), 1);
    }
    if let Some(pos) = src.find("word_ms:") {
        if let Some(nl) = src[pos..].find('\n') {
            let ins = pos + nl + 1;
            let mut out = String::with_capacity(src.len() + 24);
            out.push_str(&src[..ins]);
            out.push_str(&format!("        pixel_ui: {val},\n"));
            out.push_str(&src[ins..]);
            return out;
        }
    }
    src.to_string()
}

fn resume_media_on_orb(shared: &Arc<Mutex<SharedState>>) {
    let (ids, prev_mute) = {
        let mut g = shared.lock().unwrap();
        (
            std::mem::take(&mut g.paused_media_ids),
            g.fallback_prev_mute.take(),
        )
    };
    if !ids.is_empty() || prev_mute == Some(0) {
        thread::spawn(move || {
            if !ids.is_empty() {
                fast_lane::gsmtc_resume_sessions(&ids);
            }
            if prev_mute == Some(0) {
                fast_lane::mute_system_output_fallback(false);
            }
        });
    }
}

fn is_undisturbed_media_intent(user_text: &str) -> bool {
    let low = user_text.trim().to_lowercase();
    const UNDISTURBED: &[&str] = &[
        "play the movie",
        "play movie",
        "watch the movie",
        "watch movie",
        "resume the video",
        "resume video",
        "play the video",
        "play video",
        "play music",
        "unpause",
    ];
    UNDISTURBED.iter().any(|p| low.contains(p))
}

fn run_voice_enrollment(
    shared: &Arc<Mutex<SharedState>>,
    speaker: &Arc<VoiceSpeaker>,
    stop: &AtomicBool,
    level: &AtomicU32,
) -> String {
    let Some(base) = ensure_save_folder_interactive(speaker, stop, level) else {
        return "Cancelled voice enrollment because no save folder was chosen.".to_string();
    };
    let prompts = [
        "Please say: Hey Glass, learn my voice.",
        "Now say: Today is a great day to build something cool.",
        "Last one, say: Check my calendar and show me today's news.",
    ];
    let mut embeddings = Vec::new();
    for p in prompts {
        if stop.load(Ordering::Relaxed) {
            return "Voice enrollment cancelled.".to_string();
        }
        {
            let mut g = shared.lock().unwrap();
            g.display_text = p.to_string();
            g.text_dirty = true;
            g.mode = SessionMode::Speaking;
        }
        speaker.speak_streamed(p, stop, level, |_| {});
        if stop.load(Ordering::Relaxed) {
            return "Voice enrollment cancelled.".to_string();
        }
        {
            let mut g = shared.lock().unwrap();
            g.mode = SessionMode::Listening;
        }
        if let Some(pcm) = voice::record_phrase(stop, level, 8.0) {
            if let Some(emb) = voice_id::extract_embedding(&pcm) {
                embeddings.push(emb);
            }
        }
    }
    let Some(avg) = voice_id::average_embeddings(&embeddings) else {
        return "I couldn't capture enough clear speech. Please try saying learn my voice again.".to_string();
    };
    let mut vp = shared.lock().unwrap().voice_profile.clone();
    vp.embedding = avg;
    vp.voice_id_enabled = true;
    match voice_id::save_voice_profile(&base, &vp) {
        Ok(()) => {
            shared.lock().unwrap().voice_profile = vp;
            "Voice ID enrolled and enabled. Only your voice will activate and command me now.".to_string()
        }
        Err(e) => format!("Failed to save voice profile: {e}"),
    }
}

fn log_wake_event(line: &str) {
    use std::io::Write;
    let p = std::env::temp_dir().join("glass_assistant_rust_agy").join("wake.log");
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(p) {
        let now = chrono::Local::now().format("%H:%M:%S");
        let _ = writeln!(f, "[{now}] {line}");
    }
}

fn spawn_wake_word_thread(shared: &Arc<Mutex<SharedState>>) {
    let sh = Arc::clone(shared);
    thread::spawn(move || {
        log_wake_event("wake_listener_started");
        let dummy_stop = AtomicBool::new(false);
        let dummy_lvl = AtomicU32::new(0.0f32.to_bits());
        loop {
            let (enabled, is_idle, vp) = {
                let g = sh.lock().unwrap();
                (
                    g.voice_profile.wake_word_enabled,
                    g.mode == SessionMode::Idle,
                    g.voice_profile.clone(),
                )
            };
            if !enabled || !is_idle {
                thread::sleep(Duration::from_millis(180));
                continue;
            }
            // Idle audio is processed 100% locally (never sent to cloud, never stored)
            if let Some(pcm) = voice::record_phrase(&dummy_stop, &dummy_lvl, 6.0) {
                let still_ok = {
                    let g = sh.lock().unwrap();
                    g.voice_profile.wake_word_enabled && g.mode == SessionMode::Idle
                };
                if !still_ok {
                    continue;
                }
                let vid_ok = voice_id::matches_voiceprint(&pcm, &vp);
                if let Some(txt) = voice::transcribe_wake_offline(&pcm, &vp.wake_word) {
                    let ww_match = voice_id::match_wake_word(&txt, &vp.wake_word);
                    log_wake_event(&format!(
                        "heard=\"{txt}\" vid_ok={vid_ok} wake_match={}",
                        ww_match.is_some()
                    ));
                    if !vid_ok {
                        continue;
                    }
                    if let Some(trailing) = ww_match {
                        let (new_gen, new_stop) = {
                            let mut g = sh.lock().unwrap();
                            if g.mode != SessionMode::Idle || !g.voice_profile.wake_word_enabled {
                                continue;
                            }
                            g.stop_flag.store(true, Ordering::Relaxed);
                            let next_gen = g.session_gen.fetch_add(1, Ordering::SeqCst) + 1;
                            let st = Arc::new(AtomicBool::new(false));
                            g.stop_flag = Arc::clone(&st);
                            g.mode = SessionMode::Listening;
                            g.wake_orb_flash_until = Some(Instant::now() + Duration::from_millis(450));
                            g.wake_pending_cmd = if trailing.is_empty() {
                                None
                            } else {
                                Some(trailing)
                            };
                            (next_gen, st)
                        };
                        let sh_cl = Arc::clone(&sh);
                        thread::spawn(move || {
                            run_conversation_loop(
                                sh_cl,
                                new_gen,
                                new_stop,
                                String::new(),
                                String::new(),
                                String::new(),
                            )
                        });
                    }
                }
            } else {
                thread::sleep(Duration::from_millis(80));
            }
        }
    });
}

fn handle_check_mail(shared: &Arc<Mutex<SharedState>>) -> String {
    let base = profiles::get_user_data_dir();
    match secretary::fetch_unread_emails(base.as_deref(), 5) {
        Ok(mails) => {
            if mails.is_empty() {
                return "Your inbox has no unread or recent emails right now.".to_string();
            }
            let imp_cnt = mails.iter().filter(|m| m.important).count();
            let cards: Vec<secretary::NewsItem> = mails
                .iter()
                .map(|m| secretary::NewsItem {
                    title: m.subject.clone(),
                    source: if m.important {
                        format!("IMPORTANT · {}", m.sender)
                    } else {
                        m.sender.clone()
                    },
                    summary: m.gist.clone(),
                    link: "https://mail.google.com/".to_string(),
                    is_video: false,
                    thumb_rgb: None,
                })
                .collect();
            {
                let mut g = shared.lock().unwrap();
                g.news_items = cards;
                g.news_source_label = "Gmail".to_string();
                g.news_open = true;
                g.news_dirty = true;
            }
            let top = &mails[0];
            if imp_cnt > 0 {
                format!(
                    "You have {} recent emails, {} flagged important. Latest from {}: {}.",
                    mails.len(),
                    imp_cnt,
                    top.sender,
                    top.subject
                )
            } else {
                format!(
                    "You have {} recent emails. Latest from {}: {}.",
                    mails.len(),
                    top.sender,
                    top.subject
                )
            }
        }
        Err(e) if e == "not_connected" => {
            if let Some(dir) = base {
                let tpl = secretary::ensure_google_config_template(&dir);
                format!(
                    "Gmail isn't connected yet. Add your gmail_email and gmail_app_password to {} and I'll check it right away.",
                    tpl.display()
                )
            } else {
                "Gmail isn't connected yet. Save your customization folder first, then add your Gmail App Password in google_account.json.".to_string()
            }
        }
        Err(e) => e,
    }
}

fn handle_calendar_query(tomorrow: bool) -> String {
    let base = profiles::get_user_data_dir();
    let day_lbl = if tomorrow { "tomorrow" } else { "today" };
    match secretary::fetch_calendar_events(base.as_deref(), tomorrow) {
        Ok(evs) => {
            if evs.is_empty() {
                format!("Your calendar is clear {day_lbl}.")
            } else {
                let items: Vec<String> = evs
                    .iter()
                    .take(5)
                    .map(|e| format!("{} at {}", e.title, e.time_str))
                    .collect();
                format!("On your calendar {day_lbl}: {}.", items.join(", "))
            }
        }
        Err(e) if e == "not_connected" => {
            if let Some(dir) = base {
                let tpl = secretary::ensure_google_config_template(&dir);
                format!(
                    "Google Calendar isn't connected yet. Add your calendar_ics_url (Secret iCal address) to {}.",
                    tpl.display()
                )
            } else {
                "Google Calendar isn't connected yet. Add your calendar_ics_url in google_account.json inside your save folder.".to_string()
            }
        }
        Err(e) => e,
    }
}

fn spawn_news_fetch(shared: &Arc<Mutex<SharedState>>) {
    let sh = Arc::clone(shared);
    thread::spawn(move || {
        let (items, src_label) = secretary::fetch_today_news(8);
        let mut g = sh.lock().unwrap();
        if !items.is_empty() {
            g.news_items = items;
            g.news_source_label = src_label;
            g.news_open = true;
            g.news_dirty = true;
        }
    });
}

fn handle_secretary_json(
    raw_json: &str,
    speaker: &Arc<VoiceSpeaker>,
    stop: &AtomicBool,
    level: &AtomicU32,
) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(raw_json.trim()).ok()?;
    let op = v.get("op").and_then(|s| s.as_str()).unwrap_or("").trim();
    match op {
        "add_reminder" => {
            let text = v.get("text").and_then(|s| s.as_str()).unwrap_or("");
            let due = v.get("due").and_then(|s| s.as_str()).unwrap_or("today");
            let base = ensure_save_folder_interactive(speaker, stop, level)?;
            Some(secretary::add_reminder(&base, text, due).unwrap_or_else(|e| e))
        }
        "complete_reminder" => {
            let text = v.get("text").and_then(|s| s.as_str()).unwrap_or("");
            let Some(base) = profiles::get_user_data_dir() else {
                return Some("You have no reminders saved yet.".to_string());
            };
            Some(secretary::complete_reminder(&base, text).unwrap_or_else(|e| e))
        }
        "list_reminders" => Some(secretary::list_reminders_text(
            profiles::get_user_data_dir().as_deref(),
        )),
        "add_note" => {
            let text = v.get("text").and_then(|s| s.as_str()).unwrap_or("");
            let base = ensure_save_folder_interactive(speaker, stop, level)?;
            Some(secretary::add_note(&base, text).unwrap_or_else(|e| e))
        }
        "list_notes" => Some(secretary::list_notes_text(
            profiles::get_user_data_dir().as_deref(),
        )),
        "morning_briefing" => Some(secretary::build_morning_briefing(
            profiles::get_user_data_dir().as_deref(),
        )),
        "eod_recap" => Some(secretary::build_eod_recap(
            profiles::get_user_data_dir().as_deref(),
        )),
        _ => None,
    }
}

fn should_continue_conversation(
    reply: &str,
    actions: &[brain::BrainAction],
    expect_reply: bool,
    user_text: &str,
    end_conversation: bool,
    stay_awake: bool,
) -> bool {
    if end_conversation || fast_lane::is_end_intent(user_text) {
        return false;
    }
    if !stay_awake && is_undisturbed_media_intent(user_text) {
        return false;
    }
    if stay_awake || expect_reply || reply.trim_end().ends_with('?') {
        return true;
    }
    let low = reply.trim().to_lowercase();
    if actions.is_empty() && low != "stopped." && low != "done." {
        return true;
    }
    false
}

fn is_stale_or_stopped(session_gen: &AtomicU64, my_gen: u64, my_stop: &AtomicBool) -> bool {
    my_stop.load(Ordering::Relaxed) || session_gen.load(Ordering::SeqCst) != my_gen
}

fn clear_goal_state(shared: &Arc<Mutex<SharedState>>) {
    let mut g = shared.lock().unwrap();
    g.active_goal.clear();
    g.active_plan.clear();
    g.active_progress.clear();
    g.unfinished_goal.clear();
    g.unfinished_plan.clear();
}

fn run_conversation_loop(
    shared: Arc<Mutex<SharedState>>,
    my_gen: u64,
    my_stop: Arc<AtomicBool>,
    mut prev_goal: String,
    mut prev_plan: String,
    mut prev_progress: String,
) {
    let (brain, speaker, camera, audio_level, session_gen) = {
        let g = shared.lock().unwrap();
        (
            Arc::clone(&g.brain),
            Arc::clone(&g.speaker),
            Arc::clone(&g.camera),
            Arc::clone(&g.audio_level),
            Arc::clone(&g.session_gen),
        )
    };

    let mut follow_up = false;
    loop {
        if !follow_up {
            match fast_lane::gsmtc_pause_playing() {
                Some(ids) if !ids.is_empty() => {
                    let mut g = shared.lock().unwrap();
                    for id in ids {
                        if !g.paused_media_ids.contains(&id) {
                            g.paused_media_ids.push(id);
                        }
                    }
                    drop(g);
                    thread::sleep(Duration::from_millis(80));
                }
                Some(_) => {}
                None => {
                    if let Some(prev) = fast_lane::mute_system_output_fallback(true) {
                        shared.lock().unwrap().fallback_prev_mute = Some(prev);
                        if prev == 0 {
                            thread::sleep(Duration::from_millis(80));
                        }
                    }
                }
            }
        }
        {
            if is_stale_or_stopped(&session_gen, my_gen, &my_stop) {
                return;
            }
            let mut g = shared.lock().unwrap();
            g.mode = SessionMode::Listening;
            if !follow_up {
                g.title_text = "Glass Assistant".to_string();
                g.display_text = "Listening...".to_string();
                g.text_dirty = true;
                g.fade_at = None;
            }
        }

        let mut user_text = shared
            .lock()
            .unwrap()
            .wake_pending_cmd
            .take()
            .unwrap_or_default();
        if !user_text.is_empty() && !is_stale_or_stopped(&session_gen, my_gen, &my_stop) {
            let mut g = shared.lock().unwrap();
            g.title_text = user_text.clone();
            g.text_dirty = true;
        }
        let wait_s = if follow_up { 20.0 } else { 10.0 };
        let deadline = Instant::now() + Duration::from_secs_f32(wait_s);
        while user_text.is_empty() {
            let rem = deadline.saturating_duration_since(Instant::now()).as_secs_f32();
            if rem < 1.5 {
                break;
            }
            let samples = voice::record_phrase(&my_stop, &audio_level, rem);
            if my_stop.load(Ordering::Relaxed) {
                break;
            }
            if let Some(pcm) = samples {
                let vp = shared.lock().unwrap().voice_profile.clone();
                if !voice_id::matches_voiceprint(&pcm, &vp) {
                    // Ignore other speakers / TV when Voice ID is enrolled and enabled
                    continue;
                }
                if let Some(txt) = voice::transcribe_google(&pcm) {
                    user_text = txt;
                    if !is_stale_or_stopped(&session_gen, my_gen, &my_stop) {
                        let mut g = shared.lock().unwrap();
                        g.title_text = user_text.clone();
                        g.text_dirty = true;
                    }
                    break;
                }
            } else {
                break;
            }
        }

        if user_text.is_empty() || is_stale_or_stopped(&session_gen, my_gen, &my_stop) {
            if shared.lock().unwrap().session_gen.load(Ordering::SeqCst) == my_gen {
                apply_camera_privacy_on_idle(&camera);
                shared.lock().unwrap().mode = SessionMode::Idle;
            }
            return;
        }

        let mut actions_taken = Vec::new();
        let (reply, expect_reply, end_conv, stay_awake) =
            if let Some(outcome) = fast_lane::match_fast_lane(&user_text) {
                match outcome {
                    FastOutcome::StopImmediate => {
                        actions::release_all_holds();
                        if shared.lock().unwrap().session_gen.load(Ordering::SeqCst) == my_gen {
                            apply_camera_privacy_on_idle(&camera);
                            let mut g = shared.lock().unwrap();
                            g.display_text = "Stopped.".to_string();
                            g.text_dirty = true;
                            g.mode = SessionMode::Idle;
                        }
                        return;
                    }
                    FastOutcome::Reply {
                        text,
                        end_conversation,
                        expect_reply,
                    } => (text, expect_reply, end_conversation, expect_reply && !end_conversation),
                    FastOutcome::Actions { text, actions } => {
                        actions::run_actions(&actions, Some(&my_stop));
                        actions_taken = actions;
                        (text, false, false, false)
                    }
                    FastOutcome::ShowNews => {
                        spawn_news_fetch(&shared);
                        (
                            "Summoning today's news widgets. Click any card to open it, or tell me to close them.".to_string(),
                            true,
                            false,
                            true,
                        )
                    }
                    FastOutcome::CloseNews => {
                        let mut g = shared.lock().unwrap();
                        g.news_open = false;
                        g.news_dirty = true;
                        ("Closing the news widgets.".to_string(), true, false, true)
                    }
                    FastOutcome::MorningBriefing => (
                        secretary::build_morning_briefing(
                            profiles::get_user_data_dir().as_deref(),
                        ),
                        true,
                        false,
                        true,
                    ),
                    FastOutcome::EodRecap => (
                        secretary::build_eod_recap(profiles::get_user_data_dir().as_deref()),
                        true,
                        false,
                        true,
                    ),
                    FastOutcome::ListReminders => (
                        secretary::list_reminders_text(profiles::get_user_data_dir().as_deref()),
                        true,
                        false,
                        true,
                    ),
                    FastOutcome::ListNotes => (
                        secretary::list_notes_text(profiles::get_user_data_dir().as_deref()),
                        true,
                        false,
                        true,
                    ),
                    FastOutcome::CheckMail => (handle_check_mail(&shared), true, false, true),
                    FastOutcome::CalendarToday => (handle_calendar_query(false), true, false, true),
                    FastOutcome::CalendarTomorrow => {
                        (handle_calendar_query(true), true, false, true)
                    }
                    FastOutcome::EnableWakeWord => {
                        let mut vp = shared.lock().unwrap().voice_profile.clone();
                        vp.wake_word_enabled = true;
                        if let Some(base) = profiles::get_user_data_dir() {
                            let _ = voice_id::save_voice_profile(&base, &vp);
                        }
                        let ww = vp.wake_word.clone();
                        shared.lock().unwrap().voice_profile = vp;
                        (
                            format!("Wake word enabled. Say Hey {ww} anytime to wake me."),
                            true,
                            false,
                            true,
                        )
                    }
                    FastOutcome::DisableWakeWord => {
                        let mut vp = shared.lock().unwrap().voice_profile.clone();
                        vp.wake_word_enabled = false;
                        if let Some(base) = profiles::get_user_data_dir() {
                            let _ = voice_id::save_voice_profile(&base, &vp);
                        }
                        shared.lock().unwrap().voice_profile = vp;
                        (
                            "Wake word disabled and idle mic muted. Press F8 whenever you want me.".to_string(),
                            false,
                            true,
                            false,
                        )
                    }
                    FastOutcome::LearnVoice => {
                        let msg = run_voice_enrollment(&shared, &speaker, &my_stop, &audio_level);
                        (msg, true, false, true)
                    }
                    FastOutcome::ForgetVoice => {
                        if let Some(base) = profiles::get_user_data_dir() {
                            let _ = voice_id::delete_voiceprint(&base);
                        }
                        let mut g = shared.lock().unwrap();
                        g.voice_profile.voice_id_enabled = false;
                        g.voice_profile.embedding.clear();
                        (
                            "Voiceprint deleted and Voice ID disabled. Anyone can command me now.".to_string(),
                            true,
                            false,
                            true,
                        )
                    }
                }
            } else if shared.lock().unwrap().pending_email_draft.is_some() {
                let draft = shared.lock().unwrap().pending_email_draft.take().unwrap();
                let cleaned = fast_lane::clean_phrase(&user_text);
                if matches!(
                    cleaned.as_str(),
                    "yes" | "yes send" | "yes send it" | "send it" | "send" | "confirm" | "do it"
                ) {
                    if let Some(base) = profiles::get_user_data_dir() {
                        let msg = secretary::send_gmail(&base, &draft.to, &draft.subject, &draft.body)
                            .unwrap_or_else(|e| e);
                        (msg, true, false, true)
                    } else {
                        (
                            "Gmail isn't connected yet, so I couldn't send that draft.".to_string(),
                            true,
                            false,
                            true,
                        )
                    }
                } else {
                    (
                        "Okay, I did not send that email.".to_string(),
                        true,
                        false,
                        true,
                    )
                }
            } else if shared.lock().unwrap().pending_save_profile {
                let cur_src = {
                    let mut g = shared.lock().unwrap();
                    g.pending_save_profile = false;
                    g.current_ui_src.clone()
                };
                if fast_lane::is_end_intent(&user_text) {
                    ("Cancelled saving that profile.".to_string(), false, false, false)
                } else if let Some(base) =
                    ensure_save_folder_interactive(&speaker, &my_stop, &audio_level)
                {
                    match profiles::save_profile(&base, &user_text, &cur_src) {
                        Ok(saved_name) => (format!("Saved profile as {saved_name}."), true, false, true),
                        Err(e) => (format!("Could not save profile: {e}"), false, false, true),
                    }
                } else {
                    ("Cancelled — I didn't save that profile.".to_string(), false, false, false)
                }
            } else if let Some((new_mode, msg)) = detect_screen_mode_voice(&user_text) {
                shared.lock().unwrap().screen_mode = new_mode;
                (msg.to_string(), true, false, true)
            } else if let Some((enable_px, msg)) = detect_ui_mode_voice(&user_text) {
                let cur_src = shared.lock().unwrap().current_ui_src.clone();
                let updated = set_pixel_ui_in_source(&cur_src, enable_px);
                if UiProgram::compile_and_validate(&updated).is_ok() {
                    if let Some(base) = profiles::get_user_data_dir() {
                        let _ = profiles::save_working_customization(&base, &updated, &user_text);
                    }
                    let mut g = shared.lock().unwrap();
                    g.current_ui_src = updated.clone();
                    g.pending_ui_src = Some(updated);
                    (msg.to_string(), true, false, true)
                } else {
                    ("Could not switch UI mode right now.".to_string(), true, false, true)
                }
            } else {
                const MAX_AGENT_STEPS: usize = 8;
                let screen_mode = shared.lock().unwrap().screen_mode;
                let mut active_plan = String::new();
                let mut last_step_summary = std::mem::take(&mut prev_progress);
                let mut force_screen = false;
                let mut final_tuple = (String::from("Done."), false, false, false);
                let effective_goal = if !prev_goal.is_empty() {
                    format!("{prev_goal}; {user_text}")
                } else {
                    user_text.clone()
                };

                if !camera.is_active() && brain::needs_camera_for_question(&user_text) {
                    let _ = camera.start();
                    thread::sleep(Duration::from_millis(120));
                }

                for step in 0..MAX_AGENT_STEPS {
                    if is_stale_or_stopped(&session_gen, my_gen, &my_stop) {
                        actions::release_all_holds();
                        if shared.lock().unwrap().session_gen.load(Ordering::SeqCst) == my_gen {
                            apply_camera_privacy_on_idle(&camera);
                            shared.lock().unwrap().mode = SessionMode::Idle;
                        }
                        return;
                    }
                    {
                        let mut g = shared.lock().unwrap();
                        g.mode = SessionMode::Thinking;
                        g.display_text = if step == 0 {
                            "Thinking...".to_string()
                        } else {
                            format!("Step {}...", step + 1)
                        };
                        g.text_dirty = true;
                        g.fade_at = None;
                    }

                    let cam_file = if camera.is_active() {
                        let p = brain.runtime_dir().join("cam_frame.jpg");
                        if camera.capture_jpeg(&p) {
                            Some("cam_frame.jpg")
                        } else {
                            None
                        }
                    } else {
                        None
                    };

                    let (cur_ui_src, prof_ctx) = {
                        let mut g = shared.lock().unwrap();
                        g.active_goal = effective_goal.clone();
                        let sec_ctx = secretary::secretary_context_for_brain(
                            profiles::get_user_data_dir().as_deref(),
                        );
                        (
                            g.current_ui_src.clone(),
                            format!("{}\n{}", profiles::list_profiles_text(), sec_ctx),
                        )
                    };
                    let res = brain.ask(
                        &user_text,
                        screen_mode,
                        &last_step_summary,
                        &active_plan,
                        &prev_goal,
                        &prev_plan,
                        force_screen,
                        camera.is_active(),
                        cam_file,
                        &cur_ui_src,
                        &prof_ctx,
                        Some(&my_stop),
                    );
                    if is_stale_or_stopped(&session_gen, my_gen, &my_stop) {
                        actions::release_all_holds();
                        return;
                    }
                    prev_goal.clear();
                    prev_plan.clear();
                    {
                        let mut g = shared.lock().unwrap();
                        g.active_plan = res.goal_plan.clone();
                        if res.done {
                            g.unfinished_goal.clear();
                            g.unfinished_plan.clear();
                        } else {
                            g.unfinished_goal = effective_goal.clone();
                            g.unfinished_plan = res.goal_plan.clone();
                        }
                    }

                    if res.camera_on && !camera.is_active() {
                        let _ = camera.start();
                    }
                    if res.camera_off && camera.is_active() {
                        camera.stop();
                    }
                    if res.keep_camera_on && camera.is_active() {
                        camera.set_keep_camera_on(true);
                    }
                    camera.set_point_marker(res.point_x_1000, res.point_y_1000);
                    if res.highlight_clear.eq_ignore_ascii_case("all") {
                        camera.clear_highlights();
                    }
                    if !res.highlight_add.trim().is_empty() {
                        camera.add_highlight_json(&res.highlight_add);
                    }

                    let mut reply_text = res.reply;
                    let mut force_expect_reply = res.expect_reply;
                    if !res.code_edits.is_empty() {
                        match apply_or_repair_ui_edits(
                            &brain,
                            &user_text,
                            &res.code_edits,
                            reply_text,
                            &cur_ui_src,
                            screen_mode,
                            camera.is_active(),
                            cam_file,
                            Some(&my_stop),
                        ) {
                            Ok((new_prog, repaired_reply)) => {
                                if let Some(base) = ensure_save_folder_interactive(
                                    &speaker,
                                    &my_stop,
                                    &audio_level,
                                ) {
                                    let _ = profiles::save_working_customization(
                                        &base,
                                        &new_prog.src,
                                        &user_text,
                                    );
                                    reply_text = repaired_reply;
                                    let mut g = shared.lock().unwrap();
                                    g.post_speech_fade_ms = new_prog.config.post_speech_fade_ms;
                                    g.current_ui_src = new_prog.src.clone();
                                    g.pending_ui_src = Some(new_prog.src);
                                } else {
                                    reply_text =
                                        "Cancelled — I didn't save that customization.".to_string();
                                }
                            }
                            Err(plain_err) => {
                                reply_text = plain_err;
                            }
                        }
                    }

                    if res.reset_to_default {
                        let (def_src, msg) = profiles::reset_to_default();
                        let mut g = shared.lock().unwrap();
                        g.current_ui_src = def_src.clone();
                        g.pending_ui_src = Some(def_src);
                        reply_text = msg;
                    } else if !res.profile_action.trim().is_empty() {
                        if let Ok(spec) =
                            serde_json::from_str::<profiles::ProfileActionSpec>(res.profile_action.trim())
                        {
                            match spec.action.trim().to_lowercase().as_str() {
                                "save" => {
                                    if spec.name.trim().is_empty() {
                                        shared.lock().unwrap().pending_save_profile = true;
                                        reply_text = "What would you like to name this profile?".to_string();
                                        force_expect_reply = true;
                                    } else if let Some(base) = ensure_save_folder_interactive(
                                        &speaker,
                                        &my_stop,
                                        &audio_level,
                                    ) {
                                        let cur = shared.lock().unwrap().current_ui_src.clone();
                                        match profiles::save_profile(&base, &spec.name, &cur) {
                                            Ok(n) => reply_text = format!("Saved profile as {n}."),
                                            Err(e) => reply_text = format!("Could not save profile: {e}"),
                                        }
                                    } else {
                                        reply_text = "Cancelled — I didn't save that profile.".to_string();
                                    }
                                }
                                "discard" => {
                                    let (src, msg) = profiles::discard_unsaved();
                                    let mut g = shared.lock().unwrap();
                                    g.current_ui_src = src.clone();
                                    g.pending_ui_src = Some(src);
                                    reply_text = msg;
                                }
                                "switch" => match profiles::switch_profile(&spec.name) {
                                    Ok((src, msg)) => {
                                        let mut g = shared.lock().unwrap();
                                        g.current_ui_src = src.clone();
                                        g.pending_ui_src = Some(src);
                                        reply_text = msg;
                                    }
                                    Err(msg) => reply_text = msg,
                                },
                                "list" => {
                                    reply_text = profiles::list_profiles_text();
                                }
                                "move_save_dir" => {
                                    speaker.speak_streamed(
                                        "Where should I move your customizations? Please pick a folder.",
                                        &my_stop,
                                        &audio_level,
                                        |_| {},
                                    );
                                    if let Some(new_dir) = profiles::prompt_folder_picker(
                                        "Where should I move your customizations?",
                                    ) {
                                        reply_text = profiles::move_save_location(&new_dir)
                                            .unwrap_or_else(|e| e);
                                    } else {
                                        reply_text = "Cancelled — kept your current save location.".to_string();
                                    }
                                }
                                _ => {}
                            }
                        }
                    }

                    match res.news_action.trim().to_lowercase().as_str() {
                        "show" => {
                            spawn_news_fetch(&shared);
                        }
                        "close" => {
                            let mut g = shared.lock().unwrap();
                            g.news_open = false;
                            g.news_dirty = true;
                        }
                        _ => {}
                    }
                    if !res.secretary_action.trim().is_empty() {
                        if let Some(sec_reply) = handle_secretary_json(
                            &res.secretary_action,
                            &speaker,
                            &my_stop,
                            &audio_level,
                        ) {
                            reply_text = sec_reply;
                        }
                    }
                    match res.mail_action.trim().to_lowercase().as_str() {
                        "check" => {
                            reply_text = handle_check_mail(&shared);
                        }
                        "draft" => {
                            if let Ok(v) = serde_json::from_str::<serde_json::Value>(res.mail_draft.trim()) {
                                let to = v.get("to").and_then(|s| s.as_str()).unwrap_or("").to_string();
                                let subject = v.get("subject").and_then(|s| s.as_str()).unwrap_or("").to_string();
                                let body = v.get("body").and_then(|s| s.as_str()).unwrap_or("").to_string();
                                if !to.is_empty() && !body.is_empty() {
                                    shared.lock().unwrap().pending_email_draft = Some(EmailDraft {
                                        to: to.clone(),
                                        subject: subject.clone(),
                                        body: body.clone(),
                                    });
                                    reply_text = format!(
                                        "Draft to {to}, subject {subject}: {body}. Should I send this?"
                                    );
                                    force_expect_reply = true;
                                }
                            }
                        }
                        _ => {}
                    }
                    match res.calendar_action.trim().to_lowercase().as_str() {
                        "today" => reply_text = handle_calendar_query(false),
                        "tomorrow" => reply_text = handle_calendar_query(true),
                        _ => {}
                    }

                    if !res.goal_plan.is_empty() {
                        active_plan = res.goal_plan.clone();
                    }
                    let mut action_failed = false;
                    if !res.actions.is_empty() {
                        last_step_summary =
                            actions::run_actions(&res.actions, Some(&my_stop)).join("; ");
                        actions_taken.extend(res.actions.clone());
                        action_failed = last_step_summary.contains("Failed")
                            || last_step_summary.contains("Could not");
                        let mut g = shared.lock().unwrap();
                        if !g.active_progress.is_empty() {
                            g.active_progress.push_str("; ");
                        }
                        g.active_progress.push_str(&last_step_summary);
                    }
                    final_tuple = (
                        reply_text,
                        force_expect_reply,
                        res.end_conversation,
                        res.stay_awake || action_failed,
                    );
                    if (!action_failed && res.done)
                        || res.actions.is_empty()
                        || res.end_conversation
                        || step + 1 >= MAX_AGENT_STEPS
                    {
                        break;
                    }
                    force_screen = true;
                    thread::sleep(Duration::from_millis(250));
                }
                final_tuple
            };

        if is_stale_or_stopped(&session_gen, my_gen, &my_stop) {
            if shared.lock().unwrap().session_gen.load(Ordering::SeqCst) == my_gen {
                apply_camera_privacy_on_idle(&camera);
                shared.lock().unwrap().mode = SessionMode::Idle;
            }
            return;
        }

        // Streamed TTS + exact word-by-word text sync (reveals word 1 when audio starts playing)
        let words: Vec<String> = reply.split_whitespace().map(|s| s.to_string()).collect();
        let mut last_count = 0usize;
        {
            let mut g = shared.lock().unwrap();
            g.mode = SessionMode::Speaking;
            g.fade_at = None;
        }

        speaker.speak_streamed(&reply, &my_stop, &audio_level, |p| {
            if is_stale_or_stopped(&session_gen, my_gen, &my_stop) || words.is_empty() {
                return;
            }
            let count = ((p * words.len() as f32).ceil() as usize).clamp(1, words.len());
            if count > last_count {
                last_count = count;
                let chunk = words[..count].join(" ");
                let mut g = shared.lock().unwrap();
                g.display_text = chunk;
                g.text_dirty = true;
            }
        });

        {
            let mut g = shared.lock().unwrap();
            if my_stop.load(Ordering::Relaxed)
                || g.session_gen.load(Ordering::SeqCst) != my_gen
            {
                if g.session_gen.load(Ordering::SeqCst) == my_gen {
                    drop(g);
                    apply_camera_privacy_on_idle(&camera);
                    shared.lock().unwrap().mode = SessionMode::Idle;
                }
                return;
            }
            g.display_text = reply.clone();
            g.text_dirty = true;
            g.fade_at = Some(Instant::now() + Duration::from_millis(g.post_speech_fade_ms));
        }

        if should_continue_conversation(
            &reply,
            &actions_taken,
            expect_reply,
            &user_text,
            end_conv,
            stay_awake,
        ) {
            follow_up = true;
            thread::sleep(Duration::from_millis(250));
            continue;
        }
        apply_camera_privacy_on_idle(&camera);
        clear_goal_state(&shared);
        let mut g = shared.lock().unwrap();
        g.mode = SessionMode::Idle;
        return;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AnimMode {
    Idle,
    DotFadeOut,
    WrapIn,
    Active,
    UnwrapOut,
    DotFadeIn,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BufKind {
    None,
    Dot,
    Full,
    Partial,
}

struct TextRasterizer {
    hdc: HDC,
    hbmp: HBITMAP,
    old_bmp: HGDIOBJ,
    hfont: HFONT,
    old_font: HGDIOBJ,
    bits: *mut u8,
    samp_dc: HDC,
    samp_bmp: HBITMAP,
    samp_old: HGDIOBJ,
    samp_bits: *mut u8,
}

impl TextRasterizer {
    fn new(hdc_scr: HDC, font_name: &str, font_px: i32) -> Self {
        unsafe {
            let hdc = CreateCompatibleDC(hdc_scr);
            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: TEXT_BOX_W,
                biHeight: -TEXT_BOX_H,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            let mut bits: *mut c_void = null_mut();
            let hbmp = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            let old_bmp = SelectObject(hdc, hbmp as HGDIOBJ);

            let face = to_wide(font_name);
            let hfont = CreateFontW(
                -font_px,
                0,
                0,
                0,
                FW_BOLD as i32,
                0,
                0,
                0,
                0,
                0,
                0,
                CLEARTYPE_QUALITY as u32,
                0,
                face.as_ptr(),
            );
            let old_font = SelectObject(hdc, hfont as HGDIOBJ);
            SetBkMode(hdc, TRANSPARENT as i32);
            SetTextColor(hdc, 0x00FF_FFFF);

            let samp_dc = CreateCompatibleDC(hdc_scr);
            let mut sbmi: BITMAPINFO = std::mem::zeroed();
            sbmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: 460,
                biHeight: -85,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            let mut sbits: *mut c_void = null_mut();
            let samp_bmp = CreateDIBSection(samp_dc, &sbmi, DIB_RGB_COLORS, &mut sbits, null_mut(), 0);
            let samp_old = SelectObject(samp_dc, samp_bmp as HGDIOBJ);

            Self {
                hdc,
                hbmp,
                old_bmp,
                hfont,
                old_font,
                bits: bits as *mut u8,
                samp_dc,
                samp_bmp,
                samp_old,
                samp_bits: sbits as *mut u8,
            }
        }
    }

    fn sample_bg_luminance(&self, hdc_scr: HDC, x: i32, y: i32) -> f32 {
        unsafe {
            BitBlt(self.samp_dc, 0, 0, 460, 85, hdc_scr, x, y, SRCCOPY);
            let slice = std::slice::from_raw_parts(self.samp_bits, 460 * 85 * 4);
            let mut sum = 0.0f32;
            let mut count = 0u32;
            for py in (0..85usize).step_by(4) {
                for px_x in (0..460usize).step_by(4) {
                    let i = (py * 460 + px_x) * 4;
                    sum += 0.299 * (slice[i + 2] as f32)
                        + 0.587 * (slice[i + 1] as f32)
                        + 0.114 * (slice[i] as f32);
                    count += 1;
                }
            }
            if count == 0 { 40.0 } else { sum / count as f32 }
        }
    }

    fn rasterize_mask(&self, text: &str) -> (Vec<u8>, i32) {
        let total = (TEXT_BOX_W * TEXT_BOX_H) as usize;
        unsafe {
            std::ptr::write_bytes(self.bits, 0, total * 4);
            if text.is_empty() {
                return (Vec::new(), 0);
            }
            let mut wide: Vec<u16> = text.encode_utf16().collect();
            let mut rc = RECT {
                left: 2,
                top: 2,
                right: TEXT_BOX_W - 2,
                bottom: TEXT_BOX_H - 2,
            };
            let drawn_h = DrawTextW(
                self.hdc,
                wide.as_mut_ptr(),
                wide.len() as i32,
                &mut rc,
                DT_LEFT | DT_TOP | DT_WORDBREAK | DT_NOPREFIX,
            );
            let used_h = (drawn_h + 4).clamp(1, TEXT_BOX_H);
            let used_px = (used_h * TEXT_BOX_W) as usize;
            let raw = std::slice::from_raw_parts(self.bits, used_px * 4);
            let mut mask = Vec::with_capacity(used_px);
            for px in raw.chunks_exact(4) {
                mask.push(px[0].max(px[1]).max(px[2]));
            }
            (mask, used_h)
        }
    }

    fn destroy(&mut self) {
        unsafe {
            SelectObject(self.hdc, self.old_font);
            DeleteObject(self.hfont as HGDIOBJ);
            SelectObject(self.hdc, self.old_bmp);
            DeleteObject(self.hbmp as HGDIOBJ);
            DeleteDC(self.hdc);
            SelectObject(self.samp_dc, self.samp_old);
            DeleteObject(self.samp_bmp as HGDIOBJ);
            DeleteDC(self.samp_dc);
        }
    }
}

#[derive(Clone)]
struct Particle {
    home_x: f32,
    home_y: f32,
    inward_nx: f32,
    inward_ny: f32,
    prog: f32,
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    alpha: f32,
    base_alpha: f32,
    radius: f32,
    halo_r: f32,
    core_mix: f32,
    phase: f32,
    freq: f32,
    drift_amp: f32,
    active: bool,
}

struct ParticleFrame {
    particles: Vec<Particle>,
    disp_cache: Vec<[f32; 2]>,
    prev_activity: f32,
}

impl ParticleFrame {
    fn hash01(mut n: u32) -> f32 {
        n ^= n << 13;
        n ^= n >> 17;
        n ^= n << 5;
        (n & 0x00FF_FFFF) as f32 / 16_777_215.0
    }

    fn push_dot(
        particles: &mut Vec<Particle>,
        hx: f32,
        hy: f32,
        nx: f32,
        ny: f32,
        row: i32,
        rows: i32,
        wf: f32,
        hf: f32,
        denom: f32,
    ) {
        let t = (row as f32 / (rows - 1).max(1) as f32).clamp(0.0, 1.0);
        let inv_t = 1.0 - t;
        let prog = ((wf - hx) + (hf - hy)).clamp(0.0, denom) / denom;
        let seed = ((hx as u32).wrapping_mul(73856093)) ^ ((hy as u32).wrapping_mul(19349663));
        let h1 = Self::hash01(seed ^ 0x9E37_79B9);
        let h2 = Self::hash01(seed.wrapping_add(17));

        // Continuous smoothstep + exponential gradient across the entire band (no row step jumps)
        let s = inv_t * inv_t * (3.0 - 2.0 * inv_t);
        let exp_fall = inv_t.powf(2.2);
        let radius = 0.65 + 0.80 * s;
        let halo_r = 2.6 + 4.9 * inv_t.powf(1.8);
        let base_alpha = (0.035 + 0.965 * exp_fall) * (0.92 + 0.08 * h1);
        let core_mix = inv_t.powf(1.65);
        let phase = h2 * std::f32::consts::TAU;
        particles.push(Particle {
            home_x: hx,
            home_y: hy,
            inward_nx: nx,
            inward_ny: ny,
            prog,
            x: hx,
            y: hy,
            vx: 0.0,
            vy: 0.0,
            alpha: 0.0,
            base_alpha,
            radius,
            halo_r,
            core_mix,
            phase,
            freq: 1.3 + h1 * 1.4,
            drift_amp: if row == 0 { 0.75 } else { 1.15 },
            active: false,
        });
    }

    fn new(w: i32, h: i32, cfg: &UiConfig) -> Self {
        let wf = (w - 1).max(1) as f32;
        let hf = (h - 1).max(1) as f32;
        let denom = (wf + hf).max(1.0);
        let margin = 3.0f32;
        let step = 5.0f32;
        let band = ((wf.min(hf)) * cfg.glow_reach_ratio * 1.30).clamp(56.0, 88.0);
        let rows = ((band / step).round() as i32).clamp(11, 18);
        let mut particles = Vec::with_capacity(14000);

        let x_span = (wf - 2.0 * margin).max(step);
        let nx_cols = (x_span / step).round().max(2.0) as i32;
        let dx = x_span / nx_cols as f32;

        let y_span = (hf - 2.0 * margin).max(step);
        let ny_rows_full = (y_span / step).round().max(2.0) as i32;
        let dy = y_span / ny_rows_full as f32;

        // One unified grid around all 4 edges & corners so corners are seamlessly connected
        for r in 0..=ny_rows_full {
            let hy = margin + r as f32 * dy;
            let dist_y = r.min(ny_rows_full - r);
            for c in 0..=nx_cols {
                let dist_x = c.min(nx_cols - c);
                let layer = dist_x.min(dist_y);
                if layer >= rows {
                    continue;
                }
                let hx = margin + c as f32 * dx;
                let nx = if c < rows {
                    1.0
                } else if c > nx_cols - rows {
                    -1.0
                } else {
                    0.0
                };
                let ny = if r < rows {
                    1.0
                } else if r > ny_rows_full - rows {
                    -1.0
                } else {
                    0.0
                };
                Self::push_dot(&mut particles, hx, hy, nx, ny, layer, rows, wf, hf, denom);
            }
        }

        let disp_cache = vec![[0.0f32; 2]; particles.len()];
        Self {
            particles,
            disp_cache,
            prev_activity: 1.0,
        }
    }

    fn reset(&mut self) {
        self.prev_activity = 1.0;
        for d in &mut self.disp_cache {
            *d = [0.0, 0.0];
        }
        for p in &mut self.particles {
            p.active = false;
            p.alpha = 0.0;
            p.x = p.home_x;
            p.y = p.home_y;
            p.vx = 0.0;
            p.vy = 0.0;
        }
    }

    fn step(
        &mut self,
        dt: f32,
        time_s: f32,
        head: f32,
        wrapping_in: bool,
        unwrapping: bool,
        activity: f32,
    ) {
        // Underdamped jelly spring: overshoots & wobbles before settling
        let stiffness = 145.0f32;
        let damping = 6.2f32;
        let couple_k = 46.0f32;

        let pulse_kick = (activity - self.prev_activity).max(0.0);
        self.prev_activity = activity;

        let len = self.particles.len();
        for (i, p) in self.particles.iter().enumerate() {
            self.disp_cache[i] = if p.active {
                [p.x - p.home_x, p.y - p.home_y]
            } else {
                [0.0, 0.0]
            };
        }

        for (i, p) in self.particles.iter_mut().enumerate() {
            let should_live = if unwrapping {
                p.prog <= head
            } else if wrapping_in {
                p.prog <= head
            } else {
                true
            };

            if should_live && !p.active {
                p.active = true;
                let scatter = (p.phase.sin()) * 16.0;
                p.x = p.home_x + p.inward_nx * (11.0 + scatter.abs()) - p.inward_ny * scatter * 0.6;
                p.y = p.home_y + p.inward_ny * (11.0 + scatter.abs()) + p.inward_nx * scatter * 0.6;
                p.vx = p.inward_nx * 46.0 + p.phase.cos() * 26.0;
                p.vy = p.inward_ny * 46.0 + p.phase.sin() * 26.0;
            }

            if should_live {
                p.alpha = (p.alpha + dt * 6.5).min(1.0);
                let wave = (p.prog * 18.0 - time_s * 3.0).sin() * 0.65;
                let amp = p.drift_amp * activity;
                let drift_x = (time_s * p.freq + p.phase).sin() * amp + p.inward_nx * wave * activity;
                let drift_y = (time_s * p.freq * 1.19 + p.phase * 1.3).cos() * amp + p.inward_ny * wave * activity;
                let tx = p.home_x + drift_x;
                let ty = p.home_y + drift_y;

                // Neighbour jelly coupling across adjacent dots
                let prev_d = if i > 0 { self.disp_cache[i - 1] } else { [0.0, 0.0] };
                let next_d = if i + 1 < len { self.disp_cache[i + 1] } else { [0.0, 0.0] };
                let my_dx = self.disp_cache[i][0];
                let my_dy = self.disp_cache[i][1];
                let couple_x = couple_k * ((prev_d[0] + next_d[0]) * 0.5 - my_dx);
                let couple_y = couple_k * ((prev_d[1] + next_d[1]) * 0.5 - my_dy);

                if pulse_kick > 0.06 {
                    let kick = pulse_kick * 55.0 * (0.6 + 0.4 * (p.prog * 12.0 - time_s * 4.0).sin().abs());
                    p.vx += p.inward_nx * kick;
                    p.vy += p.inward_ny * kick;
                }

                let ax = stiffness * (tx - p.x) - damping * p.vx + couple_x;
                let ay = stiffness * (ty - p.y) - damping * p.vy + couple_y;
                p.vx += ax * dt;
                p.vy += ay * dt;
                p.x += p.vx * dt;
                p.y += p.vy * dt;
            } else if p.active {
                p.alpha = (p.alpha - dt * 7.5).max(0.0);
                p.vx += (p.inward_nx * 35.0) * dt;
                p.vy += (p.inward_ny * 35.0) * dt;
                p.x += p.vx * dt;
                p.y += p.vy * dt;
                if p.alpha <= 0.005 {
                    p.active = false;
                }
            }
        }
    }

    fn render(&self, dst: &mut [u8], w: i32, h: i32, cfg: &UiConfig, intensity: f32, time_s: f32) {
        if !cfg.glow_enabled {
            return;
        }
        let [gr, gg, gb] = cfg.glow_rgb;
        // Saturated golden halo color so it reads clearly on both dark and white backgrounds
        let halo_r_col = gr.clamp(0.0, 255.0);
        let halo_g_col = (gg * 0.92).clamp(0.0, 255.0);
        let halo_b_col = (gb * 0.52).clamp(0.0, 255.0);
        let inten = intensity.clamp(0.0, 1.0);

        for p in &self.particles {
            if !p.active || p.alpha <= 0.005 {
                continue;
            }
            let wave_sin = (p.prog * 14.0 - time_s * 3.2).sin();
            let travel_wave = 0.82 + 0.18 * wave_sin;
            let shimmer = 0.90 + 0.10 * (time_s * p.freq * 1.4 + p.phase).sin();
            let a = (p.base_alpha * p.alpha * inten * travel_wave * shimmer).clamp(0.0, 1.0);
            if a <= 0.005 {
                continue;
            }
            let wave_mix = (p.core_mix + 0.10 * (0.5 + 0.5 * wave_sin) * p.core_mix).clamp(0.0, 1.0);
            let core_r_col = (gr + (255.0 - gr) * wave_mix).clamp(0.0, 255.0);
            let core_g_col = (gg + (246.0 - gg) * wave_mix).clamp(0.0, 255.0);
            let core_b_col = (gb + (200.0 - gb) * wave_mix).clamp(0.0, 255.0);

            let speed = p.vx.hypot(p.vy);
            let use_squash = speed > 6.0;
            let (ux, uy, inv_stretch, inv_squash, max_r) = if use_squash {
                let stretch = 1.0 + (speed * 0.005).clamp(0.0, 0.55);
                (
                    p.vx / speed,
                    p.vy / speed,
                    1.0 / stretch,
                    stretch.sqrt(),
                    p.halo_r * stretch,
                )
            } else {
                (1.0, 0.0, 1.0, 1.0, p.halo_r)
            };

            let halo_sq = p.halo_r * p.halo_r;
            let inv_halo_r = 1.0 / p.halo_r.max(0.5);
            let pad = (max_r + 0.5).ceil() as i32;
            let x0 = (p.x.floor() as i32 - pad).max(0);
            let x1 = (p.x.ceil() as i32 + pad).min(w - 1);
            let y0 = (p.y.floor() as i32 - pad).max(0);
            let y1 = (p.y.ceil() as i32 + pad).min(h - 1);

            for py in y0..=y1 {
                let dy = (py as f32 + 0.5) - p.y;
                let dy2 = dy * dy;
                for px in x0..=x1 {
                    let dx = (px as f32 + 0.5) - p.x;
                    let d2 = if use_squash {
                        let along = (dx * ux + dy * uy) * inv_stretch;
                        let perp = (-dx * uy + dy * ux) * inv_squash;
                        along * along + perp * perp
                    } else {
                        dx * dx + dy2
                    };
                    if d2 >= halo_sq {
                        continue;
                    }
                    let dist = d2.sqrt();
                    let core_a = (0.5 - (dist - p.radius) / 0.75).clamp(0.0, 1.0);
                    let halo_t = (1.0 - dist * inv_halo_r).clamp(0.0, 1.0);
                    let halo_s = halo_t * halo_t * (3.0 - 2.0 * halo_t);
                    let halo_a = halo_s * halo_t * 0.50;
                    let total_pa = (core_a.max(halo_a) * a).clamp(0.0, 1.0);
                    if total_pa <= 0.003 {
                        continue;
                    }

                    // Additive light summation in premultiplied BGRA (clamped to new_a for ULW_ALPHA)
                    let c_w = core_a * a;
                    let h_w = halo_a * a * (1.0 - core_a);
                    let add_r = core_r_col * c_w + halo_r_col * h_w;
                    let add_g = core_g_col * c_w + halo_g_col * h_w;
                    let add_b = core_b_col * c_w + halo_b_col * h_w;

                    let idx = ((py * w + px) as usize) * 4;
                    let cur_a = dst[idx + 3] as f32;
                    let new_a = (cur_a + total_pa * 255.0 * (1.0 - (cur_a / 255.0) * 0.35)).min(255.0);
                    dst[idx] = (dst[idx] as f32 + add_b).min(new_a) as u8;
                    dst[idx + 1] = (dst[idx + 1] as f32 + add_g).min(new_a) as u8;
                    dst[idx + 2] = (dst[idx + 2] as f32 + add_r).min(new_a) as u8;
                    dst[idx + 3] = new_a as u8;
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CardState {
    Assembling,
    Open,
    Disassembling,
}

#[derive(Clone)]
struct CardBot {
    start_x: f32,
    start_y: f32,
    ctrl_x: f32,
    ctrl_y: f32,
    home_x: f32,
    home_y: f32,
    x: f32,
    y: f32,
    alpha: f32,
    delay: f32,
    dur: f32,
    is_border: bool,
    phase: f32,
}

struct MicrobotCard {
    item: secretary::NewsItem,
    state: CardState,
    anim_t: f32,
    bots: Vec<CardBot>,
    title_mask: Vec<u8>,
    title_h: i32,
    meta_mask: Vec<u8>,
    meta_h: i32,
}

struct ReaderState {
    card_idx: usize,
    anim_t: f32,
    closing: bool,
    scroll_px: i32,
    max_scroll_px: i32,
    dragging_bar: bool,
    drag_start_y: i32,
    drag_start_scroll: i32,
    pending_text: Arc<Mutex<Option<String>>>,
    para_masks: Vec<(Vec<u8>, i32)>,
    total_body_h: i32,
}

struct NewsPanel {
    hit_hwnd: HWND,
    cards: Vec<MicrobotCard>,
    source_label: String,
    scroll: usize,
    hover_card: Option<usize>,
    reader: Option<ReaderState>,
    webview: Option<webview_host::EmbeddedWebView>,
    last_rgn_hash: u64,
    hit_visible: bool,
    card_title_raster: TextRasterizer,
    card_meta_raster: TextRasterizer,
}

impl NewsPanel {
    const CARD_W: i32 = 396;
    const CARD_H: i32 = 112;
    const CARD_GAP: i32 = 12;
    const HDR_H: i32 = 32;
    const MAX_VISIBLE: usize = 3;

    fn new(hit_hwnd: HWND, hdc_scr: HDC) -> Self {
        Self {
            hit_hwnd,
            cards: Vec::new(),
            source_label: String::new(),
            scroll: 0,
            hover_card: None,
            reader: None,
            webview: None,
            last_rgn_hash: 0,
            hit_visible: false,
            card_title_raster: TextRasterizer::new(hdc_scr, "Segoe UI", 14),
            card_meta_raster: TextRasterizer::new(hdc_scr, "Segoe UI", 12),
        }
    }

    fn destroy(&mut self) {
        if let Some(ref mut wv) = self.webview {
            wv.destroy();
        }
        self.card_title_raster.destroy();
        self.card_meta_raster.destroy();
        if !self.hit_hwnd.is_null() {
            unsafe {
                DestroyWindow(self.hit_hwnd);
            }
            self.hit_hwnd = null_mut();
        }
    }

    fn has_any_visible(&self) -> bool {
        !self.cards.is_empty()
    }

    fn panel_x(w: i32) -> i32 {
        (w - Self::CARD_W - 56).max(20)
    }

    fn header_rect(w: i32) -> RECT {
        let x = Self::panel_x(w);
        RECT {
            left: x,
            top: 44,
            right: x + Self::CARD_W,
            bottom: 44 + Self::HDR_H,
        }
    }

    fn card_rect(w: i32, slot: usize) -> RECT {
        let x = Self::panel_x(w);
        let y = 44 + Self::HDR_H + 8 + (slot as i32) * (Self::CARD_H + Self::CARD_GAP);
        RECT {
            left: x,
            top: y,
            right: x + Self::CARD_W,
            bottom: y + Self::CARD_H,
        }
    }

    fn build_card_bots(rect: &RECT, w: i32, h: i32) -> Vec<CardBot> {
        let step = 6.0f32;
        let x0 = rect.left as f32;
        let y0 = rect.top as f32;
        let cw = (rect.right - rect.left) as f32;
        let ch = (rect.bottom - rect.top) as f32;
        let cols = (cw / step).round().max(4.0) as i32;
        let rows = (ch / step).round().max(4.0) as i32;
        let dx = cw / cols as f32;
        let dy = ch / rows as f32;
        let wrap_x = (w - 4) as f32;
        let mut bots = Vec::with_capacity(((cols + 1) * (rows + 1)) as usize);

        for r in 0..=rows {
            let hy = y0 + r as f32 * dy;
            for c in 0..=cols {
                let hx = x0 + c as f32 * dx;
                let is_border = r == 0 || r == rows || c == 0 || c == cols;
                let row_frac = r as f32 / rows as f32;
                let col_frac = c as f32 / cols as f32;
                let delay = if is_border {
                    0.02 + 0.24 * (0.5 * row_frac + 0.5 * (1.0 - col_frac))
                } else {
                    0.20 + 0.42 * (0.75 * row_frac + 0.25 * (1.0 - col_frac))
                };
                let phase = ((c as f32 * 0.23) + (r as f32 * 0.41)) % std::f32::consts::TAU;
                // Curved flowing stream from right/top-bottom wrap edge into grid spot
                let sx = wrap_x;
                let sy = (hy + (row_frac - 0.5) * 90.0).clamp(6.0, (h - 6) as f32);
                let arc_bend = (row_frac - 0.5) * 70.0 + (if is_border { -28.0 } else { 24.0 });
                let cx = (sx + hx) * 0.5;
                let cy = ((sy + hy) * 0.5 + arc_bend).clamp(6.0, (h - 6) as f32);

                bots.push(CardBot {
                    start_x: sx,
                    start_y: sy,
                    ctrl_x: cx,
                    ctrl_y: cy,
                    home_x: hx,
                    home_y: hy,
                    x: sx,
                    y: sy,
                    alpha: 0.0,
                    delay,
                    dur: 0.36,
                    is_border,
                    phase,
                });
            }
        }
        bots
    }

    fn set_news(&mut self, items: Vec<secretary::NewsItem>, source_label: String, w: i32, h: i32) {
        self.cards.clear();
        self.reader = None;
        self.scroll = 0;
        self.hover_card = None;
        self.source_label = source_label;
        for (i, item) in items.into_iter().enumerate() {
            let slot = i.min(Self::MAX_VISIBLE - 1);
            let rect = Self::card_rect(w, slot);
            let bots = Self::build_card_bots(&rect, w, h);
            let (tm, th) = self.card_title_raster.rasterize_mask(&item.title);
            let (mm, mh) = self.card_meta_raster.rasterize_mask(&item.summary);
            self.cards.push(MicrobotCard {
                item,
                state: CardState::Assembling,
                anim_t: 0.0,
                bots,
                title_mask: tm,
                title_h: th,
                meta_mask: mm,
                meta_h: mh,
            });
        }
    }

    fn close_all(&mut self) {
        if let Some(ref wv) = self.webview {
            wv.set_visible(false);
        }
        if let Some(ref mut r) = self.reader {
            r.closing = true;
        }
        for c in &mut self.cards {
            c.state = CardState::Disassembling;
        }
    }

    fn reader_rect(w: i32, h: i32) -> RECT {
        let rw = 640i32.min((w - 80).max(340));
        let rh = (h - 96).clamp(400, 680);
        let x = (w - rw - 48).max(24);
        let y = 44;
        RECT {
            left: x,
            top: y,
            right: x + rw,
            bottom: y + rh,
        }
    }

    fn open_reader(&mut self, idx: usize, win_x: i32, win_y: i32, w: i32, h: i32) {
        if idx >= self.cards.len() {
            return;
        }
        let url = self.cards[idx].item.link.clone();
        let summary = self.cards[idx].item.summary.clone();
        let rr = Self::reader_rect(w, h);
        let cx = win_x + rr.left + 10;
        let cy = win_y + rr.top + 42;
        let cw = (rr.right - rr.left - 20).max(200);
        let ch = (rr.bottom - rr.top - 52).max(200);

        if self.webview.is_none() {
            let hinst = unsafe { GetModuleHandleW(null()) };
            self.webview = Some(webview_host::EmbeddedWebView::new(hinst, cx, cy, cw, ch));
        }
        if let Some(ref wv) = self.webview {
            wv.set_rect(cx, cy, cw, ch);
            wv.navigate(&url);
        }

        let pending = Arc::new(Mutex::new(Some("Loading web view...".to_string())));
        let pending_bg = Arc::clone(&pending);
        thread::spawn(move || {
            let txt = secretary::fetch_article_text(&url, &summary);
            *pending_bg.lock().unwrap() = Some(txt);
        });
        self.reader = Some(ReaderState {
            card_idx: idx,
            anim_t: 0.0,
            closing: false,
            scroll_px: 0,
            max_scroll_px: 0,
            dragging_bar: false,
            drag_start_y: 0,
            drag_start_scroll: 0,
            pending_text: pending,
            para_masks: Vec::new(),
            total_body_h: 0,
        });
    }

    fn step(&mut self, dt: f32, time_s: f32, w: i32, _h: i32, pixel_ui: bool) {
        if let Some(ref mut rd) = self.reader {
            if rd.closing {
                rd.anim_t = (rd.anim_t - dt * 2.8).max(0.0);
                if let Some(ref wv) = self.webview {
                    wv.set_visible(false);
                }
            } else {
                rd.anim_t = (rd.anim_t + dt * 2.6).min(1.0);
                if rd.anim_t >= 0.45 {
                    if let Some(ref wv) = self.webview {
                        if !wv.init_failed() {
                            wv.set_visible(true);
                        }
                    }
                }
            }
            let fetched = rd.pending_text.lock().unwrap().take();
            if let Some(txt) = fetched {
                rd.para_masks.clear();
                let mut total_h = 0i32;
                for para in txt.split("\n\n") {
                    let p = para.trim();
                    if p.is_empty() {
                        continue;
                    }
                    let (m, ph) = self.card_meta_raster.rasterize_mask(p);
                    if ph > 0 {
                        total_h += ph + 10;
                        rd.para_masks.push((m, ph));
                    }
                }
                rd.total_body_h = total_h;
                rd.scroll_px = 0;
            }
        }
        if matches!(self.reader.as_ref(), Some(r) if r.closing && r.anim_t <= 0.01) {
            self.reader = None;
        }

        let end = (self.scroll + Self::MAX_VISIBLE).min(self.cards.len());
        for idx in 0..self.cards.len() {
            let slot = idx.saturating_sub(self.scroll).min(Self::MAX_VISIBLE - 1);
            let rect = Self::card_rect(w, slot);
            let c = &mut self.cards[idx];
            let speed = if pixel_ui { 1.05 } else { 2.8 };
            let close_speed = if pixel_ui { 1.25 } else { 3.2 };
            match c.state {
                CardState::Assembling => {
                    c.anim_t = (c.anim_t + dt * speed).min(1.0);
                    if c.anim_t >= 1.0 {
                        c.state = CardState::Open;
                    }
                }
                CardState::Open => {
                    c.anim_t = 1.0;
                }
                CardState::Disassembling => {
                    c.anim_t = (c.anim_t - dt * close_speed).max(0.0);
                }
            }

            if pixel_ui && idx >= self.scroll && idx < end {
                // Re-anchor grid spots smoothly if scrolled
                let step = 6.0f32;
                let x0 = rect.left as f32;
                let y0 = rect.top as f32;
                let cw = (rect.right - rect.left) as f32;
                let ch = (rect.bottom - rect.top) as f32;
                let cols = (cw / step).round().max(4.0) as i32;
                let rows = (ch / step).round().max(4.0) as i32;
                let dx = cw / cols as f32;
                let dy = ch / rows as f32;
                let mut bi = 0usize;
                for r in 0..=rows {
                    let hy = y0 + r as f32 * dy;
                    for col in 0..=cols {
                        if bi < c.bots.len() {
                            c.bots[bi].home_x = x0 + col as f32 * dx;
                            c.bots[bi].home_y = hy;
                            bi += 1;
                        }
                    }
                }

                let t = c.anim_t;
                let content_a = ((t - 0.72) / 0.28).clamp(0.0, 1.0);
                for b in &mut c.bots {
                    let u = ((t - b.delay) / b.dur).clamp(0.0, 1.0);
                    if u <= 0.001 {
                        b.alpha = 0.0;
                        b.x = b.start_x;
                        b.y = b.start_y;
                        continue;
                    }
                    // Smooth cubic ease-out along ordered quadratic Bezier stream
                    let inv_u = 1.0 - u;
                    let e = 1.0 - inv_u * inv_u * inv_u;
                    let inv_e = 1.0 - e;
                    let bx = inv_e * inv_e * b.start_x + 2.0 * inv_e * e * b.ctrl_x + e * e * b.home_x;
                    let by = inv_e * inv_e * b.start_y + 2.0 * inv_e * e * b.ctrl_y + e * e * b.home_y;
                    // Tiny crisp landing settle only at end of flight
                    let settle = if u > 0.72 && u < 1.0 {
                        ((u - 0.72) * 16.0).sin() * (1.0 - u) * 3.5
                    } else {
                        0.0
                    };
                    let idle_shimmer = if u >= 0.999 && b.is_border {
                        (time_s * 1.4 + b.phase).sin() * 0.35
                    } else {
                        0.0
                    };
                    b.x = bx + settle;
                    b.y = by + idle_shimmer;
                    let flight_a = (u * 3.0).min(1.0);
                    let merge_out = 1.0 - content_a;
                    b.alpha = flight_a * (if b.is_border { 0.95 } else { 0.85 }) * merge_out;
                }
            }
        }

        self.cards
            .retain(|c| !(c.state == CardState::Disassembling && c.anim_t <= 0.01));
        if self.scroll >= self.cards.len() && !self.cards.is_empty() {
            self.scroll = self.cards.len().saturating_sub(1);
        }
    }

    fn sync_hit_region(&mut self, win_x: i32, win_y: i32, w: i32, h: i32) {
        if self.hit_hwnd.is_null() {
            return;
        }
        if let Some(ref rd) = self.reader {
            let rr = Self::reader_rect(w, h);
            let wv_active = self.webview.as_ref().map(|wv| !wv.init_failed()).unwrap_or(false);
            let hit_bot = if wv_active { rr.top + 42 } else { rr.bottom };
            let hash = (win_x as u64)
                ^ ((win_y as u64) << 12)
                ^ ((w as u64) << 24)
                ^ ((h as u64) << 36)
                ^ ((wv_active as u64) << 58)
                ^ (1u64 << 60)
                ^ ((rd.card_idx as u64) << 48);
            if self.hit_visible && hash == self.last_rgn_hash {
                return;
            }
            self.last_rgn_hash = hash;
            self.hit_visible = true;
            if let Some(ref wv) = self.webview {
                wv.set_rect(
                    win_x + rr.left + 10,
                    win_y + rr.top + 42,
                    (rr.right - rr.left - 20).max(200),
                    (rr.bottom - rr.top - 52).max(200),
                );
            }
            unsafe {
                SetWindowPos(
                    self.hit_hwnd,
                    null_mut(),
                    win_x,
                    win_y,
                    w,
                    h,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
                let rgn: HRGN = CreateRectRgn(rr.left, rr.top, rr.right, hit_bot);
                SetWindowRgn(self.hit_hwnd, rgn, 1);
                ShowWindow(self.hit_hwnd, SW_SHOWNA);
            }
            return;
        }

        let end = (self.scroll + Self::MAX_VISIBLE).min(self.cards.len());
        let vis_count = end.saturating_sub(self.scroll);
        if vis_count == 0 {
            if self.hit_visible {
                self.hit_visible = false;
                self.last_rgn_hash = 0;
                unsafe {
                    ShowWindow(self.hit_hwnd, SW_HIDE);
                }
            }
            return;
        }

        let hdr = Self::header_rect(w);
        let hash = (win_x as u64)
            ^ ((win_y as u64) << 12)
            ^ ((w as u64) << 24)
            ^ ((self.scroll as u64) << 36)
            ^ ((vis_count as u64) << 44);
        if self.hit_visible && hash == self.last_rgn_hash {
            return;
        }
        self.last_rgn_hash = hash;
        self.hit_visible = true;

        unsafe {
            // Position hit_hwnd over the work area and clip strictly to header + visible cards
            SetWindowPos(
                self.hit_hwnd,
                null_mut(),
                win_x,
                win_y,
                w,
                44 + Self::HDR_H + 8 + (vis_count as i32) * (Self::CARD_H + Self::CARD_GAP) + 8,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
            let rgn: HRGN = CreateRectRgn(hdr.left, hdr.top, hdr.right, hdr.bottom);
            for slot in 0..vis_count {
                let r = Self::card_rect(w, slot);
                let cr = CreateRectRgn(r.left, r.top, r.right, r.bottom);
                CombineRgn(rgn, rgn, cr, RGN_OR);
                DeleteObject(cr as HGDIOBJ);
            }
            SetWindowRgn(self.hit_hwnd, rgn, 1);
            ShowWindow(self.hit_hwnd, SW_SHOWNA);
        }
    }

    fn handle_mouse_move(&mut self, lx: i32, ly: i32, w: i32, h: i32) {
        if let Some(ref mut rd) = self.reader {
            if rd.dragging_bar && rd.max_scroll_px > 0 {
                let rr = Self::reader_rect(w, h);
                let track_h = ((rr.bottom - 16) - (rr.top + 170)).max(60);
                let dy = ly - rd.drag_start_y;
                let delta_scroll = (dy as f32 / track_h as f32) * rd.max_scroll_px as f32;
                rd.scroll_px = (rd.drag_start_scroll + delta_scroll.round() as i32)
                    .clamp(0, rd.max_scroll_px);
            }
            return;
        }
        let end = (self.scroll + Self::MAX_VISIBLE).min(self.cards.len());
        let mut found = None;
        for (slot, idx) in (self.scroll..end).enumerate() {
            let r = Self::card_rect(w, slot);
            if lx >= r.left && lx <= r.right && ly >= r.top && ly <= r.bottom {
                found = Some(idx);
                break;
            }
        }
        self.hover_card = found;
    }

    fn handle_mouse_down(&mut self, lx: i32, ly: i32, w: i32, h: i32) {
        if let Some(ref mut rd) = self.reader {
            let rr = Self::reader_rect(w, h);
            if lx >= rr.right - 22 && lx <= rr.right && ly >= rr.top + 160 && ly <= rr.bottom - 12 {
                rd.dragging_bar = true;
                rd.drag_start_y = ly;
                rd.drag_start_scroll = rd.scroll_px;
            }
        }
    }

    fn handle_mouse_wheel(&mut self, delta: i16) {
        if let Some(ref mut rd) = self.reader {
            if rd.max_scroll_px > 0 {
                let step = if delta < 0 { 48 } else { -48 };
                rd.scroll_px = (rd.scroll_px + step).clamp(0, rd.max_scroll_px);
            }
            return;
        }
        if self.cards.len() <= Self::MAX_VISIBLE {
            return;
        }
        let max_scroll = self.cards.len() - Self::MAX_VISIBLE;
        if delta < 0 {
            self.scroll = (self.scroll + 1).min(max_scroll);
        } else if delta > 0 {
            self.scroll = self.scroll.saturating_sub(1);
        }
    }

    fn handle_click(&mut self, lx: i32, ly: i32, win_x: i32, win_y: i32, w: i32, h: i32) {
        if let Some(ref mut rd) = self.reader {
            if rd.dragging_bar {
                rd.dragging_bar = false;
                return;
            }
            let rr = Self::reader_rect(w, h);
            if ly >= rr.top && ly <= rr.top + 42 {
                // Top-right [x] closes all
                if lx >= rr.right - 36 {
                    self.close_all();
                    return;
                }
                // Secondary "Open in Browser" button
                if lx >= rr.right - 168 && lx < rr.right - 38 {
                    if let Some(c) = self.cards.get(rd.card_idx) {
                        secretary::open_url_in_browser(&c.item.link);
                    }
                    return;
                }
                // Left "← Back" button returns to cards
                if lx <= rr.left + 110 {
                    rd.closing = true;
                    return;
                }
            }
            return;
        }

        let hdr = Self::header_rect(w);
        if lx >= hdr.left && lx <= hdr.right && ly >= hdr.top && ly <= hdr.bottom {
            // Close All [x] at right 32px
            if lx >= hdr.right - 34 {
                self.close_all();
                return;
            }
            // Scroll Down [v]
            if lx >= hdr.right - 66 {
                self.handle_mouse_wheel(-120);
                return;
            }
            // Scroll Up [^]
            if lx >= hdr.right - 98 {
                self.handle_mouse_wheel(120);
                return;
            }
            return;
        }

        let end = (self.scroll + Self::MAX_VISIBLE).min(self.cards.len());
        for (slot, idx) in (self.scroll..end).enumerate() {
            let r = Self::card_rect(w, slot);
            if lx >= r.left && lx <= r.right && ly >= r.top && ly <= r.bottom {
                // Card close [x] top-right 28x28
                if lx >= r.right - 28 && ly <= r.top + 28 {
                    self.cards[idx].state = CardState::Disassembling;
                } else {
                    self.open_reader(idx, win_x, win_y, w, h);
                }
                break;
            }
        }
    }

    fn draw_card_mask(
        dst: &mut [u8],
        w: i32,
        h: i32,
        mask: &[u8],
        rows: i32,
        ox: i32,
        oy: i32,
        max_w: i32,
        max_rows: i32,
        rgb: [u8; 3],
        alpha: f32,
    ) {
        if rows <= 0 || mask.is_empty() || alpha <= 0.01 {
            return;
        }
        let draw_rows = rows.min(max_rows);
        let draw_w = TEXT_BOX_W.min(max_w);
        for ty in 0..draw_rows {
            let sy = oy + ty;
            if sy < 0 || sy >= h {
                continue;
            }
            for tx in 0..draw_w {
                let sx = ox + tx;
                if sx < 0 || sx >= w {
                    continue;
                }
                let m = mask[(ty * TEXT_BOX_W + tx) as usize];
                if m == 0 {
                    continue;
                }
                let ta = (m as f32 / 255.0) * alpha;
                let di = ((sy * w + sx) as usize) * 4;
                let inv = 1.0 - ta;
                dst[di] = (rgb[2] as f32 * ta + dst[di] as f32 * inv).min(255.0) as u8;
                dst[di + 1] = (rgb[1] as f32 * ta + dst[di + 1] as f32 * inv).min(255.0) as u8;
                dst[di + 2] = (rgb[0] as f32 * ta + dst[di + 2] as f32 * inv).min(255.0) as u8;
                dst[di + 3] = (ta * 255.0 + dst[di + 3] as f32 * inv).min(255.0) as u8;
            }
        }
    }

    fn rounded_rect_sdf(px: f32, py: f32, hw: f32, hh: f32, rad: f32) -> f32 {
        let dx = px.abs() - (hw - rad);
        let dy = py.abs() - (hh - rad);
        dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - rad
    }

    fn draw_glass_panel(
        dst: &mut [u8],
        w: i32,
        h: i32,
        r: &RECT,
        rad: f32,
        alpha: f32,
        hovered: bool,
        gold_rgb: [f32; 3],
    ) {
        if alpha <= 0.01 {
            return;
        }
        let cx = (r.left + r.right) as f32 * 0.5;
        let cy = (r.top + r.bottom) as f32 * 0.5;
        let hw = (r.right - r.left) as f32 * 0.5;
        let hh = (r.bottom - r.top) as f32 * 0.5;
        let glow_pad = if hovered { 14 } else { 9 };
        let glow_spread = if hovered { 5.5f32 } else { 3.5f32 };
        let glow_str = if hovered { 0.58f32 } else { 0.30f32 };
        let fill_a_base = if hovered { 0.94f32 } else { 0.90f32 };
        let [gr, gg, gb] = gold_rgb;
        let (br_col, bg_col, bb_col) = if hovered {
            (255.0, 224.0, 128.0)
        } else {
            (gr, (gg * 1.06).min(255.0), (gb * 1.35).min(255.0))
        };

        let x0 = (r.left - glow_pad).max(0);
        let x1 = (r.right + glow_pad).min(w - 1);
        let y0 = (r.top - glow_pad).max(0);
        let y1 = (r.bottom + glow_pad).min(h - 1);

        for py in y0..=y1 {
            let fy = py as f32 + 0.5 - cy;
            let top_frac = ((py - r.top) as f32 / (hh * 2.0).max(1.0)).clamp(0.0, 1.0);
            let sheen = (1.0 - top_frac * 5.0).clamp(0.0, 1.0) * 14.0;
            for px in x0..=x1 {
                let fx = px as f32 + 0.5 - cx;
                let sd = Self::rounded_rect_sdf(fx, fy, hw, hh, rad);
                let fill_mask = (0.5 - sd / 1.1).clamp(0.0, 1.0);
                let border_mask = (-((sd.abs() / 0.85).powi(2))).exp() * 0.88;
                let outer_glow = if sd > 0.0 {
                    (-sd / glow_spread).exp() * glow_str
                } else {
                    0.0
                };

                let fill_a = fill_mask * fill_a_base * alpha;
                let border_a = border_mask * alpha;
                let glow_a = outer_glow * alpha;
                let pa = fill_a.max(border_a).max(glow_a).clamp(0.0, 1.0);
                if pa <= 0.004 {
                    continue;
                }

                let (sr, sg, sb) = if fill_mask > 0.5 && border_a < 0.35 {
                    let base = if hovered { (22.0, 18.0, 14.0) } else { (15.0, 13.0, 11.0) };
                    (base.0 + sheen, base.1 + sheen * 0.85, base.2 + sheen * 0.55)
                } else {
                    (br_col, bg_col, bb_col)
                };

                let idx = ((py * w + px) as usize) * 4;
                let inv = 1.0 - pa;
                dst[idx] = (sb * pa + dst[idx] as f32 * inv).min(255.0) as u8;
                dst[idx + 1] = (sg * pa + dst[idx + 1] as f32 * inv).min(255.0) as u8;
                dst[idx + 2] = (sr * pa + dst[idx + 2] as f32 * inv).min(255.0) as u8;
                dst[idx + 3] = (pa * 255.0 + dst[idx + 3] as f32 * inv).min(255.0) as u8;
            }
        }
    }

    fn draw_clipped_mask(
        dst: &mut [u8],
        w: i32,
        h: i32,
        mask: &[u8],
        rows: i32,
        ox: i32,
        oy: i32,
        max_w: i32,
        clip_top: i32,
        clip_bottom: i32,
        rgb: [u8; 3],
        alpha: f32,
    ) {
        if rows <= 0 || mask.is_empty() || alpha <= 0.01 {
            return;
        }
        let draw_w = TEXT_BOX_W.min(max_w);
        for ty in 0..rows {
            let sy = oy + ty;
            if sy < clip_top.max(0) || sy >= clip_bottom.min(h) {
                continue;
            }
            for tx in 0..draw_w {
                let sx = ox + tx;
                if sx < 0 || sx >= w {
                    continue;
                }
                let m = mask[(ty * TEXT_BOX_W + tx) as usize];
                if m == 0 {
                    continue;
                }
                let ta = (m as f32 / 255.0) * alpha;
                let di = ((sy * w + sx) as usize) * 4;
                let inv = 1.0 - ta;
                dst[di] = (rgb[2] as f32 * ta + dst[di] as f32 * inv).min(255.0) as u8;
                dst[di + 1] = (rgb[1] as f32 * ta + dst[di + 1] as f32 * inv).min(255.0) as u8;
                dst[di + 2] = (rgb[0] as f32 * ta + dst[di + 2] as f32 * inv).min(255.0) as u8;
                dst[di + 3] = (ta * 255.0 + dst[di + 3] as f32 * inv).min(255.0) as u8;
            }
        }
    }

    fn render(&mut self, dst: &mut [u8], w: i32, h: i32, cfg: &UiConfig, time_s: f32) {
        if self.reader.is_some() {
            let rr = Self::reader_rect(w, h);
            let (card_idx, anim_t, scroll_px, total_h) = {
                let r = self.reader.as_ref().unwrap();
                (r.card_idx, r.anim_t, r.scroll_px, r.total_body_h)
            };
            let eased = ease_in_out(anim_t);
            let panel_a = eased;
            Self::draw_glass_panel(dst, w, h, &rr, 14.0, panel_a, false, cfg.glow_rgb);

            if panel_a > 0.15 {
                let bar_txt_l = "← Back";
                let (blm, blh) = self.card_title_raster.rasterize_mask(bar_txt_l);
                Self::draw_card_mask(
                    dst, w, h, &blm, blh, rr.left + 18, rr.top + 12, 100, 24, [255, 224, 132], panel_a,
                );
                let bar_txt_r = "Open in Browser ↗     ✕";
                let (brm, brh) = self.card_meta_raster.rasterize_mask(bar_txt_r);
                Self::draw_card_mask(
                    dst, w, h, &brm, brh, rr.right - 166, rr.top + 14, 154, 22, [235, 198, 118], panel_a,
                );

                let wv_active = self.webview.as_ref().map(|wv| !wv.init_failed()).unwrap_or(false);
                if wv_active {
                    let status = if self.webview.as_ref().map(|wv| wv.is_ready()).unwrap_or(false) {
                        self.cards.get(card_idx).map(|c| c.item.source.as_str()).unwrap_or("WebView2")
                    } else {
                        "Loading page..."
                    };
                    let (sm, sh) = self.card_meta_raster.rasterize_mask(status);
                    Self::draw_card_mask(
                        dst, w, h, &sm, sh, rr.left + 120, rr.top + 14, 240, 20, [245, 200, 88], panel_a,
                    );
                } else if let Some(c) = self.cards.get(card_idx) {
                    let src_caps = c.item.source.to_uppercase();
                    let (sm, sh) = self.card_meta_raster.rasterize_mask(&src_caps);
                    Self::draw_card_mask(
                        dst, w, h, &sm, sh, rr.left + 22, rr.top + 48, 360, 18, [245, 200, 88], panel_a,
                    );
                    Self::draw_card_mask(
                        dst, w, h, &c.title_mask, c.title_h, rr.left + 22, rr.top + 68, (rr.right - rr.left - 160).max(200), 54, [255, 250, 242], panel_a,
                    );

                    // Optional rounded thumbnail top-right under toolbar
                    let tw = secretary::THUMB_W as i32;
                    let th = secretary::THUMB_H as i32;
                    let tx0 = rr.right - tw - 26;
                    let ty0 = rr.top + 50;
                    if c.item.thumb_rgb.is_some() {
                        let t_hw = tw as f32 * 0.5;
                        let t_hh = th as f32 * 0.5;
                        for ty in 0..th {
                            let py = ty0 + ty;
                            if py < 0 || py >= h { continue; }
                            let fy = ty as f32 + 0.5 - t_hh;
                            for tx in 0..tw {
                                let px = tx0 + tx;
                                if px < 0 || px >= w { continue; }
                                let fx = tx as f32 + 0.5 - t_hw;
                                let tmask = (0.5 - Self::rounded_rect_sdf(fx, fy, t_hw, t_hh, 8.0)).clamp(0.0, 1.0);
                                if tmask <= 0.01 { continue; }
                                let ta = tmask * panel_a;
                                let rgb = c.item.thumb_rgb.as_ref().unwrap();
                                let ti = ((ty * tw + tx) as usize) * 3;
                                let di = ((py * w + px) as usize) * 4;
                                let inv = 1.0 - ta;
                                dst[di] = (rgb[ti + 2] as f32 * ta + dst[di] as f32 * inv).min(255.0) as u8;
                                dst[di + 1] = (rgb[ti + 1] as f32 * ta + dst[di + 1] as f32 * inv).min(255.0) as u8;
                                dst[di + 2] = (rgb[ti] as f32 * ta + dst[di + 2] as f32 * inv).min(255.0) as u8;
                                dst[di + 3] = (ta * 255.0 + dst[di + 3] as f32 * inv).min(255.0) as u8;
                            }
                        }
                    }

                    // Scrollable article viewport
                    let clip_top = rr.top + 132;
                    let clip_bot = rr.bottom - 18;
                    let view_h = (clip_bot - clip_top).max(60);
                    let max_scroll = (total_h - view_h).max(0);
                    let cur_scroll = scroll_px.clamp(0, max_scroll);
                    if let Some(ref mut rd) = self.reader {
                        rd.max_scroll_px = max_scroll;
                        rd.scroll_px = cur_scroll;
                        let mut cur_y = clip_top - cur_scroll;
                        for (pm, ph) in &rd.para_masks {
                            if cur_y + *ph >= clip_top && cur_y <= clip_bot {
                                Self::draw_clipped_mask(
                                    dst,
                                    w,
                                    h,
                                    pm,
                                    *ph,
                                    rr.left + 22,
                                    cur_y,
                                    (rr.right - rr.left - 58).max(200),
                                    clip_top,
                                    clip_bot,
                                    [232, 226, 214],
                                    panel_a,
                                );
                            }
                            cur_y += *ph + 10;
                        }
                    }

                    // Scrollbar track & thumb when content overflows
                    if max_scroll > 0 {
                        let track_x = rr.right - 14;
                        let track_h = (clip_bot - clip_top).max(40);
                        let thumb_h = ((view_h as f32 / total_h.max(1) as f32) * track_h as f32)
                            .clamp(24.0, track_h as f32) as i32;
                        let thumb_y = clip_top
                            + ((cur_scroll as f32 / max_scroll as f32)
                                * (track_h - thumb_h) as f32)
                                .round() as i32;
                        for py in clip_top..clip_bot {
                            for px in track_x..(track_x + 4).min(w) {
                                let is_thumb = py >= thumb_y && py <= thumb_y + thumb_h;
                                let (sr, sg, sb, pa) = if is_thumb {
                                    (255.0, 210.0, 88.0, panel_a * 0.9)
                                } else {
                                    (255.0, 210.0, 88.0, panel_a * 0.18)
                                };
                                let di = ((py * w + px) as usize) * 4;
                                let inv = 1.0 - pa;
                                dst[di] = (sb * pa + dst[di] as f32 * inv).min(255.0) as u8;
                                dst[di + 1] = (sg * pa + dst[di + 1] as f32 * inv).min(255.0) as u8;
                                dst[di + 2] = (sr * pa + dst[di + 2] as f32 * inv).min(255.0) as u8;
                                dst[di + 3] = (pa * 255.0 + dst[di + 3] as f32 * inv).min(255.0) as u8;
                            }
                        }
                    }
                }
            }
            return;
        }

        let end = (self.scroll + Self::MAX_VISIBLE).min(self.cards.len());
        if end <= self.scroll {
            return;
        }

        // Clean rounded glass header bar
        let hdr = Self::header_rect(w);
        let hdr_alpha = self.cards[self.scroll..end]
            .iter()
            .map(|c| {
                if cfg.pixel_ui {
                    ((c.anim_t - 0.55) / 0.45).clamp(0.0, 1.0)
                } else {
                    ease_in_out(c.anim_t)
                }
            })
            .fold(0.0f32, f32::max);
        if hdr_alpha > 0.02 {
            Self::draw_glass_panel(dst, w, h, &hdr, 9.0, hdr_alpha, false, cfg.glow_rgb);
            let hdr_txt = format!("TODAY'S NEWS ({}/{})   ▲   ▼   ✕", self.scroll + 1, self.cards.len());
            let (hm, hh) = self.card_title_raster.rasterize_mask(&hdr_txt);
            Self::draw_card_mask(
                dst,
                w,
                h,
                &hm,
                hh,
                hdr.left + 14,
                hdr.top + 7,
                Self::CARD_W - 24,
                20,
                [255, 224, 132],
                hdr_alpha,
            );
        }

        for (slot, idx) in (self.scroll..end).enumerate() {
            let r = Self::card_rect(w, slot);
            let hovered = self.hover_card == Some(idx);
            let c = &self.cards[idx];
            let content_a = if cfg.pixel_ui {
                ((c.anim_t - 0.72) / 0.28).clamp(0.0, 1.0)
            } else {
                ease_in_out(c.anim_t)
            };

            if content_a > 0.01 {
                Self::draw_glass_panel(dst, w, h, &r, 12.0, content_a, hovered, cfg.glow_rgb);

                // Rounded-corner thumbnail / video preview on left with generous padding
                let tx0 = r.left + 14;
                let ty0 = r.top + 24;
                let tw = secretary::THUMB_W as i32;
                let th = secretary::THUMB_H as i32;
                let t_hw = tw as f32 * 0.5;
                let t_hh = th as f32 * 0.5;
                for ty in 0..th {
                    let py = ty0 + ty;
                    if py < 0 || py >= h {
                        continue;
                    }
                    let fy = ty as f32 + 0.5 - t_hh;
                    for tx in 0..tw {
                        let px = tx0 + tx;
                        if px < 0 || px >= w {
                            continue;
                        }
                        let fx = tx as f32 + 0.5 - t_hw;
                        let tsd = Self::rounded_rect_sdf(fx, fy, t_hw, t_hh, 8.0);
                        let tmask = (0.5 - tsd / 1.0).clamp(0.0, 1.0);
                        if tmask <= 0.01 {
                            continue;
                        }
                        let ta = tmask * content_a;
                        let (tr, tg, tb) = if let Some(ref rgb) = c.item.thumb_rgb {
                            let ti = ((ty * tw + tx) as usize) * 3;
                            (rgb[ti] as f32, rgb[ti + 1] as f32, rgb[ti + 2] as f32)
                        } else {
                            let wave = 0.5 + 0.5 * ((tx as f32 * 0.08 + time_s * 2.0).sin());
                            (34.0 + 18.0 * wave, 26.0 + 14.0 * wave, 14.0)
                        };
                        let di = ((py * w + px) as usize) * 4;
                        let inv = 1.0 - ta;
                        dst[di] = (tb * ta + dst[di] as f32 * inv).min(255.0) as u8;
                        dst[di + 1] = (tg * ta + dst[di + 1] as f32 * inv).min(255.0) as u8;
                        dst[di + 2] = (tr * ta + dst[di + 2] as f32 * inv).min(255.0) as u8;
                        dst[di + 3] = (ta * 255.0 + dst[di + 3] as f32 * inv).min(255.0) as u8;
                    }
                }

                // Clean typography: gold uppercase source, bold white headline, muted summary
                let text_x = tx0 + tw + 14;
                let text_max_w = (r.right - text_x - 28).max(80);
                let src_caps = c.item.source.to_uppercase();
                let (sm, sh) = self.card_meta_raster.rasterize_mask(&src_caps);
                Self::draw_card_mask(
                    dst,
                    w,
                    h,
                    &sm,
                    sh,
                    text_x,
                    r.top + 11,
                    (text_max_w - 64).max(60),
                    16,
                    [245, 200, 88],
                    content_a * 0.95,
                );
                Self::draw_card_mask(
                    dst,
                    w,
                    h,
                    &c.title_mask,
                    c.title_h,
                    text_x,
                    r.top + 28,
                    text_max_w,
                    38,
                    [255, 250, 242],
                    content_a,
                );
                Self::draw_card_mask(
                    dst,
                    w,
                    h,
                    &c.meta_mask,
                    c.meta_h,
                    text_x,
                    r.top + 68,
                    text_max_w,
                    34,
                    [192, 184, 170],
                    content_a * 0.92,
                );

                // Close [x] & video badge
                let badge = if c.item.is_video { "▶ VIDEO   ✕" } else { "✕" };
                let bx = if c.item.is_video { r.right - 90 } else { r.right - 26 };
                let (bm, bh) = self.card_meta_raster.rasterize_mask(badge);
                Self::draw_card_mask(
                    dst,
                    w,
                    h,
                    &bm,
                    bh,
                    bx,
                    r.top + 10,
                    82,
                    18,
                    [255, 214, 96],
                    content_a,
                );
            }

            if cfg.pixel_ui {
                // Render dense golden microbot pixels building the card outline & fill
                let [gr, gg, gb] = cfg.glow_rgb;
            let inten = if hovered { 1.0 } else { 0.88 };
            for b in &c.bots {
                if b.alpha <= 0.01 {
                    continue;
                }
                let a = (b.alpha * inten).clamp(0.0, 1.0);
                let (rad, halo_r, core_mix) = if b.is_border {
                    (1.25f32, 3.6f32, 0.90f32)
                } else {
                    (1.05f32, 2.3f32, 0.55f32)
                };
                let cr = (gr + (255.0 - gr) * core_mix).clamp(0.0, 255.0);
                let cg = (gg + (246.0 - gg) * core_mix).clamp(0.0, 255.0);
                let cb = (gb + (200.0 - gb) * core_mix).clamp(0.0, 255.0);
                let halo_sq = halo_r * halo_r;
                let inv_hr = 1.0 / halo_r;
                let pad = (halo_r + 0.5).ceil() as i32;
                let px0 = (b.x.floor() as i32 - pad).max(0);
                let px1 = (b.x.ceil() as i32 + pad).min(w - 1);
                let py0 = (b.y.floor() as i32 - pad).max(0);
                let py1 = (b.y.ceil() as i32 + pad).min(h - 1);
                for py in py0..=py1 {
                    let dy = (py as f32 + 0.5) - b.y;
                    let dy2 = dy * dy;
                    for px in px0..=px1 {
                        let dx = (px as f32 + 0.5) - b.x;
                        let d2 = dx * dx + dy2;
                        if d2 >= halo_sq {
                            continue;
                        }
                        let dist = d2.sqrt();
                        let core_a = (0.5 - (dist - rad) / 0.70).clamp(0.0, 1.0);
                        let ht = (1.0 - dist * inv_hr).clamp(0.0, 1.0);
                        let halo_a = ht * ht * 0.44;
                        let pa = (core_a.max(halo_a) * a).clamp(0.0, 1.0);
                        if pa <= 0.004 {
                            continue;
                        }
                        let idx = ((py * w + px) as usize) * 4;
                        let cur_a = dst[idx + 3] as f32;
                        let new_a = (cur_a + pa * 255.0 * (1.0 - (cur_a / 255.0) * 0.35)).min(255.0);
                        dst[idx] = (dst[idx] as f32 + cb * pa).min(new_a) as u8;
                        dst[idx + 1] = (dst[idx + 1] as f32 + cg * pa).min(new_a) as u8;
                        dst[idx + 2] = (dst[idx + 2] as f32 + cr * pa).min(new_a) as u8;
                        dst[idx + 3] = new_a as u8;
                    }
                }
            }
            }
        }
    }
}

#[derive(Clone)]
struct TextDot {
    key: u32,
    start_x: f32,
    start_y: f32,
    home_x: f32,
    home_y: f32,
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    pop: f32,
    drift: f32,
    alpha: f32,
    target_alpha: f32,
    returning: bool,
}

struct PixelTextEffect {
    dots: Vec<TextDot>,
    use_fallback: bool,
}

impl PixelTextEffect {
    fn hash01(mut n: u32) -> f32 {
        n ^= n << 13;
        n ^= n >> 17;
        n ^= n << 5;
        (n & 0x00FF_FFFF) as f32 / 16_777_215.0
    }

    fn new() -> Self {
        Self {
            dots: Vec::new(),
            use_fallback: false,
        }
    }

    fn clear(&mut self) {
        self.dots.clear();
        self.use_fallback = false;
    }

    fn start_return(&mut self) {
        for d in &mut self.dots {
            d.returning = true;
            d.target_alpha = 0.0;
        }
    }

    fn sync_from_mask(&mut self, mask: &[u8], bh: i32, text: &str, ox: i32, body_y: i32) {
        if text.trim().is_empty() || bh <= 0 || mask.is_empty() {
            self.start_return();
            return;
        }
        // Readability rule: cap pixel text to ~5-6 lines (<=220 chars, <=140px height);
        // very long replies fall back cleanly to normal adaptive floating text.
        if text.len() > 220 || bh > 140 {
            self.use_fallback = true;
            self.dots.clear();
            return;
        }
        self.use_fallback = false;

        let mut wanted: Vec<(u32, f32, f32, f32)> = Vec::with_capacity(1400);
        let mut ty = 0i32;
        while ty < bh && wanted.len() < 1800 {
            let mut tx = 0i32;
            while tx < TEXT_BOX_W && wanted.len() < 1800 {
                let m = mask[(ty * TEXT_BOX_W + tx) as usize];
                if m >= 42 {
                    let key = ((tx as u32) << 16) | (ty as u32);
                    let ta = ((m as f32 * 0.94).clamp(120.0, 255.0)) / 255.0;
                    wanted.push((key, (ox + tx) as f32, (body_y + ty) as f32, ta));
                }
                tx += 2;
            }
            ty += 2;
        }

        let mut next_dots = Vec::with_capacity(wanted.len());
        for (key, hx, hy, ta) in wanted {
            if let Some(mut existing) = self.dots.iter().find(|d| d.key == key).cloned() {
                existing.home_x = hx;
                existing.home_y = hy;
                existing.target_alpha = ta;
                existing.returning = false;
                next_dots.push(existing);
            } else {
                let h1 = Self::hash01(key.wrapping_mul(2654435761));
                let h2 = Self::hash01(key.wrapping_add(97));
                let sx = 4.0f32;
                let sy = hy + (h1 - 0.5) * 18.0;
                next_dots.push(TextDot {
                    key,
                    start_x: sx,
                    start_y: sy,
                    home_x: hx,
                    home_y: hy,
                    x: sx,
                    y: sy,
                    vx: 1.5 + h1 * 2.5,
                    vy: (h2 - 0.5) * 2.0,
                    pop: 0.82 + h1 * 0.36,
                    drift: h2 * std::f32::consts::TAU,
                    alpha: 0.0,
                    target_alpha: ta,
                    returning: false,
                });
            }
        }
        for mut old in self.dots.drain(..) {
            if !next_dots.iter().any(|n| n.key == old.key) {
                old.returning = true;
                old.target_alpha = 0.0;
                next_dots.push(old);
            }
        }
        self.dots = next_dots;
    }

    // Ported from particle-shape-system updateParticles: spring, damp, pop swirl, alpha easing
    fn step(&mut self, dt: f32, time_s: f32) {
        let dt_frame = (dt / 0.01667).clamp(0.45, 2.1);
        let time_ms = time_s * 1000.0;

        for d in &mut self.dots {
            let (tx, ty, spring, damp) = if d.returning {
                (d.start_x, d.start_y, 0.018f32, 0.89f32)
            } else {
                let mut gx = d.home_x;
                let mut gy = d.home_y;
                if d.pop > 0.001 {
                    let n = d.drift + time_ms * 0.018;
                    gx += n.sin() * d.pop * 7.5;
                    gy += (n * 1.16).cos() * d.pop * 5.5 - (d.pop * std::f32::consts::PI).sin() * 7.5;
                    d.pop = (d.pop - 0.036 * dt_frame).max(0.0);
                }
                (gx, gy, 0.055f32, 0.82f32)
            };

            d.vx += (tx - d.x) * spring * dt_frame;
            d.vy += (ty - d.y) * spring * dt_frame;
            let df = damp.powf(dt_frame);
            d.vx *= df;
            d.vy *= df;
            d.x += d.vx * dt_frame;
            d.y += d.vy * dt_frame;
            d.alpha += (d.target_alpha - d.alpha) * 0.14 * dt_frame;
        }
        self.dots.retain(|d| !(d.returning && d.alpha <= 0.02));
    }

    fn render(&self, dst: &mut [u8], w: i32, h: i32, cfg: &UiConfig, text_alpha: f32) {
        if text_alpha <= 0.01 || self.dots.is_empty() {
            return;
        }
        let [gr, gg, gb] = cfg.glow_rgb;
        let cr = (gr + (255.0 - gr) * 0.85).clamp(0.0, 255.0);
        let cg = (gg + (246.0 - gg) * 0.85).clamp(0.0, 255.0);
        let cb = (gb + (200.0 - gb) * 0.75).clamp(0.0, 255.0);

        for d in &self.dots {
            let a = ((d.alpha + d.pop * 0.12).clamp(0.0, 1.0)) * text_alpha;
            if a <= 0.01 {
                continue;
            }
            let rad = 1.05 + d.pop * 0.35;
            let halo_r = 2.25 + d.pop * 0.75;
            let halo_sq = halo_r * halo_r;
            let inv_hr = 1.0 / halo_r;
            let pad = (halo_r + 0.5).ceil() as i32;
            let x0 = (d.x.floor() as i32 - pad).max(0);
            let x1 = (d.x.ceil() as i32 + pad).min(w - 1);
            let y0 = (d.y.floor() as i32 - pad).max(0);
            let y1 = (d.y.ceil() as i32 + pad).min(h - 1);
            for py in y0..=y1 {
                let dy = (py as f32 + 0.5) - d.y;
                let dy2 = dy * dy;
                for px in x0..=x1 {
                    let dx = (px as f32 + 0.5) - d.x;
                    let d2 = dx * dx + dy2;
                    if d2 >= halo_sq {
                        continue;
                    }
                    let dist = d2.sqrt();
                    let core_a = (0.5 - (dist - rad) / 0.65).clamp(0.0, 1.0);
                    let ht = (1.0 - dist * inv_hr).clamp(0.0, 1.0);
                    let halo_a = ht * ht * 0.42;
                    let pa = (core_a.max(halo_a) * a).clamp(0.0, 1.0);
                    if pa <= 0.004 {
                        continue;
                    }
                    let idx = ((py * w + px) as usize) * 4;
                    let cur_a = dst[idx + 3] as f32;
                    let new_a = (cur_a + pa * 255.0 * (1.0 - (cur_a / 255.0) * 0.35)).min(255.0);
                    dst[idx] = (dst[idx] as f32 + cb * pa).min(new_a) as u8;
                    dst[idx + 1] = (dst[idx + 1] as f32 + cg * pa).min(new_a) as u8;
                    dst[idx + 2] = (dst[idx + 2] as f32 + cr * pa).min(new_a) as u8;
                    dst[idx + 3] = new_a as u8;
                }
            }
        }
    }
}

struct OverlayState {
    hwnd: HWND,
    win_x: i32,
    win_y: i32,
    w: i32,
    h: i32,
    last_workarea_check: Instant,
    sw: i32,
    sh: i32,
    hdc_scr: HDC,
    hdc_mem: HDC,
    hbmp: HBITMAP,
    old_bmp: HGDIOBJ,
    bits: *mut u8,
    cfg: UiConfig,
    half_alpha_f: Vec<f32>,
    half_prog: Vec<f32>,
    full_buf: Vec<u8>,
    dot_buf: Vec<u8>,
    partial_half: Vec<u8>,
    partial_buf: Vec<u8>,
    comp_buf: Vec<u8>,
    buf_kind: BufKind,
    current_alpha: i32,
    was_active: bool,
    anim_mode: AnimMode,
    anim_t: f32,
    cam_anim_t: f32,
    phase: f32,
    display_level: f32,
    f8_was_down: bool,
    esc_was_down: bool,
    last_f8_time: Instant,
    raster: TextRasterizer,
    title_raster: TextRasterizer,
    title_mask: Vec<u8>,
    title_h: i32,
    text_mask: Vec<u8>,
    text_h: i32,
    title_rgb: [u8; 3],
    text_rgb: [u8; 3],
    shadow_rgb: [u8; 3],
    ui_prog: UiProgram,
    prev_ui_prog: Option<UiProgram>,
    start_time: Instant,
    last_tick: Instant,
    particles: ParticleFrame,
    pixel_text: PixelTextEffect,
    news_panel: NewsPanel,
    cached_draw_cmds: Vec<DrawCmd>,
    tray: TrayIcon,
    shared: Arc<Mutex<SharedState>>,
}

fn ease_in_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

fn upscale_premul_bgra(half_rgba: &[u8], sw: i32, sh: i32, w: i32, h: i32, out: &mut [u8]) {
    let sw_f = (sw - 1).max(1) as f32;
    let sh_f = (sh - 1).max(1) as f32;
    let w_f = (w - 1).max(1) as f32;
    let h_f = (h - 1).max(1) as f32;

    for y in 0..h {
        let sy = (y as f32 / h_f) * sh_f;
        let y0 = (sy.floor() as i32).clamp(0, sh - 1);
        let y1 = (y0 + 1).min(sh - 1);
        let fy = sy - y0 as f32;
        let row0 = (y0 * sw) as usize;
        let row1 = (y1 * sw) as usize;

        for x in 0..w {
            let sx = (x as f32 / w_f) * sw_f;
            let x0 = (sx.floor() as i32).clamp(0, sw - 1);
            let x1 = (x0 + 1).min(sw - 1);
            let fx = sx - x0 as f32;

            let i00 = (row0 + x0 as usize) * 4;
            let i10 = (row0 + x1 as usize) * 4;
            let i01 = (row1 + x0 as usize) * 4;
            let i11 = (row1 + x1 as usize) * 4;

            let w00 = (1.0 - fx) * (1.0 - fy);
            let w10 = fx * (1.0 - fy);
            let w01 = (1.0 - fx) * fy;
            let w11 = fx * fy;

            let r = half_rgba[i00] as f32 * w00 + half_rgba[i10] as f32 * w10 + half_rgba[i01] as f32 * w01 + half_rgba[i11] as f32 * w11;
            let g = half_rgba[i00 + 1] as f32 * w00 + half_rgba[i10 + 1] as f32 * w10 + half_rgba[i01 + 1] as f32 * w01 + half_rgba[i11 + 1] as f32 * w11;
            let b = half_rgba[i00 + 2] as f32 * w00 + half_rgba[i10 + 2] as f32 * w10 + half_rgba[i01 + 2] as f32 * w01 + half_rgba[i11 + 2] as f32 * w11;
            let a = half_rgba[i00 + 3] as f32 * w00 + half_rgba[i10 + 3] as f32 * w10 + half_rgba[i01 + 3] as f32 * w01 + half_rgba[i11 + 3] as f32 * w11;

            let af = a / 255.0;
            let dst = ((y * w + x) as usize) * 4;
            out[dst] = (b * af).round().clamp(0.0, 255.0) as u8;
            out[dst + 1] = (g * af).round().clamp(0.0, 255.0) as u8;
            out[dst + 2] = (r * af).round().clamp(0.0, 255.0) as u8;
            out[dst + 3] = a.round().clamp(0.0, 255.0) as u8;
        }
    }
}

fn shape_sdf(px: f32, py: f32, cw: f32, ch: f32, shape: &str) -> f32 {
    if shape == "square" || shape == "rectangle" {
        let hw = cw * 0.5;
        let hh = ch * 0.5;
        let rad = (cw.min(ch) * 0.2).clamp(4.0, 14.0);
        let dx = px.abs() - (hw - rad);
        let dy = py.abs() - (hh - rad);
        dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - rad
    } else if shape == "triangle" {
        let r = cw.min(ch) * 0.48;
        let mut qx = px.abs();
        let mut qy = -(py - r * 0.14);
        let k = 3.0f32.sqrt();
        qx -= r;
        qy += r / k;
        if qx + k * qy > 0.0 {
            let nx = (qx - k * qy) * 0.5;
            let ny = (-k * qx - qy) * 0.5;
            qx = nx;
            qy = ny;
        }
        qx -= qx.clamp(-2.0 * r, 0.0);
        -qx.hypot(qy) * qy.signum()
    } else {
        px.hypot(py) - (cw.min(ch) * 0.5)
    }
}

fn build_dot_buffer(w: i32, h: i32, cfg: &UiConfig) -> Vec<u8> {
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let cx = w as f32 - cfg.orb_offset_x;
    let cy = h as f32 - cfg.orb_offset_y;
    let rad = cfg.orb_radius;
    let y0 = ((cy - rad).floor() as i32).max(0);
    let y1 = ((cy + rad).ceil() as i32 + 1).min(h);
    let x0 = ((cx - rad).floor() as i32).max(0);
    let x1 = ((cx + rad).ceil() as i32 + 1).min(w);
    let [or_c, og_c, ob_c] = cfg.orb_rgb;

    for y in y0..y1 {
        for x in x0..x1 {
            let px = x as f32 - cx;
            let py = y as f32 - cy;
            let dist = if cfg.orb_shape == "circle" {
                px.hypot(py)
            } else {
                (shape_sdf(px, py, rad * 1.4, rad * 1.4, &cfg.orb_shape) + rad * 0.7).max(0.0)
            };
            let t = (1.0 - dist / rad).clamp(0.0, 1.0);
            let halo_a = t.powf(2.6) * 210.0;
            let core_t = (1.0 - dist / (rad * 0.27).max(3.0)).clamp(0.0, 1.0);
            let core_a = core_t.powf(1.4) * 255.0;
            let alpha = halo_a.max(core_a).clamp(0.0, 255.0);
            let r = (or_c + (255.0 - or_c) * core_t.powf(1.2)).clamp(0.0, 255.0);
            let g = (og_c + (250.0 - og_c) * core_t.powf(1.2)).clamp(0.0, 255.0);
            let b = (ob_c + (205.0 - ob_c) * core_t.powf(1.4)).clamp(0.0, 255.0);

            let af = alpha / 255.0;
            let idx = ((y * w + x) as usize) * 4;
            buf[idx] = (b * af).round() as u8;
            buf[idx + 1] = (g * af).round() as u8;
            buf[idx + 2] = (r * af).round() as u8;
            buf[idx + 3] = alpha.round() as u8;
        }
    }
    buf
}

fn build_glow_buffers(
    w: i32,
    h: i32,
    sw: i32,
    sh: i32,
    cfg: &UiConfig,
) -> (Vec<f32>, Vec<f32>, Vec<u8>, Vec<u8>) {
    let half_len = (sw * sh) as usize;
    let full_len = (w * h * 4) as usize;
    let mut half_rgba = vec![0u8; half_len * 4];
    let mut half_alpha_f = vec![0.0f32; half_len];
    let mut half_prog = vec![0.0f32; half_len];

    let glow_depth = ((sw.min(sh) as f32) * cfg.glow_reach_ratio).max(14.0);
    let [gr, gg, gb] = cfg.glow_rgb;
    let denom = ((sw - 1) + (sh - 1)).max(1) as f32;

    for y in 0..sh {
        let dy = y.min((sh - 1) - y) as f32;
        let ty = (1.0 - dy / glow_depth).clamp(0.0, 1.0);
        for x in 0..sw {
            let dx = x.min((sw - 1) - x) as f32;
            let tx = (1.0 - dx / glow_depth).clamp(0.0, 1.0);
            let edge_t = 1.0 - (1.0 - tx) * (1.0 - ty);
            let falloff = edge_t.powf(2.8);
            let alpha = if cfg.glow_enabled {
                (falloff * 235.0).clamp(0.0, 255.0)
            } else {
                0.0
            };

            let idx = (y * sw + x) as usize;
            half_alpha_f[idx] = alpha;
            half_prog[idx] = (((sw - 1) - x) + ((sh - 1) - y)) as f32 / denom;

            let p4 = idx * 4;
            half_rgba[p4] = (gr + (255.0 - gr) * edge_t.powi(3)).clamp(0.0, 255.0) as u8;
            half_rgba[p4 + 1] = (gg + (242.0 - gg) * edge_t.powi(3)).clamp(0.0, 255.0) as u8;
            half_rgba[p4 + 2] = (gb + (180.0 - gb) * edge_t.powi(4)).clamp(0.0, 255.0) as u8;
            half_rgba[p4 + 3] = alpha as u8;
        }
    }

    let mut full_buf = vec![0u8; full_len];
    upscale_premul_bgra(&half_rgba, sw, sh, w, h, &mut full_buf);
    (half_alpha_f, half_prog, half_rgba, full_buf)
}

impl OverlayState {
    fn new(hwnd: HWND, hit_hwnd: HWND, win_x: i32, win_y: i32, w: i32, h: i32, shared: Arc<Mutex<SharedState>>) -> Self {
        let ui_prog = load_ui_program();
        let cfg = ui_prog.config.clone();
        let sw = (w / 2).max(2);
        let sh = (h / 2).max(2);
        let full_len = (w * h * 4) as usize;

        let (half_alpha_f, half_prog, partial_half, full_buf) =
            build_glow_buffers(w, h, sw, sh, &cfg);
        let dot_buf = build_dot_buffer(w, h, &cfg);
        let partial_buf = vec![0u8; full_len];
        let comp_buf = vec![0u8; full_len];

        unsafe {
            let hdc_scr = GetDC(null_mut());
            let hdc_mem = CreateCompatibleDC(hdc_scr);
            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            let mut bits: *mut c_void = null_mut();
            let hbmp = CreateDIBSection(hdc_mem, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            let old_bmp = SelectObject(hdc_mem, hbmp as HGDIOBJ);
            let raster = TextRasterizer::new(hdc_scr, &cfg.toast_font, cfg.toast_size);
            let title_raster =
                TextRasterizer::new(hdc_scr, &cfg.toast_font, (cfg.toast_size - 2).max(12));

            let mut st = Self {
                hwnd,
                win_x,
                win_y,
                w,
                h,
                last_workarea_check: Instant::now(),
                sw,
                sh,
                hdc_scr,
                hdc_mem,
                hbmp,
                old_bmp,
                bits: bits as *mut u8,
                cfg: cfg.clone(),
                half_alpha_f,
                half_prog,
                full_buf,
                dot_buf,
                partial_half,
                partial_buf,
                comp_buf,
                buf_kind: BufKind::None,
                current_alpha: -1,
                was_active: false,
                anim_mode: AnimMode::Idle,
                anim_t: 0.0,
                cam_anim_t: 0.0,
                phase: 0.0,
                display_level: 0.0,
                f8_was_down: false,
                esc_was_down: false,
                last_f8_time: Instant::now(),
                raster,
                title_raster,
                title_mask: Vec::new(),
                title_h: 0,
                text_mask: Vec::new(),
                text_h: 0,
                title_rgb: [255, 217, 102],
                text_rgb: cfg.text_light_rgb,
                shadow_rgb: [17, 15, 12],
                ui_prog,
                prev_ui_prog: None,
                start_time: Instant::now(),
                last_tick: Instant::now(),
                particles: ParticleFrame::new(w, h, &cfg),
                pixel_text: PixelTextEffect::new(),
                news_panel: NewsPanel::new(hit_hwnd, hdc_scr),
                cached_draw_cmds: Vec::new(),
                tray: TrayIcon::register(hwnd),
                shared,
            };
            st.set_dot_intensity(0.55);
            st
        }
    }

    fn push_layered(&mut self, global_alpha: f32) {
        let alpha = (global_alpha * 255.0).round().clamp(0.0, 255.0) as i32;
        let pt_dst = POINT { x: self.win_x, y: self.win_y };
        let sz = SIZE { cx: self.w, cy: self.h };
        let pt_src = POINT { x: 0, y: 0 };
        let bf = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: alpha as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            UpdateLayeredWindow(
                self.hwnd,
                self.hdc_scr,
                &pt_dst,
                &sz,
                self.hdc_mem,
                &pt_src,
                0,
                &bf,
                ULW_ALPHA,
            );
        }
    }

    fn push_intensity(&mut self, intensity: f32) {
        let alpha = (intensity * 255.0).round().clamp(0.0, 255.0) as i32;
        if alpha == self.current_alpha {
            return;
        }
        self.current_alpha = alpha;
        self.push_layered(intensity);
    }

    fn sync_work_area(&mut self) {
        let (nx, ny, nw, nh) = query_overlay_work_area();
        if (nx, ny, nw, nh) == (self.win_x, self.win_y, self.w, self.h) {
            return;
        }
        self.win_x = nx;
        self.win_y = ny;
        if (nw, nh) != (self.w, self.h) {
            self.w = nw;
            self.h = nh;
            self.sw = (nw / 2).max(2);
            self.sh = (nh / 2).max(2);
            let full_len = (nw * nh * 4) as usize;
            unsafe {
                SelectObject(self.hdc_mem, self.old_bmp);
                if !self.hbmp.is_null() {
                    DeleteObject(self.hbmp as HGDIOBJ);
                }
                let mut bmi: BITMAPINFO = std::mem::zeroed();
                bmi.bmiHeader = BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: nw,
                    biHeight: -nh,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..std::mem::zeroed()
                };
                let mut bits: *mut c_void = null_mut();
                self.hbmp =
                    CreateDIBSection(self.hdc_mem, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
                self.old_bmp = SelectObject(self.hdc_mem, self.hbmp as HGDIOBJ);
                self.bits = bits as *mut u8;
            }
            let (half_alpha_f, half_prog, partial_half, full_buf) =
                build_glow_buffers(self.w, self.h, self.sw, self.sh, &self.cfg);
            self.half_alpha_f = half_alpha_f;
            self.half_prog = half_prog;
            self.partial_half = partial_half;
            self.full_buf = full_buf;
            self.dot_buf = build_dot_buffer(self.w, self.h, &self.cfg);
            self.particles = ParticleFrame::new(self.w, self.h, &self.cfg);
            self.partial_buf = vec![0u8; full_len];
            self.comp_buf = vec![0u8; full_len];
        }
        self.buf_kind = BufKind::None;
        self.current_alpha = -1;
        unsafe {
            SetWindowPos(
                self.hwnd,
                null_mut(),
                nx,
                ny,
                nw,
                nh,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
        }
    }

    fn apply_new_ui_config(&mut self, new_cfg: UiConfig) {
        let font_changed =
            new_cfg.toast_font != self.cfg.toast_font || new_cfg.toast_size != self.cfg.toast_size;
        self.cfg = new_cfg;
        let (half_alpha_f, half_prog, partial_half, full_buf) =
            build_glow_buffers(self.w, self.h, self.sw, self.sh, &self.cfg);
        self.half_alpha_f = half_alpha_f;
        self.half_prog = half_prog;
        self.partial_half = partial_half;
        self.full_buf = full_buf;
        self.dot_buf = build_dot_buffer(self.w, self.h, &self.cfg);
        self.particles = ParticleFrame::new(self.w, self.h, &self.cfg);
        self.buf_kind = BufKind::None;
        self.current_alpha = -1;
        if font_changed {
            self.raster.destroy();
            self.title_raster.destroy();
            self.raster = TextRasterizer::new(self.hdc_scr, &self.cfg.toast_font, self.cfg.toast_size);
            self.title_raster = TextRasterizer::new(
                self.hdc_scr,
                &self.cfg.toast_font,
                (self.cfg.toast_size - 2).max(12),
            );
        }
        self.refresh_text_colors();
    }

    fn overlay_camera_eye(&mut self) {
        if self.cam_anim_t <= 0.01 {
            return;
        }
        let e = ease_in_out(self.cam_anim_t);
        let target_sz = self.cfg.camera_size;
        let cw = (14.0 + (target_sz - 14.0) * e).round().clamp(14.0, target_sz);
        let is_rect = self.cfg.camera_shape == "rectangle";
        let ch = if is_rect { (cw * 0.75).round().max(10.0) } else { cw };
        let pad = 16.0f32;
        let x1 = (self.w as f32) - self.cfg.camera_offset_x;
        let y1 = (self.h as f32) - self.cfg.camera_offset_y;
        let x0 = x1 - cw;
        let y0 = y1 - ch;
        let cx = (x0 + x1) * 0.5;
        let cy = (y0 + y1) * 0.5;
        let pulse = 0.5 + 0.5 * (self.phase * 1.4).sin();
        let [gr, gg, gb] = self.cfg.glow_rgb;
        let gold_r = (gr + 15.0 * pulse).min(255.0);
        let gold_g = (gg + 24.0 * pulse).min(255.0);
        let gold_b = (gb + 42.0 * pulse).min(255.0);

        let (frame_opt, point_xy, highlights) = {
            let cam = Arc::clone(&self.shared.lock().unwrap().camera);
            let frame = cam.latest_frame();
            let pt = if e >= 0.8 { cam.point_marker() } else { (-1, -1) };
            let hls = if e >= 0.8 {
                frame
                    .as_ref()
                    .map(|f| cam.track_and_get_highlights(f))
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            (frame, pt, hls)
        };

        let (crop_x0, crop_y0, crop_w, crop_h, fw, fh) = if let Some(ref f) = frame_opt {
            let fw_f = f.width() as f32;
            let fh_f = f.height() as f32;
            if is_rect {
                (0.0, 0.0, fw_f, fh_f, f.width(), f.height())
            } else {
                let side = fw_f.min(fh_f).max(1.0);
                ((fw_f - side) * 0.5, (fh_f - side) * 0.5, side, side, f.width(), f.height())
            }
        } else {
            (0.0, 0.0, 1.0, 1.0, 1, 1)
        };

        let ix0 = ((x0 - pad).floor() as i32).max(0);
        let iy0 = ((y0 - pad).floor() as i32).max(0);
        let ix1 = ((x1 + pad).ceil() as i32).min(self.w);
        let iy1 = ((y1 + pad).ceil() as i32).min(self.h);

        for sy in iy0..iy1 {
            let py = (sy as f32) + 0.5 - cy;
            for sx in ix0..ix1 {
                let px = (sx as f32) + 0.5 - cx;
                let sdf = shape_sdf(px, py, cw, ch, &self.cfg.camera_shape);
                let cam_a = (0.5 - sdf / 1.2).clamp(0.0, 1.0);
                let halo_a = if self.cfg.glow_enabled {
                    let gt = (1.0 - sdf.max(0.0) / 13.0).clamp(0.0, 1.0);
                    gt.powf(2.5) * (0.78 + 0.16 * pulse)
                } else {
                    0.0
                };
                let total_a = cam_a.max(halo_a).clamp(0.0, 1.0);
                if total_a <= 0.002 {
                    continue;
                }

                let inner_edge = if self.cfg.glow_enabled {
                    (-(((-sdf).max(0.0) / 1.4).powi(2))).exp() * 0.35
                } else {
                    0.0
                };
                let (mut sr, mut sg, mut sb) = if cam_a > 0.02 {
                    if let Some(ref f) = frame_opt {
                        let u = ((sx as f32 - x0) / cw).clamp(0.0, 0.999);
                        let v = ((sy as f32 - y0) / ch).clamp(0.0, 0.999);
                        let fx = ((crop_x0 + u * crop_w) as u32).min(fw.saturating_sub(1));
                        let fy = ((crop_y0 + v * crop_h) as u32).min(fh.saturating_sub(1));
                        let p = f.get_pixel(fx, fy);
                        (p[0] as f32, p[1] as f32, p[2] as f32)
                    } else {
                        (24.0, 19.0, 11.0)
                    }
                } else {
                    (gold_r, gold_g, gold_b)
                };

                if cam_a > 0.02 && !highlights.is_empty() && cw >= 90.0 {
                    for (box_sq, [hr, hg, hb]) in &highlights {
                        let hx0 = x0 + box_sq[0] * cw;
                        let hy0 = y0 + box_sq[1] * ch;
                        let hx1 = x0 + box_sq[2] * cw;
                        let hy1 = y0 + box_sq[3] * ch;
                        let hw_b = ((hx1 - hx0) * 0.5).max(6.0);
                        let hh_b = ((hy1 - hy0) * 0.5).max(6.0);
                        let hrad = 10.0f32.min(hw_b * 0.4).min(hh_b * 0.4);
                        let hdx = (sx as f32 + 0.5 - (hx0 + hx1) * 0.5).abs() - (hw_b - hrad);
                        let hdy = (sy as f32 + 0.5 - (hy0 + hy1) * 0.5).abs() - (hh_b - hrad);
                        let hsdf =
                            hdx.max(0.0).hypot(hdy.max(0.0)) + hdx.max(hdy).min(0.0) - hrad;
                        let ad = hsdf.abs();
                        let hl_a = ((-((ad / 2.2).powi(2))).exp() * 0.92
                            + (-((ad / 6.5).powi(2))).exp() * (0.38 + 0.14 * pulse))
                            .clamp(0.0, 1.0)
                            * cam_a;
                        sr = sr * (1.0 - hl_a) + (*hr as f32) * hl_a;
                        sg = sg * (1.0 - hl_a) + (*hg as f32) * hl_a;
                        sb = sb * (1.0 - hl_a) + (*hb as f32) * hl_a;
                    }
                }

                if cam_a > 0.02
                    && (0..=1000).contains(&point_xy.0)
                    && (0..=1000).contains(&point_xy.1)
                    && cw >= 110.0
                {
                    let mx = x0 + (point_xy.0 as f32 / 1000.0) * cw;
                    let my = y0 + (point_xy.1 as f32 / 1000.0) * ch;
                    let mdist = (sx as f32 + 0.5 - mx).hypot(sy as f32 + 0.5 - my);
                    let ring_a = (-((mdist - 7.0) / 1.4).powi(2)).exp() * 0.95;
                    let dot_a = (1.0 - mdist / 3.2).clamp(0.0, 1.0);
                    let m_a = ring_a.max(dot_a).clamp(0.0, 1.0) * cam_a;
                    sr = sr * (1.0 - m_a) + 255.0 * m_a;
                    sg = sg * (1.0 - m_a) + 236.0 * m_a;
                    sb = sb * (1.0 - m_a) + 140.0 * m_a;
                }

                let gold_w = if self.cfg.glow_enabled {
                    if cam_a > 0.85 { inner_edge } else { 1.0 }
                } else {
                    0.0
                };
                sr = sr * (1.0 - gold_w) + gold_r * gold_w;
                sg = sg * (1.0 - gold_w) + gold_g * gold_w;
                sb = sb * (1.0 - gold_w) + gold_b * gold_w;

                let di = ((sy * self.w + sx) as usize) * 4;
                let inv = 1.0 - total_a;
                self.comp_buf[di] =
                    (sb * total_a + self.comp_buf[di] as f32 * inv).clamp(0.0, 255.0) as u8;
                self.comp_buf[di + 1] =
                    (sg * total_a + self.comp_buf[di + 1] as f32 * inv).clamp(0.0, 255.0) as u8;
                self.comp_buf[di + 2] =
                    (sr * total_a + self.comp_buf[di + 2] as f32 * inv).clamp(0.0, 255.0) as u8;
                self.comp_buf[di + 3] =
                    (total_a * 255.0 + self.comp_buf[di + 3] as f32 * inv).clamp(0.0, 255.0) as u8;
            }
        }
    }

    fn set_dot_intensity(&mut self, intensity: f32) {
        if self.cam_anim_t > 0.01 || !self.cached_draw_cmds.is_empty() {
            let n = self.dot_buf.len();
            for i in (0..n).step_by(4) {
                self.comp_buf[i] = ((self.dot_buf[i] as f32) * intensity) as u8;
                self.comp_buf[i + 1] = ((self.dot_buf[i + 1] as f32) * intensity) as u8;
                self.comp_buf[i + 2] = ((self.dot_buf[i + 2] as f32) * intensity) as u8;
                self.comp_buf[i + 3] = ((self.dot_buf[i + 3] as f32) * intensity) as u8;
            }
            if !self.cached_draw_cmds.is_empty() {
                ui_script::render_draw_cmds(
                    &mut self.comp_buf,
                    self.w,
                    self.h,
                    self.hdc_scr,
                    &self.cached_draw_cmds,
                );
            }
            self.overlay_camera_eye();
            unsafe {
                copy_nonoverlapping(self.comp_buf.as_ptr(), self.bits, n);
            }
            self.buf_kind = BufKind::Full;
            self.current_alpha = -1;
            self.push_layered(1.0);
            return;
        }
        if self.buf_kind != BufKind::Dot {
            unsafe {
                copy_nonoverlapping(self.dot_buf.as_ptr(), self.bits, self.dot_buf.len());
            }
            self.buf_kind = BufKind::Dot;
            self.current_alpha = -1;
        }
        self.push_intensity(intensity);
    }

    fn draw_text_mask_onto(
        &mut self,
        mask: &[u8],
        mask_h: i32,
        ox: i32,
        oy: i32,
        rgb: [u8; 3],
        text_alpha: f32,
    ) {
        if text_alpha <= 0.01 || mask.is_empty() || mask_h <= 0 {
            return;
        }
        let rows = mask_h.min((mask.len() as i32) / TEXT_BOX_W);
        let [sr, sg, sb] = self.shadow_rgb;
        let [tr, tg, tb] = rgb;
        for (dx, dy, s_mul) in [(2, 2, 0.28f32), (1, 1, 0.55f32)] {
            for ty in 0..rows {
                let sy = oy + ty + dy;
                if sy < 0 || sy >= self.h {
                    continue;
                }
                for tx in 0..TEXT_BOX_W {
                    let sx = ox + tx + dx;
                    if sx < 0 || sx >= self.w {
                        continue;
                    }
                    let m = mask[(ty * TEXT_BOX_W + tx) as usize];
                    if m == 0 {
                        continue;
                    }
                    let sa = (m as f32 / 255.0) * s_mul * text_alpha;
                    let di = ((sy * self.w + sx) as usize) * 4;
                    let inv = 1.0 - sa;
                    self.comp_buf[di] = (sb as f32 * sa + self.comp_buf[di] as f32 * inv).min(255.0) as u8;
                    self.comp_buf[di + 1] = (sg as f32 * sa + self.comp_buf[di + 1] as f32 * inv).min(255.0) as u8;
                    self.comp_buf[di + 2] = (sr as f32 * sa + self.comp_buf[di + 2] as f32 * inv).min(255.0) as u8;
                    self.comp_buf[di + 3] = (sa * 255.0 + self.comp_buf[di + 3] as f32 * inv).min(255.0) as u8;
                }
            }
        }
        for ty in 0..rows {
            let sy = oy + ty;
            if sy < 0 || sy >= self.h {
                continue;
            }
            for tx in 0..TEXT_BOX_W {
                let sx = ox + tx;
                if sx < 0 || sx >= self.w {
                    continue;
                }
                let m = mask[(ty * TEXT_BOX_W + tx) as usize];
                if m == 0 {
                    continue;
                }
                let ta = (m as f32 / 255.0) * text_alpha;
                let di = ((sy * self.w + sx) as usize) * 4;
                let inv = 1.0 - ta;
                self.comp_buf[di] = (tb as f32 * ta + self.comp_buf[di] as f32 * inv).min(255.0) as u8;
                self.comp_buf[di + 1] = (tg as f32 * ta + self.comp_buf[di + 1] as f32 * inv).min(255.0) as u8;
                self.comp_buf[di + 2] = (tr as f32 * ta + self.comp_buf[di + 2] as f32 * inv).min(255.0) as u8;
                self.comp_buf[di + 3] = (ta * 255.0 + self.comp_buf[di + 3] as f32 * inv).min(255.0) as u8;
            }
        }
    }

    fn composite_glow_and_text(&mut self, glow_src: &[u8], glow_alpha: f32, text_alpha: f32) {
        let time_s = self.start_time.elapsed().as_secs_f32();
        if self.cfg.pixel_ui {
            self.comp_buf.fill(0);
            self.particles
                .render(&mut self.comp_buf, self.w, self.h, &self.cfg, glow_alpha, time_s);
        } else {
            let n = glow_src.len().min(self.comp_buf.len());
            for i in (0..n).step_by(4) {
                self.comp_buf[i] = ((glow_src[i] as f32) * glow_alpha) as u8;
                self.comp_buf[i + 1] = ((glow_src[i + 1] as f32) * glow_alpha) as u8;
                self.comp_buf[i + 2] = ((glow_src[i + 2] as f32) * glow_alpha) as u8;
                self.comp_buf[i + 3] = ((glow_src[i + 3] as f32) * glow_alpha) as u8;
            }
        }

        let ox = self.cfg.toast_x;
        let oy = self.cfg.toast_y;
        let title_m = std::mem::take(&mut self.title_mask);
        let body_m = std::mem::take(&mut self.text_mask);
        let th = self.title_h;
        let bh = self.text_h;
        self.draw_text_mask_onto(&title_m, th, ox, oy, self.title_rgb, text_alpha);
        let gap = if th > 0 { 6 } else { 0 };
        let body_y = oy + th + gap;
        if !self.cfg.pixel_ui || self.pixel_text.use_fallback {
            self.draw_text_mask_onto(&body_m, bh, ox, body_y, self.text_rgb, text_alpha);
        } else {
            self.pixel_text
                .render(&mut self.comp_buf, self.w, self.h, &self.cfg, text_alpha);
        }
        self.title_mask = title_m;
        self.text_mask = body_m;

        if !self.cached_draw_cmds.is_empty() {
            ui_script::render_draw_cmds(
                &mut self.comp_buf,
                self.w,
                self.h,
                self.hdc_scr,
                &self.cached_draw_cmds,
            );
        }
        self.overlay_camera_eye();
        self.news_panel
            .render(&mut self.comp_buf, self.w, self.h, &self.cfg, time_s);

        unsafe {
            copy_nonoverlapping(self.comp_buf.as_ptr(), self.bits, self.comp_buf.len());
        }
        self.buf_kind = BufKind::Full;
        self.current_alpha = -1;
        self.push_layered(1.0);
    }

    fn set_wrap_progress(&mut self, eased_t: f32, intensity: f32, text_alpha: f32) {
        if self.cfg.pixel_ui {
            self.buf_kind = BufKind::Partial;
            self.composite_glow_and_text(&[], intensity, text_alpha);
            return;
        }
        let feather = 0.12f32;
        let head = eased_t * (1.0 + feather);
        for i in 0..self.half_alpha_f.len() {
            let mask = ((head - self.half_prog[i]) / feather).clamp(0.0, 1.0);
            self.partial_half[i * 4 + 3] = (self.half_alpha_f[i] * mask) as u8;
        }
        upscale_premul_bgra(
            &self.partial_half,
            self.sw,
            self.sh,
            self.w,
            self.h,
            &mut self.partial_buf,
        );
        self.buf_kind = BufKind::Partial;
        let pbuf = std::mem::take(&mut self.partial_buf);
        self.composite_glow_and_text(&pbuf, intensity, text_alpha);
        self.partial_buf = pbuf;
    }

    fn refresh_text_colors(&mut self) {
        let lum = self.raster.sample_bg_luminance(self.hdc_scr, self.cfg.toast_x, self.cfg.toast_y);
        if lum >= 140.0 {
            self.title_rgb = [138, 90, 5];
            self.text_rgb = self.cfg.text_dark_rgb;
            self.shadow_rgb = [247, 244, 236];
        } else {
            self.title_rgb = [255, 217, 102];
            self.text_rgb = self.cfg.text_light_rgb;
            self.shadow_rgb = [17, 15, 12];
        }
    }

    fn toggle_listen_or_interrupt(&mut self) {
        actions::release_all_holds();
        let cur_mode = { self.shared.lock().unwrap().mode };
        if cur_mode == SessionMode::Listening {
            let g = self.shared.lock().unwrap();
            g.stop_flag.store(true, Ordering::Relaxed);
            g.session_gen.fetch_add(1, Ordering::SeqCst);
            drop(g);
            clear_goal_state(&self.shared);
            return;
        }
        let (new_gen, new_stop, prev_goal, prev_plan, prev_prog) = {
            let mut g = self.shared.lock().unwrap();
            let was_working = cur_mode == SessionMode::Thinking || cur_mode == SessionMode::Speaking;
            let pg = if was_working {
                if !g.active_goal.is_empty() {
                    g.active_goal.clone()
                } else {
                    g.unfinished_goal.clone()
                }
            } else {
                g.unfinished_goal.clone()
            };
            let pp = if was_working {
                if !g.active_plan.is_empty() {
                    g.active_plan.clone()
                } else {
                    g.unfinished_plan.clone()
                }
            } else {
                g.unfinished_plan.clone()
            };
            let pprog = if was_working {
                g.active_progress.clone()
            } else {
                String::new()
            };
            g.stop_flag.store(true, Ordering::Relaxed);
            let next_gen = g.session_gen.fetch_add(1, Ordering::SeqCst) + 1;
            let st = Arc::new(AtomicBool::new(false));
            g.stop_flag = Arc::clone(&st);
            g.mode = SessionMode::Listening;
            g.title_text = "Glass Assistant".to_string();
            g.display_text = if pg.is_empty() {
                "Listening...".to_string()
            } else {
                "Listening... (add or say \"stop\")".to_string()
            };
            g.text_dirty = true;
            g.fade_at = None;
            (next_gen, st, pg, pp, pprog)
        };
        let sh_cl = Arc::clone(&self.shared);
        thread::spawn(move || {
            run_conversation_loop(sh_cl, new_gen, new_stop, prev_goal, prev_plan, prev_prog)
        });
    }

    fn stop_active_session(&mut self) {
        actions::release_all_holds();
        clear_goal_state(&self.shared);
        let mut g = self.shared.lock().unwrap();
        g.stop_flag.store(true, Ordering::Relaxed);
        g.session_gen.fetch_add(1, Ordering::SeqCst);
        if g.mode != SessionMode::Idle {
            g.display_text = "Stopped.".to_string();
            g.text_dirty = true;
            g.mode = SessionMode::Idle;
        }
    }

    fn show_tray_menu(&self) {
        let (mode_lbl, wake_on) = {
            let g = self.shared.lock().unwrap();
            let lbl = match g.screen_mode {
                ScreenMode::Auto => "Auto",
                ScreenMode::Always => "Always",
                ScreenMode::Off => "Off",
            };
            (lbl, g.voice_profile.wake_word_enabled)
        };
        let active_prof = profiles::active_profile_name();
        self.tray.show_menu(mode_lbl, &active_prof, wake_on);
    }

    fn handle_tray_command(&mut self, cmd_id: usize) {
        match cmd_id {
            tray::ID_TRAY_TOGGLE => self.toggle_listen_or_interrupt(),
            tray::ID_TRAY_WAKE => {
                let mut g = self.shared.lock().unwrap();
                g.voice_profile.wake_word_enabled = !g.voice_profile.wake_word_enabled;
                let vp = g.voice_profile.clone();
                drop(g);
                if let Some(base) = profiles::get_user_data_dir() {
                    let _ = voice_id::save_voice_profile(&base, &vp);
                }
            }
            tray::ID_TRAY_VISION => {
                let mut g = self.shared.lock().unwrap();
                g.screen_mode = match g.screen_mode {
                    ScreenMode::Auto => ScreenMode::Always,
                    ScreenMode::Always => ScreenMode::Off,
                    ScreenMode::Off => ScreenMode::Auto,
                };
            }
            tray::ID_TRAY_STOP => self.stop_active_session(),
            tray::ID_TRAY_SAVE_PROFILE => {
                let sh = Arc::clone(&self.shared);
                thread::spawn(move || {
                    let (sp, cur_src, stop_arc, lvl_arc) = {
                        let g = sh.lock().unwrap();
                        (
                            Arc::clone(&g.speaker),
                            g.current_ui_src.clone(),
                            Arc::clone(&g.stop_flag),
                            Arc::clone(&g.audio_level),
                        )
                    };
                    let Some(base) = ensure_save_folder_interactive(&sp, &stop_arc, &lvl_arc) else {
                        return;
                    };
                    let msg = match profiles::save_profile(&base, "", &cur_src) {
                        Ok(n) => format!("Saved profile as {n}."),
                        Err(e) => format!("Could not save profile: {e}"),
                    };
                    sp.speak_streamed(&msg, &stop_arc, &lvl_arc, |_| {});
                });
            }
            tray::ID_TRAY_LIST_PROFILES => {
                let sh = Arc::clone(&self.shared);
                thread::spawn(move || {
                    let (sp, stop_arc, lvl_arc) = {
                        let g = sh.lock().unwrap();
                        (
                            Arc::clone(&g.speaker),
                            Arc::clone(&g.stop_flag),
                            Arc::clone(&g.audio_level),
                        )
                    };
                    let msg = profiles::list_profiles_text();
                    sp.speak_streamed(&msg, &stop_arc, &lvl_arc, |_| {});
                });
            }
            tray::ID_TRAY_MOVE_SAVE_DIR => {
                let sh = Arc::clone(&self.shared);
                thread::spawn(move || {
                    let (sp, stop_arc, lvl_arc) = {
                        let g = sh.lock().unwrap();
                        (
                            Arc::clone(&g.speaker),
                            Arc::clone(&g.stop_flag),
                            Arc::clone(&g.audio_level),
                        )
                    };
                    sp.speak_streamed(
                        "Where should I move your customizations? Please pick a folder.",
                        &stop_arc,
                        &lvl_arc,
                        |_| {},
                    );
                    let msg = if let Some(new_dir) = profiles::prompt_folder_picker(
                        "Where should I move your customizations?",
                    ) {
                        profiles::move_save_location(&new_dir).unwrap_or_else(|e| e)
                    } else {
                        "Cancelled — kept your current save location.".to_string()
                    };
                    sp.speak_streamed(&msg, &stop_arc, &lvl_arc, |_| {});
                });
            }
            tray::ID_TRAY_RESET_DEFAULT => {
                let (def_src, _) = profiles::reset_to_default();
                let mut g = self.shared.lock().unwrap();
                g.current_ui_src = def_src.clone();
                g.pending_ui_src = Some(def_src);
            }
            tray::ID_TRAY_QUIT => unsafe {
                DestroyWindow(self.hwnd);
            },
            _ => {}
        }
    }

    fn tick(&mut self) {
        let dt = self.last_tick.elapsed().as_secs_f32().clamp(0.005, 0.05);
        self.last_tick = Instant::now();
        let dt_30 = dt * 30.0;
        if self.last_workarea_check.elapsed() >= Duration::from_secs(2) {
            self.last_workarea_check = Instant::now();
            self.sync_work_area();
        }
        let f8_down = unsafe { (GetAsyncKeyState(VK_F8 as i32) as u16 & 0x8000) != 0 };
        if f8_down && !self.f8_was_down && self.last_f8_time.elapsed().as_secs_f32() >= 0.35 {
            self.last_f8_time = Instant::now();
            self.toggle_listen_or_interrupt();
        }
        self.f8_was_down = f8_down;

        let esc_down = unsafe { (GetAsyncKeyState(VK_ESCAPE as i32) as u16 & 0x8000) != 0 };
        if esc_down && !self.esc_was_down {
            let is_active_now = self.shared.lock().unwrap().mode != SessionMode::Idle;
            if is_active_now {
                self.stop_active_session();
            }
        }
        self.esc_was_down = esc_down;

        let pending_src = {
            let mut g = self.shared.lock().unwrap();
            g.pending_ui_src.take()
        };
        if let Some(src) = pending_src {
            if let Ok(new_prog) = UiProgram::compile_and_validate(&src) {
                let new_cfg = new_prog.config.clone();
                let old = std::mem::replace(&mut self.ui_prog, new_prog);
                self.prev_ui_prog = Some(old);
                self.apply_new_ui_config(new_cfg);
            }
        }

        let (mode, target_lvl, title_opt, text_opt, fade_at, cam_active_now) = {
            let mut g = self.shared.lock().unwrap();
            let lvl = f32::from_bits(g.audio_level.load(Ordering::Relaxed));
            let (tt, txt) = if g.text_dirty {
                g.text_dirty = false;
                (Some(g.title_text.clone()), Some(g.display_text.clone()))
            } else {
                (None, None)
            };
            (g.mode, lvl, tt, txt, g.fade_at, g.camera.is_active())
        };

        if self.ui_prog.has_draw {
            let mode_str = match mode {
                SessionMode::Idle => "idle",
                SessionMode::Listening => "listening",
                SessionMode::Thinking => "thinking",
                SessionMode::Speaking => "speaking",
            };
            let st_map = ui_script::make_state_map(
                self.w,
                self.h,
                self.start_time.elapsed().as_secs_f64(),
                mode_str,
                cam_active_now,
                target_lvl,
            );
            match self.ui_prog.run_draw(st_map) {
                Ok(cmds) => self.cached_draw_cmds = cmds,
                Err(err_msg) => {
                    self.cached_draw_cmds.clear();
                    if let Some(prev) = self.prev_ui_prog.take() {
                        let _ = fs::write(brain::resolve_ui_rhai_path(), &prev.src);
                        let cfg = prev.config.clone();
                        self.ui_prog = prev;
                        self.apply_new_ui_config(cfg);
                    } else {
                        let def = UiProgram::compile_and_validate(DEFAULT_UI_RHAI).unwrap();
                        let cfg = def.config.clone();
                        self.ui_prog = def;
                        self.apply_new_ui_config(cfg);
                    }
                    let (sp, stop_arc, lvl_arc) = {
                        let g = self.shared.lock().unwrap();
                        (
                            Arc::clone(&g.speaker),
                            Arc::clone(&g.stop_flag),
                            Arc::clone(&g.audio_level),
                        )
                    };
                    thread::spawn(move || {
                        let msg = format!(
                            "The UI script hit a runtime error, so I restored the previous UI. {err_msg}"
                        );
                        sp.speak_streamed(&msg, &stop_arc, &lvl_arc, |_| {});
                    });
                }
            }
        } else {
            self.cached_draw_cmds.clear();
        }

        if target_lvl > self.display_level {
            self.display_level += (target_lvl - self.display_level) * 0.45;
        } else {
            self.display_level += (target_lvl - self.display_level) * 0.18;
        }

        self.phase += 0.09 * dt_30;
        let cam_active = self.shared.lock().unwrap().camera.is_active();
        if cam_active {
            self.cam_anim_t = (self.cam_anim_t + 0.055 * dt_30).min(1.0);
        } else {
            self.cam_anim_t = (self.cam_anim_t - 0.055 * dt_30).max(0.0);
        }
        let is_active = mode != SessionMode::Idle;
        if is_active && !self.was_active {
            self.title_mask.clear();
            self.title_h = 0;
            self.text_mask.clear();
            self.text_h = 0;
            self.pixel_text.clear();
            match self.anim_mode {
                AnimMode::Idle => {
                    self.anim_mode = AnimMode::DotFadeOut;
                    self.anim_t = 1.0;
                }
                AnimMode::DotFadeIn | AnimMode::UnwrapOut => {
                    self.anim_mode = AnimMode::WrapIn;
                }
                _ => {}
            }
        } else if !is_active && self.was_active {
            resume_media_on_orb(&self.shared);
            self.pixel_text.start_return();
            if self.anim_mode == AnimMode::DotFadeOut {
                self.anim_mode = AnimMode::DotFadeIn;
            } else {
                self.anim_mode = AnimMode::UnwrapOut;
                self.anim_t = self.anim_t.max(0.0);
            }
        }
        self.was_active = is_active;

        if let (Some(tt), Some(txt)) = (title_opt, text_opt) {
            if self.text_mask.is_empty() && (!txt.is_empty() || !tt.is_empty()) {
                self.refresh_text_colors();
            }
            let (tm, th) = self.title_raster.rasterize_mask(&tt);
            let (bm, bh) = self.raster.rasterize_mask(&txt);
            self.title_mask = tm;
            self.title_h = th;
            self.text_mask = bm;
            self.text_h = bh;
            let gap = if th > 0 { 6 } else { 0 };
            let body_y = self.cfg.toast_y + th + gap;
            self.pixel_text
                .sync_from_mask(&self.text_mask, bh, &txt, self.cfg.toast_x, body_y);
        }

        let post_fade_alpha = if let Some(deadline) = fade_at {
            if Instant::now() >= deadline {
                let over_s = deadline.elapsed().as_secs_f32();
                (1.0 - over_s / 0.40).clamp(0.0, 1.0)
            } else {
                1.0
            }
        } else {
            1.0
        };

        let (news_dirty, news_open_flag, news_items_opt, news_src_lbl) = {
            let mut g = self.shared.lock().unwrap();
            if g.news_dirty {
                g.news_dirty = false;
                let items = if g.news_open {
                    Some(g.news_items.clone())
                } else {
                    None
                };
                (true, g.news_open, items, g.news_source_label.clone())
            } else {
                (false, g.news_open, None, String::new())
            }
        };
        if news_dirty {
            if news_open_flag {
                if let Some(items) = news_items_opt {
                    self.news_panel.set_news(items, news_src_lbl, self.w, self.h);
                }
            } else {
                self.news_panel.close_all();
            }
        }

        let time_s = self.start_time.elapsed().as_secs_f32();
        if self.cfg.pixel_ui {
            self.pixel_text.step(dt, time_s);
        }
        self.news_panel
            .step(dt, time_s, self.w, self.h, self.cfg.pixel_ui);
        self.news_panel.sync_hit_region(self.win_x, self.win_y, self.w, self.h);
        match self.anim_mode {
            AnimMode::DotFadeOut => {
                let flash = self
                    .shared
                    .lock()
                    .unwrap()
                    .wake_orb_flash_until
                    .map(|t| Instant::now() < t)
                    .unwrap_or(false);
                self.anim_t = (self.anim_t - 0.14 * dt_30).max(0.0);
                self.set_dot_intensity(if flash { 1.0 } else { self.anim_t * 0.9 });
                if self.anim_t <= 0.01 {
                    self.set_dot_intensity(0.0);
                    self.particles.reset();
                    self.anim_mode = AnimMode::WrapIn;
                    self.anim_t = 0.0;
                }
            }
            AnimMode::WrapIn => {
                self.anim_t = (self.anim_t + self.cfg.wrap_speed * dt_30).min(1.0);
                let eased = ease_in_out(self.anim_t);
                if self.cfg.pixel_ui {
                    self.particles.step(dt, time_s, eased * 1.06, true, false, 1.2);
                }
                self.set_wrap_progress(eased, 0.92, 0.0);
                if self.anim_t >= 1.0 {
                    self.anim_mode = AnimMode::Active;
                    self.refresh_text_colors();
                    if self.cfg.pixel_ui {
                        self.composite_glow_and_text(&[], 0.78, post_fade_alpha);
                    } else {
                        let fbuf = std::mem::take(&mut self.full_buf);
                        self.composite_glow_and_text(&fbuf, 0.72, post_fade_alpha);
                        self.full_buf = fbuf;
                    }
                }
            }
            AnimMode::Active => {
                let (intensity, activity) = match mode {
                    SessionMode::Speaking => ((0.28 + 0.72 * self.display_level).min(1.0), 1.4 + 1.6 * self.display_level),
                    SessionMode::Listening => ((0.74 + 0.26 * self.display_level).min(1.0), 1.25 + 0.6 * self.display_level),
                    _ => (0.48 + 0.34 * (0.5 + 0.5 * self.phase.sin()), 1.0),
                };
                if self.cfg.pixel_ui {
                    self.particles.step(dt, time_s, 1.1, false, false, activity);
                    self.composite_glow_and_text(&[], intensity, post_fade_alpha);
                } else {
                    let fbuf = std::mem::take(&mut self.full_buf);
                    self.composite_glow_and_text(&fbuf, intensity, post_fade_alpha);
                    self.full_buf = fbuf;
                }
            }
            AnimMode::UnwrapOut => {
                self.anim_t = (self.anim_t - self.cfg.wrap_speed * dt_30).max(0.0);
                let eased = ease_in_out(self.anim_t);
                if self.anim_t > 0.01 {
                    if self.cfg.pixel_ui {
                        self.particles.step(dt, time_s, eased * 1.06, false, true, 1.0);
                    }
                    self.set_wrap_progress(eased, 0.88, eased * post_fade_alpha);
                } else {
                    self.particles.reset();
                    self.title_mask.clear();
                    self.title_h = 0;
                    self.text_mask.clear();
                    self.text_h = 0;
                    self.set_dot_intensity(0.0);
                    self.anim_mode = AnimMode::DotFadeIn;
                    self.anim_t = 0.0;
                }
            }
            AnimMode::DotFadeIn => {
                self.anim_t = (self.anim_t + 0.12 * dt_30).min(1.0);
                self.set_dot_intensity(self.anim_t * 0.75);
                if self.anim_t >= 1.0 {
                    self.anim_mode = AnimMode::Idle;
                }
            }
            AnimMode::Idle => {
                let breathe = 0.5 + 0.5 * (self.phase * 0.75).sin();
                let dot_i = 0.32 + 0.58 * breathe;
                if self.news_panel.has_any_visible() {
                    for i in (0..self.comp_buf.len()).step_by(4) {
                        self.comp_buf[i] = ((self.dot_buf[i] as f32) * dot_i) as u8;
                        self.comp_buf[i + 1] = ((self.dot_buf[i + 1] as f32) * dot_i) as u8;
                        self.comp_buf[i + 2] = ((self.dot_buf[i + 2] as f32) * dot_i) as u8;
                        self.comp_buf[i + 3] = ((self.dot_buf[i + 3] as f32) * dot_i) as u8;
                    }
                    self.news_panel
                        .render(&mut self.comp_buf, self.w, self.h, &self.cfg, time_s);
                    unsafe {
                        copy_nonoverlapping(self.comp_buf.as_ptr(), self.bits, self.comp_buf.len());
                    }
                    self.buf_kind = BufKind::Full;
                    self.current_alpha = -1;
                    self.push_layered(1.0);
                } else {
                    self.set_dot_intensity(dot_i);
                }
            }
        }
    }

    fn destroy(&mut self) {
        self.tray.unregister();
        resume_media_on_orb(&self.shared);
        {
            let g = self.shared.lock().unwrap();
            g.camera.stop();
            g.brain.close();
        }
        self.raster.destroy();
        self.title_raster.destroy();
        self.news_panel.destroy();
        unsafe {
            SelectObject(self.hdc_mem, self.old_bmp);
            DeleteObject(self.hbmp as HGDIOBJ);
            DeleteDC(self.hdc_mem);
            ReleaseDC(null_mut(), self.hdc_scr);
        }
    }
}

static mut STATE_PTR: *mut OverlayState = null_mut();

unsafe extern "system" fn widget_hit_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEMOVE => {
            let lx = (lparam & 0xFFFF) as i16 as i32;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            unsafe {
                if !STATE_PTR.is_null() {
                    let st = &mut *STATE_PTR;
                    st.news_panel.handle_mouse_move(lx, ly, st.w, st.h);
                }
            }
            0
        }
        WM_LBUTTONDOWN => {
            let lx = (lparam & 0xFFFF) as i16 as i32;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            unsafe {
                if !STATE_PTR.is_null() {
                    let st = &mut *STATE_PTR;
                    st.news_panel.handle_mouse_down(lx, ly, st.w, st.h);
                }
            }
            0
        }
        WM_MOUSELEAVE_MSG => {
            unsafe {
                if !STATE_PTR.is_null() {
                    let st = &mut *STATE_PTR;
                    st.news_panel.hover_card = None;
                    if let Some(ref mut rd) = st.news_panel.reader {
                        rd.dragging_bar = false;
                    }
                }
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) & 0xFFFF) as i16;
            unsafe {
                if !STATE_PTR.is_null() {
                    (*STATE_PTR).news_panel.handle_mouse_wheel(delta);
                }
            }
            0
        }
        WM_LBUTTONUP => {
            let lx = (lparam & 0xFFFF) as i16 as i32;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            unsafe {
                if !STATE_PTR.is_null() {
                    let st = &mut *STATE_PTR;
                    st.news_panel.handle_click(lx, ly, st.win_x, st.win_y, st.w, st.h);
                }
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => HTTRANSPARENT as LRESULT,
        WM_TIMER => {
            unsafe {
                if !STATE_PTR.is_null() {
                    (*STATE_PTR).tick();
                }
            }
            0
        }
        tray::WM_TRAYICON => {
            let ev = lparam as u32;
            if ev == WM_RBUTTONUP || ev == WM_LBUTTONUP {
                unsafe {
                    if !STATE_PTR.is_null() {
                        (*STATE_PTR).show_tray_menu();
                    }
                }
            }
            0
        }
        WM_COMMAND => {
            unsafe {
                if !STATE_PTR.is_null() {
                    (*STATE_PTR).handle_tray_command(wparam & 0xFFFF);
                }
            }
            0
        }
        WM_SETTINGCHANGE | WM_DISPLAYCHANGE => {
            unsafe {
                if !STATE_PTR.is_null() {
                    (*STATE_PTR).sync_work_area();
                }
            }
            0
        }
        WM_DESTROY => {
            actions::release_all_holds();
            unsafe {
                if !STATE_PTR.is_null() {
                    let mut boxed = Box::from_raw(STATE_PTR);
                    STATE_PTR = null_mut();
                    boxed.destroy();
                }
                PostQuitMessage(0);
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn main() {
    let shared = Arc::new(Mutex::new(SharedState::new()));
    let brain_warm = {
        let g = shared.lock().unwrap();
        Arc::clone(&g.brain)
    };
    thread::spawn(move || brain_warm.warmup());
    spawn_wake_word_thread(&shared);

    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let hinst = GetModuleHandleW(null());
        let cls_name = to_wide("GlassAssistantRustOverlay");
        let title = to_wide("Glass Assistant (Rust)");

        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst,
            lpszClassName: cls_name.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassW(&wc);

        let hit_cls = to_wide("GlassAssistantWidgetHit");
        let hit_wc = WNDCLASSW {
            lpfnWndProc: Some(widget_hit_wnd_proc),
            hInstance: hinst,
            lpszClassName: hit_cls.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassW(&hit_wc);

        let (wx, wy, w, h) = query_overlay_work_area();
        let ex_style =
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
        let hwnd = CreateWindowExW(
            ex_style,
            cls_name.as_ptr(),
            title.as_ptr(),
            WS_POPUP | WS_VISIBLE,
            wx,
            wy,
            w,
            h,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );
        if hwnd.is_null() {
            return;
        }
        SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);

        let hit_title = to_wide("Glass Assistant Widgets");
        let hit_hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            hit_cls.as_ptr(),
            hit_title.as_ptr(),
            WS_POPUP,
            wx,
            wy,
            w,
            h,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );
        if !hit_hwnd.is_null() {
            SetLayeredWindowAttributes(hit_hwnd, 0, 1, LWA_ALPHA);
        }

        let state = Box::new(OverlayState::new(hwnd, hit_hwnd, wx, wy, w, h, shared));
        STATE_PTR = Box::into_raw(state);
        SetTimer(hwnd, 1, 16, None);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fast_lane_and_brain_and_tts() {
        // 1. Fast-lane checks (0s brain wait)
        match fast_lane::match_fast_lane("what time is it?") {
            Some(FastOutcome::Reply { text, end_conversation: false, .. }) => {
                assert!(text.starts_with("It's "), "{text}");
            }
            _ => panic!("time fast-lane failed"),
        }
        match fast_lane::match_fast_lane("turn back into a dot") {
            Some(FastOutcome::Reply { end_conversation: true, .. }) => {}
            _ => panic!("dismiss fast-lane failed"),
        }
        assert!(matches!(fast_lane::match_fast_lane("stop"), Some(FastOutcome::StopImmediate)));

        // 2. Brain check (gemini-4-hydrogen-low via agy.exe)
        let b = AntigravityBrain::new();
        let res = b.ask("What is 12 times 5?", ScreenMode::Off, "", "", "", "", false, false, None, "", "", None);
        assert!(
            res.reply.contains("60") || res.reply.to_lowercase().contains("sixty"),
            "{}",
            res.reply
        );
        let res_end = b.ask("im done with you for now", ScreenMode::Off, "", "", "", "", false, false, None, "", "", None);
        assert!(res_end.end_conversation, "{res_end:?}");
        b.close();

        // 3. Streamed TTS + word progress check (multi-sentence, fast start, synced words)
        let sp = Arc::new(VoiceSpeaker::new());
        let stop = AtomicBool::new(false);
        let lvl = AtomicU32::new(0);
        let mut progs = Vec::new();
        let t_tts = Instant::now();
        let mut first_voice_ms = None;
        sp.speak_streamed(
            "The answer is 60. Here is a second sentence so you can see the words appear smoothly in sync.",
            &stop,
            &lvl,
            |p| {
                if first_voice_ms.is_none() {
                    first_voice_ms = Some(t_tts.elapsed().as_millis());
                }
                progs.push(p);
            },
        );
        assert!(
            progs.len() >= 4 && *progs.last().unwrap() == 1.0,
            "expected multi-step word sync progress, got {:?}",
            progs
        );
        println!("First voice progress in {:?} ms, {} ticks", first_voice_ms, progs.len());
    }

    #[test]
    fn test_gsmtc_pause_and_resume_lifecycle() {
        // 1. Paused sessions are left untouched (returns empty list when none playing)
        let paused = fast_lane::gsmtc_pause_playing();
        assert!(paused.is_some(), "GSMTC should succeed");
        assert!(fast_lane::gsmtc_resume_sessions(&[]));

        // 2. SharedState clears paused_media_ids when returning to orb
        let sh = Arc::new(Mutex::new(SharedState::new()));
        sh.lock()
            .unwrap()
            .paused_media_ids
            .push("OperaSoftware.OperaGXWebBrowser.1783098447".to_string());
        resume_media_on_orb(&sh);
        assert!(sh.lock().unwrap().paused_media_ids.is_empty());
        thread::sleep(Duration::from_millis(350));
        // Ensure Opera GX stays paused if it was paused before
        fast_lane::gsmtc_pause_playing();
    }

    #[test]
    fn test_step5_screen_vision_and_actions() {
        for phrase in [
            "what window is open",
            "read this page",
            "look at my desktop",
            "what youtube video is this",
            "open that app",
            "what's open in my browser",
            "see my screen",
            "watch my screen",
        ] {
            assert!(
                brain::needs_screenshot(phrase, ScreenMode::Auto),
                "expected screenshot for: {phrase}"
            );
        }
        assert!(!brain::needs_screenshot("what time is it", ScreenMode::Auto));
        assert!(brain::needs_screenshot("hello", ScreenMode::Always));
        assert!(!brain::needs_screenshot("look at my screen", ScreenMode::Off));

        assert!(matches!(
            fast_lane::match_fast_lane("walk"),
            Some(FastOutcome::Actions { .. })
        ));
        assert!(matches!(
            fast_lane::match_fast_lane("sprint"),
            Some(FastOutcome::Actions { .. })
        ));
        assert!(matches!(
            fast_lane::match_fast_lane("turn left"),
            Some(FastOutcome::Actions { .. })
        ));
        assert!(matches!(
            fast_lane::match_fast_lane("open inventory"),
            Some(FastOutcome::Actions { .. })
        ));

        let b = AntigravityBrain::new();
        let screen_res = b.ask(
            "Look at the attached screenshot image itself and describe two specific visual things or text visible on screen (not just the window titles).",
            ScreenMode::Auto,
            "",
            "",
            "",
            "",
            false,
            true,
            Some("cam_frame.jpg"),
            "",
            "",
            None,
        );
        println!("LIVE SCREEN REPLY: {}", screen_res.reply);
        assert!(screen_res.used_screen, "screenshot must still be captured even when camera is ON");
        assert!(!screen_res.reply.trim().is_empty(), "empty screen reply");
        assert!(
            !screen_res.reply.to_lowercase().contains("permission"),
            "brain must not refuse permission: {}",
            screen_res.reply
        );
        let logged = fs::read_to_string(b.runtime_dir().join("brain_prompt.log")).unwrap_or_default();
        assert!(logged.contains("Current live screen: @screen_"), "{logged}");
        b.close();

        let summary = actions::run_actions(
            &[
                brain::BrainAction {
                    kind: "wait".into(),
                    seconds: 0.05,
                    ..Default::default()
                },
                brain::BrainAction {
                    kind: "release_holds".into(),
                    ..Default::default()
                },
            ],
            None,
        )
        .join("; ");
        assert!(summary.contains("Waited"), "{summary}");
    }

    #[test]
    fn test_step6_camera_and_privacy() {
        assert!(brain::needs_camera_for_question("what am i doing"));
        assert!(brain::needs_camera_for_question("can you look at this paper"));
        assert!(brain::needs_camera_for_question("what am i pointing at"));
        assert!(brain::needs_camera_for_question("highlight this in red"));
        assert!(!brain::needs_camera_for_question("what time is it"));

        let cam = CameraManager::new();
        assert!(!cam.is_active(), "camera must be off by default");

        // Hardware check on this laptop (HP True Vision HD)
        if cam.start() {
            assert!(cam.is_active());
            let tmp = std::env::temp_dir().join("glass_test_cam.jpg");
            assert!(cam.capture_jpeg(&tmp), "capture_jpeg failed");
            let _ = std::fs::remove_file(&tmp);

            cam.set_point_marker(420, 380);
            assert_eq!(cam.point_marker(), (420, 380));

            cam.add_highlight_json(r#"{"label":"cup","box_1000":[250,250,650,650],"color_rgb":[255,60,60]}"#);
            if let Some(frame) = cam.latest_frame() {
                let hls = cam.track_and_get_highlights(&frame);
                assert!(!hls.is_empty(), "highlight should be tracked");
            }
            cam.clear_highlights();

            // Explicit leave_camera_on keeps camera active on idle
            cam.set_keep_camera_on(true);
            apply_camera_privacy_on_idle(&cam);
            assert!(cam.is_active(), "keep_camera_on should preserve camera on idle");

            // Normal privacy auto-off disables camera on idle
            cam.set_keep_camera_on(false);
            apply_camera_privacy_on_idle(&cam);
            assert!(!cam.is_active(), "privacy auto-off must disable camera");
        }

        // Brain camera intent checks (no toggle on status question, off intent, leave_camera_on intent)
        let b = AntigravityBrain::new();
        let status_res = b.ask("is my camera on?", ScreenMode::Off, "", "", "", "", false, false, None, "", "", None);
        assert!(!status_res.camera_on && !status_res.camera_off, "{status_res:?}");

        let off_res = b.ask(
            "you can stop using my camera now",
            ScreenMode::Off,
            "",
            "",
            "",
            "",
            false,
            true,
            None,
            "",
            "",
            None,
        );
        assert!(off_res.camera_off, "{off_res:?}");

        let leave_res = b.ask(
            "leave the camera here and you can go away",
            ScreenMode::Off,
            "",
            "",
            "",
            "",
            false,
            true,
            None,
            "",
            "",
            None,
        );
        assert!(leave_res.keep_camera_on && leave_res.end_conversation, "{leave_res:?}");
        b.close();
    }

    #[test]
    fn test_step7_self_editing() {
        let ui_path = brain::resolve_ui_rhai_path();
        assert!(ui_path.exists(), "ui.rhai must resolve: {ui_path:?}");
        let orig_ui = fs::read_to_string(&ui_path).expect("ui.rhai must exist");

        // Verify resolution works even when CWD is target\release
        let orig_cwd = std::env::current_dir().unwrap();
        let release_dir = orig_cwd.join("target").join("release");
        if release_dir.exists() {
            std::env::set_current_dir(&release_dir).unwrap();
            assert_eq!(brain::resolve_ui_rhai_path(), ui_path);
            std::env::set_current_dir(&orig_cwd).unwrap();
        }

        // 1. Core file edit must be refused
        let core_err = validate_ui_rhai_edits(
            &[brain::CodeEdit {
                file: "main.rs".into(),
                target: "orb_radius".into(),
                replacement: "orb_radius".into(),
            }],
            &orig_ui,
        );
        assert!(core_err.is_err(), "core file edit must be rejected");
        assert_eq!(fs::read_to_string(&ui_path).unwrap(), orig_ui);

        // 2. Broken ui.rhai edit must be rejected without saving or crashing
        let bad_err = validate_ui_rhai_edits(
            &[brain::CodeEdit {
                file: "ui.rhai".into(),
                target: "orb_radius: 22.0,".into(),
                replacement: "orb_radius: {{{BROKEN,".into(),
            }],
            &orig_ui,
        );
        assert!(bad_err.is_err(), "syntax error edit must be rejected");
        assert_eq!(fs::read_to_string(&ui_path).unwrap(), orig_ui);

        // 3. Startup fallback on broken ui.rhai string returns default
        assert!(UiProgram::compile_and_validate("fn ui_config() { {{{ ").is_err());

        // 4. Valid ui.rhai edit passes, saves, and swaps in memory (same PID)
        let pid_before = std::process::id();
        let ok_prog = validate_ui_rhai_edits(
            &[
                brain::CodeEdit {
                    file: "ui.rhai".into(),
                    target: "camera_size: 180.0,".into(),
                    replacement: "camera_size: 230.0,".into(),
                },
                brain::CodeEdit {
                    file: "ui.rhai".into(),
                    target: "camera_shape: \"circle\",".into(),
                    replacement: "camera_shape: \"rectangle\",".into(),
                },
                brain::CodeEdit {
                    file: "ui.rhai".into(),
                    target: "glow_enabled: true,".into(),
                    replacement: "glow_enabled: false,".into(),
                },
            ],
            &orig_ui,
        )
        .expect("valid ui.rhai edit should succeed");
        assert_eq!(ok_prog.config.camera_size, 230.0);
        assert_eq!(ok_prog.config.camera_shape, "rectangle");
        assert!(!ok_prog.config.glow_enabled);
        assert_eq!(std::process::id(), pid_before);

        // 5. Live brain self-edit request from target\release CWD targets ui.rhai and applies cleanly
        if release_dir.exists() {
            std::env::set_current_dir(&release_dir).unwrap();
        }
        let b = AntigravityBrain::new();
        let edit_res = b.ask(
            "make the camera circle bigger",
            ScreenMode::Off,
            "",
            "",
            "",
            "",
            false,
            false,
            None,
            &orig_ui,
            "",
            None,
        );
        assert!(
            !edit_res.code_edits.is_empty()
                && edit_res.code_edits.iter().all(|e| e.file == "ui.rhai"),
            "brain must emit ui.rhai edit even from target\\release CWD: {:?}",
            edit_res.code_edits
        );
        let applied = validate_ui_rhai_edits(&edit_res.code_edits, &orig_ui)
            .expect("brain code_edits must apply cleanly to ui.rhai");
        assert!(
            applied.config.camera_size > 180.0,
            "expected bigger camera_size, got {}",
            applied.config.camera_size
        );
        b.close();
        let _ = std::env::set_current_dir(&orig_cwd);
    }

    #[test]
    fn test_step7_programmable_ui_diamond_widget_and_sandbox() {
        let ui_path = brain::resolve_ui_rhai_path();
        let orig_ui = fs::read_to_string(&ui_path).expect("ui.rhai must exist");

        // 1. Sandbox: infinite loop in ui_draw must be aborted cleanly by max_operations
        let inf_err = validate_ui_rhai_edits(
            &[brain::CodeEdit {
                file: "ui.rhai".into(),
                target: "fn ui_draw(s) {\r\n}".into(),
                replacement: "fn ui_draw(s) { loop {} }".into(),
            }],
            &orig_ui,
        );
        let inf_err = if inf_err.is_err() {
            inf_err
        } else {
            validate_ui_rhai_edits(
                &[brain::CodeEdit {
                    file: "ui.rhai".into(),
                    target: "fn ui_draw(s) {\n}".into(),
                    replacement: "fn ui_draw(s) { loop {} }".into(),
                }],
                &orig_ui,
            )
        };
        assert!(inf_err.is_err(), "infinite loop must be rejected by sandbox");
        assert_eq!(fs::read_to_string(&ui_path).unwrap(), orig_ui);

        // 1b. Harmless Rhai variations: missing trailing semicolon, int bounds in clamp, 5-arg draw_diamond
        let relaxed_src = format!(
            "{}\n",
            orig_ui.replace(
                "fn ui_draw(s) {\r\n}",
                "fn ui_draw(s) { let v = clamp(0.5, 0, 1); draw_diamond(s.w * 0.5, s.h * 0.5, 40 * v, 60, rgba(255, 212, 78, 220)) }"
            ).replace(
                "fn ui_draw(s) {\n}",
                "fn ui_draw(s) { let v = clamp(0.5, 0, 1); draw_diamond(s.w * 0.5, s.h * 0.5, 40 * v, 60, rgba(255, 212, 78, 220)) }"
            )
        );
        let relaxed_prog = UiProgram::compile_and_validate(&relaxed_src)
            .expect("harmless Rhai variations should validate cleanly");
        assert!(
            !relaxed_prog
                .run_draw(ui_script::make_state_map(1920, 1080, 1.0, "idle", false, 0.0))
                .unwrap()
                .is_empty()
        );

        let b = AntigravityBrain::new();
        let pid_before = std::process::id();

        // 1c. Self-repair loop: deliberately bad initial edit logs to ui_edit.log and brain self-repairs
        let bad_initial = vec![brain::CodeEdit {
            file: "ui.rhai".into(),
            target: "fn ui_draw(s) {".into(),
            replacement: "fn ui_draw(s) { nonexistent_fn();".into(),
        }];
        let (repaired_prog, _) = apply_or_repair_ui_edits(
            &b,
            "put a glowing golden diamond in the centre of my screen",
            &bad_initial,
            "Done.".to_string(),
            &orig_ui,
            ScreenMode::Off,
            false,
            None,
            None,
        )
        .expect("self-repair loop should fix bad initial edit");
        assert!(b.runtime_dir().join("ui_edit.log").exists(), "rejection must be logged");
        assert!(
            !repaired_prog
                .run_draw(ui_script::make_state_map(1920, 1080, 1.0, "idle", false, 0.0))
                .unwrap()
                .is_empty()
        );

        // 2. Fresh live-brain requests phrased differently
        for phrase in [
            "put a glowing golden diamond right in the centre of my screen",
            "add a spinning ring around the middle of the screen",
            "draw a subtle crosshair in the center",
            "make a small clock widget at the top right",
        ] {
            let res = b.ask(phrase, ScreenMode::Off, "", "", "", "", false, false, None, &orig_ui, "", None);
            assert!(
                !res.code_edits.is_empty() && res.code_edits.iter().all(|e| e.file == "ui.rhai"),
                "edit for '{phrase}' must target ui.rhai: {:?}",
                res.code_edits
            );
            let (prog, _) = apply_or_repair_ui_edits(
                &b,
                phrase,
                &res.code_edits,
                res.reply,
                &orig_ui,
                ScreenMode::Off,
                false,
                None,
                None,
            )
            .unwrap_or_else(|e| panic!("'{phrase}' failed even after self-repair: {e}"));
            let cmds = prog
                .run_draw(ui_script::make_state_map(1920, 1080, 1.0, "idle", false, 0.0))
                .expect("ui_draw must run cleanly");
            assert!(!cmds.is_empty(), "'{phrase}' must emit draw commands");
        }
        assert_eq!(std::process::id(), pid_before);
        b.close();
    }

    #[test]
    fn test_step8_profiles_and_save_location() {
        let frozen_repo_ui = fs::read_to_string(brain::resolve_ui_rhai_path()).unwrap();

        // 1. Simulate fresh user with no save folder chosen yet (nothing written to C:)
        let temp_root = std::env::temp_dir().join("glass_step8_test_user_dir");
        let _ = fs::remove_dir_all(&temp_root);
        unsafe { std::env::set_var("GLASS_RUST_USER_DIR", &temp_root); }

        // Default startup source is frozen default
        assert_eq!(profiles::load_startup_ui_source(), profiles::FROZEN_DEFAULT_UI_RHAI);

        // 2. Customize + save first profile ("blue one")
        let blue_src = profiles::FROZEN_DEFAULT_UI_RHAI.replace("orb_r: 255.0,", "orb_r: 80.0,");
        profiles::save_working_customization(&temp_root, &blue_src, "blue orb").unwrap();
        let saved1 = profiles::save_profile(&temp_root, "blue one", &blue_src).unwrap();
        assert_eq!(saved1, "blue one");

        // 3. Make unsaved change -> discard -> reverts to "blue one" without overwriting it
        let unsaved_src = blue_src.replace("camera_size: 180.0,", "camera_size: 260.0,");
        profiles::save_working_customization(&temp_root, &unsaved_src, "big cam").unwrap();
        let (discarded_src, discard_msg) = profiles::discard_unsaved();
        assert!(discard_msg.contains("blue one"), "{discard_msg}");
        assert_eq!(discarded_src, blue_src);

        // 4. Save second profile ("diamond mode"), list, switch, and verify startup auto-load
        let diam_src = profiles::FROZEN_DEFAULT_UI_RHAI.replace("orb_radius: 22.0,", "orb_radius: 34.0,");
        profiles::save_profile(&temp_root, "diamond mode", &diam_src).unwrap();
        let list_msg = profiles::list_profiles_text();
        assert!(list_msg.contains("default") && list_msg.contains("blue one") && list_msg.contains("diamond mode"), "{list_msg}");

        // Switch to blue one -> simulate restart -> auto-loads blue one
        let (sw_src, _) = profiles::switch_profile("blue one").unwrap();
        assert_eq!(sw_src, blue_src);
        assert_eq!(profiles::load_startup_ui_source(), blue_src);

        // Reset to default -> auto-loads frozen default
        let (def_src, _) = profiles::reset_to_default();
        assert_eq!(def_src, profiles::FROZEN_DEFAULT_UI_RHAI);
        assert_eq!(profiles::load_startup_ui_source(), profiles::FROZEN_DEFAULT_UI_RHAI);

        // Frozen repo ui.rhai untouched
        assert_eq!(fs::read_to_string(brain::resolve_ui_rhai_path()).unwrap(), frozen_repo_ui);

        unsafe { std::env::remove_var("GLASS_RUST_USER_DIR"); }
        let _ = fs::remove_dir_all(&temp_root);
    }

    #[test]
    fn test_tray_icon_registration() {
        unsafe {
            let hinst = GetModuleHandleW(null());
            let cls = to_wide("GlassTrayTestClass");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(DefWindowProcW),
                hInstance: hinst,
                lpszClassName: cls.as_ptr(),
                ..std::mem::zeroed()
            };
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                0,
                cls.as_ptr(),
                cls.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                hinst,
                null(),
            );
            assert!(!hwnd.is_null(), "test hwnd creation failed");
            let mut tray = TrayIcon::register(hwnd);
            assert!(tray.is_registered(), "tray icon must register in Windows system tray");
            tray.unregister();
            assert!(!tray.is_registered(), "tray icon must unregister cleanly on quit");
            DestroyWindow(hwnd);
        }
    }

    #[test]
    fn test_f8_interrupt_and_esc_stop() {
        let cancel = AtomicBool::new(true);
        let b = AntigravityBrain::new();
        let t0 = Instant::now();
        let res = b.ask("tell me a long story", ScreenMode::Off, "", "", "", "", false, false, None, "", "", Some(&cancel));
        assert!(t0.elapsed() < Duration::from_secs(1), "cancelled ask must return immediately");
        assert_eq!(res.reply, "Done.");

        // Verify F8 interrupt preserves previous goal + progress into brain_prompt.log
        let log_file = b.runtime_dir().join("brain_prompt.log");
        let _ = fs::remove_file(&log_file);
        let merged = b.ask(
            "also draw a house in it",
            ScreenMode::Off,
            "Opened Paint",
            "",
            "open paint and maximize it",
            "Open Paint, maximize window",
            false,
            false,
            None,
            "",
            "",
            None,
        );
        let logged = fs::read_to_string(&log_file).expect("brain_prompt.log must be written");
        assert!(logged.contains("INTERRUPTED PREVIOUS COMMAND: open paint and maximize it"), "{logged}");
        assert!(logged.contains("Previous step result: Opened Paint"), "{logged}");
        assert!(logged.contains("also draw a house in it"), "{logged}");
        let _ = merged;
        b.close();

        // Verify open windows enumeration + Paint Store app launch
        let wins = actions::list_open_windows_summary();
        assert!(!wins.is_empty(), "expected visible open windows");
        let (ok_paint, paint_msg) = actions::open_target_detailed("paint");
        assert!(ok_paint, "Paint launch failed: {paint_msg}");
        println!("Paint launch result: {paint_msg}");

        let sh = Arc::new(Mutex::new(SharedState::new()));
        let (sgen, old_stop) = {
            let mut g = sh.lock().unwrap();
            g.mode = SessionMode::Speaking;
            (Arc::clone(&g.session_gen), Arc::clone(&g.stop_flag))
        };
        let (new_gen, new_stop) = {
            let mut g = sh.lock().unwrap();
            g.stop_flag.store(true, Ordering::Relaxed);
            let next_gen = g.session_gen.fetch_add(1, Ordering::SeqCst) + 1;
            let st = Arc::new(AtomicBool::new(false));
            g.stop_flag = Arc::clone(&st);
            g.mode = SessionMode::Listening;
            (next_gen, st)
        };
        assert!(old_stop.load(Ordering::Relaxed));
        assert!(!new_stop.load(Ordering::Relaxed));
        assert_eq!(new_gen, 1);
        assert!(is_stale_or_stopped(&sgen, 0, &old_stop));
        assert!(!is_stale_or_stopped(&sgen, new_gen, &new_stop));
    }

    #[test]
    fn test_situational_stay_awake_and_taskbar() {
        let b = AntigravityBrain::new();
        // 1) Help/workflow turn -> brain should stay_awake=true
        let help_res = b.ask(
            "I just opened Paint and want to draw a house, help me get started.",
            ScreenMode::Off,
            "",
            "",
            "",
            "",
            false,
            false,
            None,
            "",
            "",
            None,
        );
        println!(
            "STAY_AWAKE(help): stay_awake={} reason={} reply={}",
            help_res.stay_awake, help_res.stay_awake_reason, help_res.reply
        );
        assert!(
            should_continue_conversation(
                &help_res.reply,
                &help_res.actions,
                help_res.expect_reply,
                "I just opened Paint and want to draw a house, help me get started.",
                help_res.end_conversation,
                help_res.stay_awake,
            ),
            "help/workflow turn must stay awake"
        );

        // 2) Undisturbed movie/media command -> must return to orb
        let movie_res = b.ask(
            "play the movie",
            ScreenMode::Off,
            "",
            "",
            "",
            "",
            false,
            false,
            None,
            "",
            "",
            None,
        );
        println!(
            "STAY_AWAKE(movie): stay_awake={} end={} reason={} reply={}",
            movie_res.stay_awake, movie_res.end_conversation, movie_res.stay_awake_reason, movie_res.reply
        );
        assert!(
            !should_continue_conversation(
                &movie_res.reply,
                &movie_res.actions,
                movie_res.expect_reply,
                "play the movie",
                movie_res.end_conversation,
                movie_res.stay_awake,
            ),
            "play the movie must return to orb"
        );
        b.close();

        // 3) Fast-lane "play the movie" returns end_conversation=true
        assert!(matches!(
            fast_lane::match_fast_lane("play the movie"),
            Some(FastOutcome::Reply { end_conversation: true, .. })
        ));
    }

    #[test]
    fn test_step3_secretary_and_news_and_widgets() {
        // 1. Secretary reminders, notes, briefing, EOD recap in temp dir
        let tmp = std::env::temp_dir().join("glass_secretary_test");
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let r1 = secretary::add_reminder(&tmp, "Call dentist", "3 PM").unwrap();
        assert!(r1.contains("Call dentist"), "{r1}");
        let list_r = secretary::list_reminders_text(Some(&tmp));
        assert!(list_r.contains("Call dentist"), "{list_r}");
        let n1 = secretary::add_note(&tmp, "Project idea: microbots").unwrap();
        assert!(n1.contains("microbots"), "{n1}");
        let list_n = secretary::list_notes_text(Some(&tmp));
        assert!(list_n.contains("microbots"), "{list_n}");
        let brief = secretary::build_morning_briefing(Some(&tmp));
        assert!(brief.contains("Good morning") && brief.contains("Call dentist"), "{brief}");
        let done_r = secretary::complete_reminder(&tmp, "dentist").unwrap();
        assert!(done_r.contains("Call dentist"), "{done_r}");
        let recap = secretary::build_eod_recap(Some(&tmp));
        assert!(recap.contains("1 reminders completed"), "{recap}");
        let _ = fs::remove_dir_all(&tmp);

        // 2. Fast-lane triggers
        assert!(matches!(fast_lane::match_fast_lane("show me today's news"), Some(FastOutcome::ShowNews)));
        assert!(matches!(fast_lane::match_fast_lane("close news"), Some(FastOutcome::CloseNews)));
        assert!(matches!(fast_lane::match_fast_lane("morning briefing"), Some(FastOutcome::MorningBriefing)));
        assert!(matches!(fast_lane::match_fast_lane("list reminders"), Some(FastOutcome::ListReminders)));

        // 3. Live RSS news fetch
        let (items, src_label) = secretary::fetch_today_news(6);
        println!("NEWS_SOURCES={src_label} COUNT={}", items.len());
        for it in items.iter().take(3) {
            println!("NEWS_ITEM: [{}] {} -> {} (thumb={}, video={})", it.source, it.title, it.link, it.thumb_rgb.is_some(), it.is_video);
        }
        assert!(!items.is_empty(), "expected live RSS news items");
        assert!(items[0].link.starts_with("http"), "expected HTTP link");
        let article = secretary::fetch_article_text(&items[0].link, &items[0].summary);
        println!("ARTICLE_LEN={} SAMPLE={:?}", article.len(), &article.chars().take(120).collect::<String>());
        assert!(article.len() > 60, "expected extracted article text");

        // 4. Microbot assembly & disassembly convergence (dense grid, ordered streams)
        let rect = NewsPanel::card_rect(1536, 0);
        let bots = NewsPanel::build_card_bots(&rect, 1536, 816);
        assert!(bots.len() > 1000, "expected >1000 microbots per card, got {}", bots.len());
        let b0 = &bots[0];
        let start_dist = (b0.start_x - b0.home_x).hypot(b0.start_y - b0.home_y);
        assert!(start_dist > 100.0);
        // At anim_t = 1.0, every bot has u = 1.0 -> lands at exact (home_x, home_y)
        let u = ((1.0f32 - b0.delay) / b0.dur).clamp(0.0, 1.0);
        assert!((u - 1.0).abs() < 1e-4, "expected bot to arrive at anim_t=1.0");
    }

    #[test]
    fn test_step2_pixel_text() {
        let mut fx = PixelTextEffect::new();
        let mut mask = vec![0u8; (TEXT_BOX_W * 40) as usize];
        for y in 4..20 {
            for x in 10..60 {
                mask[(y * TEXT_BOX_W + x) as usize] = 255;
            }
        }
        fx.sync_from_mask(&mask, 40, "Hello Junha!", 70, 140);
        assert!(!fx.use_fallback);
        assert!(!fx.dots.is_empty(), "expected pixel text dots");
        for _ in 0..80 {
            fx.step(0.016, 1.0);
        }
        assert!((fx.dots[0].x - fx.dots[0].home_x).abs() < 2.0);
        fx.start_return();
        for _ in 0..80 {
            fx.step(0.016, 2.0);
        }
        assert!(fx.dots.is_empty(), "expected dots to return and clear");

        let long_txt = "a".repeat(250);
        fx.sync_from_mask(&mask, 40, &long_txt, 70, 140);
        assert!(fx.use_fallback, "expected fallback for long replies");
    }

    #[test]
    fn test_gmail_calendar_graceful_and_draft() {
        let tmp = std::env::temp_dir().join("glass_mail_cal_test");
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        assert_eq!(
            secretary::fetch_unread_emails(Some(&tmp), 5).unwrap_err(),
            "not_connected"
        );
        assert_eq!(
            secretary::fetch_calendar_events(Some(&tmp), false).unwrap_err(),
            "not_connected"
        );

        let tpl = secretary::ensure_google_config_template(&tmp);
        assert!(tpl.exists(), "expected google_account.json template");
        assert!(matches!(fast_lane::match_fast_lane("any new email"), Some(FastOutcome::CheckMail)));
        assert!(matches!(fast_lane::match_fast_lane("what's on my calendar today"), Some(FastOutcome::CalendarToday)));
        assert!(matches!(fast_lane::match_fast_lane("what's on my calendar tomorrow"), Some(FastOutcome::CalendarTomorrow)));

        let brief = secretary::build_morning_briefing(Some(&tmp));
        println!("BRIEFING: {brief}");
        assert!(brief.contains("Good morning") && brief.contains("Top headline:"));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_default_vs_pixel_ui_mode() {
        assert!(!UiConfig::default().pixel_ui, "default UI must not be pixel_ui");
        let def_prog = UiProgram::compile_and_validate(DEFAULT_UI_RHAI).unwrap();
        assert!(!def_prog.config.pixel_ui, "frozen default ui.rhai must have pixel_ui=false");

        let px_src = set_pixel_ui_in_source(DEFAULT_UI_RHAI, true);
        let px_prog = UiProgram::compile_and_validate(&px_src).unwrap();
        assert!(px_prog.config.pixel_ui, "pixel mode toggle must set pixel_ui=true");

        let back_src = set_pixel_ui_in_source(&px_src, false);
        let back_prog = UiProgram::compile_and_validate(&back_src).unwrap();
        assert!(!back_prog.config.pixel_ui, "default mode toggle must restore pixel_ui=false");

        assert_eq!(detect_ui_mode_voice("pixel mode").map(|x| x.0), Some(true));
        assert_eq!(detect_ui_mode_voice("default mode").map(|x| x.0), Some(false));
    }

    #[test]
    fn test_wake_word_and_voice_id() {
        assert_eq!(voice_id::match_wake_word("Hey Glass", "glass"), Some(String::new()));
        assert_eq!(
            voice_id::match_wake_word("Hey Glass what time is it", "glass"),
            Some("what time is it".to_string())
        );
        assert_eq!(voice_id::match_wake_word("hello world", "glass"), None);

        // Synthetic speaker A (125 Hz fundamental + harmonics) vs speaker B (260 Hz)
        let synth = |f0: f32| -> Vec<i16> {
            (0..16000)
                .map(|i| {
                    let t = i as f32 / 16000.0;
                    let v = 0.55 * (2.0 * std::f32::consts::PI * f0 * t).sin()
                        + 0.30 * (2.0 * std::f32::consts::PI * (f0 * 2.0) * t).sin()
                        + 0.15 * (2.0 * std::f32::consts::PI * (f0 * 3.0) * t).sin();
                    (v * 8000.0) as i16
                })
                .collect()
        };
        let spk_a1 = synth(125.0);
        let spk_a2 = synth(128.0);
        let spk_b = synth(265.0);
        let emb_a1 = voice_id::extract_embedding(&spk_a1).unwrap();
        let avg_a = voice_id::average_embeddings(&[emb_a1]).unwrap();
        let cfg = voice_id::VoiceProfileConfig {
            wake_word: "glass".to_string(),
            wake_word_enabled: true,
            voice_id_enabled: true,
            embedding: avg_a.clone(),
            ..Default::default()
        };
        let emb_a2 = voice_id::extract_embedding(&spk_a2).unwrap();
        let emb_b = voice_id::extract_embedding(&spk_b).unwrap();
        let sim_same = voice_id::cosine_similarity(&emb_a2, &avg_a);
        let sim_diff = voice_id::cosine_similarity(&emb_b, &avg_a);
        println!("VOICE_ID_SIM same={sim_same:.3} diff={sim_diff:.3} thr={}", cfg.similarity_threshold);
        assert!(voice_id::matches_voiceprint(&spk_a2, &cfg), "same speaker should match ({sim_same})");
        assert!(!voice_id::matches_voiceprint(&spk_b, &cfg), "different speaker should be ignored ({sim_diff})");

        // Fast-lane wake/voice-id phrases
        assert!(matches!(fast_lane::match_fast_lane("enable wake word"), Some(FastOutcome::EnableWakeWord)));
        assert!(matches!(fast_lane::match_fast_lane("disable wake word"), Some(FastOutcome::DisableWakeWord)));
        assert!(matches!(fast_lane::match_fast_lane("learn my voice"), Some(FastOutcome::LearnVoice)));
        assert!(matches!(fast_lane::match_fast_lane("forget my voice"), Some(FastOutcome::ForgetVoice)));
    }
}
