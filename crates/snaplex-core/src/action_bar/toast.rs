//! Lightweight pure-Rust Win32 `WS_EX_NOACTIVATE` desktop Toast overlay.
//! Displays multi-monitor, DPI-aware, theme-synced feedback with semantic accents
//! even when Snaplex is tray-resident with zero WebView2 windows open.

use crate::models::{Result, SnaplexError};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Warning,
    Error,
}

impl ToastKind {
    /// Infer semantic kind from a Chinese/English status message when not explicitly supplied.
    pub fn infer_from_message(msg: &str) -> Self {
        let lower = msg.to_ascii_lowercase();
        if msg.contains("失败")
            || msg.contains("错误")
            || msg.contains("无法")
            || lower.contains("failed")
            || lower.contains("error")
        {
            ToastKind::Error
        } else if msg.contains("冲突")
            || msg.contains("未识别")
            || msg.contains("未检测")
            || msg.contains("过长")
            || msg.contains("暂停")
            || msg.contains("没有可用")
            || msg.contains("为空")
        {
            ToastKind::Warning
        } else if msg.contains("已复制")
            || msg.contains("已识别")
            || msg.contains("已保存")
            || msg.contains("已恢复")
            || msg.contains("成功")
            || msg.contains("已清空")
        {
            ToastKind::Success
        } else {
            ToastKind::Info
        }
    }
}

/// Pure helper to compute toast bounds clamped inside a target monitor's work area.
pub fn compute_toast_bounds(
    measured_text_w: i32,
    dpi: u32,
    work_area: (i32, i32, i32, i32),
) -> (i32, i32, i32, i32) {
    let scale = (dpi.max(96) as f32) / 96.0;
    let pad_left = (34.0 * scale).round() as i32; // status icon + gap
    let pad_right = (16.0 * scale).round() as i32;
    let min_w = (200.0 * scale).round() as i32;
    let max_w = (540.0 * scale).round() as i32;
    let (wx, wy, ww, wh) = work_area;
    let avail_max_w = (ww - (32.0 * scale).round() as i32).max(min_w);
    let w = (measured_text_w + pad_left + pad_right)
        .clamp(min_w, max_w.min(avail_max_w));
    let h = (42.0 * scale).round() as i32;
    let margin = (20.0 * scale).round() as i32;
    let x = (wx + ww - w - margin).max(wx + 8);
    let y = (wy + wh - h - margin).max(wy + 8);
    (x, y, w, h)
}

#[cfg(windows)]
const WM_APP_SHOW_TOAST: u32 = 0x8000 + 201;
#[cfg(windows)]
const WM_APP_QUIT_TOAST: u32 = 0x8000 + 202;
#[cfg(windows)]
const WM_APP_HIDE_TOAST: u32 = 0x8000 + 203;
#[cfg(windows)]
const TOAST_HIDE_TIMER_ID: usize = 0x534E_0002;

#[cfg(windows)]
#[derive(Clone)]
struct PendingToast {
    text: String,
    kind: ToastKind,
}

#[cfg(windows)]
pub struct NativeToast {
    hwnd_raw: isize,
    pending: Arc<Mutex<PendingToast>>,
    visible: Arc<AtomicBool>,
    dark_mode: Arc<AtomicBool>,
    thread_handle: Option<JoinHandle<()>>,
}

#[cfg(windows)]
struct ToastState {
    pending: Arc<Mutex<PendingToast>>,
    visible: Arc<AtomicBool>,
    dark_mode: Arc<AtomicBool>,
    current_text: String,
    current_kind: ToastKind,
    dpi: u32,
}

#[cfg(windows)]
impl NativeToast {
    pub fn spawn() -> Result<Self> {
        use std::mem::size_of;
        use windows::core::w;
        use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
        use windows::Win32::Graphics::Dwm::{
            DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE,
            DWMWCP_ROUND,
        };
        use windows::Win32::Graphics::Gdi::{
            BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW,
            CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, GetDC,
            GetMonitorInfoW, InvalidateRect, MonitorFromPoint, ReleaseDC, SelectObject, SetBkMode,
            SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH,
            DT_CALCRECT, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
            FW_MEDIUM, HBRUSH, MONITORINFO, MONITOR_DEFAULTTONEAREST, OUT_DEFAULT_PRECIS,
            PAINTSTRUCT, SRCCOPY, TRANSPARENT,
        };
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
            GetCursorPos, GetMessageW, GetWindowLongPtrW, KillTimer, LoadCursorW, PostQuitMessage,
            RegisterClassExW, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow,
            TranslateMessage, CREATESTRUCTW, GWLP_USERDATA, HWND_TOPMOST, IDC_HAND, MA_NOACTIVATE,
            MSG, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, WM_ACTIVATE, WM_CREATE, WM_DESTROY,
            WM_ERASEBKGND, WM_LBUTTONDOWN, WM_MOUSEACTIVATE, WM_NCACTIVATE, WM_PAINT, WM_TIMER,
            WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
        };

