pub mod clipboard;
pub mod overlay;

pub use overlay::{OverlayAction, OverlayEvent, OverlayMode};
#[cfg(any(windows, target_os = "macos"))]
pub use overlay::NativeOverlay;

use crate::models::{
    DisplayInfo, FrameMetadata, PhysicalRect, Result, SnaplexError, VirtualDesktopBounds,
};
use parking_lot::RwLock;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

#[derive(Debug)]
pub struct CapturedFrame {
    pub id: String,
    pub bounds: VirtualDesktopBounds,
    pub width: u32,
    pub height: u32,
    pub primary_scale: f32,
    pub bgra: Vec<u8>,
    pub capture_backend: String,
    pub capture_ms: u64,
    pub displays: Vec<DisplayInfo>,
}

impl CapturedFrame {
    pub fn metadata(&self) -> FrameMetadata {
        FrameMetadata {
            id: self.id.clone(),
            bounds: self.bounds,
            width: self.width,
            height: self.height,
            primary_scale: self.primary_scale,
            capture_backend: self.capture_backend.clone(),
            capture_ms: self.capture_ms,
            byte_len: self.bgra.len(),
            displays: self.displays.clone(),
        }
    }

    /// Crop physical pixels relative to the virtual desktop frame top-left (0..width, 0..height).
    pub fn crop_local(&self, rect: PhysicalRect) -> Result<(u32, u32, Vec<u8>)> {
        let (cw, ch, cropped) = crop_bgra(&self.bgra, self.width, self.height, rect)?;
        #[cfg(target_os = "macos")]
        {
            let canvas_scale = self
                .displays
                .iter()
                .filter(|d| !d.is_virtual)
                .map(|d| d.scale_factor)
                .fold(self.primary_scale, |acc, s| {
                    if s.is_finite() && s > acc { s } else { acc }
                });
            let native_scale = self.scale_for_rect(rect);
            if !self.displays.is_empty()
                && canvas_scale.is_finite()
                && native_scale.is_finite()
                && native_scale > 0.1
                && canvas_scale > native_scale + 0.05
            {
                let ratio = native_scale / canvas_scale;
                let dst_w = ((cw as f32) * ratio).round().max(1.0) as u32;
                let dst_h = ((ch as f32) * ratio).round().max(1.0) as u32;
                if dst_w != cw || dst_h != ch {
                    if let Some(src_img) = image::RgbaImage::from_raw(cw, ch, cropped.clone()) {
                        let resized = image::imageops::resize(
                            &src_img,
                            dst_w,
                            dst_h,
                            image::imageops::FilterType::Triangle,
                        );
                        return Ok((dst_w, dst_h, resized.into_raw()));
                    }
                }
            }
        }
        Ok((cw, ch, cropped))
    }

    /// Encode full frame as 32-bit BMP (zero-compression, ultra-fast for `snap://frame/{id}`).
    pub fn to_bmp_bytes(&self) -> Result<Vec<u8>> {
        clipboard::encode_bmp_bgra(self.width, self.height, &self.bgra)
    }

    /// Resolve the DPI scale factor of the physical display containing the center of `rect`
    /// (local frame coordinates), falling back to `primary_scale`.
    pub fn scale_for_rect(&self, rect: PhysicalRect) -> f32 {
        let abs_cx = self
            .bounds
            .x
            .saturating_add(rect.x)
            .saturating_add((rect.width / 2) as i32);
        let abs_cy = self
            .bounds
            .y
            .saturating_add(rect.y)
            .saturating_add((rect.height / 2) as i32);

        self.displays
            .iter()
            .filter(|d| !d.is_virtual)
            .find(|d| {
                abs_cx >= d.x
                    && abs_cx < d.x.saturating_add(d.width as i32)
                    && abs_cy >= d.y
                    && abs_cy < d.y.saturating_add(d.height as i32)
            })
            .map(|d| d.scale_factor)
            .unwrap_or(self.primary_scale)
    }
}

#[derive(Default)]
struct FrameStoreInner {
    frames: HashMap<String, Arc<CapturedFrame>>,
    order: VecDeque<String>,
}

/// Thread-safe store holding recently captured frames for zero-copy `snap://` serving.
pub struct FrameStore {
    inner: RwLock<FrameStoreInner>,
    max_frames: usize,
}

impl Default for FrameStore {
    fn default() -> Self {
        Self::new(2)
    }
}

impl FrameStore {
    pub fn new(max_frames: usize) -> Self {
        Self {
            inner: RwLock::new(FrameStoreInner::default()),
            max_frames: max_frames.max(1),
        }
    }

    pub fn insert(&self, frame: CapturedFrame) -> Arc<CapturedFrame> {
        let id = frame.id.clone();
        let arc = Arc::new(frame);
        {
            let mut inner = self.inner.write();
            if inner.frames.contains_key(&id) {
                inner.order.retain(|x| x != &id);
            }
            inner.frames.insert(id.clone(), arc.clone());
            inner.order.push_back(id);
            while inner.order.len() > self.max_frames {
                if let Some(oldest) = inner.order.pop_front() {
                    inner.frames.remove(&oldest);
                }
            }
        }
        arc
    }

    pub fn get(&self, id: &str) -> Option<Arc<CapturedFrame>> {
        self.inner.read().frames.get(id).cloned()
    }

    pub fn remove(&self, id: &str) -> Option<Arc<CapturedFrame>> {
        let mut inner = self.inner.write();
        inner.order.retain(|x| x != id);
        inner.frames.remove(id)
    }

    pub fn clear(&self) {
        let mut inner = self.inner.write();
        inner.frames.clear();
        inner.order.clear();
    }
}

