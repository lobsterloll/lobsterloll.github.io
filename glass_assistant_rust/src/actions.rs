use crate::brain::BrainAction;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::POINT as WinPOINT;
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationInvokePattern,
    IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern, IUIAutomationValuePattern,
    TreeScope_Descendants, UIA_ButtonControlTypeId, UIA_CheckBoxControlTypeId,
    UIA_ControlTypePropertyId, UIA_HyperlinkControlTypeId, UIA_InvokePatternId,
    UIA_ListItemControlTypeId, UIA_MenuItemControlTypeId, UIA_RadioButtonControlTypeId,
    UIA_SelectionItemPatternId, UIA_TabItemControlTypeId, UIA_TogglePatternId, UIA_ValuePatternId,
};
use windows::core::VARIANT;
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT};
use windows_sys::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC, ScreenToClient};
use windows_sys::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT,
    MapVirtualKeyW, SendInput,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, EnumWindows, GetClassNameW, GetCursorPos,
    GetForegroundWindow, GetSystemMetrics, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, PostMessageW, RealChildWindowFromPoint, SMTO_ABORTIFHUNG, SW_RESTORE,
    SW_SHOW, SendMessageTimeoutW, SetForegroundWindow, ShowWindow, WindowFromPoint,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN,
    WM_RBUTTONUP,
};

struct CursorTelemetry {
    active: bool,
    x: i32,
    y: i32,
    click_at: Option<Instant>,
    last_action_at: Option<Instant>,
}

static CURSOR_TELEMETRY: OnceLock<Mutex<CursorTelemetry>> = OnceLock::new();

fn cursor_lock() -> &'static Mutex<CursorTelemetry> {
    CURSOR_TELEMETRY.get_or_init(|| {
        Mutex::new(CursorTelemetry {
            active: false,
            x: 0,
            y: 0,
            click_at: None,
            last_action_at: None,
        })
    })
}

pub fn report_cursor_active(x: i32, y: i32, clicked: bool) {
    let mut g = cursor_lock().lock().unwrap();
    g.active = true;
    g.x = x;
    g.y = y;
    g.last_action_at = Some(Instant::now());
    if clicked {
        g.click_at = Some(Instant::now());
    }
}

pub fn report_cursor_at_current(clicked: bool) {
    let mut pt: POINT = unsafe { std::mem::zeroed() };
    if unsafe { GetCursorPos(&mut pt) } != 0 {
        report_cursor_active(pt.x, pt.y, clicked);
    }
}

pub fn report_cursor_done() {
    let mut g = cursor_lock().lock().unwrap();
    g.active = false;
    g.last_action_at = Some(Instant::now());
}

pub fn get_cursor_telemetry() -> (bool, i32, i32, f32) {
    let g = cursor_lock().lock().unwrap();
    let lingering = g
        .last_action_at
        .map(|t| t.elapsed() < Duration::from_secs_f32(1.5))
        .unwrap_or(false);
    let click_age = g
        .click_at
        .map(|t| t.elapsed().as_secs_f32())
        .unwrap_or(99.0);
    (g.active || lingering, g.x, g.y, click_age)
}

pub fn clear_cursor_telemetry_for_test() {
    let mut g = cursor_lock().lock().unwrap();
    g.active = false;
    g.last_action_at = None;
    g.click_at = None;
}

const XBUTTON1: u32 = 0x0001;
const XBUTTON2: u32 = 0x0002;

static HELD_VKS: Mutex<Vec<u16>> = Mutex::new(Vec::new());
static HELD_MOUSE_UPS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn send_key_vk(vk: u16, key_up: bool) {
    let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) as u16 };
    let mut flags = KEYEVENTF_SCANCODE;
    if key_up {
        flags |= KEYEVENTF_KEYUP;
    }
    if matches!(
        vk,
        0x21..=0x28 | 0x2D | 0x2E | 0x5B | 0x5C | 0xA3 | 0xA5
    ) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    let inp = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    unsafe {
        SendInput(1, &inp, std::mem::size_of::<INPUT>() as i32);
    }
}

fn send_mouse(flags: u32, dx: i32, dy: i32, mouse_data: u32) {
    let inp = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: mouse_data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    unsafe {
        SendInput(1, &inp, std::mem::size_of::<INPUT>() as i32);
    }
}

fn log_delivery(line: &str) {
    use std::io::Write;
    let dir = std::env::temp_dir().join("glass_assistant_rust_agy");
    let _ = std::fs::create_dir_all(&dir);
    let p = dir.join("cursor.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let now = chrono::Local::now().format("%H:%M:%S");
        let _ = writeln!(f, "[{now}] {line}");
    }
}

pub fn report_cursor_at_virtual_or_center(clicked: bool) {
    let (has_pos, vx, vy) = {
        let g = cursor_lock().lock().unwrap();
        (g.last_action_at.is_some(), g.x, g.y)
    };
    if has_pos {
        report_cursor_active(vx, vy, clicked);
    } else {
        let sw = unsafe { GetSystemMetrics(0).max(640) };
        let sh = unsafe { GetSystemMetrics(1).max(480) };
        report_cursor_active(sw / 2, sh / 2, clicked);
    }
}

fn find_target_window_at(px: i32, py: i32) -> Option<HWND> {
    unsafe {
        let mut hwnd = WindowFromPoint(POINT { x: px, y: py });
        if hwnd.is_null() {
            return None;
        }
        let mut cls = [0u16; 128];
        let clen = GetClassNameW(hwnd, cls.as_mut_ptr(), cls.len() as i32);
        if clen > 0 {
            let cname = String::from_utf16_lossy(&cls[..clen as usize]);
            if cname == "GlassAssistantRustOverlay" {
                return None;
            }
        }
        for _ in 0..4 {
            let mut cpt = POINT { x: px, y: py };
            ScreenToClient(hwnd, &mut cpt);
            let child = RealChildWindowFromPoint(hwnd, cpt);
            if child.is_null() || child == hwnd {
                break;
            }
            hwnd = child;
        }
        Some(hwnd)
    }
}

