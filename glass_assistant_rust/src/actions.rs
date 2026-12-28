use crate::brain::BrainAction;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC, MOUSEEVENTF_ABSOLUTE,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN,
    MOUSEEVENTF_XUP, MOUSEINPUT, MapVirtualKeyW, SendInput,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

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

fn send_mouse_abs(x: i32, y: i32) {
    let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN).max(2) };
    let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN).max(2) };
    let ax = ((x - vx) * 65535) / (vw - 1);
    let ay = ((y - vy) * 65535) / (vh - 1);
    send_mouse(
        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
        ax,
        ay,
        0,
    );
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
    hold_seconds: f32,
    cancel: Option<&AtomicBool>,
) -> String {
    if x_1000 >= 0 && y_1000 >= 0 {
        let sw = unsafe { GetSystemMetrics(0).max(1) };
        let sh = unsafe { GetSystemMetrics(1).max(1) };
        let px = ((x_1000.clamp(0, 1000) as i64 * sw as i64) / 1000) as i32;
        let py = ((y_1000.clamp(0, 1000) as i64 * sh as i64) / 1000) as i32;
        send_mouse_abs(px, py);
        thread::sleep(Duration::from_millis(40));
    }
    let (down_f, up_f) = if right_click {
        (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP)
    } else {
        (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP)
    };
    let dur = hold_seconds.clamp(0.05, 20.0);
    let clicks = if double_click { 2 } else { 1 };
    for i in 0..clicks {
        send_mouse(down_f, 0, 0, 0);
        sleep_interruptible(dur, cancel);
        send_mouse(up_f, 0, 0, 0);
        if i + 1 < clicks {
            thread::sleep(Duration::from_millis(60));
        }
    }
    "Clicked".to_string()
}

pub fn drag_mouse(x_1000: i32, y_1000: i32, to_x_1000: i32, to_y_1000: i32, right_click: bool) -> String {
    let sw = unsafe { GetSystemMetrics(0).max(1) };
    let sh = unsafe { GetSystemMetrics(1).max(1) };
    let x0 = ((x_1000.clamp(0, 1000) as i64 * sw as i64) / 1000) as i32;
    let y0 = ((y_1000.clamp(0, 1000) as i64 * sh as i64) / 1000) as i32;
    let x1 = ((to_x_1000.clamp(0, 1000) as i64 * sw as i64) / 1000) as i32;
    let y1 = ((to_y_1000.clamp(0, 1000) as i64 * sh as i64) / 1000) as i32;
    let (down_f, up_f) = if right_click {
        (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP)
    } else {
        (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP)
    };
    send_mouse_abs(x0, y0);
    thread::sleep(Duration::from_millis(30));
    send_mouse(down_f, 0, 0, 0);
    for i in 1..=10 {
        let cx = x0 + ((x1 - x0) * i) / 10;
        let cy = y0 + ((y1 - y0) * i) / 10;
        send_mouse_abs(cx, cy);
        thread::sleep(Duration::from_millis(12));
    }
    send_mouse(up_f, 0, 0, 0);
    "Dragged".to_string()
}

pub fn open_target(target: &str) -> bool {
    let lower = target.trim().to_lowercase();
    let user_profile = std::env::var("USERPROFILE").unwrap_or_default();
    let resolved: String = match lower.as_str() {
        "downloads" | "download" => format!("{user_profile}\\Downloads"),
        "documents" | "document" => format!("{user_profile}\\Documents"),
        "desktop" => format!("{user_profile}\\Desktop"),
        "pictures" | "photos" => format!("{user_profile}\\Pictures"),
        "music" => format!("{user_profile}\\Music"),
        "videos" => format!("{user_profile}\\Videos"),
        "notepad" => "notepad.exe".into(),
        "calculator" | "calc" => "calc.exe".into(),
        "paint" => "mspaint.exe".into(),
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
        _ => {
            if lower.starts_with("http://") || lower.starts_with("https://") {
                target.trim().to_string()
            } else if let Some(lnk) = find_start_menu_lnk(&lower) {
                lnk
            } else {
                target.trim().to_string()
            }
        }
    };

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
    rc > 32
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

pub fn run_actions(actions: &[BrainAction], cancel: Option<&AtomicBool>) -> Vec<String> {
    let mut logs = Vec::new();
    for a in actions {
        if cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false) {
            release_all_holds();
            break;
        }
        let log = match a.kind.to_lowercase().as_str() {
            "open" => {
                let ok = open_target(&a.target);
                if ok { format!("Opened {}", a.target) } else { format!("Failed {}", a.target) }
            }
            "type" => type_text(&a.text, a.press_enter),
            "keys" => press_keys(&a.keys.join("+"), a.hold_seconds, cancel),
            "hold_start" => hold_start(&a.keys.join("+"), &a.mouse),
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
                let amt = a.amount.max(1) * 120 * if a.direction == "up" { 1 } else { -1 };
                send_mouse(MOUSEEVENTF_WHEEL, 0, 0, amt as u32);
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
    logs
}
