//! Lightweight pure-Rust Win32 `WS_EX_NOACTIVATE` desktop Toast overlay.
//! Displays feedback when Snaplex is tray-resident with zero WebView2 windows open.

use crate::models::{Result, SnaplexError};
use parking_lot::Mutex;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

#[cfg(windows)]
const WM_APP_SHOW_TOAST: u32 = 0x8000 + 201;
#[cfg(windows)]
const WM_APP_QUIT_TOAST: u32 = 0x8000 + 202;
#[cfg(windows)]
const TOAST_HIDE_TIMER_ID: usize = 0x534E_0002;

#[cfg(windows)]
pub struct NativeToast {
    hwnd_raw: isize,
    pending_text: std::sync::Arc<Mutex<String>>,
    thread_handle: Option<JoinHandle<()>>,
}

#[cfg(windows)]
struct ToastState {
    pending_text: std::sync::Arc<Mutex<String>>,
    current_text: String,
    dpi: u32,
}

#[cfg(windows)]
impl NativeToast {
    pub fn spawn() -> Result<Self> {
        use std::sync::Arc;
        use windows::core::w;
        use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
        use windows::Win32::Graphics::Dwm::{
            DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE,
            DWMWCP_ROUND,
        };
        use windows::Win32::Graphics::Gdi::{
            BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect,
            InvalidateRect, SelectObject, SetBkMode, SetTextColor, CLEARTYPE_QUALITY,
            CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DT_END_ELLIPSIS, DT_LEFT,
            DT_SINGLELINE, DT_VCENTER, FW_MEDIUM, HBRUSH, OUT_DEFAULT_PRECIS, PAINTSTRUCT,
            TRANSPARENT,
        };
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::HiDpi::GetDpiForWindow;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
            GetWindowLongPtrW, KillTimer, LoadCursorW, PostQuitMessage, RegisterClassExW,
            SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW,
            TranslateMessage, GWLP_USERDATA, HWND_TOPMOST, IDC_ARROW, MA_NOACTIVATE, MSG,
            SPI_GETWORKAREA, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, WM_CREATE, WM_DESTROY,
            WM_MOUSEACTIVATE, WM_PAINT, WM_TIMER, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
            WS_EX_TOPMOST, WS_POPUP,
        };

        let pending_text = Arc::new(Mutex::new(String::new()));
        let pending_bg = pending_text.clone();
        let (ready_tx, ready_rx) = mpsc::channel::<std::result::Result<isize, String>>();