fn window_class(hwnd: HWND) -> String {
    if hwnd.is_null() {
        return String::new();
    }
    let mut buf = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), 127) };
    if len <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

fn uia_extract_url(elem: &IUIAutomationElement) -> Option<String> {
    unsafe {
        if let Ok(vp) = elem.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) {
            if let Ok(bstr) = vp.CurrentValue() {
                let s = bstr.to_string();
                if s.starts_with("http://") || s.starts_with("https://") {
                    return Some(s);
                }
            }
        }
    }
    None
}

enum UiaHit {
    Invoked(&'static str),
    Url(String),
}

fn try_uia_invoke_or_url_at(px: i32, py: i32) -> Option<UiaHit> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_ALL).ok()?;

        // 1. ElementFromPoint + ancestor walk (depth 0..=5) — only real interactive controls, never blank container divs
        if let Ok(mut cur) = uia.ElementFromPoint(WinPOINT { x: px, y: py }) {
            let walker = uia.ControlViewWalker().ok();
            for depth in 0..=5 {
                let name = cur.CurrentName().map(|b| b.to_string()).unwrap_or_default();
                let cls = cur.CurrentClassName().map(|b| b.to_string()).unwrap_or_default();
                let ctype = cur.CurrentControlType().ok();
                let is_link = ctype == Some(UIA_HyperlinkControlTypeId);
                let is_real_ctrl = is_link
                    || matches!(
                        ctype,
                        Some(t) if t == UIA_ButtonControlTypeId
                            || t == UIA_MenuItemControlTypeId
                            || t == UIA_TabItemControlTypeId
                            || t == UIA_ListItemControlTypeId
                            || t == UIA_CheckBoxControlTypeId
                            || t == UIA_RadioButtonControlTypeId
                    )
                    || (!name.trim().is_empty() && !cls.contains("ytd-item-section-renderer"));

                if is_link {
                    if let Some(url) = uia_extract_url(&cur) {
                        log_delivery(&format!("uia_hit depth={depth} method=UIA:URL url=\"{}\"", url.chars().take(80).collect::<String>()));
                        return Some(UiaHit::Url(url));
                    }
                }
                if is_real_ctrl {
                    if let Ok(pat) = cur.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) {
                        if pat.Invoke().is_ok() {
                            log_delivery(&format!("uia_hit depth={depth} method=UIA:Invoke class=\"{cls}\" name=\"{}\"", name.chars().take(60).collect::<String>()));
                            return Some(UiaHit::Invoked("UIA:Invoke"));
                        }
                    }
                }
                if depth == 0 {
                    if let Ok(pat) = cur.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) {
                        if pat.Toggle().is_ok() {
                            log_delivery(&format!("uia_hit depth={depth} method=UIA:Toggle class=\"{cls}\""));
                            return Some(UiaHit::Invoked("UIA:Toggle"));
                        }
                    }
                    if let Ok(pat) = cur.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId) {
                        if pat.Select().is_ok() {
                            log_delivery(&format!("uia_hit depth={depth} method=UIA:Select class=\"{cls}\""));
                            return Some(UiaHit::Invoked("UIA:Select"));
                        }
                    }
                }
                let Some(ref w) = walker else { break };
                let Ok(parent) = w.GetParentElement(&cur) else { break };
                cur = parent;
            }
        }

        // 2. Descendant Hyperlink BoundingRectangle search under root window at (px, py)
        let mut root = WindowFromPoint(POINT { x: px, y: py });
        if !root.is_null() {
            if let Ok(root_el) = uia.ElementFromHandle(windows::Win32::Foundation::HWND(root as _)) {
                let cond_val = VARIANT::from(UIA_HyperlinkControlTypeId.0 as i32);
                if let Ok(cond) = uia.CreatePropertyCondition(UIA_ControlTypePropertyId, &cond_val) {
                    if let Ok(arr) = root_el.FindAll(TreeScope_Descendants, &cond) {
                        let len = arr.Length().unwrap_or(0).min(200);
                        let mut best_area = i64::MAX;
                        let mut best_el: Option<IUIAutomationElement> = None;
                        for i in 0..len {
                            if let Ok(el) = arr.GetElement(i) {
                                if let Ok(r) = el.CurrentBoundingRectangle() {
                                    if px >= r.left && px <= r.right && py >= r.top && py <= r.bottom && r.right > r.left && r.bottom > r.top {
                                        let area = (r.right - r.left) as i64 * (r.bottom - r.top) as i64;
                                        if area < best_area {
                                            best_area = area;
                                            best_el = Some(el);
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(el) = best_el {
                            let name = el.CurrentName().map(|b| b.to_string()).unwrap_or_default();
                            if let Some(url) = uia_extract_url(&el) {
                                log_delivery(&format!("uia_rect_hit method=UIA:URL name=\"{}\" url=\"{}\"", name.chars().take(40).collect::<String>(), url.chars().take(80).collect::<String>()));
                                return Some(UiaHit::Url(url));
                            }
                            if let Ok(pat) = el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) {
                                if pat.Invoke().is_ok() {
                                    log_delivery(&format!("uia_rect_hit method=UIA:Invoke name=\"{}\"", name.chars().take(60).collect::<String>()));
                                    return Some(UiaHit::Invoked("UIA:Invoke"));
                                }
                            }
                        }
                    }
                }
            }
        }
        let _ = &mut root;
        None
    }
}

pub fn navigate_browser_url(url: &str, cancel: Option<&AtomicBool>) -> (bool, String) {
    let pre = capture_ui_state_sig();
    let focused = find_and_focus_window("opera")
        .or_else(|| find_and_focus_window("chrome"))
        .or_else(|| find_and_focus_window("edge"));
    if focused.is_none() {
        let _ = open_target_detailed(url);
        let (ch, fg) = wait_for_ui_change(&pre, 3000, cancel);
        log_delivery(&format!("url_nav method=ShellExecute url=\"{}\" changed={ch} fg=\"{fg}\"", url.chars().take(80).collect::<String>()));
        return (ch, format!("Opened URL ({fg})"));
    }
    sleep_interruptible(0.12, cancel);
    let _ = press_keys("ctrl+l", 0.05, cancel);
    sleep_interruptible(0.12, cancel);
    let _ = type_text(url, true);
    let (ch, fg) = wait_for_ui_change(&pre, 3000, cancel);
    log_delivery(&format!("url_nav method=URL:CtrlL url=\"{}\" changed={ch} fg=\"{fg}\"", url.chars().take(80).collect::<String>()));
    (ch, format!("Navigated to URL -> {fg}"))
}

fn window_title(hwnd: HWND) -> String {
    if hwnd.is_null() {
        return String::new();
    }
    let mut buf = [0u16; 256];
    let len = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), 255) };
    if len <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

