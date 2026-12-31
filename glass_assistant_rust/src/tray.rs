use std::ffi::c_void;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, HBITMAP, HGDIOBJ,
};
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos,
    HICON, ICONINFO, MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, PostMessageW,
    SetForegroundWindow, TPM_BOTTOMALIGN, TPM_LEFTBUTTON, TPM_RIGHTALIGN, TrackPopupMenu, WM_APP,
    WM_NULL,
};

pub const WM_TRAYICON: u32 = WM_APP + 1;

pub const ID_TRAY_TOGGLE: usize = 1001;
pub const ID_TRAY_VISION: usize = 1002;
pub const ID_TRAY_STOP: usize = 1003;
pub const ID_TRAY_SAVE_PROFILE: usize = 1004;
pub const ID_TRAY_LIST_PROFILES: usize = 1005;
pub const ID_TRAY_MOVE_SAVE_DIR: usize = 1006;
pub const ID_TRAY_RESET_DEFAULT: usize = 1007;
pub const ID_TRAY_QUIT: usize = 1008;
pub const ID_TRAY_WAKE: usize = 1009;
pub const ID_TRAY_SCREENSHOT: usize = 1010;
pub const ID_TRAY_CURSOR: usize = 1011;
pub const ID_TRAY_PILOT: usize = 1012;
pub const ID_TRAY_LOCAL_AI: usize = 1013;
pub const ID_TRAY_PHONE: usize = 1014;

pub struct TrayIcon {
    hwnd: HWND,
    hicon: HICON,
    registered: bool,
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn create_golden_orb_icon() -> HICON {
    let size = 32i32;
    unsafe {
        let hdc = CreateCompatibleDC(null_mut());
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        };
        let mut bits: *mut c_void = null_mut();
        let hbm_color: HBITMAP =
            CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if hbm_color.is_null() || bits.is_null() {
            if !hbm_color.is_null() {
                DeleteObject(hbm_color as HGDIOBJ);
            }
            DeleteDC(hdc);
            return null_mut();
        }

        let px_slice = std::slice::from_raw_parts_mut(bits as *mut u8, (size * size * 4) as usize);
        let cx = 15.5f32;
        let cy = 15.5f32;
        for y in 0..size {
            for x in 0..size {
                let d = ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt();
                let idx = ((y * size + x) as usize) * 4;
                if d <= 13.5 {
                    let edge_a = (13.5 - d).clamp(0.0, 1.0);
                    let is_rim = d >= 11.2;
                    let (r, g, b) = if is_rim {
                        (255u8, 236u8, 158u8)
                    } else {
                        (245u8, 184u8, 46u8)
                    };
                    px_slice[idx] = b;
                    px_slice[idx + 1] = g;
                    px_slice[idx + 2] = r;
                    px_slice[idx + 3] = (edge_a * 255.0).round() as u8;
                } else {
                    px_slice[idx] = 0;
                    px_slice[idx + 1] = 0;
                    px_slice[idx + 2] = 0;
                    px_slice[idx + 3] = 0;
                }
            }
        }

        let mask_bytes = vec![0u8; ((size / 8) * size) as usize];
        let hbm_mask: HBITMAP = CreateBitmap(size, size, 1, 1, mask_bytes.as_ptr() as *const _);
        let ii = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let hicon = CreateIconIndirect(&ii);
        DeleteObject(hbm_mask as HGDIOBJ);
        DeleteObject(hbm_color as HGDIOBJ);
        DeleteDC(hdc);
        hicon
    }
}