        let pending = Arc::new(Mutex::new(PendingToast {
            text: String::new(),
            kind: ToastKind::Info,
        }));
        let visible = Arc::new(AtomicBool::new(false));
        let dark_mode = Arc::new(AtomicBool::new(
            crate::storage::system_prefers_dark_theme(),
        ));
        let pending_bg = pending.clone();
        let visible_bg = visible.clone();
        let dark_bg = dark_mode.clone();
        let (ready_tx, ready_rx) = mpsc::channel::<std::result::Result<isize, String>>();

        let thread_handle = thread::Builder::new()
            .name("snaplex-native-toast".into())
            .spawn(move || unsafe {
                unsafe fn create_toast_font(dpi: u32) -> windows::Win32::Graphics::Gdi::HFONT {
                    let font_h = -(((13.0 * dpi.max(96) as f32) / 96.0).round() as i32);
                    CreateFontW(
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
                    )
                }

                unsafe fn measure_text_width(hwnd: HWND, text: &str, dpi: u32) -> i32 {
                    let screen_dc = GetDC(Some(hwnd));
                    let mem_dc = CreateCompatibleDC(Some(screen_dc));
                    let font = create_toast_font(dpi);
                    let old_font = SelectObject(mem_dc, font.into());
                    let mut wide: Vec<u16> = text.encode_utf16().collect();
                    let mut rc = RECT::default();
                    if !wide.is_empty() {
                        DrawTextW(
                            mem_dc,
                            &mut wide,
                            &mut rc,
                            DT_CALCRECT | DT_SINGLELINE | DT_LEFT | DT_NOPREFIX,
                        );
                    }
                    SelectObject(mem_dc, old_font);
                    let _ = DeleteObject(font.into());
                    let _ = DeleteDC(mem_dc);
                    let _ = ReleaseDC(Some(hwnd), screen_dc);
                    (rc.right - rc.left).max(0)
                }

                unsafe extern "system" fn wnd_proc(
                    hwnd: HWND,
                    msg: u32,
                    wparam: WPARAM,
                    lparam: LPARAM,
                ) -> LRESULT {
                    let st_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ToastState;
                    match msg {
                        WM_CREATE => {
                            let cs = &*(lparam.0 as *const CREATESTRUCTW);
                            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
                            LRESULT(0)
                        }
                        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
                        WM_NCACTIVATE => LRESULT(0),
                        WM_ACTIVATE => LRESULT(0),
                        WM_ERASEBKGND => LRESULT(1),
                        WM_APP_SHOW_TOAST => {
                            if !st_ptr.is_null() {
                                let st = &mut *st_ptr;
                                let next = st.pending.lock().clone();
                                st.current_text = next.text;
                                st.current_kind = next.kind;

                                // Resolve target monitor from current cursor position for accurate multi-screen & Mixed DPI
                                let mut pt = POINT { x: 0, y: 0 };
                                let _ = GetCursorPos(&mut pt);
                                let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);

                                let mut dpi_x = 96u32;
                                let mut dpi_y = 96u32;
                                let _ = GetDpiForMonitor(
                                    hmon,
                                    MDT_EFFECTIVE_DPI,
                                    &mut dpi_x,
                                    &mut dpi_y,
                                );
                                let dpi = dpi_x.max(96);
                                st.dpi = dpi;

                                let mut mi = MONITORINFO {
                                    cbSize: size_of::<MONITORINFO>() as u32,
                                    ..Default::default()
                                };
                                let work_area = if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                                    (
                                        mi.rcWork.left,
                                        mi.rcWork.top,
                                        (mi.rcWork.right - mi.rcWork.left).max(320),
                                        (mi.rcWork.bottom - mi.rcWork.top).max(240),
                                    )
                                } else {
                                    (0, 0, 1920, 1040)
                                };

                                let measured_w = measure_text_width(hwnd, &st.current_text, dpi);
                                let (x, y, w, h) = compute_toast_bounds(measured_w, dpi, work_area);

                                let dark = st.dark_mode.load(Ordering::Acquire);
                                let border_color = if dark {
                                    COLORREF(0x0026_2626) // #262626
                                } else {
                                    COLORREF(0x00E5_E5E5) // #E5E5E5
                                };
                                let _ = DwmSetWindowAttribute(
                                    hwnd,
                                    DWMWA_BORDER_COLOR,
                                    &border_color as *const _ as *const _,
                                    size_of::<COLORREF>() as u32,
                                );

                                st.visible.store(true, Ordering::SeqCst);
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
                                let duration = match st.current_kind {
                                    ToastKind::Error | ToastKind::Warning => 3400,
                                    _ => 2600,
                                };
                                let _ = SetTimer(Some(hwnd), TOAST_HIDE_TIMER_ID, duration, None);
                            }
                            LRESULT(0)
                        }
                        WM_APP_HIDE_TOAST | WM_LBUTTONDOWN => {
                            let _ = KillTimer(Some(hwnd), TOAST_HIDE_TIMER_ID);
                            if !st_ptr.is_null() {
                                (*st_ptr).visible.store(false, Ordering::SeqCst);
                            }
                            let _ = ShowWindow(hwnd, SW_HIDE);
                            LRESULT(0)
                        }
                        WM_TIMER => {
                            if wparam.0 == TOAST_HIDE_TIMER_ID {
                                let _ = KillTimer(Some(hwnd), TOAST_HIDE_TIMER_ID);
                                if !st_ptr.is_null() {
                                    (*st_ptr).visible.store(false, Ordering::SeqCst);
                                }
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
                                let _ = GetClientRect(hwnd, &mut rc);
                                let w = (rc.right - rc.left).max(1);
                                let h = (rc.bottom - rc.top).max(1);

                                let mem_dc = CreateCompatibleDC(Some(hdc));
                                let mem_bmp = CreateCompatibleBitmap(hdc, w, h);
                                let old_bmp = SelectObject(mem_dc, mem_bmp.into());

                                let dark = st.dark_mode.load(Ordering::Acquire);
                                let (bg_col, txt_col, muted_col) = if dark {
                                    // #141414 bg, #FAFAFA text, #A3A3A3 muted icon
                                    (
                                        COLORREF(0x0014_1414),
                                        COLORREF(0x00FA_FAFA),
                                        COLORREF(0x00A3_A3A3),
                                    )
                                } else {
                                    // #FFFFFF bg, #0A0A0A text, #666666 muted icon
                                    (
                                        COLORREF(0x00FF_FFFF),
                                        COLORREF(0x000A_0A0A),
                                        COLORREF(0x0066_6666),
                                    )
                                };

                                let bg_brush = CreateSolidBrush(bg_col);
                                FillRect(mem_dc, &rc, bg_brush);
                                let _ = DeleteObject(bg_brush.into());

                                // Crisp monochrome Lucide-style status icon (matching shadcn Toast.tsx)
                                let scale = (st.dpi.max(96) as f32) / 96.0;
                                let (icon, icon_col) = match st.current_kind {
                                    ToastKind::Success => (
                                        crate::action_bar::icons::UiIcon::CheckCircle,
                                        txt_col,
                                    ),
                                    ToastKind::Warning => (
                                        crate::action_bar::icons::UiIcon::AlertTriangle,
                                        txt_col,
                                    ),
                                    ToastKind::Error => (
                                        crate::action_bar::icons::UiIcon::AlertCircle,
                                        txt_col,
                                    ),
                                    ToastKind::Info => (
                                        crate::action_bar::icons::UiIcon::Info,
                                        muted_col,
                                    ),
                                };
                                let icon_cx = (18.0 * scale).round() as i32;
                                let icon_cy = h / 2;
                                let icon_sz = (14.0 * scale).round().max(12.0) as i32;
                                crate::action_bar::icons::draw_ui_icon(
                                    mem_dc,
                                    icon,
                                    icon_cx,
                                    icon_cy,
                                    icon_sz,
                                    icon_col,
                                );

                                let font = create_toast_font(st.dpi);
                                let old_font = SelectObject(mem_dc, font.into());
                                SetBkMode(mem_dc, TRANSPARENT);
                                SetTextColor(mem_dc, txt_col);

                                let pad_left = (32.0 * scale).round() as i32;
                                let pad_right = (14.0 * scale).round() as i32;
                                let mut text_rc = RECT {
                                    left: pad_left,
                                    top: 0,
                                    right: (w - pad_right).max(pad_left + 10),
                                    bottom: h,
                                };
                                let mut wide: Vec<u16> = st.current_text.encode_utf16().collect();
                                DrawTextW(
                                    mem_dc,
                                    &mut wide,
                                    &mut text_rc,
                                    DT_LEFT
                                        | DT_VCENTER
                                        | DT_SINGLELINE
                                        | DT_END_ELLIPSIS
                                        | DT_NOPREFIX,
                                );
                                SelectObject(mem_dc, old_font);
                                let _ = DeleteObject(font.into());

                                let _ = BitBlt(hdc, 0, 0, w, h, Some(mem_dc), 0, 0, SRCCOPY);
                                SelectObject(mem_dc, old_bmp);
                                let _ = DeleteObject(mem_bmp.into());
                                let _ = DeleteDC(mem_dc);
                            }
                            let _ = EndPaint(hwnd, &ps);
                            LRESULT(0)
                        }
                        WM_APP_QUIT_TOAST => {
                            let _ = DestroyWindow(hwnd);
                            LRESULT(0)
                        }
                        WM_DESTROY => {
                            let _ = KillTimer(Some(hwnd), TOAST_HIDE_TIMER_ID);
                            if !st_ptr.is_null() {
                                (*st_ptr).visible.store(false, Ordering::SeqCst);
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
                    cbSize: size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(wnd_proc),
                    hInstance: hinstance.into(),
                    hCursor: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
                    hbrBackground: HBRUSH::default(),
                    lpszClassName: class_name,
                    ..Default::default()
                };
                RegisterClassExW(&wc);

                let state = Box::new(ToastState {
                    pending: pending_bg,
                    visible: visible_bg,
                    dark_mode: dark_bg,
                    current_text: String::new(),
                    current_kind: ToastKind::Info,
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
                    42,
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
            pending,
            visible,
            dark_mode,
            thread_handle: Some(thread_handle),
        })
    }

    pub fn is_visible(&self) -> bool {
        self.visible.load(Ordering::Acquire)
    }

    pub fn hide(&self) {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

        if self.hwnd_raw != 0 {
            let hwnd = HWND(self.hwnd_raw as *mut _);
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_APP_HIDE_TOAST, WPARAM(0), LPARAM(0));
            }
        }
    }