fn sample_pixel_hash(cx: i32, cy: i32) -> u64 {
    unsafe {
        let hdc = GetDC(std::ptr::null_mut());
        if hdc.is_null() {
            return 0;
        }
        let mut h: u64 = 0x9E37_79B9_7F4A_7C15;
        for (dx, dy) in [(0, 0), (-14, 0), (14, 0), (0, -14), (0, 14)] {
            let p = GetPixel(hdc, (cx + dx).max(0), (cy + dy).max(0));
            h = h.rotate_left(13) ^ (p as u64);
        }
        ReleaseDC(std::ptr::null_mut(), hdc);
        h
    }
}

#[derive(Clone, Debug)]
pub struct UiStateSig {
    pub fg_hwnd: isize,
    pub fg_title: String,
    pub screen_hash: u64,
}

pub fn capture_ui_state_sig() -> UiStateSig {
    let fg = unsafe { GetForegroundWindow() };
    let sw = unsafe { GetSystemMetrics(0).max(640) };
    let sh = unsafe { GetSystemMetrics(1).max(480) };
    let mut h = sample_pixel_hash(sw / 2, sh / 2);
    h ^= sample_pixel_hash(sw / 4, sh / 4).rotate_left(7);
    h ^= sample_pixel_hash((sw * 3) / 4, (sh * 3) / 4).rotate_left(19);
    UiStateSig {
        fg_hwnd: fg as isize,
        fg_title: window_title(fg),
        screen_hash: h,
    }
}

pub fn wait_for_ui_change(before: &UiStateSig, max_wait_ms: u64, cancel: Option<&AtomicBool>) -> (bool, String) {
    let deadline = Instant::now() + Duration::from_millis(max_wait_ms);
    while Instant::now() < deadline {
        if cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false) {
            return (false, "cancelled".to_string());
        }
        let cur = capture_ui_state_sig();
        if cur.fg_hwnd != before.fg_hwnd
            || cur.fg_title != before.fg_title
            || cur.screen_hash != before.screen_hash
        {
            return (true, cur.fg_title);
        }
        thread::sleep(Duration::from_millis(100));
    }
    let cur = capture_ui_state_sig();
    (false, cur.fg_title)
}

fn deliver_mouse_message_at(
    px: i32,
    py: i32,
    double_click: bool,
    right_click: bool,
    use_send_timeout: bool,
    cancel: Option<&AtomicBool>,
) -> Result<(&'static str, String, String), String> {
    let Some(target) = find_target_window_at(px, py) else {
        return Err("no target window at point".to_string());
    };
    let tgt_title = window_title(target);
    let tgt_class = window_class(target);
    let mut pt = POINT { x: px, y: py };
    unsafe {
        ScreenToClient(target, &mut pt);
    }
    let lp = (((pt.y as i16 as u16) as isize) << 16) | ((pt.x as i16 as u16) as isize);
    let dispatch = |msg: u32, wp: usize| unsafe {
        if use_send_timeout {
            let mut res: usize = 0;
            SendMessageTimeoutW(target, msg, wp, lp, SMTO_ABORTIFHUNG, 600, &mut res);
        } else {
            PostMessageW(target, msg, wp, lp);
        }
    };
    dispatch(WM_MOUSEMOVE, 0);
    sleep_interruptible(0.09, cancel);
    if right_click {
        dispatch(WM_RBUTTONDOWN, 0x0002);
        sleep_interruptible(0.10, cancel);
        dispatch(WM_RBUTTONUP, 0);
    } else {
        dispatch(WM_LBUTTONDOWN, 0x0001);
        sleep_interruptible(0.10, cancel);
        dispatch(WM_LBUTTONUP, 0);
        if double_click {
            sleep_interruptible(0.06, cancel);
            dispatch(WM_LBUTTONDBLCLK, 0x0001);
            sleep_interruptible(0.09, cancel);
            dispatch(WM_LBUTTONUP, 0);
        }
    }
    Ok((
        if use_send_timeout { "Message:SendMessageTimeoutW" } else { "Message:PostMessageW" },
        tgt_title,
        tgt_class,
    ))
}

fn sleep_interruptible(secs: f32, cancel: Option<&AtomicBool>) {
    let deadline = Instant::now() + Duration::from_secs_f32(secs.max(0.0));
    while Instant::now() < deadline {
        if cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false) {
            break;
        }
        let rem = deadline.saturating_duration_since(Instant::now());
        thread::sleep(rem.min(Duration::from_millis(25)));
    }
}