        let thread_handle = thread::Builder::new()
            .name("snaplex-native-toast".into())
            .spawn(move || unsafe {
                unsafe extern "system" fn wnd_proc(
                    hwnd: HWND,
                    msg: u32,
                    wparam: WPARAM,
                    lparam: LPARAM,
                ) -> LRESULT {
                    let st_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ToastState;
                    match msg {
                        WM_CREATE => {
                            let cs = &*(lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW);
                            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
                            LRESULT(0)
                        }
                        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
                        WM_APP_SHOW_TOAST => {
                            if !st_ptr.is_null() {
                                let st = &mut *st_ptr;
                                st.current_text = st.pending_text.lock().clone();
                                let dpi = GetDpiForWindow(hwnd).max(96);
                                st.dpi = dpi;
                                let scale = dpi as f32 / 96.0;
                                let char_count = st.current_text.chars().count().clamp(10, 46) as f32;
                                let w = ((120.0 + char_count * 9.5) * scale).round() as i32;
                                let w = w.min((460.0 * scale).round() as i32);
                                let h = (40.0 * scale).round() as i32;
                                let margin = (18.0 * scale).round() as i32;

                                let mut wa = RECT {
                                    left: 0,
                                    top: 0,
                                    right: 1920,
                                    bottom: 1040,
                                };
                                let _ = SystemParametersInfoW(
                                    SPI_GETWORKAREA,
                                    0,
                                    Some(&mut wa as *mut RECT as *mut _),
                                    Default::default(),
                                );
                                let x = (wa.right - w - margin).max(wa.left + 8);
                                let y = (wa.bottom - h - margin).max(wa.top + 8);

                                let _ = SetWindowPos(
                                    hwnd,
                                    Some(HWND_TOPMOST),
                                    x,
                                    y,
                                    w,
                                    h,
                                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                                );
                                let _ = InvalidateRect(Some(hwnd), None, true);
                                let _ = SetTimer(Some(hwnd), TOAST_HIDE_TIMER_ID, 2600, None);
                            }
                            LRESULT(0)
                        }
                        WM_TIMER => {
                            if wparam.0 == TOAST_HIDE_TIMER_ID {
                                let _ = KillTimer(Some(hwnd), TOAST_HIDE_TIMER_ID);
                                let _ = ShowWindow(hwnd, SW_HIDE);
                            }
                            LRESULT(0)
                        }
                        WM_PAINT => {
                            let mut ps = PAINTSTRUCT::default();
                            let hdc = BeginPaint(hwnd, &mut ps);
                            if !st_ptr.is_null() {
                                let st = &*st_ptr;
                                let mut rc = RECT::default();
                                let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rc);

                                let bg_brush = CreateSolidBrush(COLORREF(0x0021_1C1C));
                                FillRect(hdc, &rc, bg_brush);
                                let _ = DeleteObject(bg_brush.into());

                                let font_h = -(((13.0 * st.dpi as f32) / 96.0).round() as i32);
                                let font = CreateFontW(
                                    font_h,
                                    0,
                                    0,
                                    0,
                                    FW_MEDIUM.0 as i32,
                                    0,
                                    0,
                                    0,
                                    DEFAULT_CHARSET,
                                    OUT_DEFAULT_PRECIS,
                                    CLIP_DEFAULT_PRECIS,
                                    CLEARTYPE_QUALITY,
                                    DEFAULT_PITCH.0 as u32,
                                    w!("Microsoft YaHei UI"),
                                );
                                let old_font = SelectObject(hdc, font.into());
                                SetBkMode(hdc, TRANSPARENT);
                                SetTextColor(hdc, COLORREF(0x00F5_F4F4));
                                let pad = ((14.0 * st.dpi as f32) / 96.0).round() as i32;
                                let mut text_rc = RECT {
                                    left: pad,
                                    top: 0,
                                    right: (rc.right - pad).max(pad + 10),
                                    bottom: rc.bottom,
                                };
                                let mut wide: Vec<u16> = st.current_text.encode_utf16().collect();
                                DrawTextW(
                                    hdc,
                                    &mut wide,
                                    &mut text_rc,
                                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                                );
                                SelectObject(hdc, old_font);
                                let _ = DeleteObject(font.into());
                            }
                            let _ = EndPaint(hwnd, &ps);
                            LRESULT(0)
                        }
                        WM_APP_QUIT_TOAST => {
                            let _ = DestroyWindow(hwnd);
                            LRESULT(0)
                        }
                        WM_DESTROY => {
                            if !st_ptr.is_null() {
                                drop(Box::from_raw(st_ptr));
                                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                            }
                            PostQuitMessage(0);
                            LRESULT(0)
                        }
                        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
                    }
                }

                let hinstance = GetModuleHandleW(None).unwrap_or_default();
                let class_name = w!("SnaplexNativeToastClass");
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(wnd_proc),
                    hInstance: hinstance.into(),
                    hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                    hbrBackground: HBRUSH::default(),
                    lpszClassName: class_name,
                    ..Default::default()
                };
                RegisterClassExW(&wc);

                let state = Box::new(ToastState {
                    pending_text: pending_bg,
                    current_text: String::new(),
                    dpi: 96,
                });
                let state_ptr = Box::into_raw(state);

                let hwnd = match CreateWindowExW(
                    WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                    class_name,
                    w!("Snaplex Toast"),
                    WS_POPUP,
                    0,
                    0,
                    320,
                    40,
                    None,
                    None,
                    Some(hinstance.into()),
                    Some(state_ptr as *const _),
                ) {
                    Ok(h) => h,
                    Err(e) => {
                        drop(Box::from_raw(state_ptr));
                        let _ = ready_tx.send(Err(format!("CreateWindowExW toast: {e}")));
                        return;
                    }
                };

                let pref = DWMWCP_ROUND;
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_WINDOW_CORNER_PREFERENCE,
                    &pref as *const _ as *const _,
                    std::mem::size_of_val(&pref) as u32,
                );
                let border_color = COLORREF(0x004A_423E);
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_BORDER_COLOR,
                    &border_color as *const _ as *const _,
                    std::mem::size_of_val(&border_color) as u32,
                );

                let _ = ready_tx.send(Ok(hwnd.0 as isize));

                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            })
            .map_err(|e| SnaplexError::Platform(format!("spawn native toast: {e}")))?;

        let hwnd_raw = ready_rx
            .recv()
            .map_err(|e| SnaplexError::Platform(format!("toast ready rx: {e}")))?
            .map_err(SnaplexError::Platform)?;

        Ok(Self {
            hwnd_raw,
            pending_text,
            thread_handle: Some(thread_handle),
        })
    }

    pub fn show(&self, message: &str) {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

        *self.pending_text.lock() = message.to_string();
        let hwnd = HWND(self.hwnd_raw as *mut _);
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_APP_SHOW_TOAST, WPARAM(0), LPARAM(0));
        }
    }
}

#[cfg(windows)]
impl Drop for NativeToast {
    fn drop(&mut self) {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

        if self.hwnd_raw != 0 {
            let hwnd = HWND(self.hwnd_raw as *mut _);
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_APP_QUIT_TOAST, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(h) = self.thread_handle.take() {
            let _ = h.join();
        }
    }
}