/// Crop a BGRA image using 1:1 physical pixel coordinates clamped to frame bounds.
pub fn crop_bgra(
    bgra: &[u8],
    frame_w: u32,
    frame_h: u32,
    rect: PhysicalRect,
) -> Result<(u32, u32, Vec<u8>)> {
    if frame_w == 0 || frame_h == 0 {
        return Err(SnaplexError::Capture("empty source frame".into()));
    }
    let expected_len = (frame_w as usize)
        .checked_mul(frame_h as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| SnaplexError::Capture("source frame dimensions overflow".into()))?;
    if bgra.len() < expected_len {
        return Err(SnaplexError::Capture(
            "source BGRA buffer smaller than frame dimensions".into(),
        ));
    }
    let x0 = rect.x.clamp(0, frame_w as i32) as u32;
    let y0 = rect.y.clamp(0, frame_h as i32) as u32;
    let x1 = (rect.x.saturating_add(rect.width as i32)).clamp(0, frame_w as i32) as u32;
    let y1 = (rect.y.saturating_add(rect.height as i32)).clamp(0, frame_h as i32) as u32;

    if x1 <= x0 || y1 <= y0 {
        return Err(SnaplexError::Capture("crop region has zero area".into()));
    }

    let cw = x1 - x0;
    let ch = y1 - y0;
    let src_stride = frame_w as usize * 4;
    let dst_stride = cw as usize * 4;
    let mut out = vec![0u8; dst_stride * ch as usize];

    for row in 0..ch as usize {
        let src_off = (y0 as usize + row) * src_stride + x0 as usize * 4;
        let dst_off = row * dst_stride;
        out[dst_off..dst_off + dst_stride]
            .copy_from_slice(&bgra[src_off..src_off + dst_stride]);
    }

    Ok((cw, ch, out))
}

/// Known virtual display adapter substrings to filter out per PRD §2.A0 & ARCHITECTURE §3.1.
const VIRTUAL_ADAPTER_PATTERNS: &[&str] = &[
    "meta virtual",
    "gameviewer",
    "virtual display",
    "microsoft basic render",
    "parsec virtual",
    "iddcx",
    "indirect display",
    "spacedesk",
    "duet display",
    "usbmmidd",
    "luminoncore",
    "amyuni",
    "citrix indirect",
    "oray",
    "todesk virtual",
    "sunlogin virtual",
];

pub fn detect_virtual_adapter_reason(adapter_name: &str, device_string: &str) -> Option<String> {
    let combined = format!("{} {}", adapter_name, device_string).to_lowercase();
    for pat in VIRTUAL_ADAPTER_PATTERNS {
        if combined.contains(pat) {
            return Some(format!("matched virtual adapter pattern '{pat}'"));
        }
    }
    None
}

pub fn compute_virtual_bounds(displays: &[DisplayInfo]) -> Result<VirtualDesktopBounds> {
    let active: Vec<&DisplayInfo> = displays
        .iter()
        .filter(|d| !d.is_virtual && d.width > 0 && d.height > 0)
        .collect();
    let targets = if active.is_empty() {
        displays
            .iter()
            .filter(|d| d.width > 0 && d.height > 0)
            .collect::<Vec<_>>()
    } else {
        active
    };

    if targets.is_empty() {
        return Err(SnaplexError::Capture("no active displays found".into()));
    }

    let min_x = targets.iter().map(|d| d.x).min().unwrap();
    let min_y = targets.iter().map(|d| d.y).min().unwrap();
    let max_x = targets
        .iter()
        .map(|d| d.x.saturating_add(d.width as i32))
        .max()
        .unwrap();
    let max_y = targets
        .iter()
        .map(|d| d.y.saturating_add(d.height as i32))
        .max()
        .unwrap();

    Ok(VirtualDesktopBounds {
        x: min_x,
        y: min_y,
        width: (max_x - min_x).max(0) as u32,
        height: (max_y - min_y).max(0) as u32,
    })
}

/// Ensure process is PerMonitorV2 DPI aware so all Win32/DXGI coordinates are 1:1 physical pixels.
#[cfg(windows)]
pub fn ensure_per_monitor_v2_dpi_awareness() {
    use windows::Win32::UI::HiDpi::{
        SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

#[cfg(not(windows))]
pub fn ensure_per_monitor_v2_dpi_awareness() {}

#[cfg(windows)]
fn utf16_z_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

#[cfg(windows)]
fn query_dxgi_adapter_map() -> HashMap<String, String> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};

    let mut map = HashMap::new();
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return map;
        };
        let mut adapter_idx = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(adapter_idx) {
            adapter_idx += 1;
            let adapter_name = adapter
                .GetDesc1()
                .map(|d| utf16_z_to_string(&d.Description))
                .unwrap_or_default();

            let mut output_idx = 0u32;
            while let Ok(output) = adapter.EnumOutputs(output_idx) {
                output_idx += 1;
                if let Ok(desc) = output.GetDesc() {
                    let dev_name = utf16_z_to_string(&desc.DeviceName);
                    if !dev_name.is_empty() {
                        map.insert(dev_name.to_uppercase(), adapter_name.clone());
                    }
                }
            }
        }
    }
    map
}