fn vk_from_name(name: &str) -> Option<u16> {
    let k = match name.trim().to_lowercase().as_str() {
        "w" | "a" | "s" | "d" | "e" | "q" | "f" | "c" | "r" | "t" | "b" | "g" | "h" | "i"
        | "j" | "k" | "l" | "m" | "n" | "o" | "p" | "u" | "v" | "x" | "y" | "z" => {
            name.trim().to_ascii_uppercase().as_bytes()[0] as u16
        }
        "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" => {
            name.trim().as_bytes()[0] as u16
        }
        "space" => 0x20,
        "enter" | "return" => 0x0D,
        "esc" | "escape" => 0x1B,
        "tab" => 0x09,
        "backspace" | "back" => 0x08,
        "delete" | "del" => 0x2E,
        "shift" | "lshift" => 0x10,
        "ctrl" | "control" | "lctrl" => 0x11,
        "alt" | "lalt" => 0x12,
        "win" | "windows" | "lwin" => 0x5B,
        "up" => 0x26,
        "down" => 0x28,
        "left" => 0x25,
        "right" => 0x27,
        "f1" => 0x70,
        "f2" => 0x71,
        "f3" => 0x72,
        "f4" => 0x73,
        "f5" => 0x74,
        "f6" => 0x75,
        "f7" => 0x76,
        "f8" => 0x77,
        "f9" => 0x78,
        "f10" => 0x79,
        "f11" => 0x7A,
        "f12" => 0x7B,
        "volumeup" => 0xAF,
        "volumedown" => 0xAE,
        "volumemute" => 0xAD,
        "playpause" => 0xB3,
        _ => return None,
    };
    Some(k)
}

pub fn release_all_holds() -> String {
    let mut had_any = false;
    {
        let mut vks = HELD_VKS.lock().unwrap();
        while let Some(vk) = vks.pop() {
            had_any = true;
            send_key_vk(vk, true);
        }
    }
    {
        let mut ups = HELD_MOUSE_UPS.lock().unwrap();
        while let Some(up_flag) = ups.pop() {
            had_any = true;
            send_mouse(up_flag, 0, 0, 0);
        }
    }
    if had_any {
        "Released held inputs".to_string()
    } else {
        "No held inputs".to_string()
    }
}

pub fn hold_start(keys: &str, mouse: &str) -> String {
    let mut started = Vec::new();
    for part in keys.split('+').map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if let Some(vk) = vk_from_name(part) {
            send_key_vk(vk, false);
            let mut vks = HELD_VKS.lock().unwrap();
            if !vks.contains(&vk) {
                vks.push(vk);
            }
            started.push(part.to_string());
        }
    }
    let m = mouse.trim().to_lowercase();
    if m == "left" || m == "right" {
        let (down_f, up_f) = if m == "right" {
            (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP)
        } else {
            (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP)
        };
        send_mouse(down_f, 0, 0, 0);
        let mut ups = HELD_MOUSE_UPS.lock().unwrap();
        if !ups.contains(&up_f) {
            ups.push(up_f);
        }
        started.push(format!("{m} mouse"));
    }
    if started.is_empty() {
        "Nothing held".to_string()
    } else {
        format!("Holding {}", started.join("+"))
    }
}

pub fn press_keys(keys: &str, hold_seconds: f32, cancel: Option<&AtomicBool>) -> String {
    let cleaned = keys.trim().to_lowercase();
    if cleaned.is_empty() {
        return "No keys".to_string();
    }
    if cleaned == "mouse4" || cleaned == "xbutton1" || cleaned == "mouseback" {
        let dur = hold_seconds.clamp(0.06, 20.0);
        send_mouse(MOUSEEVENTF_XDOWN, 0, 0, XBUTTON1);
        sleep_interruptible(dur, cancel);
        send_mouse(MOUSEEVENTF_XUP, 0, 0, XBUTTON1);
        return format!("Pressed {cleaned}");
    }
    if cleaned == "mouse5" || cleaned == "xbutton2" || cleaned == "mouseforward" {
        let dur = hold_seconds.clamp(0.06, 20.0);
        send_mouse(MOUSEEVENTF_XDOWN, 0, 0, XBUTTON2);
        sleep_interruptible(dur, cancel);
        send_mouse(MOUSEEVENTF_XUP, 0, 0, XBUTTON2);
        return format!("Pressed {cleaned}");
    }

    let mut vks = Vec::new();
    for part in cleaned.split('+').map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if let Some(vk) = vk_from_name(part) {
            vks.push(vk);
        }
    }
    if vks.is_empty() {
        return format!("Unknown key {cleaned}");
    }
    let dur = hold_seconds.clamp(0.06, 20.0);
    for (i, &vk) in vks.iter().enumerate() {
        send_key_vk(vk, false);
        if i + 1 < vks.len() {
            thread::sleep(Duration::from_millis(10));
        }
    }
    sleep_interruptible(dur, cancel);
    for &vk in vks.iter().rev() {
        send_key_vk(vk, true);
        if vks.len() > 1 {
            thread::sleep(Duration::from_millis(8));
        }
    }
    format!("Pressed {cleaned}")
}

pub fn type_text(text: &str, press_enter: bool) -> String {
    report_cursor_at_virtual_or_center(false);
    for unit in text.encode_utf16() {
        let down = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: 0,
                    wScan: unit,
                    dwFlags: KEYEVENTF_UNICODE,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let up = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: 0,
                    wScan: unit,
                    dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        unsafe {
            SendInput(1, &down, std::mem::size_of::<INPUT>() as i32);
            SendInput(1, &up, std::mem::size_of::<INPUT>() as i32);
        }
    }
    if press_enter {
        press_keys("enter", 0.05, None);
    }
    format!("Typed {} chars", text.len())
}

