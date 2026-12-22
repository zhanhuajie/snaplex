pub mod icons;
pub mod toast;

#[cfg(any(windows, target_os = "macos"))]
pub use toast::{NativeToast, ToastKind};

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

/// Pure positioning helper for floating cards/dialogs near `cursor` within `work_area`.
/// Prioritizes non-overlapping placement (below -> above -> right -> left) so large cards
/// on 1080p @ 150% DPI screens move beside the selected text instead of covering it.
pub fn clamp_window_near_cursor_in_work_area(
    cursor: (i32, i32),
    win_size: (i32, i32),
    work_area: (i32, i32, i32, i32),
) -> (i32, i32) {
    let (cx, cy) = cursor;
    let (win_w, win_h) = win_size;
    let (wx, wy, ww, wh) = work_area;
    let margin = 12;
    let gap = 24;

    let min_x = wx + margin;
    let max_x = (wx + ww - win_w - margin).max(min_x);
    let min_y = wy + margin;
    let max_y = (wy + wh - win_h - margin).max(min_y);

    // 1. Below cursor (clean vertical clearance)
    if cy + gap + win_h + margin <= wy + wh {
        let x = (cx - win_w / 2).clamp(min_x, max_x);
        return (x, (cy + gap).clamp(min_y, max_y));
    }

    // 2. Above cursor (clean vertical clearance)
    if cy - gap - win_h >= wy + margin {
        let x = (cx - win_w / 2).clamp(min_x, max_x);
        return (x, (cy - gap - win_h).clamp(min_y, max_y));
    }

    // 3. Right of cursor (ideal for 1080p @ 150% DPI where vertical room is tight)
    if cx + gap + win_w + margin <= wx + ww {
        let y = (cy - win_h / 3).clamp(min_y, max_y);
        return ((cx + gap).clamp(min_x, max_x), y);
    }

    // 4. Left of cursor
    if cx - gap - win_w >= wx + margin {
        let y = (cy - win_h / 3).clamp(min_y, max_y);
        return ((cx - gap - win_w).clamp(min_x, max_x), y);
    }

    // 5. Fallback when window cannot completely avoid cursor on any side:
    // anchor toward the horizontal edge farthest from cursor so overlap is minimized.
    let space_right = (wx + ww) - cx;
    let space_left = cx - wx;
    let x = if space_right >= space_left {
        max_x
    } else {
        min_x
    };
    let space_below = (wy + wh) - cy;
    let space_above = cy - wy;
    let y = if space_below >= space_above {
        max_y
    } else {
        min_y
    };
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
    clamp_window_near_cursor_in_work_area((cursor_x, cursor_y), (win_w, win_h), work)
}

#[cfg(target_os = "macos")]
pub fn clamp_window_near_cursor(cursor_x: i32, cursor_y: i32, win_w: i32, win_h: i32) -> (i32, i32) {
    let work = crate::macos::work_area_at_point(cursor_x, cursor_y)
        .unwrap_or((0, 0, 1440, 900));
    clamp_window_near_cursor_in_work_area((cursor_x, cursor_y), (win_w, win_h), work)
}

#[cfg(not(any(windows, target_os = "macos")))]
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
const WM_APP_SHOW_BAR_KEYBOARD: u32 = 0x8000 + 104;
#[cfg(windows)]
const POLL_TIMER_ID: usize = 0x534E_0001;

pub const KEY_MASK_ESC: u16 = 1 << 0;
pub const KEY_MASK_LEFT: u16 = 1 << 6;
pub const KEY_MASK_RIGHT: u16 = 1 << 7;
pub const KEY_MASK_RETURN: u16 = 1 << 8;

/// Base logical width (at 96 DPI) for the floating action bar.
/// Keyboard mode widens slightly to display crisp `1`–`5` shortcut badges beside each label.
pub const ACTION_BAR_BASE_WIDTH_MOUSE: i32 = 356;
pub const ACTION_BAR_BASE_WIDTH_KEYBOARD: i32 = 436;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarKeyEvent {
    None,
    Dismiss,
    MoveFocus(usize),
    TriggerAction(usize),
}

/// Resolve newly pressed key-edge bitmask according to whether the bar was opened via
/// keyboard shortcut (`Ctrl+Alt+S`, `keyboard_nav = true`) or mouse drag/double-click (`false`).
/// In mouse mode, ONLY `Esc` is handled so typing `1-5`, arrows, or `Enter` in an editor
/// to replace selected text never accidentally triggers Snaplex actions.
pub fn resolve_bar_key_event(
    newly_pressed: u16,
    keyboard_nav: bool,
    focused_idx: Option<usize>,
) -> BarKeyEvent {
    if (newly_pressed & KEY_MASK_ESC) != 0 {
        return BarKeyEvent::Dismiss;
    }
    if !keyboard_nav {
        return BarKeyEvent::None;
    }
    for i in 0..5 {
        if (newly_pressed & (1 << (1 + i))) != 0 {
            return BarKeyEvent::TriggerAction(i);
        }
    }
    if (newly_pressed & KEY_MASK_LEFT) != 0 {
        let next = match focused_idx {
            Some(0) | None => 4,
            Some(v) => v - 1,
        };
        return BarKeyEvent::MoveFocus(next);
    }
    if (newly_pressed & KEY_MASK_RIGHT) != 0 {
        let next = match focused_idx {
            Some(4) | None => 0,
            Some(v) => v + 1,
        };
        return BarKeyEvent::MoveFocus(next);
    }
    if let Some(idx) = focused_idx.filter(|_| (newly_pressed & KEY_MASK_RETURN) != 0) {
        return BarKeyEvent::TriggerAction(idx);
    }
    BarKeyEvent::None
}

/// Compute edge-triggered newly pressed keys from the raw physical key mask while suppressing
/// non-Esc keys whenever modifier keys (`Ctrl`/`Alt`/`Shift`/`Win`) are held.
/// Always updates `prev_raw_mask` with the unmasked raw state so releasing a modifier slightly
/// before releasing a chorded key (e.g. `Ctrl+1` -> release `Ctrl` -> release `1`) never
/// produces a ghost key-press edge.
pub fn step_bar_key_poll(
    raw_mask: u16,
    prev_raw_mask: &mut u16,
    mod_held: bool,
    keyboard_nav: bool,
    focused_idx: Option<usize>,
) -> BarKeyEvent {
    let newly_pressed = raw_mask & !*prev_raw_mask;
    *prev_raw_mask = raw_mask;
    let effective_pressed = if mod_held {
        newly_pressed & KEY_MASK_ESC
    } else {
        newly_pressed
    };
    resolve_bar_key_event(effective_pressed, keyboard_nav, focused_idx)
}

/// Pure Rust Win32 `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST` floating 5-button action bar.
/// Guaranteed never to steal foreground focus or clear text selection in source windows.
#[cfg(windows)]
pub struct NativeActionBar {
    hwnd_raw: isize,
    visible: Arc<AtomicBool>,
    dark_mode: Arc<AtomicBool>,
    bounds: Arc<RwLock<(i32, i32, i32, i32)>>,
    thread_handle: Option<JoinHandle<()>>,
}

