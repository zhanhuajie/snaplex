//! Pure-Rust Win32 native screenshot capture overlay.
//! Renders `CapturedFrame.bgra` directly via double-buffered GDI `CreateDIBSection` + `BitBlt`
//! on a dedicated Win32 message-loop thread — eliminating WebView2 creation deadlocks
//! (`wait_with_pump`), 800-1200ms Chromium decode lag, and black-screen flashes.

use crate::capture::CapturedFrame;
use crate::models::{PhysicalRect, Result, SnaplexError};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayMode {
    Normal,
    SilentOcr,
    Translate,
}

impl OverlayMode {
    pub fn from_str_lossy(mode: &str) -> Self {
        match mode.trim().to_ascii_lowercase().as_str() {
            "silent_ocr" | "ocr" => Self::SilentOcr,
            "translate" => Self::Translate,
            _ => Self::Normal,
        }
    }

    pub fn primary_action(self) -> OverlayAction {
        match self {
            Self::Normal => OverlayAction::Copy,
            Self::SilentOcr => OverlayAction::OcrCopy,
            Self::Translate => OverlayAction::Translate,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayAction {
    Copy,
    OcrCopy,
    Translate,
}

#[derive(Debug, Clone)]
pub enum OverlayEvent {
    Action {
        frame_id: String,
        action: OverlayAction,
        rect: PhysicalRect,
    },
    Cancel {
        frame_id: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeHandle {
    N,
    S,
    E,
    W,
    Nw,
    Ne,
    Sw,
    Se,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayHit {
    Toolbar(usize),
    Handle(ResizeHandle),
    Interior,
    Outside,
}

/// Dim a BGRA buffer to ~52% luminance in-place into `dst` with opaque alpha (`255`).
pub fn dim_bgra_into(src: &[u8], dst: &mut [u8]) {
    debug_assert_eq!(src.len(), dst.len());
    for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
        d[0] = ((s[0] as u16 * 133) >> 8) as u8;
        d[1] = ((s[1] as u16 * 133) >> 8) as u8;
        d[2] = ((s[2] as u16 * 133) >> 8) as u8;
        d[3] = 255;
    }
}

/// Clamp and normalize two corners into a non-negative `PhysicalRect` within `[0..max_w, 0..max_h]`.
pub fn normalize_rect(
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    max_w: u32,
    max_h: u32,
) -> PhysicalRect {
    let mw = max_w as i32;
    let mh = max_h as i32;
    let lx0 = x0.min(x1).clamp(0, mw);
    let ly0 = y0.min(y1).clamp(0, mh);
    let lx1 = x0.max(x1).clamp(0, mw);
    let ly1 = y0.max(y1).clamp(0, mh);
    PhysicalRect {
        x: lx0,
        y: ly0,
        width: (lx1 - lx0).max(0) as u32,
        height: (ly1 - ly0).max(0) as u32,
    }
}

/// Hit-test a local point against a selection rect's 8 handles, 4 border edges, and interior.
pub fn hit_test_selection(
    px: i32,
    py: i32,
    sel: PhysicalRect,
    handle_radius: i32,
    edge_band: i32,
) -> OverlayHit {
    let x0 = sel.x;
    let y0 = sel.y;
    let x1 = sel.x.saturating_add(sel.width as i32);
    let y1 = sel.y.saturating_add(sel.height as i32);
    let xm = (x0 + x1) / 2;
    let ym = (y0 + y1) / 2;

    let handles = [
        (ResizeHandle::Nw, x0, y0),
        (ResizeHandle::Ne, x1, y0),
        (ResizeHandle::Sw, x0, y1),
        (ResizeHandle::Se, x1, y1),
        (ResizeHandle::N, xm, y0),
        (ResizeHandle::S, xm, y1),
        (ResizeHandle::W, x0, ym),
        (ResizeHandle::E, x1, ym),
    ];

    let r = handle_radius.max(4);
    for (handle, hx, hy) in handles {
        if (px - hx).abs() <= r && (py - hy).abs() <= r {
            return OverlayHit::Handle(handle);
        }
    }

    let b = edge_band.max(2);
    let within_x = px >= x0 - b && px <= x1 + b;
    let within_y = py >= y0 - b && py <= y1 + b;
    if within_x && within_y {
        let near_l = (px - x0).abs() <= b;
        let near_r = (px - x1).abs() <= b;
        let near_t = (py - y0).abs() <= b;
        let near_b = (py - y1).abs() <= b;
        if near_t && near_l {
            return OverlayHit::Handle(ResizeHandle::Nw);
        }
        if near_t && near_r {
            return OverlayHit::Handle(ResizeHandle::Ne);
        }
        if near_b && near_l {
            return OverlayHit::Handle(ResizeHandle::Sw);
        }
        if near_b && near_r {
            return OverlayHit::Handle(ResizeHandle::Se);
        }
        if near_t {
            return OverlayHit::Handle(ResizeHandle::N);
        }
        if near_b {
            return OverlayHit::Handle(ResizeHandle::S);
        }
        if near_l {
            return OverlayHit::Handle(ResizeHandle::W);
        }
        if near_r {
            return OverlayHit::Handle(ResizeHandle::E);
        }
    }

    if px >= x0 && px <= x1 && py >= y0 && py <= y1 {
        OverlayHit::Interior
    } else {
        OverlayHit::Outside
    }
}

/// Apply a resize delta from an anchor rect along `handle`, clamping to `[0..max_w, 0..max_h]`
/// and enforcing a minimum 4×4 selection size.
pub fn apply_resize(
    anchor: PhysicalRect,
    handle: ResizeHandle,
    dx: i32,
    dy: i32,
    max_w: u32,
    max_h: u32,
) -> PhysicalRect {
    let mut x0 = anchor.x;
    let mut y0 = anchor.y;
    let mut x1 = anchor.x.saturating_add(anchor.width as i32);
    let mut y1 = anchor.y.saturating_add(anchor.height as i32);

    match handle {
        ResizeHandle::N => y0 = y0.saturating_add(dy),
        ResizeHandle::S => y1 = y1.saturating_add(dy),
        ResizeHandle::W => x0 = x0.saturating_add(dx),
        ResizeHandle::E => x1 = x1.saturating_add(dx),
        ResizeHandle::Nw => {
            x0 = x0.saturating_add(dx);
            y0 = y0.saturating_add(dy);
        }
        ResizeHandle::Ne => {
            x1 = x1.saturating_add(dx);
            y0 = y0.saturating_add(dy);
        }
        ResizeHandle::Sw => {
            x0 = x0.saturating_add(dx);
            y1 = y1.saturating_add(dy);
        }
        ResizeHandle::Se => {
            x1 = x1.saturating_add(dx);
            y1 = y1.saturating_add(dy);
        }
    }

    let mut rect = normalize_rect(x0, y0, x1, y1, max_w, max_h);
    let mw = max_w as i32;
    let mh = max_h as i32;
    if rect.width < 4 {
        let target_w = 4.min(max_w);
        rect.width = target_w;
        if rect.x + target_w as i32 > mw {
            rect.x = (mw - target_w as i32).max(0);
        }
    }
    if rect.height < 4 {
        let target_h = 4.min(max_h);
        rect.height = target_h;
        if rect.y + target_h as i32 > mh {
            rect.y = (mh - target_h as i32).max(0);
        }
    }
    rect
}

/// Compute clamped `(left, top, right, bottom)` coordinates for the floating toolbar on a monitor.
/// Prefers below right-aligned -> above right-aligned -> inside bottom-right.
pub fn compute_toolbar_rect(
    sel: PhysicalRect,
    bar_w: i32,
    bar_h: i32,
    monitor_local: (i32, i32, i32, i32),
    gap: i32,
) -> (i32, i32, i32, i32) {
    let (mx, my, mw, mh) = monitor_local;
    let margin = 8;
    let min_x = mx + margin;
    let max_x = (mx + mw - bar_w - margin).max(min_x);
    let min_y = my + margin;
    let max_y = (my + mh - bar_h - margin).max(min_y);

    let sel_r = sel.x.saturating_add(sel.width as i32);
    let sel_b = sel.y.saturating_add(sel.height as i32);

    let x = (sel_r - bar_w).clamp(min_x, max_x);
    let below_y = sel_b + gap;
    let y = if below_y + bar_h + margin <= my + mh {
        below_y
    } else {
        let above_y = sel.y - bar_h - gap;
        if above_y >= min_y {
            above_y
        } else {
            (sel_b - bar_h - gap).clamp(min_y, max_y)
        }
    };
    (x, y, x + bar_w, y + bar_h)
}

/// Compute clamped top-left `(x, y)` for the live magnifier box relative to cursor & monitor.
pub fn compute_magnifier_rect(
    cursor_x: i32,
    cursor_y: i32,
    box_w: i32,
    box_h: i32,
    monitor_local: (i32, i32, i32, i32),
    offset: i32,
) -> (i32, i32) {
    let (mx, my, mw, mh) = monitor_local;
    let margin = 10;
    let min_x = mx + margin;
    let max_x = (mx + mw - box_w - margin).max(min_x);
    let min_y = my + margin;
    let max_y = (my + mh - box_h - margin).max(min_y);

    let mut x = cursor_x + offset;
    if x + box_w + margin > mx + mw {
        x = cursor_x - box_w - offset;
    }
    let mut y = cursor_y + offset;
    if y + box_h + margin > my + mh {
        y = cursor_y - box_h - offset;
    }
    (x.clamp(min_x, max_x), y.clamp(min_y, max_y))
}

/// Check whether `rect` intersects a monitor and return that monitor's local bounds `(x, y, w, h)`.
fn monitor_local_for_point(
    frame: &CapturedFrame,
    px: i32,
    py: i32,
) -> (i32, i32, i32, i32, f32) {
    let abs_x = frame.bounds.x.saturating_add(px);
    let abs_y = frame.bounds.y.saturating_add(py);
    if let Some(d) = frame.displays.iter().filter(|d| !d.is_virtual).find(|d| {
        abs_x >= d.x
            && abs_x < d.x.saturating_add(d.width as i32)
            && abs_y >= d.y
            && abs_y < d.y.saturating_add(d.height as i32)
    }) {
        return (
            d.x - frame.bounds.x,
            d.y - frame.bounds.y,
            d.width as i32,
            d.height as i32,
            d.scale_factor.max(1.0),
        );
    }
    (
        0,
        0,
        frame.width as i32,
        frame.height as i32,
        frame.primary_scale.max(1.0),
    )
}

#[cfg(windows)]
const WM_APP_SHOW_OVERLAY: u32 = 0x8000 + 301;
#[cfg(windows)]
const WM_APP_HIDE_OVERLAY: u32 = 0x8000 + 302;
#[cfg(windows)]
const WM_APP_QUIT_OVERLAY: u32 = 0x8000 + 303;
#[cfg(windows)]
const OVERLAY_ESC_TIMER_ID: usize = 0x534E_0003;

#[cfg(windows)]
const TOOLBAR_LABELS: [&str; 4] = ["复制", "识别文本", "翻译", "取消"];

#[cfg(windows)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragKind {
    None,
    Create {
        start_x: i32,
        start_y: i32,
    },
    Move {
        anchor: PhysicalRect,
        start_x: i32,
        start_y: i32,
    },
    Resize {
        handle: ResizeHandle,
        anchor: PhysicalRect,
        start_x: i32,
        start_y: i32,
    },
    Toolbar {
        btn_idx: usize,
    },
}

#[cfg(windows)]
type PendingOverlayFrame = Arc<Mutex<Option<(Arc<CapturedFrame>, OverlayMode)>>>;

#[cfg(windows)]
struct ToolbarLayout {
    bar: (i32, i32, i32, i32),
    buttons: [(i32, i32, i32, i32); 4],
    scale: f32,
}

#[cfg(windows)]
struct PillStyle {
    radius: i32,
    fill: windows::Win32::Foundation::COLORREF,
    border: windows::Win32::Foundation::COLORREF,
    text_color: windows::Win32::Foundation::COLORREF,
    font: windows::Win32::Graphics::Gdi::HFONT,
}

/// Pure-Rust Win32 native screenshot overlay window running on its own UI thread.
/// Completely bypasses WebView2 so screenshot capture never freezes or flashes black.
#[cfg(windows)]
pub struct NativeOverlay {
    hwnd_raw: isize,
    pending: PendingOverlayFrame,
    visible: Arc<AtomicBool>,
    thread_handle: Option<JoinHandle<()>>,
}

#[cfg(windows)]
struct OverlayWindowState {
    pending: PendingOverlayFrame,
    visible: Arc<AtomicBool>,
    on_event: Arc<dyn Fn(OverlayEvent) + Send + Sync>,
    frame: Option<Arc<CapturedFrame>>,
    mode: OverlayMode,
    selection: Option<PhysicalRect>,
    drag: DragKind,
    hovered_btn: Option<usize>,
    pressed_btn: Option<usize>,
    cursor_local: (i32, i32),
    has_mouse_moved: bool,
    prev_esc_down: bool,
    bright_dc: windows::Win32::Graphics::Gdi::HDC,
    bright_bmp: windows::Win32::Graphics::Gdi::HBITMAP,
    bright_old: windows::Win32::Graphics::Gdi::HGDIOBJ,
    dim_dc: windows::Win32::Graphics::Gdi::HDC,
    dim_bmp: windows::Win32::Graphics::Gdi::HBITMAP,
    dim_old: windows::Win32::Graphics::Gdi::HGDIOBJ,
    back_dc: windows::Win32::Graphics::Gdi::HDC,
    back_bmp: windows::Win32::Graphics::Gdi::HBITMAP,
    back_old: windows::Win32::Graphics::Gdi::HGDIOBJ,
}

#[cfg(windows)]
impl OverlayWindowState {
    fn scale_at(&self, px: i32, py: i32) -> f32 {
        self.frame
            .as_ref()
            .map(|f| monitor_local_for_point(f, px, py).4)
            .unwrap_or(1.0)
    }

    fn toolbar_layout(&self) -> Option<ToolbarLayout> {
        let frame = self.frame.as_ref()?;
        let sel = self.selection?;
        if self.mode != OverlayMode::Normal || self.drag != DragKind::None {
            return None;
        }
        let cx = sel.x.saturating_add((sel.width / 2) as i32);
        let cy = sel.y.saturating_add((sel.height / 2) as i32);
        let (mx, my, mw, mh, scale) = monitor_local_for_point(frame, cx, cy);
        let sc = |v: f32| (v * scale).round() as i32;
        let pad_x = sc(6.0);
        let pad_y = sc(4.0);
        let gap_btn = sc(2.0);
        let widths = [sc(68.0), sc(92.0), sc(68.0), sc(64.0)];
        let bar_w = pad_x * 2 + widths.iter().sum::<i32>() + gap_btn * 3;
        let bar_h = sc(38.0);
        let bar = compute_toolbar_rect(sel, bar_w, bar_h, (mx, my, mw, mh), sc(8.0));
        let mut buttons = [(0, 0, 0, 0); 4];
        let mut x = bar.0 + pad_x;
        let top = bar.1 + pad_y;
        let bot = bar.3 - pad_y;
        for (i, w) in widths.into_iter().enumerate() {
            buttons[i] = (x, top, x + w, bot);
            x += w + gap_btn;
        }
        Some(ToolbarLayout {
            bar,
            buttons,
            scale,
        })
    }

    fn hit_test_point(&self, px: i32, py: i32) -> OverlayHit {
        if let Some(layout) = self.toolbar_layout() {
            for (idx, (l, t, r, b)) in layout.buttons.into_iter().enumerate() {
                if px >= l && px < r && py >= t && py < b {
                    return OverlayHit::Toolbar(idx);
                }
            }
        }
        if let Some(sel) = self.selection {
            let scale = self.scale_at(px, py);
            let hr = (10.0 * scale).round() as i32;
            let eb = (6.0 * scale).round() as i32;
            return hit_test_selection(px, py, sel, hr, eb);
        }
        OverlayHit::Outside
    }

    unsafe fn release_gdi_buffers(&mut self) {
        use windows::Win32::Graphics::Gdi::{DeleteDC, DeleteObject, SelectObject};
        if !self.bright_dc.is_invalid() {
            if !self.bright_old.is_invalid() {
                let _ = SelectObject(self.bright_dc, self.bright_old);
                self.bright_old = Default::default();
            }
            if !self.bright_bmp.is_invalid() {
                let _ = DeleteObject(self.bright_bmp.into());
                self.bright_bmp = Default::default();
            }
            let _ = DeleteDC(self.bright_dc);
            self.bright_dc = Default::default();
        }
        if !self.dim_dc.is_invalid() {
            if !self.dim_old.is_invalid() {
                let _ = SelectObject(self.dim_dc, self.dim_old);
                self.dim_old = Default::default();
            }
            if !self.dim_bmp.is_invalid() {
                let _ = DeleteObject(self.dim_bmp.into());
                self.dim_bmp = Default::default();
            }
            let _ = DeleteDC(self.dim_dc);
            self.dim_dc = Default::default();
        }
        if !self.back_dc.is_invalid() {
            if !self.back_old.is_invalid() {
                let _ = SelectObject(self.back_dc, self.back_old);
                self.back_old = Default::default();
            }
            if !self.back_bmp.is_invalid() {
                let _ = DeleteObject(self.back_bmp.into());
                self.back_bmp = Default::default();
            }
            let _ = DeleteDC(self.back_dc);
            self.back_dc = Default::default();
        }
    }

    unsafe fn load_frame_gdi_buffers(&mut self, frame: &CapturedFrame) -> bool {
        use std::ffi::c_void;
        use std::mem::size_of;
        use windows::Win32::Graphics::Gdi::{
            CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, GetDC, ReleaseDC,
            SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        };

        self.release_gdi_buffers();
        let w = frame.width as i32;
        let h = frame.height as i32;
        if w <= 0 || h <= 0 {
            return false;
        }
        let expected_len = (w as usize)
            .checked_mul(h as usize)
            .and_then(|n| n.checked_mul(4))
            .unwrap_or(0);
        if expected_len == 0 || frame.bgra.len() < expected_len {
            return false;
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down DIB matches CapturedFrame row order
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let screen_dc = GetDC(None);
        let mut bright_bits: *mut c_void = std::ptr::null_mut();
        let mut dim_bits: *mut c_void = std::ptr::null_mut();

        let bright_bmp =
            CreateDIBSection(Some(screen_dc), &bmi, DIB_RGB_COLORS, &mut bright_bits, None, 0);
        let dim_bmp =
            CreateDIBSection(Some(screen_dc), &bmi, DIB_RGB_COLORS, &mut dim_bits, None, 0);

        let Ok(bright_bmp) = bright_bmp else {
            ReleaseDC(None, screen_dc);
            return false;
        };
        let Ok(dim_bmp) = dim_bmp else {
            let _ = windows::Win32::Graphics::Gdi::DeleteObject(bright_bmp.into());
            ReleaseDC(None, screen_dc);
            return false;
        };

        if bright_bits.is_null() || dim_bits.is_null() {
            let _ = windows::Win32::Graphics::Gdi::DeleteObject(bright_bmp.into());
            let _ = windows::Win32::Graphics::Gdi::DeleteObject(dim_bmp.into());
            ReleaseDC(None, screen_dc);
            return false;
        }

        std::ptr::copy_nonoverlapping(frame.bgra.as_ptr(), bright_bits as *mut u8, expected_len);
        let dim_slice = std::slice::from_raw_parts_mut(dim_bits as *mut u8, expected_len);
        dim_bgra_into(&frame.bgra[..expected_len], dim_slice);

        let bright_dc = CreateCompatibleDC(Some(screen_dc));
        let dim_dc = CreateCompatibleDC(Some(screen_dc));
        let back_dc = CreateCompatibleDC(Some(screen_dc));
        let back_bmp = CreateCompatibleBitmap(screen_dc, w, h);
        ReleaseDC(None, screen_dc);

        if bright_dc.is_invalid()
            || dim_dc.is_invalid()
            || back_dc.is_invalid()
            || back_bmp.is_invalid()
        {
            if !bright_dc.is_invalid() {
                let _ = windows::Win32::Graphics::Gdi::DeleteDC(bright_dc);
            }
            if !dim_dc.is_invalid() {
                let _ = windows::Win32::Graphics::Gdi::DeleteDC(dim_dc);
            }
            if !back_dc.is_invalid() {
                let _ = windows::Win32::Graphics::Gdi::DeleteDC(back_dc);
            }
            if !back_bmp.is_invalid() {
                let _ = windows::Win32::Graphics::Gdi::DeleteObject(back_bmp.into());
            }
            let _ = windows::Win32::Graphics::Gdi::DeleteObject(bright_bmp.into());
            let _ = windows::Win32::Graphics::Gdi::DeleteObject(dim_bmp.into());
            return false;
        }

        self.bright_old = SelectObject(bright_dc, bright_bmp.into());
        self.dim_old = SelectObject(dim_dc, dim_bmp.into());
        self.back_old = SelectObject(back_dc, back_bmp.into());
        self.bright_dc = bright_dc;
        self.bright_bmp = bright_bmp;
        self.dim_dc = dim_dc;
        self.dim_bmp = dim_bmp;
        self.back_dc = back_dc;
        self.back_bmp = back_bmp;
        true
    }
}

#[cfg(windows)]
unsafe fn create_ui_font(px_size: i32, bold: bool) -> windows::Win32::Graphics::Gdi::HFONT {
    use windows::core::PCWSTR;
    use windows::Win32::Graphics::Gdi::{
        CreateFontW, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH,
        FW_MEDIUM, FW_SEMIBOLD, OUT_DEFAULT_PRECIS,
    };
    let name: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
    let weight = if bold { FW_SEMIBOLD.0 } else { FW_MEDIUM.0 } as i32;
    CreateFontW(
        -px_size.max(8),
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        DEFAULT_CHARSET,
        OUT_DEFAULT_PRECIS,
        CLIP_DEFAULT_PRECIS,
        CLEARTYPE_QUALITY,
        DEFAULT_PITCH.0 as u32,
        PCWSTR(name.as_ptr()),
    )
}

#[cfg(windows)]
unsafe fn draw_pill_text(
    dc: windows::Win32::Graphics::Gdi::HDC,
    rect: (i32, i32, i32, i32),
    style: &PillStyle,
    text: &str,
) {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Gdi::{
        CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, RoundRect, SelectObject, SetBkMode,
        SetTextColor, DT_CENTER, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, PS_SOLID, TRANSPARENT,
    };
    let (x, y, w, h) = rect;
    let brush = CreateSolidBrush(style.fill);
    let pen = CreatePen(PS_SOLID, 1, style.border);
    let old_b = SelectObject(dc, brush.into());
    let old_p = SelectObject(dc, pen.into());
    let _ = RoundRect(dc, x, y, x + w, y + h, style.radius, style.radius);
    SelectObject(dc, old_b);
    SelectObject(dc, old_p);
    let _ = DeleteObject(brush.into());
    let _ = DeleteObject(pen.into());

    let old_f = SelectObject(dc, style.font.into());
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, style.text_color);
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    let mut rc = RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    };
    let _ = DrawTextW(
        dc,
        &mut wide,
        &mut rc,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    SelectObject(dc, old_f);
}

#[cfg(windows)]
unsafe fn measure_text_width(dc: windows::Win32::Graphics::Gdi::HDC, font: windows::Win32::Graphics::Gdi::HFONT, text: &str) -> i32 {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Gdi::{DrawTextW, SelectObject, DT_CALCRECT, DT_NOPREFIX, DT_SINGLELINE};
    let old_f = SelectObject(dc, font.into());
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    let mut rc = RECT::default();
    let _ = DrawTextW(dc, &mut wide, &mut rc, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
    SelectObject(dc, old_f);
    (rc.right - rc.left).max(0)
}

#[cfg(windows)]
unsafe fn draw_toolbar_icon(
    dc: windows::Win32::Graphics::Gdi::HDC,
    idx: usize,
    cx: i32,
    cy: i32,
    half: i32,
    color: windows::Win32::Foundation::COLORREF,
    stroke_w: i32,
) {
    use windows::Win32::Graphics::Gdi::{
        CreatePen, DeleteObject, Ellipse, GetStockObject, LineTo, MoveToEx, Rectangle,
        SelectObject, NULL_BRUSH, PS_SOLID,
    };
    let pen = CreatePen(PS_SOLID, stroke_w.max(1), color);
    let old_pen = SelectObject(dc, pen.into());
    let old_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
    let s = half.max(4);
    let d2 = (s / 3).max(1);
    match idx {
        // Copy: overlapping rectangles
        0 => {
            let _ = Rectangle(dc, cx - s, cy - s + d2, cx + s - d2, cy + s);
            let _ = MoveToEx(dc, cx - s + d2 + 1, cy - s + d2, None);
            let _ = LineTo(dc, cx - s + d2 + 1, cy - s);
            let _ = LineTo(dc, cx + s, cy - s);
            let _ = LineTo(dc, cx + s, cy + s - d2 - 1);
            let _ = LineTo(dc, cx + s - d2, cy + s - d2 - 1);
        }
        // OCR: scan frame corners + center line
        1 => {
            let c = (s * 2) / 3;
            let _ = MoveToEx(dc, cx - s, cy - s + c, None);
            let _ = LineTo(dc, cx - s, cy - s);
            let _ = LineTo(dc, cx - s + c, cy - s);
            let _ = MoveToEx(dc, cx + s - c, cy - s, None);
            let _ = LineTo(dc, cx + s, cy - s);
            let _ = LineTo(dc, cx + s, cy - s + c);
            let _ = MoveToEx(dc, cx - s, cy + s - c, None);
            let _ = LineTo(dc, cx - s, cy + s);
            let _ = LineTo(dc, cx - s + c, cy + s);
            let _ = MoveToEx(dc, cx + s - c, cy + s, None);
            let _ = LineTo(dc, cx + s, cy + s);
            let _ = LineTo(dc, cx + s, cy + s - c);
            let _ = MoveToEx(dc, cx - s + d2, cy, None);
            let _ = LineTo(dc, cx + s - d2, cy);
        }
        // Translate: globe
        2 => {
            let _ = Ellipse(dc, cx - s, cy - s, cx + s, cy + s);
            let _ = MoveToEx(dc, cx - s + 1, cy, None);
            let _ = LineTo(dc, cx + s - 1, cy);
            let _ = MoveToEx(dc, cx, cy - s + 1, None);
            let _ = LineTo(dc, cx, cy + s - 1);
        }
        // Cancel: X mark
        _ => {
            let k = (s * 4) / 5;
            let _ = MoveToEx(dc, cx - k, cy - k, None);
            let _ = LineTo(dc, cx + k, cy + k);
            let _ = MoveToEx(dc, cx + k, cy - k, None);
            let _ = LineTo(dc, cx - k, cy + k);
        }
    }
    SelectObject(dc, old_brush);
    SelectObject(dc, old_pen);
    let _ = DeleteObject(pen.into());
}

#[cfg(windows)]
unsafe fn paint_overlay(hwnd: windows::Win32::Foundation::HWND, st: &OverlayWindowState) {
    use windows::Win32::Foundation::{COLORREF, RECT};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, BitBlt, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint,
        GetStockObject, LineTo, MoveToEx, Rectangle, RoundRect, SelectObject, SetBkMode,
        SetStretchBltMode, SetTextColor, StretchBlt, COLORONCOLOR, DT_CENTER, DT_LEFT,
        DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, NULL_BRUSH, PAINTSTRUCT, PS_SOLID, SRCCOPY,
        TRANSPARENT,
    };

    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let Some(frame) = st.frame.as_ref() else {
        let _ = EndPaint(hwnd, &ps);
        return;
    };
    if st.back_dc.is_invalid() || st.dim_dc.is_invalid() || st.bright_dc.is_invalid() {
        let _ = EndPaint(hwnd, &ps);
        return;
    }

    let fw = frame.width as i32;
    let fh = frame.height as i32;
    let back = st.back_dc;

    // 1. Full dimmed virtual desktop backdrop
    let _ = BitBlt(back, 0, 0, fw, fh, Some(st.dim_dc), 0, 0, SRCCOPY);

    // Accent & neutral palette (COLORREF = 0x00BBGGRR)
    let sky_400 = COLORREF(0x00F8_BD38); // #38BDF8
    let sky_600 = COLORREF(0x00C7_8402); // #0284C7
    let sky_700 = COLORREF(0x00A1_6903); // #0369A1
    let dark_bg = COLORREF(0x001E_140F); // #0F141E
    let dark_hover = COLORREF(0x003B_291E); // #1E293B
    let dark_press = COLORREF(0x004A_3528); // #28354A
    let dark_border = COLORREF(0x0048_352B); // #2B3548
    let danger = COLORREF(0x0026_26DC); // #DC2626
    let danger_press = COLORREF(0x001C_1CB9); // #B91C1C
    let white = COLORREF(0x00FF_FFFF);
    let text_light = COLORREF(0x00FC_FAF8); // #F8FAFC
    let text_muted = COLORREF(0x00B8_A394); // #94A3B8

    // 2. Selection cutout + crisp sky-blue frame + 8 handles + size pill + toolbar
    if let Some(sel) = st.selection {
        let sx = sel.x;
        let sy = sel.y;
        let sw = sel.width as i32;
        let sh = sel.height as i32;
        if sw > 0 && sh > 0 {
            let _ = BitBlt(back, sx, sy, sw, sh, Some(st.bright_dc), sx, sy, SRCCOPY);
        }

        let scale = st.scale_at(sx + sw / 2, sy + sh / 2);
        let sc = |v: f32| (v * scale).round() as i32;

        // Selection border (2px sky-400)
        let border_pen = CreatePen(PS_SOLID, sc(2.0).max(2), sky_400);
        let old_p = SelectObject(back, border_pen.into());
        let old_b = SelectObject(back, GetStockObject(NULL_BRUSH));
        let _ = Rectangle(back, sx, sy, sx + sw, sy + sh);
        SelectObject(back, old_b);
        SelectObject(back, old_p);
        let _ = DeleteObject(border_pen.into());

        // 8 resize handles (white fill + sky-blue border) when selection is non-trivial
        if sw >= 16 && sh >= 16 {
            let hs = sc(4.0).max(4);
            let h_brush = CreateSolidBrush(white);
            let h_pen = CreatePen(PS_SOLID, sc(1.5).max(1), sky_600);
            let ob = SelectObject(back, h_brush.into());
            let op = SelectObject(back, h_pen.into());
            let xm = sx + sw / 2;
            let ym = sy + sh / 2;
            let pts = [
                (sx, sy),
                (sx + sw, sy),
                (sx, sy + sh),
                (sx + sw, sy + sh),
                (xm, sy),
                (xm, sy + sh),
                (sx, ym),
                (sx + sw, ym),
            ];
            for (hx, hy) in pts {
                let _ = Rectangle(back, hx - hs, hy - hs, hx + hs, hy + hs);
            }
            SelectObject(back, ob);
            SelectObject(back, op);
            let _ = DeleteObject(h_brush.into());
            let _ = DeleteObject(h_pen.into());
        }

        // Dimension badge above top-left corner of selection
        let badge_font = create_ui_font(sc(12.0), true);
        let dim_text = format!("{} × {} px", sel.width, sel.height);
        let tw = measure_text_width(back, badge_font, &dim_text);
        let bw = tw + sc(16.0);
        let bh = sc(24.0);
        let (mx, my, mw, mh, _) = monitor_local_for_point(frame, sx, sy);
        let bx = sx.clamp(mx + 6, (mx + mw - bw - 6).max(mx + 6));
        let by = if sy - bh - sc(6.0) >= my + 6 {
            sy - bh - sc(6.0)
        } else {
            (sy + sc(6.0)).clamp(my + 6, (my + mh - bh - 6).max(my + 6))
        };
        draw_pill_text(
            back,
            (bx, by, bw, bh),
            &PillStyle {
                radius: sc(6.0),
                fill: dark_bg,
                border: dark_border,
                text_color: text_light,
                font: badge_font,
            },
            &dim_text,
        );
        let _ = DeleteObject(badge_font.into());

        // Floating 4-button action toolbar (Normal mode, idle selection)
        if let Some(layout) = st.toolbar_layout() {
            let (bar, btns, t_scale) = (layout.bar, layout.buttons, layout.scale);
            let tsc = |v: f32| (v * t_scale).round() as i32;
            let bar_brush = CreateSolidBrush(dark_bg);
            let bar_pen = CreatePen(PS_SOLID, 1, dark_border);
            let ob = SelectObject(back, bar_brush.into());
            let op = SelectObject(back, bar_pen.into());
            let _ = RoundRect(back, bar.0, bar.1, bar.2, bar.3, tsc(10.0), tsc(10.0));
            SelectObject(back, ob);
            SelectObject(back, op);
            let _ = DeleteObject(bar_brush.into());
            let _ = DeleteObject(bar_pen.into());

            let btn_font = create_ui_font(tsc(12.0), false);
            let old_f = SelectObject(back, btn_font.into());
            SetBkMode(back, TRANSPARENT);

            for (idx, (l, t, r, b)) in btns.into_iter().enumerate() {
                let is_pressed = st.pressed_btn == Some(idx);
                let is_hovered = st.hovered_btn == Some(idx);
                let fill = match idx {
                    0 => {
                        if is_pressed {
                            sky_700
                        } else if is_hovered {
                            sky_600
                        } else {
                            COLORREF(0x00B8_7804) // slight muted sky when idle
                        }
                    }
                    3 => {
                        if is_pressed {
                            danger_press
                        } else if is_hovered {
                            danger
                        } else {
                            dark_bg
                        }
                    }
                    _ => {
                        if is_pressed {
                            dark_press
                        } else if is_hovered {
                            dark_hover
                        } else {
                            dark_bg
                        }
                    }
                };
                if fill != dark_bg {
                    let fb = CreateSolidBrush(fill);
                    let fp = CreatePen(PS_SOLID, 1, fill);
                    let ob = SelectObject(back, fb.into());
                    let op = SelectObject(back, fp.into());
                    let _ = RoundRect(back, l, t, r, b, tsc(7.0), tsc(7.0));
                    SelectObject(back, ob);
                    SelectObject(back, op);
                    let _ = DeleteObject(fb.into());
                    let _ = DeleteObject(fp.into());
                }

                let fg = if idx == 0 || (idx == 3 && (is_hovered || is_pressed)) {
                    white
                } else {
                    text_light
                };
                let icon_x = l + tsc(16.0);
                let icon_y = (t + b) / 2;
                draw_toolbar_icon(
                    back,
                    idx,
                    icon_x,
                    icon_y,
                    tsc(6.0),
                    fg,
                    tsc(1.4).max(1),
                );
                SetTextColor(back, fg);
                let mut label_w: Vec<u16> = TOOLBAR_LABELS[idx].encode_utf16().collect();
                let mut rc = RECT {
                    left: l + tsc(26.0),
                    top: t,
                    right: r - tsc(6.0),
                    bottom: b,
                };
                let _ = DrawTextW(
                    back,
                    &mut label_w,
                    &mut rc,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            }

            SelectObject(back, old_f);
            let _ = DeleteObject(btn_font.into());
        }
    }

    // 3. Top-center mode hint pill when no selection is active
    if st.selection.is_none() && st.drag == DragKind::None {
        let (cx, cy) = st.cursor_local;
        let (mx, my, mw, _, scale) = monitor_local_for_point(frame, cx, cy);
        let sc = |v: f32| (v * scale).round() as i32;
        let hint = match st.mode {
            OverlayMode::Normal => "拖动框选区域 · 双击/Enter 复制 · 右键/Esc 取消",
            OverlayMode::SilentOcr => "静默识别文本 · 框选后自动提取并复制 · Esc 取消",
            OverlayMode::Translate => "截图翻译 · 框选后自动打开翻译 · Esc 取消",
        };
        let hint_font = create_ui_font(sc(13.0), false);
        let tw = measure_text_width(back, hint_font, hint);
        let pw = tw + sc(32.0);
        let ph = sc(34.0);
        let px = mx + (mw - pw) / 2;
        let py = my + sc(22.0);
        draw_pill_text(
            back,
            (px, py, pw, ph),
            &PillStyle {
                radius: sc(17.0),
                fill: dark_bg,
                border: dark_border,
                text_color: text_light,
                font: hint_font,
            },
            hint,
        );
        let _ = DeleteObject(hint_font.into());
    }

    // 4. Live 4× nearest-neighbor magnifier while aiming or actively dragging/resizing
    let show_mag = st.has_mouse_moved
        && (st.selection.is_none()
            || matches!(st.drag, DragKind::Create { .. } | DragKind::Resize { .. }));
    if show_mag {
        let (cx, cy) = st.cursor_local;
        let (mx, my, mw, mh, scale) = monitor_local_for_point(frame, cx, cy);
        let sc = |v: f32| (v * scale).round() as i32;
        let sample_half = 16i32;
        let view_sz = sc(128.0);
        let footer_h = sc(40.0);
        let box_w = view_sz;
        let box_h = view_sz + footer_h;
        let (bx, by) = compute_magnifier_rect(cx, cy, box_w, box_h, (mx, my, mw, mh), sc(22.0));

        let frame_bg = CreateSolidBrush(dark_bg);
        let frame_pen = CreatePen(PS_SOLID, 1, dark_border);
        let ob = SelectObject(back, frame_bg.into());
        let op = SelectObject(back, frame_pen.into());
        let _ = RoundRect(back, bx, by, bx + box_w, by + box_h, sc(8.0), sc(8.0));
        SelectObject(back, ob);
        SelectObject(back, op);
        let _ = DeleteObject(frame_bg.into());
        let _ = DeleteObject(frame_pen.into());

        // Clamp sample region inside bright bitmap bounds
        let sx0 = (cx - sample_half).clamp(0, (fw - sample_half * 2).max(0));
        let sy0 = (cy - sample_half).clamp(0, (fh - sample_half * 2).max(0));
        let sw_src = (sample_half * 2).min(fw);
        let sh_src = (sample_half * 2).min(fh);
        let _ = SetStretchBltMode(back, COLORONCOLOR);
        let _ = StretchBlt(
            back,
            bx + 2,
            by + 2,
            view_sz - 4,
            view_sz - 4,
            Some(st.bright_dc),
            sx0,
            sy0,
            sw_src,
            sh_src,
            SRCCOPY,
        );

        // Crosshair aligned to center of magnifier viewport
        let mid_x = bx + view_sz / 2;
        let mid_y = by + view_sz / 2;
        let ch_pen = CreatePen(PS_SOLID, 1, sky_400);
        let op = SelectObject(back, ch_pen.into());
        let _ = MoveToEx(back, bx + 2, mid_y, None);
        let _ = LineTo(back, bx + view_sz - 2, mid_y);
        let _ = MoveToEx(back, mid_x, by + 2, None);
        let _ = LineTo(back, mid_x, by + view_sz - 2);
        SelectObject(back, op);
        let _ = DeleteObject(ch_pen.into());

        // Read center pixel color from CapturedFrame BGRA
        let px_c = cx.clamp(0, fw - 1) as usize;
        let py_c = cy.clamp(0, fh - 1) as usize;
        let off = (py_c * frame.width as usize + px_c) * 4;
        let (r, g, b) = if off + 3 <= frame.bgra.len() {
            (frame.bgra[off + 2], frame.bgra[off + 1], frame.bgra[off])
        } else {
            (0, 0, 0)
        };

        let line1 = if let Some(sel) = st.selection {
            format!("{} × {}", sel.width, sel.height)
        } else {
            format!("({}, {})", cx, cy)
        };
        let line2 = format!("#{:02X}{:02X}{:02X}", r, g, b);

        let f_main = create_ui_font(sc(11.0), true);
        let f_sub = create_ui_font(sc(10.0), false);
        SetBkMode(back, TRANSPARENT);
        let of = SelectObject(back, f_main.into());
        SetTextColor(back, text_light);
        let mut w1: Vec<u16> = line1.encode_utf16().collect();
        let mut rc1 = RECT {
            left: bx + sc(6.0),
            top: by + view_sz + sc(2.0),
            right: bx + box_w - sc(6.0),
            bottom: by + view_sz + sc(20.0),
        };
        let _ = DrawTextW(back, &mut w1, &mut rc1, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        SelectObject(back, f_sub.into());
        SetTextColor(back, text_muted);
        let mut w2: Vec<u16> = line2.encode_utf16().collect();
        let mut rc2 = RECT {
            left: bx + sc(6.0),
            top: by + view_sz + sc(19.0),
            right: bx + box_w - sc(6.0),
            bottom: by + box_h - sc(3.0),
        };
        let _ = DrawTextW(back, &mut w2, &mut rc2, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        SelectObject(back, of);
        let _ = DeleteObject(f_main.into());
        let _ = DeleteObject(f_sub.into());

        // Tiny color swatch square next to hex label
        let sw_sz = sc(9.0).max(7);
        let sw_x = bx + sc(10.0);
        let sw_y = by + view_sz + sc(24.0);
        let sw_b = CreateSolidBrush(COLORREF((b as u32) << 16 | (g as u32) << 8 | r as u32));
        let sw_p = CreatePen(PS_SOLID, 1, dark_border);
        let ob = SelectObject(back, sw_b.into());
        let op = SelectObject(back, sw_p.into());
        let _ = Rectangle(back, sw_x, sw_y, sw_x + sw_sz, sw_y + sw_sz);
        SelectObject(back, ob);
        SelectObject(back, op);
        let _ = DeleteObject(sw_b.into());
        let _ = DeleteObject(sw_p.into());
    }

    // 5. Present completed back buffer in a single atomic BitBlt
    let _ = BitBlt(hdc, 0, 0, fw, fh, Some(back), 0, 0, SRCCOPY);
    let _ = EndPaint(hwnd, &ps);
}

#[cfg(windows)]
unsafe fn apply_cursor_for_hit(hit: OverlayHit, drag: DragKind) {
    use windows::Win32::UI::WindowsAndMessaging::{
        LoadCursorW, SetCursor, IDC_CROSS, IDC_HAND, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS,
        IDC_SIZENWSE, IDC_SIZEWE,
    };
    let id = match drag {
        DragKind::Move { .. } => IDC_SIZEALL,
        DragKind::Resize { handle, .. } => match handle {
            ResizeHandle::N | ResizeHandle::S => IDC_SIZENS,
            ResizeHandle::E | ResizeHandle::W => IDC_SIZEWE,
            ResizeHandle::Nw | ResizeHandle::Se => IDC_SIZENWSE,
            ResizeHandle::Ne | ResizeHandle::Sw => IDC_SIZENESW,
        },
        DragKind::Create { .. } => IDC_CROSS,
        DragKind::Toolbar { .. } => IDC_HAND,
        DragKind::None => match hit {
            OverlayHit::Toolbar(_) => IDC_HAND,
            OverlayHit::Handle(h) => match h {
                ResizeHandle::N | ResizeHandle::S => IDC_SIZENS,
                ResizeHandle::E | ResizeHandle::W => IDC_SIZEWE,
                ResizeHandle::Nw | ResizeHandle::Se => IDC_SIZENWSE,
                ResizeHandle::Ne | ResizeHandle::Sw => IDC_SIZENESW,
            },
            OverlayHit::Interior => IDC_SIZEALL,
            OverlayHit::Outside => IDC_CROSS,
        },
    };
    if let Ok(cur) = LoadCursorW(None, id) {
        let _ = SetCursor(Some(cur));
    }
}

#[cfg(windows)]
unsafe fn hide_overlay_internal(
    hwnd: windows::Win32::Foundation::HWND,
    st: &mut OverlayWindowState,
) {
    use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
    use windows::Win32::UI::WindowsAndMessaging::{KillTimer, ShowWindow, SW_HIDE};

    let _ = ReleaseCapture();
    let _ = KillTimer(Some(hwnd), OVERLAY_ESC_TIMER_ID);
    st.visible.store(false, Ordering::SeqCst);
    let _ = ShowWindow(hwnd, SW_HIDE);
    st.drag = DragKind::None;
    st.hovered_btn = None;
    st.pressed_btn = None;
    st.selection = None;
    st.release_gdi_buffers();
    st.frame = None;
}

#[cfg(windows)]
unsafe fn commit_event(
    hwnd: windows::Win32::Foundation::HWND,
    st: &mut OverlayWindowState,
    action: Option<OverlayAction>,
) {
    let Some(frame) = st.frame.as_ref() else {
        hide_overlay_internal(hwnd, st);
        return;
    };
    let frame_id = frame.id.clone();
    let sel = st.selection;
    let on_event = st.on_event.clone();
    let ev = match (action, sel) {
        (Some(act), Some(rect)) if rect.width >= 4 && rect.height >= 4 => OverlayEvent::Action {
            frame_id,
            action: act,
            rect,
        },
        _ => OverlayEvent::Cancel { frame_id },
    };
    // Always hide and release GDI buffers BEFORE notifying caller so the desktop unfreezes instantly.
    hide_overlay_internal(hwnd, st);
    on_event(ev);
}

#[cfg(windows)]
#[inline]
fn decode_mouse_xy(lparam: windows::Win32::Foundation::LPARAM) -> (i32, i32) {
    let x = (lparam.0 & 0xFFFF) as u16 as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
    (x, y)
}

#[cfg(windows)]
impl NativeOverlay {
    pub fn spawn<F>(on_event: F) -> Result<Self>
    where
        F: Fn(OverlayEvent) + Send + Sync + 'static,
    {
        use std::mem::size_of;
        use windows::core::w;
        use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
        use windows::Win32::Graphics::Gdi::{InvalidateRect, UpdateWindow, HBRUSH};
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            GetAsyncKeyState, GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_CONTROL,
            VK_ESCAPE, VK_F4, VK_RETURN,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos,
            GetMessageW, GetWindowLongPtrW, PostQuitMessage, RegisterClassExW,
            SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, TranslateMessage,
            CREATESTRUCTW, CS_DBLCLKS, GWLP_USERDATA, HCURSOR, HWND_TOPMOST, MSG, SWP_SHOWWINDOW,
            WM_CREATE, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
            WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR, WM_SYSCHAR,
            WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
            WS_POPUP,
        };

        let pending = Arc::new(Mutex::new(None));
        let visible = Arc::new(AtomicBool::new(false));
        let on_event: Arc<dyn Fn(OverlayEvent) + Send + Sync> = Arc::new(on_event);
        let pending_bg = pending.clone();
        let visible_bg = visible.clone();
        let (ready_tx, ready_rx) = mpsc::channel::<std::result::Result<isize, String>>();

        let thread_handle = thread::Builder::new()
            .name("snaplex-native-overlay".into())
            .spawn(move || unsafe {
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
                            LRESULT(0)
                        }
                        WM_ERASEBKGND => LRESULT(1),
                        // Prevent Alt+S hotkey release from opening a hidden system menu loop
                        WM_SYSKEYDOWN => {
                            if wparam.0 as u16 == VK_F4.0 {
                                let ptr =
                                    GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OverlayWindowState;
                                if !ptr.is_null() {
                                    commit_event(hwnd, &mut *ptr, None);
                                }
                            }
                            LRESULT(0)
                        }
                        WM_SYSKEYUP | WM_SYSCHAR => LRESULT(0),
                        WM_APP_SHOW_OVERLAY => {
                            let ptr =
                                GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OverlayWindowState;
                            if !ptr.is_null() {
                                let st = &mut *ptr;
                                let next = st.pending.lock().take();
                                if let Some((frame, mode)) = next {
                                    if !st.load_frame_gdi_buffers(&frame) {
                                        let fid = frame.id.clone();
                                        let cb = st.on_event.clone();
                                        hide_overlay_internal(hwnd, st);
                                        cb(OverlayEvent::Cancel { frame_id: fid });
                                        return LRESULT(0);
                                    }
                                    let bounds = frame.bounds;
                                    let mut pt = POINT::default();
                                    let _ = GetCursorPos(&mut pt);
                                    st.cursor_local = (pt.x - bounds.x, pt.y - bounds.y);
                                    st.has_mouse_moved = false;
                                    st.selection = None;
                                    st.drag = DragKind::None;
                                    st.hovered_btn = None;
                                    st.pressed_btn = None;
                                    st.mode = mode;
                                    st.prev_esc_down =
                                        (GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16 & 0x8000) != 0;
                                    st.frame = Some(frame);
                                    st.visible.store(true, Ordering::SeqCst);

                                    let _ = SetWindowPos(
                                        hwnd,
                                        Some(HWND_TOPMOST),
                                        bounds.x,
                                        bounds.y,
                                        bounds.width as i32,
                                        bounds.height as i32,
                                        SWP_SHOWWINDOW,
                                    );
                                    let _ = InvalidateRect(Some(hwnd), None, false);
                                    let _ = UpdateWindow(hwnd);
                                    let _ = SetForegroundWindow(hwnd);
                                    let _ = SetFocus(Some(hwnd));
                                    let _ = SetTimer(Some(hwnd), OVERLAY_ESC_TIMER_ID, 25, None);
                                }
                            }
                            LRESULT(0)
                        }
                        WM_APP_HIDE_OVERLAY => {
                            let ptr =
                                GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OverlayWindowState;
                            if !ptr.is_null() {
                                hide_overlay_internal(hwnd, &mut *ptr);
                            }
                            LRESULT(0)
                        }
                        WM_TIMER => {
                            if wparam.0 == OVERLAY_ESC_TIMER_ID {
                                let ptr =
                                    GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OverlayWindowState;
                                if !ptr.is_null() {
                                    let st = &mut *ptr;
                                    if st.visible.load(Ordering::Acquire) {
                                        let esc_down =
                                            (GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16 & 0x8000)
                                                != 0;
                                        let edge = esc_down && !st.prev_esc_down;
                                        st.prev_esc_down = esc_down;
                                        if edge {
                                            commit_event(hwnd, st, None);
                                        }
                                    }
                                }
                            }
                            LRESULT(0)
                        }
                        WM_SETCURSOR => {
                            let ptr =
                                GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OverlayWindowState;
                            if !ptr.is_null() {
                                let st = &*ptr;
                                let hit = st.hit_test_point(st.cursor_local.0, st.cursor_local.1);
                                apply_cursor_for_hit(hit, st.drag);
                                return LRESULT(1);
                            }
                            DefWindowProcW(hwnd, msg, wparam, lparam)
                        }
                        WM_LBUTTONDOWN => {
                            let ptr =
                                GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OverlayWindowState;
                            if !ptr.is_null() {
                                let st = &mut *ptr;
                                let (x, y) = decode_mouse_xy(lparam);
                                st.cursor_local = (x, y);
                                st.has_mouse_moved = true;
                                let hit = st.hit_test_point(x, y);
                                let _ = SetCapture(hwnd);
                                match hit {
                                    OverlayHit::Toolbar(idx) => {
                                        st.pressed_btn = Some(idx);
                                        st.drag = DragKind::Toolbar { btn_idx: idx };
                                    }
                                    OverlayHit::Handle(handle) => {
                                        if let Some(sel) = st.selection {
                                            st.drag = DragKind::Resize {
                                                handle,
                                                anchor: sel,
                                                start_x: x,
                                                start_y: y,
                                            };
                                        }
                                    }
                                    OverlayHit::Interior => {
                                        if let Some(sel) = st.selection {
                                            st.drag = DragKind::Move {
                                                anchor: sel,
                                                start_x: x,
                                                start_y: y,
                                            };
                                        }
                                    }
                                    OverlayHit::Outside => {
                                        st.selection = Some(PhysicalRect {
                                            x,
                                            y,
                                            width: 0,
                                            height: 0,
                                        });
                                        st.drag = DragKind::Create {
                                            start_x: x,
                                            start_y: y,
                                        };
                                    }
                                }
                                apply_cursor_for_hit(hit, st.drag);
                                let _ = InvalidateRect(Some(hwnd), None, false);
                            }
                            LRESULT(0)
                        }
                        WM_MOUSEMOVE => {
                            let ptr =
                                GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OverlayWindowState;
                            if !ptr.is_null() {
                                let st = &mut *ptr;
                                let (x, y) = decode_mouse_xy(lparam);
                                st.cursor_local = (x, y);
                                st.has_mouse_moved = true;
                                let (fw, fh) = st
                                    .frame
                                    .as_ref()
                                    .map(|f| (f.width, f.height))
                                    .unwrap_or((1, 1));
                                match st.drag {
                                    DragKind::Create { start_x, start_y } => {
                                        st.selection =
                                            Some(normalize_rect(start_x, start_y, x, y, fw, fh));
                                    }
                                    DragKind::Move {
                                        anchor,
                                        start_x,
                                        start_y,
                                    } => {
                                        let max_x = (fw as i32 - anchor.width as i32).max(0);
                                        let max_y = (fh as i32 - anchor.height as i32).max(0);
                                        st.selection = Some(PhysicalRect {
                                            x: anchor
                                                .x
                                                .saturating_add(x - start_x)
                                                .clamp(0, max_x),
                                            y: anchor
                                                .y
                                                .saturating_add(y - start_y)
                                                .clamp(0, max_y),
                                            width: anchor.width,
                                            height: anchor.height,
                                        });
                                    }
                                    DragKind::Resize {
                                        handle,
                                        anchor,
                                        start_x,
                                        start_y,
                                    } => {
                                        st.selection = Some(apply_resize(
                                            anchor,
                                            handle,
                                            x - start_x,
                                            y - start_y,
                                            fw,
                                            fh,
                                        ));
                                    }
                                    DragKind::Toolbar { btn_idx } => {
                                        let hit = st.hit_test_point(x, y);
                                        st.hovered_btn = match hit {
                                            OverlayHit::Toolbar(i) if i == btn_idx => Some(i),
                                            _ => None,
                                        };
                                    }
                                    DragKind::None => {
                                        let hit = st.hit_test_point(x, y);
                                        st.hovered_btn = match hit {
                                            OverlayHit::Toolbar(i) => Some(i),
                                            _ => None,
                                        };
                                        apply_cursor_for_hit(hit, DragKind::None);
                                    }
                                }
                                let _ = InvalidateRect(Some(hwnd), None, false);
                            }
                            LRESULT(0)
                        }
                        WM_LBUTTONUP => {
                            let ptr =
                                GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OverlayWindowState;
                            if !ptr.is_null() {
                                let st = &mut *ptr;
                                let (x, y) = decode_mouse_xy(lparam);
                                st.cursor_local = (x, y);
                                let _ = ReleaseCapture();
                                let prev_drag = st.drag;
                                st.drag = DragKind::None;
                                st.pressed_btn = None;

                                match prev_drag {
                                    DragKind::Toolbar { btn_idx } => {
                                        if matches!(
                                            st.hit_test_point(x, y),
                                            OverlayHit::Toolbar(i) if i == btn_idx
                                        ) {
                                            let act = match btn_idx {
                                                0 => Some(OverlayAction::Copy),
                                                1 => Some(OverlayAction::OcrCopy),
                                                2 => Some(OverlayAction::Translate),
                                                _ => None,
                                            };
                                            commit_event(hwnd, st, act);
                                            return LRESULT(0);
                                        }
                                    }
                                    DragKind::Create { .. } => {
                                        let valid = st
                                            .selection
                                            .map(|s| s.width >= 4 && s.height >= 4)
                                            .unwrap_or(false);
                                        if !valid {
                                            st.selection = None;
                                        } else if st.mode != OverlayMode::Normal {
                                            let act = st.mode.primary_action();
                                            commit_event(hwnd, st, Some(act));
                                            return LRESULT(0);
                                        }
                                    }
                                    _ => {}
                                }
                                let _ = InvalidateRect(Some(hwnd), None, false);
                            }
                            LRESULT(0)
                        }
                        WM_LBUTTONDBLCLK => {
                            let ptr =
                                GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OverlayWindowState;
                            if !ptr.is_null() {
                                let st = &mut *ptr;
                                let (x, y) = decode_mouse_xy(lparam);
                                if st.selection.is_some()
                                    && matches!(st.hit_test_point(x, y), OverlayHit::Interior)
                                {
                                    let act = st.mode.primary_action();
                                    commit_event(hwnd, st, Some(act));
                                    return LRESULT(0);
                                }
                            }
                            LRESULT(0)
                        }
                        WM_RBUTTONUP => {
                            let ptr =
                                GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OverlayWindowState;
                            if !ptr.is_null() {
                                let st = &mut *ptr;
                                let _ = ReleaseCapture();
                                if st.selection.is_some() {
                                    st.drag = DragKind::None;
                                    st.selection = None;
                                    st.hovered_btn = None;
                                    st.pressed_btn = None;
                                    let _ = InvalidateRect(Some(hwnd), None, false);
                                } else {
                                    commit_event(hwnd, st, None);
                                }
                            }
                            LRESULT(0)
                        }
                        WM_KEYDOWN => {
                            let ptr =
                                GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OverlayWindowState;
                            if !ptr.is_null() {
                                let st = &mut *ptr;
                                let vk = wparam.0 as u16;
                                if vk == VK_ESCAPE.0 {
                                    commit_event(hwnd, st, None);
                                    return LRESULT(0);
                                }
                                if vk == VK_RETURN.0 && st.selection.is_some() {
                                    let act = st.mode.primary_action();
                                    commit_event(hwnd, st, Some(act));
                                    return LRESULT(0);
                                }
                                if vk == b'C' as u16
                                    && (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0
                                    && st.selection.is_some()
                                {
                                    commit_event(hwnd, st, Some(OverlayAction::Copy));
                                    return LRESULT(0);
                                }
                            }
                            LRESULT(0)
                        }
                        WM_PAINT => {
                            let ptr =
                                GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OverlayWindowState;
                            if !ptr.is_null() {
                                paint_overlay(hwnd, &*ptr);
                            }
                            LRESULT(0)
                        }
                        WM_APP_QUIT_OVERLAY => {
                            let _ = DestroyWindow(hwnd);
                            LRESULT(0)
                        }
                        WM_DESTROY => {
                            let ptr =
                                GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OverlayWindowState;
                            if !ptr.is_null() {
                                let mut boxed = Box::from_raw(ptr);
                                boxed.release_gdi_buffers();
                                boxed.visible.store(false, Ordering::SeqCst);
                                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                            }
                            PostQuitMessage(0);
                            LRESULT(0)
                        }
                        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
                    }
                }

                let hinstance = match GetModuleHandleW(None) {
                    Ok(h) => h.into(),
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!("GetModuleHandleW: {e}")));
                        return;
                    }
                };
                let class_name = w!("SnaplexNativeOverlayClass");
                let wc = WNDCLASSEXW {
                    cbSize: size_of::<WNDCLASSEXW>() as u32,
                    style: CS_DBLCLKS,
                    lpfnWndProc: Some(wnd_proc),
                    hInstance: hinstance,
                    hCursor: HCURSOR::default(),
                    hbrBackground: HBRUSH::default(),
                    lpszClassName: class_name,
                    ..Default::default()
                };
                RegisterClassExW(&wc);

                let state_ptr = Box::into_raw(Box::new(OverlayWindowState {
                    pending: pending_bg,
                    visible: visible_bg,
                    on_event,
                    frame: None,
                    mode: OverlayMode::Normal,
                    selection: None,
                    drag: DragKind::None,
                    hovered_btn: None,
                    pressed_btn: None,
                    cursor_local: (0, 0),
                    has_mouse_moved: false,
                    prev_esc_down: false,
                    bright_dc: Default::default(),
                    bright_bmp: Default::default(),
                    bright_old: Default::default(),
                    dim_dc: Default::default(),
                    dim_bmp: Default::default(),
                    dim_old: Default::default(),
                    back_dc: Default::default(),
                    back_bmp: Default::default(),
                    back_old: Default::default(),
                }));

                let hwnd = match CreateWindowExW(
                    WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                    class_name,
                    w!("Snaplex Capture Overlay"),
                    WS_POPUP,
                    0,
                    0,
                    1,
                    1,
                    None,
                    None,
                    Some(hinstance),
                    Some(state_ptr as *const _),
                ) {
                    Ok(h) => h,
                    Err(e) => {
                        drop(Box::from_raw(state_ptr));
                        let _ = ready_tx.send(Err(format!("CreateWindowExW: {e}")));
                        return;
                    }
                };

                let _ = ready_tx.send(Ok(hwnd.0 as isize));

                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            })
            .map_err(|e| SnaplexError::Capture(format!("spawn overlay thread: {e}")))?;

        let hwnd_raw = ready_rx
            .recv()
            .map_err(|_| SnaplexError::Capture("overlay thread exited before ready".into()))?
            .map_err(SnaplexError::Capture)?;

        Ok(Self {
            hwnd_raw,
            pending,
            visible,
            thread_handle: Some(thread_handle),
        })
    }

    pub fn show(&self, frame: Arc<CapturedFrame>, mode: OverlayMode) {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
        *self.pending.lock() = Some((frame, mode));
        unsafe {
            let _ = PostMessageW(
                Some(HWND(self.hwnd_raw as *mut _)),
                WM_APP_SHOW_OVERLAY,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }

    pub fn hide(&self) {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
        unsafe {
            let _ = PostMessageW(
                Some(HWND(self.hwnd_raw as *mut _)),
                WM_APP_HIDE_OVERLAY,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible.load(Ordering::Acquire)
    }
}

#[cfg(windows)]
impl Drop for NativeOverlay {
    fn drop(&mut self) {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
        unsafe {
            let _ = PostMessageW(
                Some(HWND(self.hwnd_raw as *mut _)),
                WM_APP_QUIT_OVERLAY,
                WPARAM(0),
                LPARAM(0),
            );
        }
        if let Some(handle) = self.thread_handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dim_bgra_scales_rgb_and_sets_opaque_alpha() {
        let src = [100u8, 200, 255, 0, 10, 0, 50, 128];
        let mut dst = [0u8; 8];
        dim_bgra_into(&src, &mut dst);
        assert_eq!(dst[3], 255);
        assert_eq!(dst[7], 255);
        assert!((48..=56).contains(&dst[0]));
        assert!((100..=108).contains(&dst[1]));
        assert!((128..=136).contains(&dst[2]));
        assert_eq!(dst[5], 0);
    }

    #[test]
    fn hit_test_selection_prioritizes_handles_then_edges_then_interior() {
        let sel = PhysicalRect {
            x: 100,
            y: 100,
            width: 200,
            height: 150,
        };
        assert_eq!(
            hit_test_selection(102, 102, sel, 10, 6),
            OverlayHit::Handle(ResizeHandle::Nw)
        );
        assert_eq!(
            hit_test_selection(200, 100, sel, 10, 6),
            OverlayHit::Handle(ResizeHandle::N)
        );
        assert_eq!(
            hit_test_selection(300, 250, sel, 10, 6),
            OverlayHit::Handle(ResizeHandle::Se)
        );
        assert_eq!(
            hit_test_selection(140, 102, sel, 10, 6),
            OverlayHit::Handle(ResizeHandle::N)
        );
        assert_eq!(
            hit_test_selection(200, 175, sel, 10, 6),
            OverlayHit::Interior
        );
        assert_eq!(hit_test_selection(20, 20, sel, 10, 6), OverlayHit::Outside);
    }

    #[test]
    fn apply_resize_clamps_within_frame_bounds() {
        let anchor = PhysicalRect {
            x: 100,
            y: 100,
            width: 200,
            height: 100,
        };
        let r = apply_resize(anchor, ResizeHandle::Se, 900, 900, 500, 400);
        assert_eq!(r.x, 100);
        assert_eq!(r.y, 100);
        assert_eq!(r.width, 400);
        assert_eq!(r.height, 300);

        let tiny = apply_resize(anchor, ResizeHandle::Nw, 500, 500, 500, 400);
        assert!(tiny.width >= 4 && tiny.height >= 4);
    }

    #[test]
    fn compute_toolbar_rect_flips_above_near_bottom_edge() {
        let sel = PhysicalRect {
            x: 400,
            y: 900,
            width: 300,
            height: 160,
        };
        let (l, t, r, b) = compute_toolbar_rect(sel, 310, 38, (0, 0, 1920, 1080), 8);
        assert!(t < sel.y, "toolbar should flip above bottom-edge selection");
        assert!(b <= sel.y);
        assert!(l >= 8 && r <= 1912);
    }

    #[test]
    fn compute_magnifier_rect_flips_near_right_and_bottom_edges() {
        let (x, y) = compute_magnifier_rect(1890, 1050, 128, 168, (0, 0, 1920, 1080), 22);
        assert!(x < 1890 - 100, "magnifier should flip left near right edge");
        assert!(y < 1050 - 100, "magnifier should flip above near bottom edge");
        assert!(x >= 10 && y >= 10);
    }

    #[cfg(windows)]
    #[test]
    fn native_overlay_live_show_hide_drop_no_hang() {
        use crate::models::VirtualDesktopBounds;
        use std::time::{Duration, Instant};

        let ov = NativeOverlay::spawn(|_| {}).expect("spawn NativeOverlay");
        let w = 160u32;
        let h = 120u32;
        let frame = Arc::new(CapturedFrame {
            id: "test-overlay-frame".into(),
            bounds: VirtualDesktopBounds {
                x: 0,
                y: 0,
                width: w,
                height: h,
            },
            width: w,
            height: h,
            primary_scale: 1.0,
            bgra: vec![120u8; (w * h * 4) as usize],
            capture_backend: "synthetic".into(),
            capture_ms: 0,
            displays: Vec::new(),
        });

        ov.show(frame, OverlayMode::Normal);
        let deadline = Instant::now() + Duration::from_millis(500);
        while !ov.is_visible() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(ov.is_visible(), "NativeOverlay failed to become visible within 500ms");

        ov.hide();
        let deadline = Instant::now() + Duration::from_millis(500);
        while ov.is_visible() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!ov.is_visible(), "NativeOverlay failed to hide within 500ms");
        drop(ov);
    }
}