pub fn steer_camera(yaw_degrees: f32, pitch_degrees: f32) -> String {
    report_cursor_at_current(false);
    let total_dx = (yaw_degrees * 6.67).round() as i32;
    let total_dy = (-pitch_degrees * 6.67).round() as i32;
    let steps = 10;
    let mut sent_x = 0;
    let mut sent_y = 0;
    for i in 1..=steps {
        let target_x = (total_dx * i) / steps;
        let target_y = (total_dy * i) / steps;
        let dx = target_x - sent_x;
        let dy = target_y - sent_y;
        if dx != 0 || dy != 0 {
            send_mouse(MOUSEEVENTF_MOVE, dx, dy, 0);
            sent_x += dx;
            sent_y += dy;
        }
        thread::sleep(Duration::from_millis(8));
    }
    format!("Steered camera ({yaw_degrees:.0}, {pitch_degrees:.0})")
}

pub fn click_at(
    x_1000: i32,
    y_1000: i32,
    double_click: bool,
    right_click: bool,
    _hold_seconds: f32,
    _cancel: Option<&AtomicBool>,
) -> String {
    let (px, py) = if x_1000 >= 0 && y_1000 >= 0 {
        let sw = unsafe { GetSystemMetrics(0).max(1) };
        let sh = unsafe { GetSystemMetrics(1).max(1) };
        (
            ((x_1000.clamp(0, 1000) as i64 * sw as i64) / 1000) as i32,
            ((y_1000.clamp(0, 1000) as i64 * sh as i64) / 1000) as i32,
        )
    } else {
        let (_, vx, vy, _) = get_cursor_telemetry();
        (vx, vy)
    };
    report_cursor_active(px, py, false);
    sleep_interruptible(0.28, _cancel);
    let fg_before = window_title(unsafe { GetForegroundWindow() });
    let fg_hwnd_before = unsafe { GetForegroundWindow() } as isize;
    let hash_before = sample_pixel_hash(px, py);
    report_cursor_active(px, py, true);

    if !right_click && !double_click {
        match try_uia_invoke_or_url_at(px, py) {
            Some(UiaHit::Invoked(method)) => {
                sleep_interruptible(0.15, _cancel);
                let fg_after_hwnd = unsafe { GetForegroundWindow() } as isize;
                let fg_after = window_title(unsafe { GetForegroundWindow() });
                let changed = fg_after_hwnd != fg_hwnd_before || sample_pixel_hash(px, py) != hash_before || fg_after != fg_before;
                log_delivery(&format!(
                    "click_delivery method={method} x={px} y={py} fg_before=\"{fg_before}\" fg_after=\"{fg_after}\" changed={changed}"
                ));
                if changed {
                    return format!("Clicked via {method}");
                }
            }
            Some(UiaHit::Url(url)) => {
                let (ch, msg) = navigate_browser_url(&url, _cancel);
                if ch {
                    return format!("Opened link via URL ({msg})");
                }
            }
            None => {}
        }
    }
    match deliver_mouse_message_at(px, py, double_click, right_click, false, _cancel) {
        Ok((method, tgt_title, tgt_class)) => {
            sleep_interruptible(0.12, _cancel);
            let fg_after_hwnd = unsafe { GetForegroundWindow() } as isize;
            let fg_after = window_title(unsafe { GetForegroundWindow() });
            let changed = fg_after_hwnd != fg_hwnd_before || sample_pixel_hash(px, py) != hash_before;
            log_delivery(&format!(
                "click_delivery method={method} x={px} y={py} class=\"{tgt_class}\" target=\"{tgt_title}\" fg_before=\"{fg_before}\" fg_after=\"{fg_after}\" changed={changed}"
            ));
            if !changed {
                if let Ok((m2, t2, c2)) = deliver_mouse_message_at(px, py, double_click, right_click, true, _cancel) {
                    sleep_interruptible(0.12, _cancel);
                    let fg_after2 = window_title(unsafe { GetForegroundWindow() });
                    let ch2 = (unsafe { GetForegroundWindow() } as isize) != fg_hwnd_before
                        || sample_pixel_hash(px, py) != hash_before;
                    log_delivery(&format!(
                        "click_delivery_fallback method={m2} x={px} y={py} class=\"{c2}\" target=\"{t2}\" fg_after=\"{fg_after2}\" changed={ch2}"
                    ));
                    if !ch2 {
                        let is_chromium = c2.contains("Chrome") || t2.contains("Chrome Legacy");
                        if is_chromium {
                            // Keyboard fallback: focus UIA element at (px, py) + Enter
                            let pre_kb = capture_ui_state_sig();
                            let mut kb_sent = false;
                            unsafe {
                                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                                if let Ok(uia) = CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_ALL) {
                                    if let Ok(el) = uia.ElementFromPoint(WinPOINT { x: px, y: py }) {
                                        if el.SetFocus().is_ok() {
                                            kb_sent = true;
                                        }
                                    }
                                }
                            }
                            if kb_sent {
                                let _ = press_keys("enter", 0.05, _cancel);
                                let (ch_kb, fg_kb) = wait_for_ui_change(&pre_kb, 1200, _cancel);
                                log_delivery(&format!("click_delivery_fallback method=Keyboard:FocusEnter x={px} y={py} changed={ch_kb} fg=\"{fg_kb}\""));
                                if ch_kb {
                                    return format!("Clicked via Keyboard:FocusEnter ({fg_kb})");
                                }
                            }
                            return format!("Unavailable: Chromium/Opera GX ignored UIA, message, and Focus+Enter at ({px}, {py}); physical cursor untouched.");
                        }
                        return format!("Clicked at ({px}, {py}) via {m2}, but no visible change occurred.");
                    }
                    return format!("Clicked via {m2}");
                }
            }
            format!("Clicked via {method}")
        }
        Err(reason) => {
            log_delivery(&format!(
                "click_delivery method=Unavailable x={px} y={py} reason={reason}"
            ));
            "That control requires the physical mouse; your cursor was left untouched.".to_string()
        }
    }
}