#[cfg(windows)]
struct BarWindowState {
    hovered_idx: Option<usize>,
    pressed_idx: Option<usize>,
    focused_idx: Option<usize>,
    keyboard_nav: bool,
    has_entered_bar: bool,
    anchor_cursor: (i32, i32),
    prev_key_mask: u16,
    dpi: u32,
    width: i32,
    height: i32,
    visible: Arc<AtomicBool>,
    dark_mode: Arc<AtomicBool>,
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
            InvalidateRect, LineTo, MonitorFromPoint, MoveToEx, RoundRect, SelectObject,
            SetBkMode, SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
            DEFAULT_PITCH, DT_CENTER, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FW_MEDIUM,
            FW_SEMIBOLD, MONITOR_DEFAULTTONEAREST, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID,
            SRCCOPY, TRANSPARENT,
        };
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::Controls::WM_MOUSELEAVE;
        use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            GetAsyncKeyState, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_CONTROL, VK_ESCAPE,
            VK_LEFT, VK_LWIN, VK_MENU, VK_NUMPAD1, VK_RETURN, VK_RIGHT, VK_RWIN, VK_SHIFT,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos,
            GetMessageW, GetWindowLongPtrW, KillTimer, LoadCursorW, RegisterClassW, SetTimer,
            SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, CREATESTRUCTW,
            CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HWND_TOPMOST, IDC_HAND, MA_NOACTIVATE, MSG,
            SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, WM_ACTIVATE, WM_CREATE, WM_DESTROY,
            WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE,
            WM_NCACTIVATE, WM_PAINT, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
            WS_EX_TOPMOST, WS_POPUP,
        };

        let visible = Arc::new(AtomicBool::new(false));
        let dark_mode = Arc::new(AtomicBool::new(
            crate::storage::system_prefers_dark_theme(),
        ));
        let bounds = Arc::new(RwLock::new((0, 0, 0, 0)));
        let visible_thr = visible.clone();
        let dark_thr = dark_mode.clone();
        let bounds_thr = bounds.clone();
        let (ready_tx, ready_rx) = mpsc::channel::<std::result::Result<isize, String>>();

        let thread_handle = thread::Builder::new()
            .name("snaplex-native-action-bar".into())
            .spawn(move || {
                unsafe fn hide_bar(hwnd: HWND, st: &mut BarWindowState) {
                    st.visible.store(false, Ordering::SeqCst);
                    st.hovered_idx = None;
                    st.pressed_idx = None;
                    st.focused_idx = None;
                    st.keyboard_nav = false;
                    st.has_entered_bar = false;
                    let _ = KillTimer(Some(hwnd), POLL_TIMER_ID);
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }

                unsafe fn trigger_action(hwnd: HWND, st: &mut BarWindowState, idx: usize) {
                    let action = ActionBarAction::ALL[idx];
                    hide_bar(hwnd, st);
                    (st.on_action)(action);
                }

                unsafe fn is_key_down(vk: i32) -> bool {
                    (GetAsyncKeyState(vk) as u16 & 0x8000) != 0
                }

                unsafe fn poll_raw_key_state(keyboard_nav: bool) -> (u16, bool) {
                    // Bits: 0=Esc, 1..5='1'..'5' (top row or numpad), 6=Left, 7=Right, 8=Return
                    let mut mask = 0u16;
                    if is_key_down(VK_ESCAPE.0 as i32) {
                        mask |= KEY_MASK_ESC;
                    }
                    if !keyboard_nav {
                        return (mask, false);
                    }
                    let mod_held = is_key_down(VK_CONTROL.0 as i32)
                        || is_key_down(VK_MENU.0 as i32)
                        || is_key_down(VK_LWIN.0 as i32)
                        || is_key_down(VK_RWIN.0 as i32)
                        || is_key_down(VK_SHIFT.0 as i32);
                    for i in 0..5i32 {
                        if is_key_down(0x31 + i) || is_key_down(VK_NUMPAD1.0 as i32 + i) {
                            mask |= 1 << (1 + i);
                        }
                    }
                    if is_key_down(VK_LEFT.0 as i32) {
                        mask |= KEY_MASK_LEFT;
                    }
                    if is_key_down(VK_RIGHT.0 as i32) {
                        mask |= KEY_MASK_RIGHT;
                    }
                    if is_key_down(VK_RETURN.0 as i32) {
                        mask |= KEY_MASK_RETURN;
                    }
                    (mask, mod_held)
                }

                unsafe fn draw_action_icon(
                    dc: windows::Win32::Graphics::Gdi::HDC,
                    idx: usize,
                    cx: i32,
                    cy: i32,
                    scale_fn: &dyn Fn(i32) -> i32,
                    color: COLORREF,
                ) {
                    let icon = match idx {
                        0 => icons::UiIcon::Copy,
                        1 => icons::UiIcon::Globe,
                        2 => icons::UiIcon::Sparkles,
                        3 => icons::UiIcon::MessageSquare,
                        _ => icons::UiIcon::Search,
                    };
                    icons::draw_ui_icon(dc, icon, cx, cy, scale_fn(14).max(12), color);
                }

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
                            LRESULT(0)
                        }
                        WM_MOUSEACTIVATE => {
                            // Critical: prevent mouse click from activating this window!
                            LRESULT(MA_NOACTIVATE as isize)
                        }
                        WM_NCACTIVATE => LRESULT(0),
                        WM_ACTIVATE => LRESULT(0),
                        WM_ERASEBKGND => LRESULT(1),
                        WM_APP_SHOW_BAR | WM_APP_SHOW_BAR_KEYBOARD => {
                            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut BarWindowState;
                            if !ptr.is_null() {
                                let st = &mut *ptr;
                                let keyboard_nav = msg == WM_APP_SHOW_BAR_KEYBOARD;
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
                                st.keyboard_nav = keyboard_nav;
                                let base_w = if keyboard_nav {
                                    ACTION_BAR_BASE_WIDTH_KEYBOARD
                                } else {
                                    ACTION_BAR_BASE_WIDTH_MOUSE
                                };
                                st.width = st.scale(base_w);
                                st.height = st.scale(40);
                                st.hovered_idx = None;
                                st.pressed_idx = None;
                                st.focused_idx = if keyboard_nav { Some(0) } else { None };
                                st.has_entered_bar = false;
                                st.anchor_cursor = (cx, cy);
                                st.prev_key_mask = poll_raw_key_state(keyboard_nav).0;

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
                                // Lightweight timer ONLY while bar is visible: handles Esc, 1-5, arrows+Enter & hot-zone auto-hide
                                let _ = SetTimer(Some(hwnd), POLL_TIMER_ID, 20, None);
                                let _ = InvalidateRect(Some(hwnd), None, true);
                            }
                            LRESULT(0)
                        }
                        WM_APP_HIDE_BAR => {
                            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut BarWindowState;
                            if !ptr.is_null() {
                                hide_bar(hwnd, &mut *ptr);
                            } else {
                                let _ = KillTimer(Some(hwnd), POLL_TIMER_ID);
                                let _ = ShowWindow(hwnd, SW_HIDE);
                            }
                            LRESULT(0)
                        }
                        WM_TIMER => {
                            if wparam.0 == POLL_TIMER_ID {
                                let ptr =
                                    GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut BarWindowState;
                                if !ptr.is_null() {
                                    let st = &mut *ptr;
                                    if !st.visible.load(Ordering::Acquire) {
                                        let _ = KillTimer(Some(hwnd), POLL_TIMER_ID);
                                        return LRESULT(0);
                                    }

                                    // 1. Keyboard edge-triggered polling:
                                    //    - Mouse mode: Esc only (never interferes with typing in source apps)
                                    //    - Keyboard mode (Ctrl+Alt+S): Esc / 1-5 / Left-Right / Enter
                                    let (raw_mask, mod_held) = poll_raw_key_state(st.keyboard_nav);

                                    match step_bar_key_poll(
                                        raw_mask,
                                        &mut st.prev_key_mask,
                                        mod_held,
                                        st.keyboard_nav,
                                        st.focused_idx,
                                    ) {
                                        BarKeyEvent::Dismiss => {
                                            hide_bar(hwnd, st);
                                            return LRESULT(0);
                                        }
                                        BarKeyEvent::TriggerAction(idx) => {
                                            trigger_action(hwnd, st, idx);
                                            return LRESULT(0);
                                        }
                                        BarKeyEvent::MoveFocus(next) => {
                                            st.focused_idx = Some(next);
                                            st.hovered_idx = None;
                                            let _ = InvalidateRect(Some(hwnd), None, false);
                                        }
                                        BarKeyEvent::None => {}
                                    }

                                    // 2. Hot-zone distance auto-hide
                                    let mut pt = POINT::default();
                                    if GetCursorPos(&mut pt).is_ok() {
                                        let (l, t, r, b) = *st.bounds.read();
                                        let dx_bar = if pt.x < l {
                                            l - pt.x
                                        } else if pt.x > r {
                                            pt.x - r
                                        } else {
                                            0
                                        };
                                        let dy_bar = if pt.y < t {
                                            t - pt.y
                                        } else if pt.y > b {
                                            pt.y - b
                                        } else {
                                            0
                                        };
                                        let dist_bar = dx_bar.max(dy_bar);

                                        if st.has_entered_bar {
                                            if dist_bar > st.scale(64) && st.pressed_idx.is_none() {
                                                hide_bar(hwnd, st);
                                                return LRESULT(0);
                                            }
                                        } else {
                                            let (ax, ay) = st.anchor_cursor;
                                            let dist_anchor = (pt.x - ax).abs().max((pt.y - ay).abs());
                                            if dist_bar > st.scale(180) && dist_anchor > st.scale(180)
                                            {
                                                hide_bar(hwnd, st);
                                                return LRESULT(0);
                                            }
                                        }
                                    }
                                }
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
                                st.has_entered_bar = true;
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
                                let pressed = st.pressed_idx;
                                st.pressed_idx = None;
                                // Only fire action if pointer was pressed AND released on the same button
                                if let (Some(p_idx), Some(h_idx)) = (pressed, hit) {
                                    if p_idx == h_idx {
                                        trigger_action(hwnd, st, h_idx);
                                        return LRESULT(0);
                                    }
                                }
                                let _ = InvalidateRect(Some(hwnd), None, false);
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

                                let dark = st.dark_mode.load(Ordering::Acquire);
                                let (
                                    bg_col,
                                    div_col,
                                    hover_col,
                                    press_col,
                                    focus_fill_col,
                                    txt_col,
                                    icon_muted_col,
                                    focus_col,
                                    badge_bg_col,
                                    badge_txt_col,
                                    badge_focus_bg_col,
                                    badge_focus_txt_col,
                                ) = if dark {
                                    (
                                        COLORREF(0x0014_1414), // #141414 popover
                                        COLORREF(0x0026_2626), // #262626 divider
                                        COLORREF(0x0026_2626), // #262626 hover pill
                                        COLORREF(0x0033_3333), // #333333 press pill
                                        COLORREF(0x0026_2626), // #262626 focus fill
                                        COLORREF(0x00FA_FAFA), // #FAFAFA foreground
                                        COLORREF(0x00A3_A3A3), // #A3A3A3 muted icon
                                        COLORREF(0x00A3_A3A3), // #A3A3A3 focus border
                                        COLORREF(0x0026_2626), // #262626 keycap bg
                                        COLORREF(0x00A3_A3A3), // #A3A3A3 keycap text
                                        COLORREF(0x00FA_FAFA), // #FAFAFA focused keycap bg
                                        COLORREF(0x0017_1717), // #171717 focused keycap text
                                    )
                                } else {
                                    (
                                        COLORREF(0x00FF_FFFF), // #FFFFFF popover
                                        COLORREF(0x00E5_E5E5), // #E5E5E5 divider
                                        COLORREF(0x00F5_F5F5), // #F5F5F5 hover pill
                                        COLORREF(0x00E5_E5E5), // #E5E5E5 press pill
                                        COLORREF(0x00F5_F5F5), // #F5F5F5 focus fill
                                        COLORREF(0x000A_0A0A), // #0A0A0A foreground
                                        COLORREF(0x0066_6666), // #666666 muted icon
                                        COLORREF(0x0017_1717), // #171717 focus border
                                        COLORREF(0x00F5_F5F5), // #F5F5F5 keycap bg
                                        COLORREF(0x0066_6666), // #666666 keycap text
                                        COLORREF(0x0017_1717), // #171717 focused keycap bg
                                        COLORREF(0x00FA_FAFA), // #FAFAFA focused keycap text
                                    )
                                };

                                let full_rc = RECT {
                                    left: 0,
                                    top: 0,
                                    right: w,
                                    bottom: h,
                                };
                                let bg_brush = CreateSolidBrush(bg_col);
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
                                let badge_font = if st.keyboard_nav {
                                    Some(CreateFontW(
                                        -st.scale(10),
                                        0,
                                        0,
                                        0,
                                        FW_SEMIBOLD.0 as i32,
                                        0,
                                        0,
                                        0,
                                        DEFAULT_CHARSET,
                                        OUT_DEFAULT_PRECIS,
                                        CLIP_DEFAULT_PRECIS,
                                        CLEARTYPE_QUALITY,
                                        DEFAULT_PITCH.0 as u32,
                                        PCWSTR(font_name.as_ptr()),
                                    ))
                                } else {
                                    None
                                };
                                let old_font = SelectObject(mem_dc, hfont.into());
                                SetBkMode(mem_dc, TRANSPARENT);

                                // Subtle 1px dividers between adjacent non-active buttons
                                let div_pen = CreatePen(PS_SOLID, 1, div_col);
                                let old_div_pen = SelectObject(mem_dc, div_pen.into());
                                let div_pad = st.scale(10);
                                for idx in 0..4 {
                                    if st.hovered_idx == Some(idx)
                                        || st.hovered_idx == Some(idx + 1)
                                        || st.pressed_idx == Some(idx)
                                        || st.pressed_idx == Some(idx + 1)
                                        || st.focused_idx == Some(idx)
                                        || st.focused_idx == Some(idx + 1)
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
                                    let is_pressed = st.pressed_idx == Some(idx);
                                    let is_hovered = st.hovered_idx == Some(idx);
                                    let is_focused = st.focused_idx == Some(idx);

                                    if is_pressed || is_hovered || is_focused {
                                        let fill = if is_pressed {
                                            press_col
                                        } else if is_focused {
                                            focus_fill_col
                                        } else {
                                            hover_col
                                        };
                                        let border = if is_focused { focus_col } else { fill };
                                        let hb = CreateSolidBrush(fill);
                                        let hp = CreatePen(
                                            PS_SOLID,
                                            if is_focused { st.scale(1).max(1) } else { 1 },
                                            border,
                                        );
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

                                    let icon_color = if is_hovered || is_pressed || is_focused {
                                        txt_col
                                    } else {
                                        icon_muted_col
                                    };
                                    let icon_cx =
                                        l + st.scale(if st.keyboard_nav { 14 } else { 15 });
                                    let icon_cy = (t + b) / 2;
                                    draw_action_icon(
                                        mem_dc,
                                        idx,
                                        icon_cx,
                                        icon_cy,
                                        &|px| st.scale(px),
                                        icon_color,
                                    );

                                    SetTextColor(mem_dc, txt_col);
                                    let mut label: Vec<u16> =
                                        action.label_zh().encode_utf16().collect();
                                    let mut rc = RECT {
                                        left: l + st.scale(if st.keyboard_nav { 24 } else { 26 }),
                                        top: t,
                                        right: r - st.scale(if st.keyboard_nav { 21 } else { 4 }),
                                        bottom: b,
                                    };
                                    DrawTextW(
                                        mem_dc,
                                        &mut label,
                                        &mut rc,
                                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                                    );

                                    if let Some(bf) = badge_font {
                                        let badge_w = st.scale(14);
                                        let badge_h = st.scale(16);
                                        let br = r - st.scale(5);
                                        let bl = br - badge_w;
                                        let mid_y = (t + b) / 2;
                                        let bt = mid_y - badge_h / 2;
                                        let bb = bt + badge_h;
                                        let b_bg = if is_focused {
                                            badge_focus_bg_col
                                        } else {
                                            badge_bg_col
                                        };
                                        let b_border = if is_focused {
                                            badge_focus_bg_col
                                        } else {
                                            div_col
                                        };
                                        let bhb = CreateSolidBrush(b_bg);
                                        let bhp = CreatePen(PS_SOLID, 1, b_border);
                                        let bop = SelectObject(mem_dc, bhp.into());
                                        let bob = SelectObject(mem_dc, bhb.into());
                                        let _ = RoundRect(
                                            mem_dc,
                                            bl,
                                            bt,
                                            br,
                                            bb,
                                            st.scale(4),
                                            st.scale(4),
                                        );
                                        SelectObject(mem_dc, bop);
                                        SelectObject(mem_dc, bob);
                                        let _ = DeleteObject(bhb.into());
                                        let _ = DeleteObject(bhp.into());

                                        SelectObject(mem_dc, bf.into());
                                        SetTextColor(
                                            mem_dc,
                                            if is_focused {
                                                badge_focus_txt_col
                                            } else {
                                                badge_txt_col
                                            },
                                        );
                                        let mut digit = [b'1' as u16 + idx as u16];
                                        let mut brc = RECT {
                                            left: bl,
                                            top: bt,
                                            right: br,
                                            bottom: bb,
                                        };
                                        DrawTextW(
                                            mem_dc,
                                            &mut digit,
                                            &mut brc,
                                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                                        );
                                        SelectObject(mem_dc, hfont.into());
                                    }
                                }

                                SelectObject(mem_dc, old_font);
                                let _ = DeleteObject(hfont.into());
                                if let Some(bf) = badge_font {
                                    let _ = DeleteObject(bf.into());
                                }

                                let _ = BitBlt(hdc, 0, 0, w, h, Some(mem_dc), 0, 0, SRCCOPY);
                                SelectObject(mem_dc, old_bmp);
                                let _ = DeleteObject(mem_bmp.into());
                                let _ = DeleteDC(mem_dc);
                            }
                            let _ = EndPaint(hwnd, &ps);
                            LRESULT(0)
                        }
                        WM_DESTROY => {
                            let _ = KillTimer(Some(hwnd), POLL_TIMER_ID);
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
                        focused_idx: None,
                        keyboard_nav: false,
                        has_entered_bar: false,
                        anchor_cursor: (0, 0),
                        prev_key_mask: 0,
                        dpi: 96,
                        width: ACTION_BAR_BASE_WIDTH_MOUSE,
                        height: 40,
                        visible: visible_thr,
                        dark_mode: dark_thr,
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
                        356,
                        40,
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
            dark_mode,
            bounds,
            thread_handle: Some(thread_handle),
        })
    }

    pub fn set_dark_mode(&self, dark: bool) {
        self.dark_mode.store(dark, Ordering::Release);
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

    /// Show the action bar in mouse-selection mode (Esc dismiss only; never intercepts 1-5/arrows/Enter).
    pub fn show_at(&self, cursor_x: i32, cursor_y: i32) {
        self.show_at_with_mode(cursor_x, cursor_y, false);
    }

    /// Show the action bar in keyboard-navigation mode (`Ctrl+Alt+S`):
    /// highlights the initial focused item, renders `1`–`5` shortcut badges, and enables
    /// `1`–`5`, `Left`/`Right`, `Enter`, and `Esc` keyboard control.
    pub fn show_at_keyboard(&self, cursor_x: i32, cursor_y: i32) {
        self.show_at_with_mode(cursor_x, cursor_y, true);
    }

    pub fn show_at_with_mode(&self, cursor_x: i32, cursor_y: i32, keyboard_nav: bool) {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
        let msg = if keyboard_nav {
            WM_APP_SHOW_BAR_KEYBOARD
        } else {
            WM_APP_SHOW_BAR
        };
        unsafe {
            let _ = PostMessageW(
                Some(HWND(self.hwnd_raw as *mut _)),
                msg,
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

#[cfg(target_os = "macos")]
struct MacActionBarCallbackBox {
    on_action: Box<dyn Fn(ActionBarAction) + Send + Sync>,
}

#[cfg(target_os = "macos")]
extern "C" fn mac_action_bar_trampoline(ctx: *mut std::os::raw::c_void, action_idx: std::os::raw::c_int) {
    if ctx.is_null() {
        return;
    }
    let idx = action_idx as usize;
    if let Some(&action) = ActionBarAction::ALL.get(idx) {
        let cb_box = unsafe { &*(ctx as *const MacActionBarCallbackBox) };
        (cb_box.on_action)(action);
    }
}

#[cfg(target_os = "macos")]
pub struct NativeActionBar {
    handle: *mut std::os::raw::c_void,
    cb_ptr: *mut MacActionBarCallbackBox,
}

#[cfg(target_os = "macos")]
unsafe impl Send for NativeActionBar {}
#[cfg(target_os = "macos")]
unsafe impl Sync for NativeActionBar {}

#[cfg(target_os = "macos")]
impl NativeActionBar {
    pub fn spawn<F>(on_action: F) -> Result<Self>
    where
        F: Fn(ActionBarAction) + Send + Sync + 'static,
    {
        let cb_box = Box::new(MacActionBarCallbackBox {
            on_action: Box::new(on_action),
        });
        let cb_ptr = Box::into_raw(cb_box);
        let handle = unsafe {
            crate::macos::snaplex_mac_action_bar_create(
                mac_action_bar_trampoline,
                cb_ptr as *mut std::os::raw::c_void,
            )
        };
        if handle.is_null() {
            unsafe { drop(Box::from_raw(cb_ptr)) };
            return Err(SnaplexError::Platform(
                "failed to create macOS NativeActionBar".into(),
            ));
        }
        Ok(Self { handle, cb_ptr })
    }

    pub fn set_dark_mode(&self, dark: bool) {
        unsafe { crate::macos::snaplex_mac_action_bar_set_dark(self.handle, dark) };
    }

    pub fn hwnd_raw(&self) -> isize {
        0
    }

    pub fn is_visible(&self) -> bool {
        unsafe { crate::macos::snaplex_mac_action_bar_is_visible(self.handle) }
    }

    pub fn contains_point(&self, x: i32, y: i32) -> bool {
        unsafe { crate::macos::snaplex_mac_action_bar_contains_point(self.handle, x as f64, y as f64) }
    }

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
        self.show_at_with_mode(cursor_x, cursor_y, false);
    }

    pub fn show_at_keyboard(&self, cursor_x: i32, cursor_y: i32) {
        self.show_at_with_mode(cursor_x, cursor_y, true);
    }

    pub fn show_at_with_mode(&self, cursor_x: i32, cursor_y: i32, keyboard_nav: bool) {
        unsafe {
            crate::macos::snaplex_mac_action_bar_show(
                self.handle,
                cursor_x as f64,
                cursor_y as f64,
                keyboard_nav,
            );
        }
    }

    pub fn hide(&self) {
        unsafe { crate::macos::snaplex_mac_action_bar_hide(self.handle) };
    }

    pub fn window_rect(&self) -> Option<(i32, i32, i32, i32)> {
        let (mut x, mut y, mut w, mut h) = (0.0, 0.0, 0.0, 0.0);
        let ok = unsafe {
            crate::macos::snaplex_mac_action_bar_get_rect(
                self.handle,
                &mut x,
                &mut y,
                &mut w,
                &mut h,
            )
        };
        if ok {
            Some((
                x.round() as i32,
                y.round() as i32,
                (x + w).round() as i32,
                (y + h).round() as i32,
            ))
        } else {
            None
        }
    }
}

#[cfg(target_os = "macos")]
impl Drop for NativeActionBar {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { crate::macos::snaplex_mac_action_bar_destroy(self.handle) };
            self.handle = std::ptr::null_mut();
        }
        if !self.cb_ptr.is_null() {
            unsafe { drop(Box::from_raw(self.cb_ptr)) };
            self.cb_ptr = std::ptr::null_mut();
        }
    }
}

/// Apply `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST` and `WM_MOUSEACTIVATE -> MA_NOACTIVATE`
/// subclassing to a Tauri WebView2 window and all of its child windows.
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

/// Apply Windows 11 DWM immersive dark mode, matched caption/text colors, and rounded corners
/// to any top-level HWND so the native title bar seamlessly matches the shadcn/ui window background.
#[cfg(windows)]
pub fn apply_dwm_window_theme(hwnd_raw: isize, dark: bool, round_corners: bool) {
    use std::mem::size_of;
    use windows::Win32::Foundation::{COLORREF, HWND};
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR,
        DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    };

    if hwnd_raw == 0 {
        return;
    }
    let hwnd = HWND(hwnd_raw as *mut _);
    let dark_val: i32 = if dark { 1 } else { 0 };
    // Exact bit-for-bit match with shadcn/ui Neutral CSS tokens (--background / --foreground).
    // Win32 COLORREF byte order is 0x00BBGGRR.
    let caption_color = if dark {
        COLORREF(0x000A_0A0A) // #0A0A0A
    } else {
        COLORREF(0x00FF_FFFF) // #FFFFFF
    };
    let text_color = if dark {
        COLORREF(0x00FA_FAFA) // #FAFAFA
    } else {
        COLORREF(0x000A_0A0A) // #0A0A0A
    };
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark_val as *const _ as *const _,
            size_of::<i32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR,
            &caption_color as *const _ as *const _,
            size_of::<COLORREF>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_TEXT_COLOR,
            &text_color as *const _ as *const _,
            size_of::<COLORREF>() as u32,
        );
        if round_corners {
            let pref = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &pref as *const _ as *const _,
                size_of::<u32>() as u32,
            );
        }
    }
}

