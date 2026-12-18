pub mod toast;

#[cfg(windows)]
pub use toast::NativeToast;

use crate::models::{ActionBarAction, Result, SnaplexError};
use parking_lot::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};

/// Compute clamped screen coordinates for the floating action bar near `cursor = (x, y)`
/// with dimensions `bar_size = (w, h)` inside the monitor `work_area = (x, y, w, h)`.
pub fn clamp_bar_to_work_area(
    cursor: (i32, i32),
    bar_size: (i32, i32),
    work_area: (i32, i32, i32, i32),
) -> (i32, i32) {
    let (cursor_x, cursor_y) = cursor;
    let (bar_w, bar_h) = bar_size;
    let (work_x, work_y, work_w, work_h) = work_area;
    let margin = 10;
    // Prefer placing cleanly above the cursor (with breathing room so selected text stays readable);
    // if not enough space above, place below.
    let mut x = cursor_x - bar_w / 2;
    let mut y = cursor_y - bar_h - 24;
    if y < work_y + margin {
        y = cursor_y + 24;
    }

    let max_x = work_x + work_w - bar_w - margin;
    let max_y = work_y + work_h - bar_h - margin;
    if max_x >= work_x + margin {
        x = x.clamp(work_x + margin, max_x);
    } else {
        x = work_x;
    }
    if max_y >= work_y + margin {
        y = y.clamp(work_y + margin, max_y);
    } else {
        y = work_y;
    }
    (x, y)
}

/// Compute clamped screen coordinates for a floating card/dialog near `(cursor_x, cursor_y)`
/// inside the monitor work area containing that point.
#[cfg(windows)]
pub fn clamp_window_near_cursor(cursor_x: i32, cursor_y: i32, win_w: i32, win_h: i32) -> (i32, i32) {
    use std::mem::size_of;
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };

    let mut work = (0, 0, 1920, 1040);
    unsafe {
        let hmon = MonitorFromPoint(
            POINT {
                x: cursor_x,
                y: cursor_y,
            },
            MONITOR_DEFAULTTONEAREST,
        );
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            let r = mi.rcWork;
            work = (
                r.left,
                r.top,
                (r.right - r.left).max(320),
                (r.bottom - r.top).max(240),
            );
        }
    }
    let (wx, wy, ww, wh) = work;
    let margin = 12;
    let mut x = cursor_x - win_w / 2;
    let mut y = cursor_y + 20;
    if y + win_h + margin > wy + wh {
        y = cursor_y - win_h - 20;
    }
    let max_x = (wx + ww - win_w - margin).max(wx + margin);
    let max_y = (wy + wh - win_h - margin).max(wy + margin);
    x = x.clamp(wx + margin, max_x);
    y = y.clamp(wy + margin, max_y);
    (x, y)
}

#[cfg(not(windows))]
pub fn clamp_window_near_cursor(cursor_x: i32, cursor_y: i32, _w: i32, _h: i32) -> (i32, i32) {
    (cursor_x.max(20), cursor_y.max(20))
}

#[cfg(windows)]
const WM_APP_SHOW_BAR: u32 = 0x8000 + 101;
#[cfg(windows)]
const WM_APP_HIDE_BAR: u32 = 0x8000 + 102;
#[cfg(windows)]
const WM_APP_QUIT_BAR: u32 = 0x8000 + 103;
#[cfg(windows)]
const ESC_POLL_TIMER_ID: usize = 0x534E_0001;

/// Pure Rust Win32 `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST` floating 5-button action bar.
/// Guaranteed never to steal foreground focus or clear text selection in source windows.
#[cfg(windows)]
pub struct NativeActionBar {
    hwnd_raw: isize,
    visible: Arc<AtomicBool>,
    bounds: Arc<RwLock<(i32, i32, i32, i32)>>,
    thread_handle: Option<JoinHandle<()>>,
}

#[cfg(windows)]
struct BarWindowState {
    hovered_idx: Option<usize>,
    pressed_idx: Option<usize>,
    dpi: u32,
    width: i32,
    height: i32,
    visible: Arc<AtomicBool>,
    bounds: Arc<RwLock<(i32, i32, i32, i32)>>,
    on_action: Box<dyn Fn(ActionBarAction) + Send + Sync>,
}