#[cfg(windows)]
pub fn enumerate_displays() -> Result<Vec<DisplayInfo>> {
    use std::mem::size_of;
    use windows::core::{BOOL, PCWSTR};
    use windows::Win32::Foundation::{LPARAM, RECT};
    use windows::Win32::Graphics::Gdi::{
        EnumDisplayDevicesW, EnumDisplayMonitors, GetMonitorInfoW, DISPLAY_DEVICEW, HDC, HMONITOR,
        MONITORINFOEXW,
    };
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;

    ensure_per_monitor_v2_dpi_awareness();
    let dxgi_map = query_dxgi_adapter_map();

    struct Collector {
        dxgi_map: HashMap<String, String>,
        displays: Vec<DisplayInfo>,
    }

    unsafe extern "system" fn enum_proc(
        hmonitor: HMONITOR,
        _hdc: HDC,
        _lprect: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        let collector = &mut *(lparam.0 as *mut Collector);
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if !GetMonitorInfoW(hmonitor, &mut mi.monitorInfo as *mut _ as *mut _).as_bool() {
            return BOOL(1);
        }

        let device_name = utf16_z_to_string(&mi.szDevice);
        let mut dpi_x = 96u32;
        let mut dpi_y = 96u32;
        let _ = GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);

        // Query DISPLAY_DEVICEW for adapter string & monitor string.
        let mut dd = DISPLAY_DEVICEW {
            cb: size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        let mut gdi_adapter_str = String::new();
        let mut monitor_str = String::new();
        let mut dev_idx = 0u32;
        while EnumDisplayDevicesW(PCWSTR::null(), dev_idx, &mut dd, 0).as_bool() {
            dev_idx += 1;
            let name = utf16_z_to_string(&dd.DeviceName);
            if name.eq_ignore_ascii_case(&device_name) {
                gdi_adapter_str = utf16_z_to_string(&dd.DeviceString);
                let mut mon_dd = DISPLAY_DEVICEW {
                    cb: size_of::<DISPLAY_DEVICEW>() as u32,
                    ..Default::default()
                };
                if EnumDisplayDevicesW(PCWSTR(dd.DeviceName.as_ptr()), 0, &mut mon_dd, 0).as_bool()
                {
                    monitor_str = utf16_z_to_string(&mon_dd.DeviceString);
                }
                break;
            }
        }

        let adapter_name = collector
            .dxgi_map
            .get(&device_name.to_uppercase())
            .cloned()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| gdi_adapter_str.clone());

        let virtual_reason = detect_virtual_adapter_reason(
            &format!("{adapter_name} {gdi_adapter_str}"),
            &monitor_str,
        );

        let rc = mi.monitorInfo.rcMonitor;
        let work = mi.monitorInfo.rcWork;
        let width = (rc.right - rc.left).max(0) as u32;
        let height = (rc.bottom - rc.top).max(0) as u32;

        collector.displays.push(DisplayInfo {
            id: format!("display-{}", collector.displays.len()),
            device_name,
            adapter_name,
            x: rc.left,
            y: rc.top,
            width,
            height,
            work_x: work.left,
            work_y: work.top,
            work_width: (work.right - work.left).max(0) as u32,
            work_height: (work.bottom - work.top).max(0) as u32,
            dpi_x,
            dpi_y,
            scale_factor: dpi_x as f32 / 96.0,
            is_primary: (mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0,
            is_virtual: virtual_reason.is_some(),
            virtual_reason,
        });

        BOOL(1)
    }

    let mut collector = Collector {
        dxgi_map,
        displays: Vec::new(),
    };

    unsafe {
        let ok = EnumDisplayMonitors(
            None,
            None,
            Some(enum_proc),
            LPARAM(&mut collector as *mut Collector as isize),
        );
        if !ok.as_bool() {
            return Err(SnaplexError::Capture("EnumDisplayMonitors failed".into()));
        }
    }

    Ok(collector.displays)
}

#[cfg(windows)]
struct CachedDxgiOutput {
    device: windows::Win32::Graphics::Direct3D11::ID3D11Device,
    context: windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
    dupl: windows::Win32::Graphics::Dxgi::IDXGIOutputDuplication,
    staging: Option<windows::Win32::Graphics::Direct3D11::ID3D11Texture2D>,
    staging_w: u32,
    staging_h: u32,
    staging_fmt: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
    display: DisplayInfo,
}

#[cfg(windows)]
struct DxgiCache {
    bounds: VirtualDesktopBounds,
    outputs: Vec<CachedDxgiOutput>,
    last_frame_bgra: Option<Vec<u8>>,
    last_capture_at: Instant,
}

#[cfg(windows)]
static DXGI_CACHE: parking_lot::Mutex<Option<DxgiCache>> = parking_lot::Mutex::new(None);

/// Release cached D3D11 / DXGI Desktop Duplication resources (e.g. on idle) to keep standby memory minimal.
#[cfg(windows)]
pub fn release_capture_gpu_resources() {
    *DXGI_CACHE.lock() = None;
}

/// Release cached D3D11 / DXGI resources if no capture occurred for at least `idle_timeout`.
/// Returns `true` if resources were evicted.
#[cfg(windows)]
pub fn release_capture_gpu_resources_if_idle(idle_timeout: std::time::Duration) -> bool {
    let mut guard = DXGI_CACHE.lock();
    let should_evict = guard
        .as_ref()
        .map(|c| c.last_capture_at.elapsed() >= idle_timeout)
        .unwrap_or(false);
    if should_evict {
        *guard = None;
        true
    } else {
        false
    }
}

#[cfg(not(windows))]
pub fn release_capture_gpu_resources() {}

#[cfg(not(windows))]
pub fn release_capture_gpu_resources_if_idle(_idle_timeout: std::time::Duration) -> bool {
    false
}

#[cfg(target_os = "macos")]
fn build_mac_displays(raw: &[crate::macos::MacDisplay]) -> Vec<DisplayInfo> {
    let max_scale = raw
        .iter()
        .map(|d| d.scale_factor)
        .fold(1.0f64, |acc, s| if s.is_finite() && s > acc { s } else { acc });

    raw.iter()
        .enumerate()
        .map(|(idx, d)| {
            let scale = if d.scale_factor.is_finite() && d.scale_factor > 0.1 {
                d.scale_factor
            } else {
                1.0
            };
            let dpi = (96.0 * scale).round() as u32;
            DisplayInfo {
                id: format!("display-{idx}"),
                device_name: format!("CGDisplay-{}", d.display_id),
                adapter_name: d.name.clone(),
                x: (d.x * max_scale).round() as i32,
                y: (d.y * max_scale).round() as i32,
                width: (d.width * max_scale).round().max(1.0) as u32,
                height: (d.height * max_scale).round().max(1.0) as u32,
                work_x: (d.work_x * max_scale).round() as i32,
                work_y: (d.work_y * max_scale).round() as i32,
                work_width: (d.work_width * max_scale).round().max(1.0) as u32,
                work_height: (d.work_height * max_scale).round().max(1.0) as u32,
                dpi_x: dpi,
                dpi_y: dpi,
                scale_factor: scale as f32,
                is_primary: d.is_primary,
                is_virtual: false,
                virtual_reason: None,
            }
        })
        .collect()
}

#[cfg(target_os = "macos")]
pub fn enumerate_displays() -> Result<Vec<DisplayInfo>> {
    let raw = crate::macos::enumerate_displays_raw();
    if raw.is_empty() {
        return Err(SnaplexError::Capture("no active macOS displays found".into()));
    }
    Ok(build_mac_displays(&raw))
}