#[cfg(not(windows))]
pub fn apply_dwm_window_theme(_hwnd_raw: isize, _dark: bool, _round_corners: bool) {}

/// Query the effective DPI scale factor (`dpi / 96.0`) of the monitor containing `(x, y)`.
/// Ensures floating cards positioned near the cursor on Mixed-DPI multi-monitor setups use the
/// target monitor's scale rather than the primary monitor's initial scale.
#[cfg(windows)]
pub fn monitor_scale_at_point(x: i32, y: i32) -> f64 {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONEAREST};
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

    unsafe {
        let hmon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut dpi_x = 96u32;
        let mut dpi_y = 96u32;
        if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok() && dpi_x > 0 {
            return (dpi_x as f64) / 96.0;
        }
    }
    1.0
}

#[cfg(target_os = "macos")]
pub fn monitor_scale_at_point(x: i32, y: i32) -> f64 {
    crate::macos::monitor_scale_at_point(x, y)
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn monitor_scale_at_point(_x: i32, _y: i32) -> f64 {
    1.0
}

/// Returns `true` if `hwnd_raw`, one of its child windows (e.g. WebView2 `Chrome_WidgetWin_0`),
/// or a popup/dialog owned by `hwnd_raw` is currently the foreground window.
#[cfg(windows)]
pub fn is_hwnd_or_owned_foreground(hwnd_raw: isize) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetAncestor, GetForegroundWindow, GetWindow, IsChild, GA_ROOTOWNER, GW_OWNER,
    };

    if hwnd_raw == 0 {
        return false;
    }
    let target = HWND(hwnd_raw as *mut _);
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return false;
        }
        if fg == target || IsChild(target, fg).as_bool() {
            return true;
        }
        if GetAncestor(fg, GA_ROOTOWNER) == target {
            return true;
        }
        if GetWindow(fg, GW_OWNER).ok() == Some(target) {
            return true;
        }
        false
    }
}