pub fn drag_mouse(x_1000: i32, y_1000: i32, to_x_1000: i32, to_y_1000: i32, right_click: bool) -> String {
    let sw = unsafe { GetSystemMetrics(0).max(1) };
    let sh = unsafe { GetSystemMetrics(1).max(1) };
    let x0 = ((x_1000.clamp(0, 1000) as i64 * sw as i64) / 1000) as i32;
    let y0 = ((y_1000.clamp(0, 1000) as i64 * sh as i64) / 1000) as i32;
    let x1 = ((to_x_1000.clamp(0, 1000) as i64 * sw as i64) / 1000) as i32;
    let y1 = ((to_y_1000.clamp(0, 1000) as i64 * sh as i64) / 1000) as i32;
    let Some(target) = find_target_window_at(x0, y0) else {
        log_delivery(&format!("drag_delivery method=Unavailable x={x0} y={y0}"));
        return "Drag target requires the physical mouse; your cursor was left untouched.".to_string();
    };
    let pack = |sx: i32, sy: i32| -> isize {
        let mut pt = POINT { x: sx, y: sy };
        unsafe {
            ScreenToClient(target, &mut pt);
        }
        (((pt.y as i16 as u16) as isize) << 16) | ((pt.x as i16 as u16) as isize)
    };
    report_cursor_active(x0, y0, true);
    let (down_m, up_m, mk) = if right_click {
        (WM_RBUTTONDOWN, WM_RBUTTONUP, 0x0002usize)
    } else {
        (WM_LBUTTONDOWN, WM_LBUTTONUP, 0x0001usize)
    };
    unsafe {
        PostMessageW(target, down_m, mk, pack(x0, y0));
    }
    for i in 1..=10 {
        let cx = x0 + ((x1 - x0) * i) / 10;
        let cy = y0 + ((y1 - y0) * i) / 10;
        report_cursor_active(cx, cy, false);
        unsafe {
            PostMessageW(target, WM_MOUSEMOVE, mk, pack(cx, cy));
        }
        thread::sleep(Duration::from_millis(16));
    }
    unsafe {
        PostMessageW(target, up_m, 0, pack(x1, y1));
    }
    log_delivery(&format!("drag_delivery method=Message:PostMessageW x0={x0} y0={y0} x1={x1} y1={y1}"));
    "Dragged via Message:PostMessageW".to_string()
}

fn get_process_exe_name(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return String::new();
        }
        let mut buf = [0u16; 260];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) != 0;
        CloseHandle(h);
        if !ok || len == 0 {
            return String::new();
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        PathBuf::from(full)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase()
    }
}

unsafe extern "system" fn enum_win_cb(hwnd: HWND, lparam: LPARAM) -> i32 {
    unsafe {
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let mut title_buf = [0u16; 256];
        let tlen = GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32);
        if tlen <= 0 {
            return 1;
        }
        let title = String::from_utf16_lossy(&title_buf[..tlen as usize])
            .trim()
            .to_string();
        if title.is_empty() {
            return 1;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        let exe = get_process_exe_name(pid);
        if exe.contains("glass_assistant") {
            return 1;
        }
        let list = &mut *(lparam as *mut Vec<(HWND, String, String)>);
        list.push((hwnd, title, exe));
        1
    }
}

fn list_open_windows() -> Vec<(HWND, String, String)> {
    let mut list: Vec<(HWND, String, String)> = Vec::new();
    unsafe {
        EnumWindows(Some(enum_win_cb), &mut list as *mut _ as LPARAM);
    }
    list
}

pub fn list_open_windows_summary() -> Vec<String> {
    let mut out = Vec::new();
    for (_hwnd, title, exe) in list_open_windows() {
        let entry = if exe.is_empty() {
            title
        } else {
            format!("{title} ({exe})")
        };
        if !out.contains(&entry) {
            out.push(entry);
            if out.len() >= 20 {
                break;
            }
        }
    }
    out
}

pub fn focus_window_verified(hwnd: HWND, label: &str) -> bool {
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        for attempt in 0..3 {
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            } else {
                ShowWindow(hwnd, SW_SHOW);
            }
            SetForegroundWindow(hwnd);
            if GetForegroundWindow() == hwnd {
                log_delivery(&format!("focus_window target=\"{label}\" attempt={attempt} ok=true method=direct"));
                return true;
            }
            let fg = GetForegroundWindow();
            let fg_tid = if !fg.is_null() {
                GetWindowThreadProcessId(fg, std::ptr::null_mut())
            } else {
                0
            };
            let cur_tid = GetCurrentThreadId();
            if fg_tid != 0 && fg_tid != cur_tid {
                AttachThreadInput(cur_tid, fg_tid, 1);
                SetForegroundWindow(hwnd);
                AttachThreadInput(cur_tid, fg_tid, 0);
            }
            if GetForegroundWindow() == hwnd {
                log_delivery(&format!("focus_window target=\"{label}\" attempt={attempt} ok=true method=AttachThreadInput"));
                return true;
            }
            // Windows foreground lock bypass: brief Alt key tap unlocks SetForegroundWindow
            let alt_down = INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: 0x12,
                        wScan: 0,
                        dwFlags: KEYEVENTF_EXTENDEDKEY,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            let alt_up = INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: 0x12,
                        wScan: 0,
                        dwFlags: KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            SendInput(2, [alt_down, alt_up].as_ptr(), std::mem::size_of::<INPUT>() as i32);
            SetForegroundWindow(hwnd);
            if GetForegroundWindow() == hwnd {
                log_delivery(&format!("focus_window target=\"{label}\" attempt={attempt} ok=true method=AltUnlock"));
                return true;
            }
            thread::sleep(Duration::from_millis(65));
        }
        let actual = window_title(GetForegroundWindow());
        log_delivery(&format!("focus_window target=\"{label}\" ok=false fg_actual=\"{actual}\""));
        false
    }
}