#[cfg(target_os = "macos")]
pub fn capture_virtual_desktop() -> Result<CapturedFrame> {
    let start = Instant::now();
    let raw_displays = crate::macos::enumerate_displays_raw();
    if raw_displays.is_empty() {
        return Err(SnaplexError::Capture("no active macOS displays found".into()));
    }
    let displays = build_mac_displays(&raw_displays);
    let bounds = compute_virtual_bounds(&displays)?;
    let primary_scale = displays
        .iter()
        .find(|d| d.is_primary && !d.is_virtual)
        .or_else(|| displays.first())
        .map(|d| d.scale_factor)
        .unwrap_or(1.0);

    let total_bytes = (bounds.width as usize)
        .checked_mul(bounds.height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| SnaplexError::Capture("virtual desktop size overflow".into()))?;
    let mut canvas = vec![0u8; total_bytes];
    let dst_stride = bounds.width as usize * 4;
    let mut used_backend = "screencapturekit";

    for (raw, disp) in raw_displays.iter().zip(displays.iter()) {
        if disp.width == 0 || disp.height == 0 {
            continue;
        }
        let (tile, backend) = crate::macos::capture_display_bgra(
            raw.display_id,
            (raw.x, raw.y, raw.width, raw.height),
            disp.width,
            disp.height,
        )?;
        if backend != "screencapturekit" {
            used_backend = backend;
        }
        let dst_x0 = (disp.x - bounds.x).max(0) as usize;
        let dst_y0 = (disp.y - bounds.y).max(0) as usize;
        let copy_w = (disp.width as usize).min(bounds.width as usize - dst_x0);
        let copy_h = (disp.height as usize).min(bounds.height as usize - dst_y0);
        let src_stride = disp.width as usize * 4;
        for row in 0..copy_h {
            let src_off = row * src_stride;
            let dst_off = (dst_y0 + row) * dst_stride + dst_x0 * 4;
            canvas[dst_off..dst_off + copy_w * 4]
                .copy_from_slice(&tile[src_off..src_off + copy_w * 4]);
        }
    }

    Ok(CapturedFrame {
        id: Uuid::new_v4().to_string(),
        bounds,
        width: bounds.width,
        height: bounds.height,
        primary_scale,
        bgra: canvas,
        capture_backend: used_backend.into(),
        capture_ms: start.elapsed().as_millis() as u64,
        displays,
    })
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn enumerate_displays() -> Result<Vec<DisplayInfo>> {
    Err(SnaplexError::Capture("unsupported platform".into()))
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn capture_virtual_desktop() -> Result<CapturedFrame> {
    Err(SnaplexError::Capture("unsupported platform".into()))
}

/// Capture the virtual desktop (excluding virtual display adapters) into a physical-pixel BGRA frame.
/// Prefers DXGI Desktop Duplication (reusing warm DXGI session + HDR f16 tone mapping) and falls back cleanly to GDI BitBlt.
#[cfg(windows)]
pub fn capture_virtual_desktop() -> Result<CapturedFrame> {
    ensure_per_monitor_v2_dpi_awareness();
    let start = Instant::now();
    let displays = enumerate_displays()?;
    let bounds = compute_virtual_bounds(&displays)?;
    let primary_scale = displays
        .iter()
        .find(|d| d.is_primary && !d.is_virtual)
        .or_else(|| displays.iter().find(|d| !d.is_virtual))
        .or_else(|| displays.first())
        .map(|d| d.scale_factor)
        .unwrap_or(1.0);

    let (bgra, backend) = match capture_via_dxgi_cached(&displays, bounds) {
        Ok((buf, warm)) => (
            buf,
            if warm {
                "dxgi_duplication_warm".to_string()
            } else {
                "dxgi_duplication_cold".to_string()
            },
        ),
        Err(dxgi_err) => {
            tracing::warn!(error = %dxgi_err, "DXGI duplication failed; falling back to physical-pixel GDI BitBlt");
            let buf = capture_via_gdi(bounds)?;
            (buf, format!("gdi_fallback ({dxgi_err})"))
        }
    };

    let elapsed = start.elapsed().as_millis() as u64;
    Ok(CapturedFrame {
        id: Uuid::new_v4().to_string(),
        bounds,
        width: bounds.width,
        height: bounds.height,
        primary_scale,
        bgra,
        capture_backend: backend,
        capture_ms: elapsed,
        displays,
    })
}

/// Direct physical-pixel GDI BitBlt capture (used as fallback and benchmark reference).
#[cfg(windows)]
pub fn capture_virtual_desktop_gdi() -> Result<CapturedFrame> {
    ensure_per_monitor_v2_dpi_awareness();
    let start = Instant::now();
    let displays = enumerate_displays()?;
    let bounds = compute_virtual_bounds(&displays)?;
    let primary_scale = displays
        .iter()
        .find(|d| d.is_primary && !d.is_virtual)
        .or_else(|| displays.first())
        .map(|d| d.scale_factor)
        .unwrap_or(1.0);
    let bgra = capture_via_gdi(bounds)?;
    Ok(CapturedFrame {
        id: Uuid::new_v4().to_string(),
        bounds,
        width: bounds.width,
        height: bounds.height,
        primary_scale,
        bgra,
        capture_backend: "gdi_bitblt".into(),
        capture_ms: start.elapsed().as_millis() as u64,
        displays,
    })
}

#[cfg(windows)]
fn init_dxgi_cache(displays: &[DisplayInfo], bounds: VirtualDesktopBounds) -> Result<DxgiCache> {
    use windows::core::Interface;
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0};
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        D3D11_SDK_VERSION,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_UNKNOWN;
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput1};

    let targets: Vec<&DisplayInfo> = {
        let phys: Vec<_> = displays.iter().filter(|d| !d.is_virtual).collect();
        if phys.is_empty() {
            displays.iter().collect()
        } else {
            phys
        }
    };
    let target_names: HashMap<String, &DisplayInfo> = targets
        .iter()
        .map(|d| (d.device_name.to_uppercase(), *d))
        .collect();

    let mut outputs = Vec::new();
    unsafe {
        let factory = CreateDXGIFactory1::<IDXGIFactory1>()
            .map_err(|e| SnaplexError::Capture(format!("CreateDXGIFactory1 failed: {e}")))?;

        let mut adapter_idx = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(adapter_idx) {
            adapter_idx += 1;

            let mut matched = Vec::new();
            let mut output_idx = 0u32;
            while let Ok(output) = adapter.EnumOutputs(output_idx) {
                output_idx += 1;
                if let Ok(desc) = output.GetDesc() {
                    let dev_name = utf16_z_to_string(&desc.DeviceName).to_uppercase();
                    if desc.AttachedToDesktop.as_bool() {
                        if let Some(&disp) = target_names.get(&dev_name) {
                            matched.push((output, disp.clone()));
                        }
                    }
                }
            }
            if matched.is_empty() {
                continue;
            }

            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            let feature_levels = [D3D_FEATURE_LEVEL_11_0];
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                windows::Win32::Foundation::HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .map_err(|e| SnaplexError::Capture(format!("D3D11CreateDevice failed: {e}")))?;
            let device = device.ok_or_else(|| SnaplexError::Capture("null D3D11Device".into()))?;
            let context =
                context.ok_or_else(|| SnaplexError::Capture("null D3D11DeviceContext".into()))?;

            for (output, disp) in matched {
                let output1: IDXGIOutput1 = output
                    .cast()
                    .map_err(|e| SnaplexError::Capture(format!("cast IDXGIOutput1: {e}")))?;
                let dupl = output1.DuplicateOutput(&device).map_err(|e| {
                    SnaplexError::Capture(format!("DuplicateOutput({}): {e}", disp.device_name))
                })?;
                outputs.push(CachedDxgiOutput {
                    device: device.clone(),
                    context: context.clone(),
                    dupl,
                    staging: None,
                    staging_w: 0,
                    staging_h: 0,
                    staging_fmt: DXGI_FORMAT_UNKNOWN,
                    display: disp,
                });
            }
        }
    }

    if outputs.is_empty() {
        return Err(SnaplexError::Capture("no DXGI outputs matched".into()));
    }

    Ok(DxgiCache {
        bounds,
        outputs,
        last_frame_bgra: None,
        last_capture_at: Instant::now(),
    })
}