#[cfg(not(windows))]
pub fn is_hwnd_or_owned_foreground(_hwnd_raw: isize) -> bool {
    false
}

/// Attach a Win32 `WM_ACTIVATE(WA_INACTIVE)` subclass to a top-level Tauri WebView2 window.
///
/// Why this is necessary instead of `tao::WindowEvent::Focused(false)`:
/// In `tao` 0.38 on Windows, `has_active_focus() = is_active && is_focused`, and `WM_KILLFOCUS`
/// flips `is_focused = false` even when keyboard focus moves internally to WebView2's child
/// `Chrome_WidgetWin_0` HWND. That both falsely fires `Focused(false)` when clicking INSIDE the
/// window AND suppresses subsequent `Focused(false)` events when clicking OUTSIDE the window
/// (`WM_NCACTIVATE(false)` sees `old == false == new`).
///
/// Subclassing `WM_ACTIVATE(WA_INACTIVE)` solves both halves: internal child focus transitions
/// never deactivate the top-level HWND, while clicking any external window always delivers
/// `WM_ACTIVATE(WA_INACTIVE)` reliably.
///
/// IMPORTANT: Must be called on the Win32 UI thread that owns `hwnd_raw` (e.g. via
/// `app.run_on_main_thread`). Cleans up automatically on `WM_NCDESTROY`.
#[cfg(windows)]
pub fn attach_outside_deactivate_guard<F>(hwnd_raw: isize, on_deactivate: F) -> Result<()>
where
    F: Fn() + Send + Sync + 'static,
{
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetAncestor, GetWindow, IsChild, GA_ROOTOWNER, GW_OWNER, WA_INACTIVE, WM_ACTIVATE,
        WM_NCDESTROY,
    };

    const DEACTIVATE_SUBCLASS_ID: usize = 0x534E_4445; // "SNDE"

    struct DeactivateGuardData {
        on_deactivate: Box<dyn Fn() + Send + Sync>,
    }

    unsafe extern "system" fn deactivate_subclass(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        uid: usize,
        ref_data: usize,
    ) -> LRESULT {
        if msg == WM_ACTIVATE {
            let state = (wparam.0 & 0xFFFF) as u32;
            if state == WA_INACTIVE {
                let next_hwnd = HWND(lparam.0 as *mut _);
                let stays_within_window = !next_hwnd.0.is_null()
                    && (next_hwnd == hwnd
                        || IsChild(hwnd, next_hwnd).as_bool()
                        || GetAncestor(next_hwnd, GA_ROOTOWNER) == hwnd
                        || GetWindow(next_hwnd, GW_OWNER).ok() == Some(hwnd));

                if !stays_within_window && ref_data != 0 {
                    let data = &*(ref_data as *const DeactivateGuardData);
                    (data.on_deactivate)();
                }
            }
        } else if msg == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(hwnd, Some(deactivate_subclass), uid);
            if ref_data != 0 {
                drop(Box::from_raw(ref_data as *mut DeactivateGuardData));
            }
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }

    if hwnd_raw == 0 {
        return Err(SnaplexError::Platform("invalid null HWND".into()));
    }
    let hwnd = HWND(hwnd_raw as *mut _);
    let data = Box::new(DeactivateGuardData {
        on_deactivate: Box::new(on_deactivate),
    });
    let data_ptr = Box::into_raw(data) as usize;
    unsafe {
        if !SetWindowSubclass(
            hwnd,
            Some(deactivate_subclass),
            DEACTIVATE_SUBCLASS_ID,
            data_ptr,
        )
        .as_bool()
        {
            drop(Box::from_raw(data_ptr as *mut DeactivateGuardData));
            return Err(SnaplexError::Platform(
                "SetWindowSubclass(deactivate_guard) failed".into(),
            ));
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn attach_outside_deactivate_guard<F>(_hwnd_raw: isize, _on_deactivate: F) -> Result<()>
where
    F: Fn() + Send + Sync + 'static,
{
    Ok(())
}

/// Cloak a top-level HWND via DWM (`DWMWA_CLOAK = 1`) BEFORE making it visible so DWM keeps it
/// 100% invisible on screen while WebView2 renders eagerly. Returns `true` if DWM cloaking succeeded.
#[cfg(windows)]
pub fn cloak_overlay_window(hwnd_raw: isize) -> bool {
    use std::mem::size_of;
    use windows::core::BOOL;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_CLOAK};

    if hwnd_raw == 0 {
        return false;
    }
    let hwnd = HWND(hwnd_raw as *mut _);
    let cloak = BOOL(1);
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK,
            &cloak as *const _ as *const _,
            size_of::<BOOL>() as u32,
        )
        .is_ok()
    }
}