#[cfg(windows)]
impl BarWindowState {
    fn scale(&self, px: i32) -> i32 {
        ((px as f32) * (self.dpi as f32 / 96.0)).round() as i32
    }

    fn button_rect(&self, idx: usize) -> (i32, i32, i32, i32) {
        let pad_x = self.scale(6);
        let pad_y = self.scale(4);
        let usable_w = self.width - pad_x * 2;
        let btn_w = usable_w / 5;
        let left = pad_x + (idx as i32) * btn_w;
        let right = if idx == 4 {
            self.width - pad_x
        } else {
            left + btn_w
        };
        (left, pad_y, right, self.height - pad_y)
    }

    fn hit_test(&self, x: i32, y: i32) -> Option<usize> {
        for idx in 0..5 {
            let (l, t, r, b) = self.button_rect(idx);
            if x >= l && x < r && y >= t && y < b {
                return Some(idx);
            }
        }
        None
    }
}

#[cfg(windows)]
impl NativeActionBar {
    pub fn spawn<F>(on_action: F) -> Result<Self>
    where
        F: Fn(ActionBarAction) + Send + Sync + 'static,
    {
        use std::mem::size_of;
        use windows::core::{w, PCWSTR};
        use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
        use windows::Win32::Graphics::Dwm::{
            DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE,
            DWMWCP_ROUND,
        };
        use windows::Win32::Graphics::Gdi::{
            BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW,
            CreatePen, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect,
            InvalidateRect, LineTo, MonitorFromPoint, MoveToEx, RoundRect, SelectObject, SetBkMode,
            SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH,
            DT_CENTER, DT_SINGLELINE, DT_VCENTER, FW_MEDIUM, MONITOR_DEFAULTTONEAREST,
            OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
        };
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::Controls::WM_MOUSELEAVE;
        use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            GetAsyncKeyState, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
            GetWindowLongPtrW, KillTimer, LoadCursorW, RegisterClassW, SetTimer, SetWindowLongPtrW,
            SetWindowPos, ShowWindow, TranslateMessage, CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW,
            GWLP_USERDATA, HWND_TOPMOST, IDC_HAND, MA_NOACTIVATE, MSG, SWP_NOACTIVATE,
            SWP_SHOWWINDOW, SW_HIDE, WM_ACTIVATE, WM_CREATE, WM_DESTROY, WM_ERASEBKGND,
            WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCACTIVATE, WM_PAINT,
            WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
        };

        let visible = Arc::new(AtomicBool::new(false));
        let bounds = Arc::new(RwLock::new((0, 0, 0, 0)));
        let visible_thr = visible.clone();
        let bounds_thr = bounds.clone();
        let (ready_tx, ready_rx) = mpsc::channel::<std::result::Result<isize, String>>();