#[cfg(windows)]
fn dxgi_cache_matches_layout(
    cache: &DxgiCache,
    displays: &[DisplayInfo],
    bounds: VirtualDesktopBounds,
) -> bool {
    if cache.bounds != bounds || cache.outputs.is_empty() {
        return false;
    }
    let phys: Vec<&DisplayInfo> = displays.iter().filter(|d| !d.is_virtual).collect();
    let targets: Vec<&DisplayInfo> = if phys.is_empty() {
        displays.iter().collect()
    } else {
        phys
    };
    if cache.outputs.len() != targets.len() {
        return false;
    }
    cache.outputs.iter().all(|out| {
        targets.iter().any(|d| {
            d.device_name.eq_ignore_ascii_case(&out.display.device_name)
                && d.x == out.display.x
                && d.y == out.display.y
                && d.width == out.display.width
                && d.height == out.display.height
        })
    })
}

#[cfg(windows)]
fn capture_via_dxgi_cached(
    displays: &[DisplayInfo],
    bounds: VirtualDesktopBounds,
) -> Result<(Vec<u8>, bool)> {
    match capture_via_dxgi_cached_once(displays, bounds) {
        Ok(res) => Ok(res),
        Err(SnaplexError::Capture(msg)) if msg == "DXGI_ERROR_ACCESS_LOST" => {
            tracing::info!("DXGI_ERROR_ACCESS_LOST; reinitializing DXGI duplication session once");
            capture_via_dxgi_cached_once(displays, bounds)
        }
        Err(e) => Err(e),
    }
}

/// Per Microsoft DXGI Desktop Duplication semantics, `LastPresentTime == 0` indicates a
/// cursor-only metadata update or an uninitialized initial surface with no valid desktop image.
#[inline]
fn should_accept_dxgi_frame(last_present_time: i64) -> bool {
    last_present_time != 0
}

/// Sample pixels inside a `[x0..x0+w, y0..y0+h]` sub-rectangle of a BGRA canvas
/// to detect uninitialized / all-black monitor surfaces.
fn region_has_non_zero(
    canvas: &[u8],
    canvas_w: usize,
    x0: usize,
    y0: usize,
    w: usize,
    h: usize,
) -> bool {
    if w == 0 || h == 0 || canvas_w == 0 {
        return false;
    }
    let stride = canvas_w * 4;
    let step_y = (h / 32).max(1);
    let step_x = (w / 64).max(1);
    let mut y = 0usize;
    while y < h {
        let row_off = (y0 + y) * stride;
        let mut x = 0usize;
        while x < w {
            let off = row_off + (x0 + x) * 4;
            if off + 3 <= canvas.len()
                && (canvas[off] != 0 || canvas[off + 1] != 0 || canvas[off + 2] != 0)
            {
                return true;
            }
            x += step_x;
        }
        y += step_y;
    }
    false
}

#[cfg(windows)]
fn backfill_monitor_via_gdi(
    canvas: &mut [u8],
    bounds: VirtualDesktopBounds,
    disp: &DisplayInfo,
) -> Result<()> {
    let mon_bounds = VirtualDesktopBounds {
        x: disp.x,
        y: disp.y,
        width: disp.width,
        height: disp.height,
    };
    let mon_bgra = capture_via_gdi(mon_bounds)?;
    let dst_x0 = (disp.x - bounds.x).max(0) as usize;
    let dst_y0 = (disp.y - bounds.y).max(0) as usize;
    let copy_w = (disp.width as usize).min(bounds.width as usize - dst_x0);
    let copy_h = (disp.height as usize).min(bounds.height as usize - dst_y0);
    let src_stride = disp.width as usize * 4;
    let dst_stride = bounds.width as usize * 4;
    for row in 0..copy_h {
        let src_off = row * src_stride;
        let dst_off = (dst_y0 + row) * dst_stride + dst_x0 * 4;
        canvas[dst_off..dst_off + copy_w * 4]
            .copy_from_slice(&mon_bgra[src_off..src_off + copy_w * 4]);
    }
    Ok(())
}