#[cfg(not(windows))]
pub fn cloak_overlay_window(_hwnd_raw: isize) -> bool {
    false
}

/// Apply `WS_EX_TRANSPARENT` (click-through) and exact physical virtual-desktop bounds to an
/// already-cloaked overlay HWND. Called AFTER `tao`'s `win.show()` while cloaked so `tao`'s
/// `WindowFlags::VISIBLE` is already in sync and `WS_EX_TRANSPARENT` is not overwritten.
#[cfg(windows)]
pub fn finalize_cloaked_overlay_window(
    hwnd_raw: isize,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, HWND_TOPMOST,
        SWP_FRAMECHANGED, SWP_NOACTIVATE, WS_EX_TRANSPARENT,
    };

    if hwnd_raw == 0 {
        return;
    }
    let hwnd = HWND(hwnd_raw as *mut _);
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | (WS_EX_TRANSPARENT.0 as isize));
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            width.max(1),
            height.max(1),
            SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

#[cfg(not(windows))]
pub fn finalize_cloaked_overlay_window(
    _hwnd_raw: isize,
    _x: i32,
    _y: i32,
    _width: i32,
    _height: i32,
) {
}

/// Position a hidden overlay HWND at exact physical virtual-desktop bounds (fallback when DWM
/// composition is disabled and cloaking is unavailable).
#[cfg(windows)]
pub fn position_hidden_overlay_window(
    hwnd_raw: isize,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE};

    if hwnd_raw == 0 {
        return;
    }
    let hwnd = HWND(hwnd_raw as *mut _);
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            width.max(1),
            height.max(1),
            SWP_NOACTIVATE,
        );
    }
}