        let thread_handle = thread::Builder::new()
            .name("snaplex-native-action-bar".into())
            .spawn(move || {
                unsafe extern "system" fn wnd_proc(
                    hwnd: HWND,
                    msg: u32,
                    wparam: WPARAM,
                    lparam: LPARAM,
                ) -> LRESULT {
                    match msg {
                        WM_CREATE => {
                            let cs = &*(lparam.0 as *const CREATESTRUCTW);
                            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
                            let pref = DWMWCP_ROUND;
                            let _ = DwmSetWindowAttribute(
                                hwnd,
                                DWMWA_WINDOW_CORNER_PREFERENCE,
                                &pref as *const _ as *const _,
                                size_of::<u32>() as u32,
                            );
                            let border_color = COLORREF(0x004A_423E);
                            let _ = DwmSetWindowAttribute(
                                hwnd,
                                DWMWA_BORDER_COLOR,
                                &border_color as *const _ as *const _,
                                size_of::<COLORREF>() as u32,
                            );
                            LRESULT(0)
                        }
                        WM_MOUSEACTIVATE => {
                            // Critical: prevent mouse click from activating this window!
                            LRESULT(MA_NOACTIVATE as isize)
                        }
                        WM_NCACTIVATE => LRESULT(0),
                        WM_ACTIVATE => LRESULT(0),
                        WM_ERASEBKGND => LRESULT(1),
                        WM_APP_SHOW_BAR => {
                            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut BarWindowState;
                            if !ptr.is_null() {
                                let st = &mut *ptr;
                                let cx = wparam.0 as i32;
                                let cy = lparam.0 as i32;
                                let hmon = MonitorFromPoint(
                                    POINT { x: cx, y: cy },
                                    MONITOR_DEFAULTTONEAREST,
                                );
                                let mut dpi_x = 96u32;
                                let mut dpi_y = 96u32;
                                let _ = GetDpiForMonitor(
                                    hmon,
                                    MDT_EFFECTIVE_DPI,
                                    &mut dpi_x,
                                    &mut dpi_y,
                                );
                                st.dpi = dpi_x.max(96);
                                st.width = st.scale(292);
                                st.height = st.scale(38);
                                st.hovered_idx = None;
                                st.pressed_idx = None;

                                // Query monitor work area for edge clamping
                                let mut mi = windows::Win32::Graphics::Gdi::MONITORINFO {
                                    cbSize: size_of::<windows::Win32::Graphics::Gdi::MONITORINFO>()
                                        as u32,
                                    ..Default::default()
                                };
                                let work_area = if windows::Win32::Graphics::Gdi::GetMonitorInfoW(
                                    hmon,
                                    &mut mi,
                                )
                                .as_bool()
                                {
                                    (
                                        mi.rcWork.left,
                                        mi.rcWork.top,
                                        mi.rcWork.right - mi.rcWork.left,
                                        mi.rcWork.bottom - mi.rcWork.top,
                                    )
                                } else {
                                    (0, 0, 1920, 1080)
                                };

                                let (x, y) = clamp_bar_to_work_area(
                                    (cx, cy),
                                    (st.width, st.height),
                                    work_area,
                                );

                                *st.bounds.write() = (x, y, x + st.width, y + st.height);
                                st.visible.store(true, Ordering::SeqCst);

                                let _ = SetWindowPos(
                                    hwnd,
                                    Some(HWND_TOPMOST),
                                    x,
                                    y,
                                    st.width,
                                    st.height,
                                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                                );
                                // Start lightweight Esc poll timer ONLY while bar is visible (PRD §2.B0)
                                let _ = SetTimer(Some(hwnd), ESC_POLL_TIMER_ID, 60, None);
                                let _ = InvalidateRect(Some(hwnd), None, true);
                            }
                            LRESULT(0)
                        }
                        WM_APP_HIDE_BAR => {
                            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut BarWindowState;
                            if !ptr.is_null() {
                                let st = &*ptr;
                                st.visible.store(false, Ordering::SeqCst);
                            }
                            let _ = KillTimer(Some(hwnd), ESC_POLL_TIMER_ID);
                            let _ = ShowWindow(hwnd, SW_HIDE);
                            LRESULT(0)
                        }
                        WM_TIMER => {
                            if wparam.0 == ESC_POLL_TIMER_ID
                                && (GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16 & 0x8000) != 0
                            {
                                let ptr =
                                    GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut BarWindowState;
                                if !ptr.is_null() {
                                    (*ptr).visible.store(false, Ordering::SeqCst);
                                }
                                let _ = KillTimer(Some(hwnd), ESC_POLL_TIMER_ID);
                                let _ = ShowWindow(hwnd, SW_HIDE);
                            }
                            LRESULT(0)
                        }
                        WM_APP_QUIT_BAR => {
                            let _ = DestroyWindow(hwnd);
                            LRESULT(0)
                        }
                        WM_MOUSEMOVE => {
                            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut BarWindowState;
                            if !ptr.is_null() {
                                let st = &mut *ptr;
                                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                                let hit = st.hit_test(x, y);
                                if st.hovered_idx != hit {
                                    st.hovered_idx = hit;
                                    let _ = InvalidateRect(Some(hwnd), None, false);
                                }
                                let mut tme = TRACKMOUSEEVENT {
                                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                                    dwFlags: TME_LEAVE,
                                    hwndTrack: hwnd,
                                    dwHoverTime: 0,
                                };
                                let _ = TrackMouseEvent(&mut tme);
                            }
                            LRESULT(0)
                        }
                        WM_MOUSELEAVE => {
                            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut BarWindowState;
                            if !ptr.is_null() {
                                let st = &mut *ptr;
                                st.hovered_idx = None;
                                st.pressed_idx = None;
                                let _ = InvalidateRect(Some(hwnd), None, false);
                            }
                            LRESULT(0)
                        }
                        WM_LBUTTONDOWN => {
                            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut BarWindowState;
                            if !ptr.is_null() {
                                let st = &mut *ptr;
                                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                                st.pressed_idx = st.hit_test(x, y);
                                let _ = InvalidateRect(Some(hwnd), None, false);
                            }
                            LRESULT(0)
                        }
                        WM_LBUTTONUP => {
                            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut BarWindowState;
                            if !ptr.is_null() {
                                let st = &mut *ptr;
                                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                                let hit = st.hit_test(x, y);
                                st.pressed_idx = None;
                                if let Some(idx) = hit {
                                    let action = ActionBarAction::ALL[idx];
                                    st.visible.store(false, Ordering::SeqCst);
                                    let _ = KillTimer(Some(hwnd), ESC_POLL_TIMER_ID);
                                    let _ = ShowWindow(hwnd, SW_HIDE);
                                    (st.on_action)(action);
                                }
                            }
                            LRESULT(0)
                        }
                        WM_PAINT => {
                            let mut ps = PAINTSTRUCT::default();
                            let hdc = BeginPaint(hwnd, &mut ps);
                            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut BarWindowState;
                            if !ptr.is_null() {
                                let st = &*ptr;
                                let w = st.width.max(1);
                                let h = st.height.max(1);
                                let mem_dc = CreateCompatibleDC(Some(hdc));
                                let mem_bmp = CreateCompatibleBitmap(hdc, w, h);
                                let old_bmp = SelectObject(mem_dc, mem_bmp.into());

                                let full_rc = RECT {
                                    left: 0,
                                    top: 0,
                                    right: w,
                                    bottom: h,
                                };
                                // Crisp dark slate background (#1C1C21 -> BGR 0x00211C1C)
                                let bg_brush = CreateSolidBrush(COLORREF(0x0021_1C1C));
                                FillRect(mem_dc, &full_rc, bg_brush);
                                let _ = DeleteObject(bg_brush.into());

                                let font_height = -st.scale(13);
                                let font_name: Vec<u16> =
                                    "Microsoft YaHei UI\0".encode_utf16().collect();
                                let hfont = CreateFontW(
                                    font_height,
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
                                    PCWSTR(font_name.as_ptr()),
                                );
                                let old_font = SelectObject(mem_dc, hfont.into());
                                SetBkMode(mem_dc, TRANSPARENT);

                                // Subtle 1px dividers between adjacent non-hovered buttons
                                let div_pen = CreatePen(PS_SOLID, 1, COLORREF(0x0036_2E2E));
                                let old_div_pen = SelectObject(mem_dc, div_pen.into());
                                let div_pad = st.scale(10);
                                for idx in 0..4 {
                                    if st.hovered_idx == Some(idx)
                                        || st.hovered_idx == Some(idx + 1)
                                        || st.pressed_idx == Some(idx)
                                        || st.pressed_idx == Some(idx + 1)
                                    {
                                        continue;
                                    }
                                    let (_, _, r, _) = st.button_rect(idx);
                                    let _ = MoveToEx(mem_dc, r, div_pad, None);
                                    let _ = LineTo(mem_dc, r, h - div_pad);
                                }
                                SelectObject(mem_dc, old_div_pen);
                                let _ = DeleteObject(div_pen.into());

                                for (idx, action) in ActionBarAction::ALL.iter().enumerate() {
                                    let (l, t, r, b) = st.button_rect(idx);
                                    if st.pressed_idx == Some(idx) || st.hovered_idx == Some(idx) {
                                        let color = if st.pressed_idx == Some(idx) {
                                            COLORREF(0x0046_3B3B) // #3B3B46
                                        } else {
                                            COLORREF(0x0034_2C2C) // #2C2C34
                                        };
                                        let hb = CreateSolidBrush(color);
                                        let hp = CreatePen(PS_SOLID, 1, color);
                                        let op = SelectObject(mem_dc, hp.into());
                                        let ob = SelectObject(mem_dc, hb.into());
                                        let _ = RoundRect(
                                            mem_dc,
                                            l + 1,
                                            t + 1,
                                            r - 1,
                                            b - 1,
                                            st.scale(7),
                                            st.scale(7),
                                        );
                                        SelectObject(mem_dc, op);
                                        SelectObject(mem_dc, ob);
                                        let _ = DeleteObject(hb.into());
                                        let _ = DeleteObject(hp.into());
                                    }

                                    // High-contrast Sky 400 (#38BDF8) for "精翻" (index 2), Zinc 100 (#F4F4F5) for others
                                    let txt_color = if idx == 2 {
                                        COLORREF(0x00F8_BD38)
                                    } else {
                                        COLORREF(0x00F5_F4F4)
                                    };
                                    SetTextColor(mem_dc, txt_color);
                                    let mut label: Vec<u16> =
                                        action.label_zh().encode_utf16().collect();
                                    let mut rc = RECT {
                                        left: l,
                                        top: t,
                                        right: r,
                                        bottom: b,
                                    };
                                    DrawTextW(
                                        mem_dc,
                                        &mut label,
                                        &mut rc,
                                        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                                    );
                                }

                                SelectObject(mem_dc, old_font);
                                let _ = DeleteObject(hfont.into());

                                let _ = BitBlt(hdc, 0, 0, w, h, Some(mem_dc), 0, 0, SRCCOPY);
                                SelectObject(mem_dc, old_bmp);
                                let _ = DeleteObject(mem_bmp.into());
                                let _ = DeleteDC(mem_dc);
                            }
                            let _ = EndPaint(hwnd, &ps);
                            LRESULT(0)
                        }
                        WM_DESTROY => {
                            let _ = KillTimer(Some(hwnd), ESC_POLL_TIMER_ID);
                            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut BarWindowState;
                            if !ptr.is_null() {
                                (*ptr).visible.store(false, Ordering::SeqCst);
                                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                                drop(Box::from_raw(ptr));
                            }
                            windows::Win32::UI::WindowsAndMessaging::PostQuitMessage(0);
                            LRESULT(0)
                        }
                        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
                    }
                }

                unsafe {
                    let hinstance = GetModuleHandleW(None).unwrap_or_default();
                    let class_name = w!("SnaplexNativeActionBar");
                    let wc = WNDCLASSW {
                        style: CS_HREDRAW | CS_VREDRAW,
                        lpfnWndProc: Some(wnd_proc),
                        hInstance: hinstance.into(),
                        hCursor: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
                        lpszClassName: class_name,
                        ..Default::default()
                    };
                    let _ = RegisterClassW(&wc);

                    let state = Box::new(BarWindowState {
                        hovered_idx: None,
                        pressed_idx: None,
                        dpi: 96,
                        width: 292,
                        height: 38,
                        visible: visible_thr,
                        bounds: bounds_thr,
                        on_action: Box::new(on_action),
                    });
                    let state_ptr = Box::into_raw(state);

                    let hwnd = match CreateWindowExW(
                        WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                        class_name,
                        w!("Snaplex Action Bar"),
                        WS_POPUP,
                        0,
                        0,
                        292,
                        38,
                        None,
                        None,
                        Some(hinstance.into()),
                        Some(state_ptr as *const _),
                    ) {
                        Ok(h) => h,
                        Err(e) => {
                            drop(Box::from_raw(state_ptr));
                            let _ = ready_tx.send(Err(format!("CreateWindowExW failed: {e}")));
                            return;
                        }
                    };

                    let _ = ready_tx.send(Ok(hwnd.0 as isize));

                    let mut msg = MSG::default();
                    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            })
            .map_err(|e| SnaplexError::Platform(format!("spawn action bar thread: {e}")))?;

        let hwnd_raw = ready_rx
            .recv_timeout(std::time::Duration::from_secs(3))
            .map_err(|_| SnaplexError::Platform("action bar startup timeout".into()))?
            .map_err(SnaplexError::Platform)?;

        Ok(Self {
            hwnd_raw,
            visible,
            bounds,
            thread_handle: Some(thread_handle),
        })
    }