#[cfg(windows)]
fn capture_via_dxgi_cached_once(
    displays: &[DisplayInfo],
    bounds: VirtualDesktopBounds,
) -> Result<(Vec<u8>, bool)> {
    use windows::core::Interface;
    use windows::Win32::Graphics::Direct3D11::{
        ID3D11Texture2D, D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
        D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
        DXGI_FORMAT_R16G16B16A16_FLOAT,
    };
    use windows::Win32::Graphics::Dxgi::{
        DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
    };

    let mut guard = DXGI_CACHE.lock();
    let was_warm = guard
        .as_ref()
        .map(|c| dxgi_cache_matches_layout(c, displays, bounds))
        .unwrap_or(false);

    if !was_warm {
        *guard = Some(init_dxgi_cache(displays, bounds)?);
    }

    let cache = guard.as_mut().unwrap();
    let total_bytes = (bounds.width as usize)
        .checked_mul(bounds.height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| SnaplexError::Capture("virtual desktop size overflow".into()))?;
    let has_prev_frame = cache
        .last_frame_bgra
        .as_ref()
        .map(|b| b.len() == total_bytes)
        .unwrap_or(false);
    let mut canvas = cache
        .last_frame_bgra
        .clone()
        .filter(|b| b.len() == total_bytes)
        .unwrap_or_else(|| vec![0u8; total_bytes]);
    let mut got_any_new_frame = false;
    let mut needs_gdi_backfill: Vec<DisplayInfo> = Vec::new();

    unsafe {
        for out in &mut cache.outputs {
            let mut acquired = None;
            let max_attempts = if was_warm { 2 } else { 4 };
            for attempt in 0..max_attempts {
                let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut resource = None;
                let timeout_ms = if was_warm {
                    if attempt == 0 { 16 } else { 10 }
                } else if attempt == 0 {
                    25
                } else {
                    20
                };
                match out
                    .dupl
                    .AcquireNextFrame(timeout_ms, &mut frame_info, &mut resource)
                {
                    Ok(()) => {
                        if let Some(res) = resource {
                            if should_accept_dxgi_frame(frame_info.LastPresentTime) {
                                acquired = Some(res);
                                break;
                            }
                        }
                        let _ = out.dupl.ReleaseFrame();
                    }
                    Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                        if was_warm && has_prev_frame {
                            // Screen unchanged since last DXGI frame; reuse previous buffer cleanly!
                            break;
                        }
                        continue;
                    }
                    Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                        *guard = None;
                        return Err(SnaplexError::Capture("DXGI_ERROR_ACCESS_LOST".into()));
                    }
                    Err(e) => {
                        *guard = None;
                        return Err(SnaplexError::Capture(format!("AcquireNextFrame: {e}")));
                    }
                }
            }

            let Some(resource) = acquired else {
                // On cold start (no previous cached desktop), a static secondary monitor can
                // time out on DXGI; backfill its exact rect from GDI so it is NEVER solid black!
                if !has_prev_frame {
                    needs_gdi_backfill.push(out.display.clone());
                }
                continue;
            };

            let src_tex: ID3D11Texture2D = resource.cast().map_err(|e| {
                let _ = out.dupl.ReleaseFrame();
                SnaplexError::Capture(format!("cast ID3D11Texture2D: {e}"))
            })?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            src_tex.GetDesc(&mut desc);

            // Guard against rotated/mismatched surface dimensions by falling back to GDI for this output
            if desc.Width != out.display.width || desc.Height != out.display.height {
                let _ = out.dupl.ReleaseFrame();
                needs_gdi_backfill.push(out.display.clone());
                continue;
            }

            if out.staging.is_none()
                || out.staging_w != desc.Width
                || out.staging_h != desc.Height
                || out.staging_fmt != desc.Format
            {
                let staging_desc = D3D11_TEXTURE2D_DESC {
                    Width: desc.Width,
                    Height: desc.Height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: desc.Format,
                    SampleDesc: desc.SampleDesc,
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    MiscFlags: 0,
                };
                let mut staging: Option<ID3D11Texture2D> = None;
                out.device
                    .CreateTexture2D(&staging_desc, None, Some(&mut staging))
                    .map_err(|e| {
                        let _ = out.dupl.ReleaseFrame();
                        SnaplexError::Capture(format!("CreateTexture2D staging: {e}"))
                    })?;
                out.staging = staging;
                out.staging_w = desc.Width;
                out.staging_h = desc.Height;
                out.staging_fmt = desc.Format;
            }

            let staging = out.staging.as_ref().unwrap();
            out.context.CopyResource(staging, &src_tex);
            let _ = out.dupl.ReleaseFrame();

            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            out.context
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|e| SnaplexError::Capture(format!("Map staging texture: {e}")))?;

            let dst_x0 = (out.display.x - bounds.x).max(0) as usize;
            let dst_y0 = (out.display.y - bounds.y).max(0) as usize;
            let copy_w = (desc.Width as usize).min(bounds.width as usize - dst_x0);
            let copy_h = (desc.Height as usize).min(bounds.height as usize - dst_y0);
            let dst_stride = bounds.width as usize * 4;

            let copy_result = if desc.Format == DXGI_FORMAT_B8G8R8A8_UNORM
                || desc.Format == DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
            {
                let src_base = mapped.pData as *const u8;
                let src_pitch = mapped.RowPitch as usize;
                for row in 0..copy_h {
                    let src_row = std::slice::from_raw_parts(
                        src_base.add(row * src_pitch),
                        copy_w * 4,
                    );
                    let dst_off = (dst_y0 + row) * dst_stride + dst_x0 * 4;
                    let dst_row = &mut canvas[dst_off..dst_off + copy_w * 4];
                    dst_row.copy_from_slice(src_row);
                    let (_, u32s, _) = dst_row.align_to_mut::<u32>();
                    for px in u32s.iter_mut() {
                        *px |= 0xFF00_0000;
                    }
                }
                Ok(())
            } else if desc.Format == DXGI_FORMAT_R16G16B16A16_FLOAT {
                let src_base = mapped.pData as *const u8;
                let src_pitch = mapped.RowPitch as usize;
                for row in 0..copy_h {
                    let src_row = std::slice::from_raw_parts(
                        src_base.add(row * src_pitch) as *const u16,
                        copy_w * 4,
                    );
                    let dst_off = (dst_y0 + row) * dst_stride + dst_x0 * 4;
                    let dst_row = &mut canvas[dst_off..dst_off + copy_w * 4];
                    for x in 0..copy_w {
                        let r = f16_to_f32(src_row[x * 4]).max(0.0);
                        let g = f16_to_f32(src_row[x * 4 + 1]).max(0.0);
                        let b = f16_to_f32(src_row[x * 4 + 2]).max(0.0);
                        dst_row[x * 4] = linear_to_srgb_u8(reinhard(b));
                        dst_row[x * 4 + 1] = linear_to_srgb_u8(reinhard(g));
                        dst_row[x * 4 + 2] = linear_to_srgb_u8(reinhard(r));
                        dst_row[x * 4 + 3] = 255;
                    }
                }
                Ok(())
            } else {
                Err(SnaplexError::Capture(format!(
                    "unsupported DXGI surface format: {:?}",
                    desc.Format
                )))
            };

            out.context.Unmap(staging, 0);
            copy_result?;

            // Detect blank uninitialized per-monitor DXGI surface on cold start
            if !has_prev_frame
                && !region_has_non_zero(&canvas, bounds.width as usize, dst_x0, dst_y0, copy_w, copy_h)
            {
                needs_gdi_backfill.push(out.display.clone());
            } else {
                got_any_new_frame = true;
            }
        }
    }

    if !got_any_new_frame && !has_prev_frame {
        return Err(SnaplexError::Capture("DXGI acquired 0 non-blank frames".into()));
    }

    for disp in &needs_gdi_backfill {
        tracing::info!(
            display = %disp.device_name,
            "backfilling static/blank DXGI output via GDI BitBlt"
        );
        backfill_monitor_via_gdi(&mut canvas, bounds, disp)?;
    }

    let sample_non_zero = region_has_non_zero(
        &canvas,
        bounds.width as usize,
        0,
        0,
        bounds.width as usize,
        bounds.height as usize,
    );
    if !sample_non_zero {
        return Err(SnaplexError::Capture(
            "DXGI returned blank initial frame".into(),
        ));
    }

    cache.last_frame_bgra = Some(canvas.clone());
    cache.last_capture_at = Instant::now();
    Ok((canvas, was_warm))
}