impl TrayIcon {
    pub fn register(hwnd: HWND) -> Self {
        let hicon = create_golden_orb_icon();
        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        nid.uCallbackMessage = WM_TRAYICON;
        nid.hIcon = hicon;
        let tip = to_wide("Glass Assistant");
        let len = tip.len().min(nid.szTip.len());
        nid.szTip[..len].copy_from_slice(&tip[..len]);

        let registered = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) != 0 };
        Self {
            hwnd,
            hicon,
            registered,
        }
    }

    pub fn is_registered(&self) -> bool {
        self.registered
    }

    pub fn show_menu(
        &self,
        screen_mode_label: &str,
        active_profile: &str,
        wake_on: bool,
        visible_in_screenshots: bool,
        cursor_on: bool,
        pilot_on: bool,
        local_ai_on: bool,
        phone_on: bool,
    ) {
        unsafe {
            let hmenu = CreatePopupMenu();
            if hmenu.is_null() {
                return;
            }
            let vision_lbl = format!("Vision: {screen_mode_label}");
            let wake_lbl = if wake_on {
                "Wake Word: On (Mute Mic)"
            } else {
                "Wake Word: Off"
            };
            let ss_lbl = if visible_in_screenshots {
                "Screenshots: Visible (Hide)"
            } else {
                "Screenshots: Hidden (Show)"
            };
            let prof_lbl = format!("Profile: {active_profile} (List)");
            for (id, label, flags) in [
                (ID_TRAY_TOGGLE, "Talk / Interrupt (F8)", MF_STRING),
                (ID_TRAY_WAKE, wake_lbl, MF_STRING),
                (ID_TRAY_VISION, vision_lbl.as_str(), MF_STRING),
                (ID_TRAY_SCREENSHOT, ss_lbl, MF_STRING),
                (
                    ID_TRAY_CURSOR,
                    "Assistant cursor",
                    MF_STRING | if cursor_on { MF_CHECKED } else { MF_UNCHECKED },
                ),
                (
                    ID_TRAY_PILOT,
                    "Pilot safety",
                    MF_STRING | if pilot_on { MF_CHECKED } else { MF_UNCHECKED },
                ),
                (
                    ID_TRAY_LOCAL_AI,
                    "Local AI",
                    MF_STRING | if local_ai_on { MF_CHECKED } else { MF_UNCHECKED },
                ),
                (
                    ID_TRAY_PHONE,
                    "Phone companion",
                    MF_STRING | if phone_on { MF_CHECKED } else { MF_UNCHECKED },
                ),
                (ID_TRAY_STOP, "Stop Current Task (Esc)", MF_STRING),
            ] {
                let w = to_wide(label);
                AppendMenuW(hmenu, flags, id, w.as_ptr());
            }
            AppendMenuW(hmenu, MF_SEPARATOR, 0, null());
            for (id, label) in [
                (ID_TRAY_SAVE_PROFILE, "Save Profile..."),
                (ID_TRAY_LIST_PROFILES, prof_lbl.as_str()),
                (ID_TRAY_MOVE_SAVE_DIR, "Change Save Location..."),
                (ID_TRAY_RESET_DEFAULT, "Reset to Default"),
            ] {
                let w = to_wide(label);
                AppendMenuW(hmenu, MF_STRING, id, w.as_ptr());
            }
            AppendMenuW(hmenu, MF_SEPARATOR, 0, null());
            let quit_w = to_wide("Quit");
            AppendMenuW(hmenu, MF_STRING, ID_TRAY_QUIT, quit_w.as_ptr());

            let mut pt: POINT = std::mem::zeroed();
            GetCursorPos(&mut pt);
            SetForegroundWindow(self.hwnd);
            TrackPopupMenu(
                hmenu,
                TPM_RIGHTALIGN | TPM_BOTTOMALIGN | TPM_LEFTBUTTON,
                pt.x,
                pt.y,
                0,
                self.hwnd,
                null(),
            );
            PostMessageW(self.hwnd, WM_NULL, 0, 0);
            DestroyMenu(hmenu);
        }
    }

    pub fn unregister(&mut self) {
        if self.registered {
            let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = self.hwnd;
            nid.uID = 1;
            unsafe {
                Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            self.registered = false;
        }
        if !self.hicon.is_null() {
            unsafe {
                DestroyIcon(self.hicon);
            }
            self.hicon = null_mut();
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        self.unregister();
    }
}