fn find_and_focus_window(target: &str) -> Option<String> {
    let mut q = target.trim().to_lowercase();
    for suffix in [" app", " window", " application"] {
        if let Some(s) = q.strip_suffix(suffix) {
            q = s.trim().to_string();
        }
    }
    if q.is_empty() {
        return None;
    }
    let exe_hint = match q.as_str() {
        "chrome" | "google chrome" => "chrome.exe",
        "edge" | "microsoft edge" => "msedge.exe",
        "opera" | "opera gx" => "opera.exe",
        "notepad" => "notepad.exe",
        "calculator" | "calc" => "calc.exe",
        "paint" | "ms paint" | "mspaint" | "mspaint.exe" => "mspaint.exe",
        "vscode" | "vs code" | "visual studio code" => "code.exe",
        "discord" => "discord.exe",
        "spotify" => "spotify.exe",
        "steam" => "steam.exe",
        "explorer" | "file explorer" => "explorer.exe",
        "terminal" | "command prompt" | "cmd" => "windowsterminal.exe",
        "minecraft" => "javaw.exe",
        _ => "",
    };

    for (hwnd, title, exe) in list_open_windows() {
        let tl = title.to_lowercase();
        let matched = if !exe_hint.is_empty() {
            exe == exe_hint || (exe.is_empty() && tl.contains(&q))
        } else {
            tl.contains(&q) || (!exe.is_empty() && exe.contains(&q))
        };
        if matched {
            let ok = focus_window_verified(hwnd, &title);
            if ok {
                return Some(format!("Switched to already-open {title}"));
            } else {
                return Some(format!("Tried switching to {title}, but Windows kept focus on another window."));
            }
        }
    }
    None
}

pub fn open_target_detailed(target: &str) -> (bool, String) {
    let lower = target.trim().to_lowercase();
    let is_url = lower.starts_with("http://") || lower.starts_with("https://");
    if is_url {
        let (ok, msg) = navigate_browser_url(target.trim(), None);
        if ok {
            return (true, msg);
        }
    }
    if !is_url {
        if let Some(msg) = find_and_focus_window(target) {
            return (true, msg);
        }
    }

    let mut resolved_query = lower.clone();
    if matches!(
        lower.as_str(),
        "paint" | "ms paint" | "microsoft paint" | "mspaint" | "mspaint.exe"
    ) {
        resolved_query = "paint".to_string();
    }

    let user_profile = std::env::var("USERPROFILE").unwrap_or_default();
    let resolved: String = match resolved_query.as_str() {
        "downloads" | "download" => format!("{user_profile}\\Downloads"),
        "documents" | "document" => format!("{user_profile}\\Documents"),
        "desktop" => format!("{user_profile}\\Desktop"),
        "pictures" | "photos" => format!("{user_profile}\\Pictures"),
        "music" => format!("{user_profile}\\Music"),
        "videos" => format!("{user_profile}\\Videos"),
        "notepad" => "notepad.exe".into(),
        "calculator" | "calc" => "calc.exe".into(),
        "command prompt" | "cmd" | "terminal" => "wt.exe".into(),
        "task manager" => "taskmgr.exe".into(),
        "settings" => "ms-settings:".into(),
        "explorer" | "file explorer" => "explorer.exe".into(),
        "chrome" | "google chrome" => "chrome.exe".into(),
        "edge" | "microsoft edge" => "msedge.exe".into(),
        "opera" | "opera gx" => "opera.exe".into(),
        "discord" => "discord:".into(),
        "spotify" => "spotify:".into(),
        "steam" => "steam:".into(),
        "youtube" => "https://www.youtube.com".into(),
        _ => {
            if is_url {
                target.trim().to_string()
            } else if let Some(aumid) = find_start_app_aumid(&resolved_query) {
                format!("shell:AppsFolder\\{aumid}")
            } else if let Some(lnk) = find_start_menu_lnk(&resolved_query) {
                lnk
            } else {
                target.trim().to_string()
            }
        }
    };

    if resolved.starts_with("shell:AppsFolder\\") {
        if std::process::Command::new("explorer.exe")
            .arg(&resolved)
            .spawn()
            .is_ok()
        {
            return verify_launched_window(target, 1200);
        }
        return (false, format!("Failed to open {target}."));
    }

    if resolved.to_lowercase().ends_with(".exe") {
        if let Ok(mut child) = std::process::Command::new(&resolved).spawn() {
            thread::sleep(Duration::from_millis(300));
            if let Ok(Some(st)) = child.try_wait() {
                if !st.success() {
                    return (
                        false,
                        format!("Failed to open {target}: process exited with error."),
                    );
                }
            }
            return verify_launched_window(target, 900);
        }
    }

    let op = to_wide("open");
    let file = to_wide(&resolved);
    let rc = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        ) as isize
    };
    if rc > 32 {
        if is_url || resolved.contains('\\') && !resolved.ends_with(".exe") {
            (true, format!("Opened {target}"))
        } else {
            verify_launched_window(target, 900)
        }
    } else {
        (false, format!("Could not open {target}"))
    }
}