#[cfg(windows)]
fn capture_via_gdi(bounds: VirtualDesktopBounds) -> Result<Vec<u8>> {
    use std::mem::size_of;
    use windows::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        SRCCOPY,
    };

    let w = bounds.width as i32;
    let h = bounds.height as i32;
    let total_bytes = (bounds.width as usize)
        .checked_mul(bounds.height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| SnaplexError::Capture("gdi buffer overflow".into()))?;
    let mut bgra = vec![0u8; total_bytes];

    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return Err(SnaplexError::Capture("GetDC(NULL) failed".into()));
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let hbm = CreateCompatibleBitmap(screen_dc, w, h);
        let old = SelectObject(mem_dc, hbm.into());

        let blt = BitBlt(
            mem_dc,
            0,
            0,
            w,
            h,
            Some(screen_dc),
            bounds.x,
            bounds.y,
            SRCCOPY,
        );

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let lines = if blt.is_ok() {
            GetDIBits(
                mem_dc,
                hbm,
                0,
                bounds.height,
                Some(bgra.as_mut_ptr() as *mut _),
                &mut bmi,
                DIB_RGB_COLORS,
            )
        } else {
            0
        };

        SelectObject(mem_dc, old);
        let _ = DeleteObject(hbm.into());
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(None, screen_dc);

        if blt.is_err() || lines == 0 {
            return Err(SnaplexError::Capture("GDI BitBlt/GetDIBits failed".into()));
        }
    }

    // Fast opaque-alpha fill (u32 wordwise OR)
    let (_, u32s, _) = unsafe { bgra.align_to_mut::<u32>() };
    for px in u32s.iter_mut() {
        *px |= 0xFF00_0000;
    }
    Ok(bgra)
}

fn reinhard(v: f32) -> f32 {
    v / (1.0 + v)
}