#[cfg(not(windows))]
pub fn position_hidden_overlay_window(
    _hwnd_raw: isize,
    _x: i32,
    _y: i32,
    _width: i32,
    _height: i32,
) {
}

/// Atomically position an overlay window across the virtual desktop in physical pixels,
/// cloak it via DWM (`DWMWA_CLOAK = 1`), and mark it click-through + `SW_SHOWNOACTIVATE`
/// so WebView2 decodes and paints the frozen desktop BMP into the GPU swapchain at full speed
/// while remaining 100% invisible on screen (zero black-screen flash).
///
/// Returns `true` if DWM cloaking succeeded; if `false`, the window stays hidden (`WS_VISIBLE == 0`)
/// until `reveal_overlay_window` is called.
#[cfg(windows)]
pub fn prepare_cloaked_overlay_window(
    hwnd_raw: isize,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_SHOWNOACTIVATE};

    if hwnd_raw == 0 {
        return false;
    }
    position_hidden_overlay_window(hwnd_raw, x, y, width, height);
    let cloaked = cloak_overlay_window(hwnd_raw);
    if cloaked {
        finalize_cloaked_overlay_window(hwnd_raw, x, y, width, height);
        unsafe {
            let _ = ShowWindow(HWND(hwnd_raw as *mut _), SW_SHOWNOACTIVATE);
        }
    }
    cloaked
}

#[cfg(not(windows))]
pub fn prepare_cloaked_overlay_window(
    _hwnd_raw: isize,
    _x: i32,
    _y: i32,
    _width: i32,
    _height: i32,
) -> bool {
    false
}

/// Remove `WS_EX_TRANSPARENT`, assert exact virtual-desktop topmost placement, and uncloak
/// (`DWMWA_CLOAK = 0`) so DWM presents the already-painted frozen screenshot on the next VSync.
#[cfg(windows)]
pub fn reveal_overlay_window(hwnd_raw: isize, x: i32, y: i32, width: i32, height: i32) {
    use std::mem::size_of;
    use windows::core::BOOL;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_CLOAK};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, HWND_TOPMOST,
        SWP_FRAMECHANGED, SWP_SHOWWINDOW, WS_EX_TRANSPARENT,
    };

    if hwnd_raw == 0 {
        return;
    }
    let hwnd = HWND(hwnd_raw as *mut _);
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let cleared_transparent = (ex & (WS_EX_TRANSPARENT.0 as isize)) != 0;
        if cleared_transparent {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex & !(WS_EX_TRANSPARENT.0 as isize));
        }

        let mut flags = SWP_SHOWWINDOW;
        if cleared_transparent {
            flags |= SWP_FRAMECHANGED;
        }
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            width.max(1),
            height.max(1),
            flags,
        );

        let uncloak = BOOL(0);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK,
            &uncloak as *const _ as *const _,
            size_of::<BOOL>() as u32,
        );
    }
}

#[cfg(not(windows))]
pub fn reveal_overlay_window(_hwnd_raw: isize, _x: i32, _y: i32, _width: i32, _height: i32) {}

/// Process-lifetime Win32 named mutex guard to prevent duplicate Snaplex instances from racing
/// on global shortcuts, `WH_MOUSE_LL` selection hooks, clipboard fallback, and stacked action bars.
#[cfg(windows)]
pub struct SingleInstanceGuard {
    handle_raw: isize,
}

#[cfg(windows)]
impl SingleInstanceGuard {
    /// Attempt to claim exclusive ownership of `mutex_name` (e.g. `"Local\\SnaplexSingleInstance"`).
    /// Returns `None` if another live process already holds this mutex.
    pub fn try_acquire(mutex_name: &str) -> Option<Self> {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
        use windows::Win32::System::Threading::CreateMutexW;

        let wide: Vec<u16> = mutex_name
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let Ok(handle) = CreateMutexW(None, false, PCWSTR(wide.as_ptr())) else {
                // On unexpected OS error, allow startup rather than silently refusing to launch.
                return Some(Self { handle_raw: 0 });
            };
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(handle);
                return None;
            }
            Some(Self {
                handle_raw: handle.0 as isize,
            })
        }
    }
}

#[cfg(windows)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        if self.handle_raw != 0 {
            unsafe {
                let _ = CloseHandle(HANDLE(self.handle_raw as *mut _));
            }
            self.handle_raw = 0;
        }
    }
}

#[cfg(unix)]
pub struct SingleInstanceGuard {
    _file: std::fs::File,
}

#[cfg(unix)]
impl SingleInstanceGuard {
    pub fn try_acquire(name: &str) -> Option<Self> {
        use std::os::unix::io::AsRawFd;
        let safe_name: String = name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
            .collect();
        let path = std::env::temp_dir().join(format!("{safe_name}.lock"));
        let Ok(file) = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&path)
        else {
            return None;
        };
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            Some(Self { _file: file })
        } else {
            None
        }
    }
}

#[cfg(not(any(windows, unix)))]
pub struct SingleInstanceGuard;