    pub fn hwnd_raw(&self) -> isize {
        self.hwnd_raw
    }

    pub fn is_visible(&self) -> bool {
        self.visible.load(Ordering::Acquire)
    }

    pub fn contains_point(&self, x: i32, y: i32) -> bool {
        let (l, t, r, b) = *self.bounds.read();
        x >= l && x < r && y >= t && y < b
    }

    /// Hide the action bar if it is currently visible and the user scrolled or clicked outside it.
    pub fn dismiss_if_outside(&self, x: i32, y: i32, is_scroll: bool) -> bool {
        if !self.is_visible() {
            return false;
        }
        if is_scroll || !self.contains_point(x, y) {
            self.hide();
            return true;
        }
        false
    }

    pub fn show_at(&self, cursor_x: i32, cursor_y: i32) {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
        unsafe {
            let _ = PostMessageW(
                Some(HWND(self.hwnd_raw as *mut _)),
                WM_APP_SHOW_BAR,
                WPARAM(cursor_x as usize),
                LPARAM(cursor_y as isize),
            );
        }
    }

    pub fn hide(&self) {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
        unsafe {
            let _ = PostMessageW(
                Some(HWND(self.hwnd_raw as *mut _)),
                WM_APP_HIDE_BAR,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }

    /// Return current window bounding rect in screen physical coordinates.
    pub fn window_rect(&self) -> Option<(i32, i32, i32, i32)> {
        use windows::Win32::Foundation::{HWND, RECT};
        use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
        let mut rc = RECT::default();
        unsafe {
            if GetWindowRect(HWND(self.hwnd_raw as *mut _), &mut rc).is_ok() {
                Some((rc.left, rc.top, rc.right, rc.bottom))
            } else {
                None
            }
        }
    }
}

#[cfg(windows)]
impl Drop for NativeActionBar {
    fn drop(&mut self) {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
        unsafe {
            let _ = PostMessageW(
                Some(HWND(self.hwnd_raw as *mut _)),
                WM_APP_QUIT_BAR,
                WPARAM(0),
                LPARAM(0),
            );
        }
        if let Some(h) = self.thread_handle.take() {
            let _ = h.join();
        }
    }
}

/// Apply `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST` and `WM_MOUSEACTIVATE -> MA_NOACTIVATE`
/// subclassing to a Tauri WebView2 window and all of its child windows (for PoC 2 comparison).
#[cfg(windows)]
pub fn apply_webview_noactivate_guard(hwnd_raw: isize) -> Result<usize> {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumChildWindows, GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE,
        HWND_TOPMOST, MA_NOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        WM_MOUSEACTIVATE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    };

    const SUBCLASS_ID: usize = 0x534E_4150; // "SNAP"

    unsafe extern "system" fn noactivate_subclass(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _uid: usize,
        _ref_data: usize,
    ) -> LRESULT {
        if msg == WM_MOUSEACTIVATE {
            return LRESULT(MA_NOACTIVATE as isize);
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }

    unsafe extern "system" fn enum_children(child: HWND, lparam: LPARAM) -> BOOL {
        let count = &mut *(lparam.0 as *mut usize);
        if SetWindowSubclass(child, Some(noactivate_subclass), SUBCLASS_ID, 0).as_bool() {
            *count += 1;
        }
        BOOL(1)
    }

    if hwnd_raw == 0 {
        return Err(SnaplexError::Platform("invalid null HWND".into()));
    }

    let hwnd = HWND(hwnd_raw as *mut _);
    let mut subclassed = 0usize;

    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let new_ex = ex
            | (WS_EX_NOACTIVATE.0 as isize)
            | (WS_EX_TOOLWINDOW.0 as isize)
            | (WS_EX_TOPMOST.0 as isize);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex);

        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );

        if SetWindowSubclass(hwnd, Some(noactivate_subclass), SUBCLASS_ID, 0).as_bool() {
            subclassed += 1;
        }
        let _ = EnumChildWindows(
            Some(hwnd),
            Some(enum_children),
            LPARAM(&mut subclassed as *mut usize as isize),
        );
    }

    Ok(subclassed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_keeps_bar_inside_work_area() {
        // Near top-left corner -> flips below cursor and clamps X to margin
        let (x, y) = clamp_bar_to_work_area((10, 10), (292, 38), (0, 0, 3840, 2088));
        assert_eq!(x, 10);
        assert_eq!(y, 34);

        // Near bottom-right corner -> stays inside work area
        let (x2, y2) = clamp_bar_to_work_area((3835, 2080), (292, 38), (0, 0, 3840, 2088));
        assert!(x2 + 292 <= 3840 - 10);
        assert!(y2 + 38 <= 2088 - 10);

        // Negative coordinate monitor
        let (x3, y3) = clamp_bar_to_work_area((-1915, 500), (292, 38), (-1920, 0, 1920, 1040));
        assert_eq!(x3, -1910);
        assert!((10..=1040).contains(&y3));
    }
}
