use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC, CreateCoreWebView2EnvironmentWithOptions,
    ICoreWebView2, ICoreWebView2Controller, ICoreWebView2Environment,
    ICoreWebView2NewWindowRequestedEventArgs,
};
use webview2_com::{
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    NewWindowRequestedEventHandler,
};
use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND as WinHWND, RECT as WinRECT};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows_sys::Win32::Foundation::{HWND, LPARAM as SysLPARAM, LRESULT as SysLRESULT, WPARAM as SysWPARAM};
use windows_sys::Win32::Graphics::Gdi::{CreateRoundRectRgn, SetWindowRgn};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongW, GWL_EXSTYLE, RegisterClassW,
    SW_HIDE, SW_SHOWNA, SWP_NOACTIVATE, SWP_NOZORDER, SetForegroundWindow, SetWindowLongW,
    SetWindowPos, ShowWindow, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP,
};

struct WebViewInner {
    controller: Option<ICoreWebView2Controller>,
    webview: Option<ICoreWebView2>,
    pending_url: Option<String>,
    bounds: (i32, i32),
    visible: bool,
    failed: bool,
}

pub struct EmbeddedWebView {
    hwnd: HWND,
    inner: Rc<RefCell<WebViewInner>>,
}

unsafe extern "system" fn wv_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: SysWPARAM,
    lparam: SysLPARAM,
) -> SysLRESULT {
    const WM_MOUSEACTIVATE_MSG: u32 = 0x0021;
    const WM_PARENTNOTIFY_MSG: u32 = 0x0210;
    const WM_LBUTTONDOWN_MSG: usize = 0x0201;
    const MA_ACTIVATE_VAL: SysLRESULT = 1;
    match msg {
        WM_MOUSEACTIVATE_MSG => {
            unsafe {
                let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
                if (ex & (WS_EX_NOACTIVATE as i32)) != 0 {
                    SetWindowLongW(hwnd, GWL_EXSTYLE, ex & !(WS_EX_NOACTIVATE as i32));
                }
                SetForegroundWindow(hwnd);
            }
            MA_ACTIVATE_VAL
        }
        WM_PARENTNOTIFY_MSG if (wparam & 0xFFFF) == WM_LBUTTONDOWN_MSG => {
            unsafe {
                let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
                if (ex & (WS_EX_NOACTIVATE as i32)) != 0 {
                    SetWindowLongW(hwnd, GWL_EXSTYLE, ex & !(WS_EX_NOACTIVATE as i32));
                }
                SetForegroundWindow(hwnd);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

impl EmbeddedWebView {
    pub fn new(hinst: *mut std::ffi::c_void, x: i32, y: i32, w: i32, h: i32) -> Self {
        let cls = to_wide("GlassAssistantWebViewHost");
        let title = to_wide("Glass Assistant WebView");
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wv_wnd_proc),
                hInstance: hinst,
                lpszClassName: cls.as_ptr(),
                ..std::mem::zeroed()
            };
            RegisterClassW(&wc);
        }

        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                cls.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                x,
                y,
                w.max(100),
                h.max(100),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinst,
                std::ptr::null(),
            )
        };

        let inner = Rc::new(RefCell::new(WebViewInner {
            controller: None,
            webview: None,
            pending_url: None,
            bounds: (w.max(100), h.max(100)),
            visible: false,
            failed: false,
        }));

        if hwnd.is_null() {
            inner.borrow_mut().failed = true;
            return Self { hwnd, inner };
        }

        unsafe {
            let rgn = CreateRoundRectRgn(0, 0, w.max(100) + 1, h.max(100) + 1, 16, 16);
            SetWindowRgn(hwnd, rgn, 1);
        }

        let data_dir: PathBuf = std::env::temp_dir().join("glass_assistant_rust_wv2");
        let _ = std::fs::create_dir_all(&data_dir);
        let data_h = HSTRING::from(data_dir.to_string_lossy().as_ref());

        let inner_env = Rc::clone(&inner);
        let host_win = WinHWND(hwnd as *mut _);
        let env_handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
            move |res, env: Option<ICoreWebView2Environment>| {
                if res.is_err() {
                    inner_env.borrow_mut().failed = true;
                    return Ok(());
                }
                let Some(env) = env else {
                    inner_env.borrow_mut().failed = true;
                    return Ok(());
                };
                let inner_ctrl = Rc::clone(&inner_env);
                let ctrl_handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                    move |cres, ctrl: Option<ICoreWebView2Controller>| {
                        if cres.is_err() {
                            inner_ctrl.borrow_mut().failed = true;
                            return Ok(());
                        }
                        let Some(ctrl) = ctrl else {
                            inner_ctrl.borrow_mut().failed = true;
                            return Ok(());
                        };
                        let Ok(wv) = (unsafe { ctrl.CoreWebView2() }) else {
                            inner_ctrl.borrow_mut().failed = true;
                            return Ok(());
                        };

                        // Intercept popups / target="_blank" links to navigate inside this embedded view
                        let wv_nav = wv.clone();
                        let nw_handler = NewWindowRequestedEventHandler::create(Box::new(
                            move |_sender, args: Option<ICoreWebView2NewWindowRequestedEventArgs>| {
                                if let Some(args) = args {
                                    unsafe {
                                        let _ = args.SetHandled(true);
                                        let mut uri = PWSTR::null();
                                        if args.Uri(&mut uri).is_ok() && !uri.is_null() {
                                            let _ = wv_nav.Navigate(PCWSTR(uri.0));
                                        }
                                    }
                                }
                                Ok(())
                            },
                        ));
                        unsafe {
                            let _ = wv.add_NewWindowRequested(&nw_handler, std::ptr::null_mut());
                        }

                        let (bw, bh, vis, pending) = {
                            let mut st = inner_ctrl.borrow_mut();
                            st.controller = Some(ctrl.clone());
                            st.webview = Some(wv.clone());
                            (st.bounds.0, st.bounds.1, st.visible, st.pending_url.take())
                        };
                        unsafe {
                            let _ = ctrl.SetBounds(WinRECT {
                                left: 0,
                                top: 0,
                                right: bw,
                                bottom: bh,
                            });
                            let _ = ctrl.SetIsVisible(vis);
                        }
                        if let Some(url) = pending {
                            let url_h = HSTRING::from(url);
                            unsafe {
                                let _ = wv.Navigate(&url_h);
                            }
                        }
                        Ok(())
                    },
                ));
                unsafe {
                    let _ = env.CreateCoreWebView2Controller(host_win, &ctrl_handler);
                }
                Ok(())
            },
        ));

        let hr = unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                &data_h,
                None,
                &env_handler,
            )
        };
        if hr.is_err() {
            inner.borrow_mut().failed = true;
        }

        Self { hwnd, inner }
    }

    pub fn is_ready(&self) -> bool {
        self.inner.borrow().webview.is_some()
    }

    pub fn init_failed(&self) -> bool {
        self.inner.borrow().failed
    }

    pub fn set_rect(&self, x: i32, y: i32, w: i32, h: i32) {
        if self.hwnd.is_null() {
            return;
        }
        let cw = w.max(100);
        let ch = h.max(100);
        self.inner.borrow_mut().bounds = (cw, ch);
        unsafe {
            SetWindowPos(
                self.hwnd,
                std::ptr::null_mut(),
                x,
                y,
                cw,
                ch,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
            let rgn = CreateRoundRectRgn(0, 0, cw + 1, ch + 1, 14, 14);
            SetWindowRgn(self.hwnd, rgn, 1);
            if let Some(ref ctrl) = self.inner.borrow().controller {
                let _ = ctrl.SetBounds(WinRECT {
                    left: 0,
                    top: 0,
                    right: cw,
                    bottom: ch,
                });
            }
        }
    }

    pub fn navigate(&self, url: &str) {
        let mut st = self.inner.borrow_mut();
        if let Some(ref wv) = st.webview {
            let url_h = HSTRING::from(url);
            unsafe {
                let _ = wv.Navigate(&url_h);
            }
            st.pending_url = None;
        } else {
            st.pending_url = Some(url.to_string());
        }
    }

    pub fn focus_webview(&self) {
        if self.hwnd.is_null() {
            return;
        }
        unsafe {
            let ex = GetWindowLongW(self.hwnd, GWL_EXSTYLE);
            if (ex & (WS_EX_NOACTIVATE as i32)) != 0 {
                SetWindowLongW(self.hwnd, GWL_EXSTYLE, ex & !(WS_EX_NOACTIVATE as i32));
            }
            SetForegroundWindow(self.hwnd);
            if let Some(ref ctrl) = self.inner.borrow().controller {
                let _ = ctrl.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
            }
        }
    }

    pub fn set_visible(&self, visible: bool) {
        if self.hwnd.is_null() {
            return;
        }
        {
            let mut st = self.inner.borrow_mut();
            if st.visible == visible {
                return;
            }
            st.visible = visible;
        }
        unsafe {
            ShowWindow(self.hwnd, if visible { SW_SHOWNA } else { SW_HIDE });
            if let Some(ref ctrl) = self.inner.borrow().controller {
                let _ = ctrl.SetIsVisible(visible);
            }
        }
    }

    pub fn destroy(&mut self) {
        if let Some(ctrl) = self.inner.borrow_mut().controller.take() {
            unsafe {
                let _ = ctrl.Close();
            }
        }
        self.inner.borrow_mut().webview = None;
        if !self.hwnd.is_null() {
            unsafe {
                DestroyWindow(self.hwnd);
            }
            self.hwnd = std::ptr::null_mut();
        }
    }
}