#[cfg(not(any(windows, unix)))]
impl SingleInstanceGuard {
    pub fn try_acquire(_mutex_name: &str) -> Option<Self> {
        Some(Self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_keeps_bar_inside_work_area() {
        let (x, y) = clamp_bar_to_work_area((10, 10), (356, 40), (0, 0, 3840, 2088));
        assert_eq!(x, 10);
        assert_eq!(y, 34);

        let (x2, y2) = clamp_bar_to_work_area((3835, 2080), (356, 40), (0, 0, 3840, 2088));
        assert!(x2 + 356 <= 3840 - 10);
        assert!(y2 + 40 <= 2088 - 10);

        let (x3, y3) = clamp_bar_to_work_area((-1915, 500), (356, 40), (-1920, 0, 1920, 1040));
        assert_eq!(x3, -1910);
        assert!((10..=1040).contains(&y3));
    }

    #[test]
    fn clamp_window_avoids_covering_cursor_on_1080p_150_dpi() {
        // 1080p work area (1920x1040), 540x480 logical card at 150% DPI = 810x720 physical
        let work = (0, 0, 1920, 1040);
        let win = (810, 720);

        // Cursor near middle-left (500, 520): neither below (520+24+720 > 1040) nor above (520-24-720 < 0) fits,
        // so card MUST be placed to the RIGHT of cursor without covering (500, 520)!
        let (x, y) = clamp_window_near_cursor_in_work_area((500, 520), win, work);
        assert!(x >= 500 + 24, "expected right placement x={x} >= 524");
        assert!(x + win.0 <= 1920 - 12);
        assert!(y >= 12 && y + win.1 <= 1040 - 12);

        // Cursor near middle-right (1400, 520): right doesn't fit, so card MUST be placed to the LEFT!
        let (x2, y2) = clamp_window_near_cursor_in_work_area((1400, 520), win, work);
        assert!(
            x2 + win.0 <= 1400 - 24,
            "expected left placement right edge {} <= 1376",
            x2 + win.0
        );
        assert!(x2 >= 12 && y2 >= 12 && y2 + win.1 <= 1040 - 12);

        // Cursor near top (960, 100): below fits cleanly
        let (_x3, y3) = clamp_window_near_cursor_in_work_area((960, 100), win, work);
        assert!(y3 >= 100 + 24);
    }

    #[test]
    fn mouse_mode_action_bar_ignores_digits_arrows_and_enter_but_allows_esc() {
        // Digits 1..5 must be ignored in mouse-selection mode
        for i in 0..5 {
            assert_eq!(
                resolve_bar_key_event(1 << (1 + i), false, Some(0)),
                BarKeyEvent::None,
                "digit {} must not fire in mouse mode",
                i + 1
            );
        }
        assert_eq!(
            resolve_bar_key_event(KEY_MASK_LEFT, false, Some(0)),
            BarKeyEvent::None
        );
        assert_eq!(
            resolve_bar_key_event(KEY_MASK_RIGHT, false, Some(0)),
            BarKeyEvent::None
        );
        assert_eq!(
            resolve_bar_key_event(KEY_MASK_RETURN, false, Some(0)),
            BarKeyEvent::None
        );
        // Esc always dismisses
        assert_eq!(
            resolve_bar_key_event(KEY_MASK_ESC, false, None),
            BarKeyEvent::Dismiss
        );
    }

    #[test]
    fn keyboard_mode_action_bar_supports_full_navigation_and_shortcuts() {
        assert_eq!(
            resolve_bar_key_event(KEY_MASK_ESC, true, Some(0)),
            BarKeyEvent::Dismiss
        );
        for i in 0..5 {
            assert_eq!(
                resolve_bar_key_event(1 << (1 + i), true, Some(0)),
                BarKeyEvent::TriggerAction(i)
            );
        }
        // Arrow navigation wraps around 0..5
        assert_eq!(
            resolve_bar_key_event(KEY_MASK_LEFT, true, Some(0)),
            BarKeyEvent::MoveFocus(4)
        );
        assert_eq!(
            resolve_bar_key_event(KEY_MASK_LEFT, true, Some(2)),
            BarKeyEvent::MoveFocus(1)
        );
        assert_eq!(
            resolve_bar_key_event(KEY_MASK_RIGHT, true, Some(4)),
            BarKeyEvent::MoveFocus(0)
        );
        assert_eq!(
            resolve_bar_key_event(KEY_MASK_RIGHT, true, Some(1)),
            BarKeyEvent::MoveFocus(2)
        );
        // Enter triggers currently focused item only
        assert_eq!(
            resolve_bar_key_event(KEY_MASK_RETURN, true, Some(3)),
            BarKeyEvent::TriggerAction(3)
        );
        assert_eq!(
            resolve_bar_key_event(KEY_MASK_RETURN, true, None),
            BarKeyEvent::None
        );
    }

    #[test]
    fn keyboard_mode_does_not_ghost_trigger_when_modifier_released_before_digit() {
        let mut prev = 0u16;
        // User holds Ctrl+1 (e.g. browser tab switch): mod_held = true, key '1' bit down.
        assert_eq!(
            step_bar_key_poll(1 << 1, &mut prev, true, true, Some(0)),
            BarKeyEvent::None
        );
        // User releases Ctrl 15ms BEFORE releasing '1': must NOT ghost-trigger Action 0!
        assert_eq!(
            step_bar_key_poll(1 << 1, &mut prev, false, true, Some(0)),
            BarKeyEvent::None
        );
        // User releases '1'
        assert_eq!(
            step_bar_key_poll(0, &mut prev, false, true, Some(0)),
            BarKeyEvent::None
        );
        // Clean press of '1' without modifiers MUST trigger Action 0
        assert_eq!(
            step_bar_key_poll(1 << 1, &mut prev, false, true, Some(0)),
            BarKeyEvent::TriggerAction(0)
        );
        // Esc still dismisses even while a modifier is held
        assert_eq!(
            step_bar_key_poll(KEY_MASK_ESC, &mut prev, true, true, Some(0)),
            BarKeyEvent::Dismiss
        );
    }

    #[cfg(windows)]
    #[test]
    fn action_bar_gdi_labels_fit_without_clipping_across_dpis() {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::RECT;
        use windows::Win32::Graphics::Gdi::{
            CreateCompatibleDC, CreateFontW, DeleteDC, DeleteObject, DrawTextW, GetDC, ReleaseDC,
            SelectObject, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH,
            DT_CALCRECT, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, FW_MEDIUM, OUT_DEFAULT_PRECIS,
        };

        let font_name: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
        unsafe {
            let screen_dc = GetDC(None);
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            for dpi in [96u32, 120, 144, 192] {
                let scale = |px: i32| ((px as f32) * (dpi as f32 / 96.0)).round() as i32;
                let hfont = CreateFontW(
                    -scale(13),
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

                for keyboard_nav in [false, true] {
                    let base_w = if keyboard_nav {
                        ACTION_BAR_BASE_WIDTH_KEYBOARD
                    } else {
                        ACTION_BAR_BASE_WIDTH_MOUSE
                    };
                    let width = scale(base_w);
                    let pad_x = scale(6);
                    let btn_w = (width - pad_x * 2) / 5;
                    let avail_label_w = btn_w
                        - scale(if keyboard_nav { 24 } else { 26 })
                        - scale(if keyboard_nav { 21 } else { 4 });

                    for action in ActionBarAction::ALL {
                        let mut label: Vec<u16> = action.label_zh().encode_utf16().collect();
                        let mut rc = RECT::default();
                        DrawTextW(
                            mem_dc,
                            &mut label,
                            &mut rc,
                            DT_CALCRECT | DT_LEFT | DT_SINGLELINE | DT_NOPREFIX,
                        );
                        let text_w = rc.right - rc.left;
                        assert!(
                            text_w <= avail_label_w,
                            "label {:?} (measured {}px) clips in {}px slot at DPI {} (keyboard_nav={})",
                            action.label_zh(),
                            text_w,
                            avail_label_w,
                            dpi,
                            keyboard_nav
                        );
                    }
                }

                SelectObject(mem_dc, old_font);
                let _ = DeleteObject(hfont.into());
            }
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);
        }
    }

    #[cfg(windows)]
    #[test]
    fn native_action_bar_distinguishes_mouse_and_keyboard_widths() {
        use std::time::{Duration, Instant};

        let bar = NativeActionBar::spawn(|_| {}).expect("spawn native action bar");

        bar.show_at(400, 300);
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && !bar.is_visible() {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(bar.is_visible(), "bar should be visible after show_at");
        let (ml, _, mr, _) = bar.window_rect().expect("mouse bar rect");
        let mouse_w = mr - ml;

        bar.show_at_keyboard(400, 300);
        let kb_deadline = Instant::now() + Duration::from_secs(2);
        let mut kb_w = mouse_w;
        while Instant::now() < kb_deadline {
            if let Some((kl, _, kr, _)) = bar.window_rect() {
                kb_w = kr - kl;
                if kb_w > mouse_w {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            kb_w > mouse_w,
            "keyboard mode width ({kb_w}) should exceed compact mouse mode width ({mouse_w}) to fit 1-5 shortcut badges"
        );

        bar.hide();
        let hide_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < hide_deadline && bar.is_visible() {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!bar.is_visible(), "bar should hide cleanly");
    }

    #[cfg(windows)]
    #[test]
    fn outside_deactivate_guard_ignores_child_focus_and_fires_on_external_window() {
        let _focus_guard = crate::WIN32_FOCUS_TEST_LOCK.lock();
        use std::sync::atomic::AtomicUsize;
        use windows::core::w;
        use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::Input::KeyboardAndMouse::{SetActiveWindow, SetFocus};
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, PeekMessageW,
            RegisterClassW, ShowWindow, TranslateMessage, MSG, PM_REMOVE, SW_SHOW,
            WINDOW_EX_STYLE, WNDCLASSW, WS_CHILD, WS_POPUP, WS_VISIBLE,
        };

        unsafe extern "system" fn dummy_proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        let deactivate_count = Arc::new(AtomicUsize::new(0));
        let count_cb = deactivate_count.clone();

        unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let class_name = w!("SnaplexDeactivateGuardTestClass");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(dummy_proc),
                hInstance: hinst.into(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let top = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                class_name,
                w!("Card"),
                WS_POPUP,
                -3000,
                -3000,
                200,
                160,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .expect("create top test window");

            // Child window simulating WebView2 Chrome_WidgetWin_0 inside top-level Tauri HWND
            let child = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                class_name,
                w!("WebViewChild"),
                WS_CHILD | WS_VISIBLE,
                0,
                0,
                200,
                160,
                Some(top),
                None,
                Some(hinst.into()),
                None,
            )
            .expect("create child test window");

            let other = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                class_name,
                w!("ExternalApp"),
                WS_POPUP,
                -2600,
                -3000,
                200,
                160,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .expect("create other test window");

            let drain = || {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            };

            let _ = ShowWindow(top, SW_SHOW);
            let _ = SetActiveWindow(top);
            let _ = SetFocus(Some(top));
            drain();

            attach_outside_deactivate_guard(top.0 as isize, move || {
                count_cb.fetch_add(1, Ordering::SeqCst);
            })
            .expect("attach outside deactivate guard");

            // 1. Moving keyboard focus from top-level HWND to its child HWND (WebView2 click!)
            // MUST NOT trigger deactivation!
            let _ = SetFocus(Some(child));
            drain();
            assert_eq!(
                deactivate_count.load(Ordering::SeqCst),
                0,
                "focusing child HWND (WebView2) must NEVER trigger outside deactivate guard"
            );

            // 2. Activating an independent external window while focus is on the child HWND
            // MUST trigger deactivation cleanly!
            let _ = ShowWindow(other, SW_SHOW);
            let _ = SetActiveWindow(other);
            drain();
            assert!(
                deactivate_count.load(Ordering::SeqCst) >= 1,
                "activating an external window while child has focus MUST trigger deactivate guard"
            );

            let _ = DestroyWindow(other);
            let _ = DestroyWindow(top);
            drain();
        }
    }

    #[cfg(windows)]
    #[test]
    fn cloaked_overlay_window_cloaks_clickthrough_then_reveals_cleanly() {
        let _focus_guard = crate::WIN32_FOCUS_TEST_LOCK.lock();
        use std::mem::size_of;
        use windows::core::w;
        use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
        use windows::Win32::Graphics::Dwm::{
            DwmGetWindowAttribute, DwmIsCompositionEnabled, DWMWA_CLOAKED,
        };
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, GetWindowRect,
            IsWindowVisible, RegisterClassW, GWL_EXSTYLE, WNDCLASSW, WS_EX_TOOLWINDOW,
            WS_EX_TRANSPARENT, WS_POPUP,
        };

        unsafe extern "system" fn dummy_proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let class_name = w!("SnaplexOverlayCloakTestClass");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(dummy_proc),
                hInstance: hinst.into(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class_name,
                w!("OverlayTest"),
                WS_POPUP,
                0,
                0,
                100,
                100,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .expect("create overlay test window");

            let cloaked = prepare_cloaked_overlay_window(hwnd.0 as isize, 10, 20, 320, 240);
            let mut rc = RECT::default();
            GetWindowRect(hwnd, &mut rc).expect("window rect");
            assert_eq!((rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top), (10, 20, 320, 240));

            let dwm_enabled = DwmIsCompositionEnabled().map(|b| b.as_bool()).unwrap_or(false);
            if dwm_enabled {
                assert!(
                    cloaked,
                    "DWMWA_CLOAK must succeed on desktop Windows with DWM composition enabled"
                );
            }
            if cloaked {
                assert!(
                    IsWindowVisible(hwnd).as_bool(),
                    "cloaked overlay must be WS_VISIBLE so WebView2 compositor renders eagerly"
                );
                let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
                assert_ne!(
                    ex & WS_EX_TRANSPARENT.0,
                    0,
                    "cloaked overlay must be click-through while loading"
                );
                let mut cloak_state: u32 = 0;
                let got = DwmGetWindowAttribute(
                    hwnd,
                    DWMWA_CLOAKED,
                    &mut cloak_state as *mut _ as *mut _,
                    size_of::<u32>() as u32,
                );
                assert!(got.is_ok() && cloak_state != 0, "DWMWA_CLOAKED should be non-zero");
            }

            reveal_overlay_window(hwnd.0 as isize, 10, 20, 320, 240);
            assert!(IsWindowVisible(hwnd).as_bool(), "revealed overlay must be visible");
            let ex_after = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            assert_eq!(
                ex_after & WS_EX_TRANSPARENT.0,
                0,
                "revealed overlay must restore mouse hit-testing"
            );
            if cloaked {
                let mut cloak_state: u32 = 1;
                let got = DwmGetWindowAttribute(
                    hwnd,
                    DWMWA_CLOAKED,
                    &mut cloak_state as *mut _ as *mut _,
                    size_of::<u32>() as u32,
                );
                assert!(got.is_ok() && cloak_state == 0, "DWMWA_CLOAKED must be 0 after reveal");
            }

            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    fn single_instance_guard_blocks_duplicate_until_dropped() {
        let name = format!("Local\\SnaplexTestMutex_{}", uuid::Uuid::new_v4());
        let first = SingleInstanceGuard::try_acquire(&name);
        assert!(first.is_some(), "first mutex acquisition must succeed");
        assert!(
            SingleInstanceGuard::try_acquire(&name).is_none(),
            "second mutex acquisition while first is alive must fail"
        );
        drop(first);
        let third = SingleInstanceGuard::try_acquire(&name);
        assert!(
            third.is_some(),
            "acquisition after first guard drops must succeed again"
        );
    }
}