fn linear_to_srgb_u8(v: f32) -> u8 {
    let clamped = v.clamp(0.0, 1.0);
    let s = if clamped <= 0.003_130_8 {
        clamped * 12.92
    } else {
        1.055 * clamped.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

/// IEEE 754 binary16 -> f32 conversion for HDR DXGI_FORMAT_R16G16B16A16_FLOAT surfaces.
fn f16_to_f32(bits: u16) -> f32 {
    let sign = ((bits >> 15) & 1) as u32;
    let exp = ((bits >> 10) & 0x1F) as u32;
    let frac = (bits & 0x03FF) as u32;
    let f_bits = if exp == 0 {
        if frac == 0 {
            sign << 31
        } else {
            let mut e = 127 - 14;
            let mut m = frac;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03FF;
            (sign << 31) | (e << 23) | (m << 13)
        }
    } else if exp == 31 {
        (sign << 31) | (0xFF << 23) | (frac << 13)
    } else {
        (sign << 31) | ((exp + (127 - 15)) << 23) | (frac << 13)
    };
    f32::from_bits(f_bits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_adapter_detection_works() {
        assert!(detect_virtual_adapter_reason("Meta Virtual Monitor", "").is_some());
        assert!(
            detect_virtual_adapter_reason("GameViewer Virtual Display Adapter", "").is_some()
        );
        assert!(detect_virtual_adapter_reason("NVIDIA GeForce RTX 4090", "Generic PnP Monitor").is_none());
    }

    #[test]
    fn compute_bounds_filters_virtual_and_supports_negative_coords() {
        let displays = vec![
            DisplayInfo {
                id: "0".into(),
                device_name: r"\\.\DISPLAY1".into(),
                adapter_name: "NVIDIA RTX".into(),
                x: 0,
                y: 0,
                width: 3840,
                height: 2160,
                work_x: 0,
                work_y: 0,
                work_width: 3840,
                work_height: 2088,
                dpi_x: 144,
                dpi_y: 144,
                scale_factor: 1.5,
                is_primary: true,
                is_virtual: false,
                virtual_reason: None,
            },
            DisplayInfo {
                id: "1".into(),
                device_name: r"\\.\DISPLAY2".into(),
                adapter_name: "NVIDIA RTX".into(),
                x: -1920,
                y: 0,
                width: 1920,
                height: 1080,
                work_x: -1920,
                work_y: 0,
                work_width: 1920,
                work_height: 1040,
                dpi_x: 96,
                dpi_y: 96,
                scale_factor: 1.0,
                is_primary: false,
                is_virtual: false,
                virtual_reason: None,
            },
            DisplayInfo {
                id: "2".into(),
                device_name: r"\\.\DISPLAY3".into(),
                adapter_name: "Meta Virtual Monitor".into(),
                x: 3840,
                y: 0,
                width: 1920,
                height: 1080,
                work_x: 3840,
                work_y: 0,
                work_width: 1920,
                work_height: 1080,
                dpi_x: 96,
                dpi_y: 96,
                scale_factor: 1.0,
                is_primary: false,
                is_virtual: true,
                virtual_reason: Some("virtual".into()),
            },
        ];

        let bounds = compute_virtual_bounds(&displays).expect("bounds");
        assert_eq!(bounds.x, -1920);
        assert_eq!(bounds.y, 0);
        assert_eq!(bounds.width, 5760);
        assert_eq!(bounds.height, 2160);

        let frame = CapturedFrame {
            id: "test".into(),
            bounds,
            width: bounds.width,
            height: bounds.height,
            primary_scale: 1.5,
            bgra: Vec::new(),
            capture_backend: "test".into(),
            capture_ms: 0,
            displays,
        };
        // Region on left secondary monitor (local x=100 -> abs x=-1820, scale 1.0)
        assert_eq!(
            frame.scale_for_rect(PhysicalRect {
                x: 100,
                y: 100,
                width: 200,
                height: 200,
            }),
            1.0
        );
        // Region on primary 4K monitor (local x=2000 -> abs x=80, scale 1.5)
        assert_eq!(
            frame.scale_for_rect(PhysicalRect {
                x: 2000,
                y: 100,
                width: 200,
                height: 200,
            }),
            1.5
        );
    }

    #[test]
    fn crop_bgra_exact_pixels() {
        // 4x4 frame, each pixel encodes (x, y, 100, 255)
        let mut frame = Vec::with_capacity(4 * 4 * 4);
        for y in 0..4u8 {
            for x in 0..4u8 {
                frame.extend_from_slice(&[x, y, 100, 255]);
            }
        }
        let (cw, ch, cropped) = crop_bgra(
            &frame,
            4,
            4,
            PhysicalRect {
                x: 1,
                y: 2,
                width: 2,
                height: 2,
            },
        )
        .expect("crop");
        assert_eq!((cw, ch), (2, 2));
        assert_eq!(&cropped[0..4], &[1, 2, 100, 255]);
        assert_eq!(&cropped[4..8], &[2, 2, 100, 255]);
        assert_eq!(&cropped[8..12], &[1, 3, 100, 255]);
        assert_eq!(&cropped[12..16], &[2, 3, 100, 255]);

        // Short BGRA buffer must return Err instead of panicking
        let short = vec![0u8; 8];
        assert!(crop_bgra(
            &short,
            4,
            4,
            PhysicalRect {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
            }
        )
        .is_err());
    }

    #[test]
    fn region_has_non_zero_detects_single_blank_monitor_in_dual_canvas() {
        // Simulated 8x4 dual-monitor canvas: left half (0..4) populated, right half (4..8) all black
        let mut canvas = vec![0u8; 8 * 4 * 4];
        for y in 0..4usize {
            for x in 0..4usize {
                let off = (y * 8 + x) * 4;
                canvas[off..off + 4].copy_from_slice(&[30, 40, 50, 255]);
            }
        }
        assert!(region_has_non_zero(&canvas, 8, 0, 0, 4, 4));
        assert!(!region_has_non_zero(&canvas, 8, 4, 0, 4, 4));
    }

    #[test]
    fn dxgi_frame_acceptance_rejects_zero_present_time() {
        assert!(!should_accept_dxgi_frame(0));
        assert!(should_accept_dxgi_frame(1));
        assert!(should_accept_dxgi_frame(123_456_789));
    }

    #[test]
    fn frame_store_evicts_oldest_and_deduplicates_reinserted_id() {
        let mk = |id: &str| CapturedFrame {
            id: id.into(),
            bounds: VirtualDesktopBounds {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            },
            width: 1,
            height: 1,
            primary_scale: 1.0,
            bgra: vec![0; 4],
            capture_backend: "test".into(),
            capture_ms: 0,
            displays: Vec::new(),
        };

        let store = FrameStore::new(2);
        store.insert(mk("f1"));
        store.insert(mk("f2"));
        // Re-inserting f1 refreshes its recency so f2 becomes oldest
        store.insert(mk("f1"));
        store.insert(mk("f3"));
        assert!(store.get("f1").is_some());
        assert!(store.get("f3").is_some());
        assert!(store.get("f2").is_none());

        store.clear();
        assert!(store.get("f1").is_none());
        assert!(store.get("f3").is_none());

        // FrameStore::default() must retain inserted frames (max_frames >= 1, not 0)
        let default_store = FrameStore::default();
        default_store.insert(mk("d1"));
        assert!(default_store.get("d1").is_some());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_mixed_dpi_crop_local_downsamples_1x_monitor_to_native_pixels() {
        let d_primary = DisplayInfo {
            id: "display-0".into(),
            device_name: "CGDisplay-1".into(),
            adapter_name: "Built-in".into(),
            x: 0,
            y: 0,
            width: 200,
            height: 200,
            work_x: 0,
            work_y: 0,
            work_width: 200,
            work_height: 200,
            dpi_x: 192,
            dpi_y: 192,
            scale_factor: 2.0,
            is_primary: true,
            is_virtual: false,
            virtual_reason: None,
        };
        let d_secondary = DisplayInfo {
            id: "display-1".into(),
            device_name: "CGDisplay-2".into(),
            adapter_name: "External 1x".into(),
            x: 200,
            y: 0,
            width: 200,
            height: 200,
            work_x: 200,
            work_y: 0,
            work_width: 200,
            work_height: 200,
            dpi_x: 96,
            dpi_y: 96,
            scale_factor: 1.0,
            is_primary: false,
            is_virtual: false,
            virtual_reason: None,
        };
        let frame = CapturedFrame {
            id: "mixed".into(),
            bounds: VirtualDesktopBounds {
                x: 0,
                y: 0,
                width: 400,
                height: 200,
            },
            width: 400,
            height: 200,
            primary_scale: 2.0,
            bgra: vec![128u8; 400 * 200 * 4],
            capture_backend: "screencapturekit".into(),
            capture_ms: 0,
            displays: vec![d_primary, d_secondary],
        };

        // Crop on 2x primary keeps 1:1 canvas dimensions
        let (pw, ph, pbuf) = frame
            .crop_local(PhysicalRect {
                x: 10,
                y: 10,
                width: 80,
                height: 60,
            })
            .expect("primary crop");
        assert_eq!((pw, ph), (80, 60));
        assert_eq!(pbuf.len(), 80 * 60 * 4);

        // Crop on 1x secondary downsamples from 2x canvas space (80x60) to native 1x (40x30)
        let (sw, sh, sbuf) = frame
            .crop_local(PhysicalRect {
                x: 210,
                y: 10,
                width: 80,
                height: 60,
            })
            .expect("secondary crop");
        assert_eq!((sw, sh), (40, 30));
        assert_eq!(sbuf.len(), 40 * 30 * 4);
    }
}