    pub fn set_dark_mode(&self, dark: bool) {
        self.dark_mode.store(dark, Ordering::Release);
    }

    pub fn show(&self, message: &str) {
        self.show_with_kind(message, ToastKind::infer_from_message(message));
    }

    pub fn show_with_kind(&self, message: &str, kind: ToastKind) {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

        *self.pending.lock() = PendingToast {
            text: message.to_string(),
            kind,
        };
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

#[cfg(target_os = "macos")]
pub struct NativeToast {
    handle: *mut std::os::raw::c_void,
}

#[cfg(target_os = "macos")]
unsafe impl Send for NativeToast {}
#[cfg(target_os = "macos")]
unsafe impl Sync for NativeToast {}

#[cfg(target_os = "macos")]
impl NativeToast {
    pub fn spawn() -> Result<Self> {
        let handle = unsafe { crate::macos::snaplex_mac_toast_create() };
        if handle.is_null() {
            return Err(SnaplexError::Platform(
                "failed to create macOS NativeToast".into(),
            ));
        }
        Ok(Self { handle })
    }

    pub fn is_visible(&self) -> bool {
        unsafe { crate::macos::snaplex_mac_toast_is_visible(self.handle) }
    }

    pub fn hide(&self) {
        unsafe { crate::macos::snaplex_mac_toast_hide(self.handle) };
    }

    pub fn set_dark_mode(&self, dark: bool) {
        unsafe { crate::macos::snaplex_mac_toast_set_dark(self.handle, dark) };
    }

    pub fn show(&self, message: &str) {
        self.show_with_kind(message, ToastKind::infer_from_message(message));
    }

    pub fn show_with_kind(&self, message: &str, kind: ToastKind) {
        let kind_code = match kind {
            ToastKind::Info => 0,
            ToastKind::Success => 1,
            ToastKind::Warning => 2,
            ToastKind::Error => 3,
        };
        let sanitized = message.replace('\0', " ");
        let c_msg = std::ffi::CString::new(sanitized).unwrap_or_default();
        unsafe {
            crate::macos::snaplex_mac_toast_show(self.handle, c_msg.as_ptr(), kind_code);
        }
    }
}

#[cfg(target_os = "macos")]
impl Drop for NativeToast {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { crate::macos::snaplex_mac_toast_destroy(self.handle) };
            self.handle = std::ptr::null_mut();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toast_kind_inference_distinguishes_semantics() {
        assert_eq!(ToastKind::infer_from_message("已复制图像 800×600"), ToastKind::Success);
        assert_eq!(ToastKind::infer_from_message("截图失败：无权限"), ToastKind::Error);
        assert_eq!(ToastKind::infer_from_message("检测到快捷键冲突"), ToastKind::Warning);
        assert_eq!(ToastKind::infer_from_message("未识别到文本"), ToastKind::Warning);
        assert_eq!(ToastKind::infer_from_message("正在初始化"), ToastKind::Info);
    }

    #[test]
    fn toast_bounds_clamp_correctly_on_secondary_and_hidpi_monitors() {
        // Negative-coordinate secondary monitor at 150% DPI (144)
        let (x, y, w, h) = compute_toast_bounds(420, 144, (-1920, 0, 1920, 1040));
        assert!(x >= -1912);
        assert!(x + w <= 0);
        assert!(y >= 8);
        assert!(y + h <= 1040);
        assert!(w >= 420); // never clips measured Chinese text width under max_w
    }

    #[cfg(windows)]
    #[test]
    fn native_toast_dismisses_immediately_on_left_click() {
        use std::time::{Duration, Instant};
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{
            GetClassLongPtrW, GetWindowLongPtrW, IsWindowVisible, LoadCursorW, PostMessageW,
            SendMessageW, GCLP_HCURSOR, GWL_EXSTYLE, IDC_HAND, MA_NOACTIVATE, WM_LBUTTONDOWN,
            WM_MOUSEACTIVATE, WS_EX_TRANSPARENT,
        };

        let toast = NativeToast::spawn().expect("spawn native toast");
        let hwnd = HWND(toast.hwnd_raw as *mut _);

        // Verify hand cursor and clickable non-transparent extended style + no-activate guard
        unsafe {
            let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            assert_eq!(
                ex_style & WS_EX_TRANSPARENT.0,
                0,
                "toast must not have WS_EX_TRANSPARENT or real clicks would pass through"
            );
            let hcursor = GetClassLongPtrW(hwnd, GCLP_HCURSOR);
            let expected_hand = LoadCursorW(None, IDC_HAND).expect("load IDC_HAND").0 as usize;
            assert_eq!(hcursor, expected_hand, "toast class cursor must be IDC_HAND");
            let ma = SendMessageW(hwnd, WM_MOUSEACTIVATE, Some(WPARAM(0)), Some(LPARAM(0)));
            assert_eq!(
                ma.0, MA_NOACTIVATE as isize,
                "clicking toast must not steal foreground focus"
            );
        }

        toast.show("测试点击关闭 Toast 提示");

        let show_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < show_deadline && !unsafe { IsWindowVisible(hwnd).as_bool() } {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            unsafe { IsWindowVisible(hwnd).as_bool() },
            "toast should become visible after show()"
        );

        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_LBUTTONDOWN, WPARAM(0), LPARAM(0));
        }
        let hide_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < hide_deadline && unsafe { IsWindowVisible(hwnd).as_bool() } {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            !unsafe { IsWindowVisible(hwnd).as_bool() },
            "toast should hide immediately after WM_LBUTTONDOWN"
        );

        // Subsequent toast after manual click dismissal should still display cleanly
        toast.show("二次显示验证");
        let reshow_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < reshow_deadline && !unsafe { IsWindowVisible(hwnd).as_bool() } {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            unsafe { IsWindowVisible(hwnd).as_bool() },
            "toast should be reusable after click dismissal"
        );
        assert!(toast.is_visible(), "is_visible() must report true while shown");

        toast.hide();
        let hide2_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < hide2_deadline && unsafe { IsWindowVisible(hwnd).as_bool() } {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            !unsafe { IsWindowVisible(hwnd).as_bool() } && !toast.is_visible(),
            "hide() must dismiss visible toast immediately"
        );
    }
}