fn find_error_dialog_title() -> Option<String> {
    for (_hwnd, title, exe) in list_open_windows() {
        if matches!(
            exe.as_str(),
            "opera.exe" | "chrome.exe" | "msedge.exe" | "firefox.exe" | "brave.exe"
        ) {
            continue;
        }
        let tl = title.to_lowercase();
        if tl.contains("system error")
            || tl.contains("application error")
            || tl.contains("entry point not found")
            || tl.contains("unable to locate component")
            || tl.contains(".exe - ")
        {
            return Some(title);
        }
    }
    None
}

fn verify_launched_window(target: &str, timeout_ms: u64) -> (bool, String) {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline {
        if let Some(err) = find_error_dialog_title() {
            return (false, format!("Failed to open {target}: error dialog '{err}' appeared."));
        }
        if let Some(msg) = find_and_focus_window(target) {
            return (true, msg.replace("Switched to already-open", "Opened"));
        }
        thread::sleep(Duration::from_millis(150));
    }
    if let Some(err) = find_error_dialog_title() {
        return (false, format!("Failed to open {target}: error dialog '{err}' appeared."));
    }
    (false, format!("Failed to confirm {target} window opened."))
}

pub fn open_target(target: &str) -> bool {
    open_target_detailed(target).0
}

fn find_start_app_aumid(query: &str) -> Option<String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    let out = Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; Get-StartApps | ConvertTo-Json -Compress",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&out.stdout);
    let val: serde_json::Value = serde_json::from_str(raw.trim()).ok()?;
    let items = val.as_array()?;
    let q = query.trim().to_lowercase();
    let mut substr_hit: Option<String> = None;
    for item in items {
        let name = item.get("Name").and_then(|v| v.as_str()).unwrap_or("").trim();
        let app_id = item.get("AppID").and_then(|v| v.as_str()).unwrap_or("").trim();
        if name.is_empty() || app_id.is_empty() {
            continue;
        }
        let nl = name.to_lowercase();
        if nl == q {
            return Some(app_id.to_string());
        }
        if substr_hit.is_none() && nl.contains(&q) {
            substr_hit = Some(app_id.to_string());
        }
    }
    substr_hit
}

fn find_start_menu_lnk(query: &str) -> Option<String> {
    let appdata = std::env::var("APPDATA").unwrap_or_default();
    let progdata = std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".into());
    let dirs = [
        PathBuf::from(appdata).join(r"Microsoft\Windows\Start Menu\Programs"),
        PathBuf::from(progdata).join(r"Microsoft\Windows\Start Menu\Programs"),
    ];
    let mut stack = dirs.to_vec();
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().and_then(|e| e.to_str()) == Some("lnk") {
                if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                    if stem.to_lowercase().contains(query) {
                        return Some(p.to_string_lossy().to_string());
                    }
                }
            }
        }
    }
    None
}

pub fn pause_cursor_at_action(a: &BrainAction) {
    if a.x_1000 >= 0 && a.y_1000 >= 0 {
        let sw = unsafe { GetSystemMetrics(0) }.max(640);
        let sh = unsafe { GetSystemMetrics(1) }.max(480);
        let px = ((a.x_1000.clamp(0, 1000) as f32 / 1000.0) * (sw - 1) as f32).round() as i32;
        let py = ((a.y_1000.clamp(0, 1000) as f32 / 1000.0) * (sh - 1) as f32).round() as i32;
        report_cursor_active(px, py, false);
    } else {
        report_cursor_at_virtual_or_center(false);
    }
}

pub fn run_actions(actions: &[BrainAction], cancel: Option<&AtomicBool>) -> Vec<String> {
    let mut logs = Vec::new();
    for a in actions {
        if cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false) {
            release_all_holds();
            break;
        }
        let log = match a.kind.to_lowercase().as_str() {
            "open" => {
                report_cursor_at_virtual_or_center(false);
                open_target_detailed(&a.target).1
            }
            "type" => type_text(&a.text, a.press_enter),
            "keys" => {
                report_cursor_at_virtual_or_center(false);
                press_keys(&a.keys.join("+"), a.hold_seconds, cancel)
            }
            "hold_start" => {
                report_cursor_at_virtual_or_center(false);
                hold_start(&a.keys.join("+"), &a.mouse)
            }
            "hold_stop" | "release_holds" => release_all_holds(),
            "click" => click_at(
                a.x_1000,
                a.y_1000,
                a.double_click,
                a.right_click,
                if a.hold_seconds > 0.0 { a.hold_seconds } else { 0.065 },
                cancel,
            ),
            "drag" => drag_mouse(a.x_1000, a.y_1000, a.to_x_1000, a.to_y_1000, a.right_click),
            "camera" => steer_camera(a.yaw_degrees, a.pitch_degrees),
            "scroll" => {
                report_cursor_at_virtual_or_center(false);
                let (_, vx, vy, _) = get_cursor_telemetry();
                let delta = (a.amount.max(1) * 120 * if a.direction == "up" { 1 } else { -1 }) as i16;
                if let Some(target) = find_target_window_at(vx, vy) {
                    let wp = ((delta as u16) as usize) << 16;
                    let lp = (((vy as i16 as u16) as isize) << 16) | ((vx as i16 as u16) as isize);
                    unsafe {
                        PostMessageW(target, WM_MOUSEWHEEL, wp, lp);
                    }
                    log_delivery(&format!("scroll_delivery method=Message:PostMessageW x={vx} y={vy}"));
                }
                "Scrolled".to_string()
            }
            "wait" => {
                sleep_interruptible(a.seconds.clamp(0.1, 15.0), cancel);
                "Waited".to_string()
            }
            _ => continue,
        };
        logs.push(log);
    }
    report_cursor_done();
    logs
}
