//! Pure-Rust anti-aliased Lucide-style vector icon rasterizer (4×4 MSAA analytic SDF).
//! Used by `NativeOverlay`, `NativeActionBar`, and `NativeToast` to draw crisp,
//! rounded-cap monochrome icons instead of aliased 1-bit GDI line primitives.

use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UiIcon {
    Copy,
    Globe,
    Sparkles,
    MessageSquare,
    Search,
    ScanText,
    Close,
    CheckCircle,
    Info,
    AlertTriangle,
    AlertCircle,
}

const VIEWBOX: f32 = 24.0;

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    if (edge1 - edge0).abs() <= 1e-6 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Unsigned distance to a line segment `a -> b`. Subtracting `half_w` yields a capsule SDF
/// with smooth rounded caps and joins.
#[inline]
fn dist_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = (bax * bax + bay * bay).max(1e-6);
    let h = ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0);
    (pax - bax * h).hypot(pay - bay * h)
}

/// Signed distance to a rounded rectangle outline centered at `(cx, cy)` with half-extents `(hx, hy)`.
#[inline]
fn sd_rounded_box_outline(
    px: f32,
    py: f32,
    cx: f32,
    cy: f32,
    hx: f32,
    hy: f32,
    r: f32,
) -> f32 {
    let qx = (px - cx).abs() - hx + r;
    let qy = (py - cy).abs() - hy + r;
    let outside = qx.max(0.0).hypot(qy.max(0.0));
    let inside = qx.max(qy).min(0.0);
    (outside + inside - r).abs()
}

/// Unsigned distance to a circle outline centered at `(cx, cy)` with radius `r`.
#[inline]
fn dist_circle_outline(px: f32, py: f32, cx: f32, cy: f32, r: f32) -> f32 {
    ((px - cx).hypot(py - cy) - r).abs()
}

/// Gradient-normalized unsigned distance to an axis-aligned ellipse outline centered at `(cx, cy)`.
#[inline]
fn dist_ellipse_outline(px: f32, py: f32, cx: f32, cy: f32, rx: f32, ry: f32) -> f32 {
    let dx = px - cx;
    let dy = py - cy;
    let nx = dx / rx.max(1e-4);
    let ny = dy / ry.max(1e-4);
    let f = nx.hypot(ny) - 1.0;
    let gx = dx / (rx * rx).max(1e-4);
    let gy = dy / (ry * ry).max(1e-4);
    let grad = (gx.hypot(gy) / nx.hypot(ny).max(1e-4)).max(1e-4);
    (f / grad).abs()
}

/// Unsigned distance to a corner quarter-arc centered at `(cx, cy)` in quadrant `(sx, sy)` (`±1`).
#[inline]
fn dist_quarter_arc(px: f32, py: f32, cx: f32, cy: f32, r: f32, sx: f32, sy: f32) -> f32 {
    let dx = px - cx;
    let dy = py - cy;
    if dx * sx >= 0.0 && dy * sy >= 0.0 {
        (dx.hypot(dy) - r).abs()
    } else {
        f32::MAX
    }
}

/// Gradient-normalized unsigned distance to a concave 4-point superellipse star outline.
#[inline]
fn dist_star_outline(px: f32, py: f32, cx: f32, cy: f32, radius: f32, p: f32) -> f32 {
    let ax = (px - cx).abs();
    let ay = (py - cy).abs();
    let v = ax.powf(p) + ay.powf(p);
    let r_p = radius.powf(p);
    let gx = p * ax.max(1e-3).powf(p - 1.0);
    let gy = p * ay.max(1e-3).powf(p - 1.0);
    let grad = gx.hypot(gy).max(0.45);
    ((v - r_p) / grad).abs()
}

/// Unsigned distance to a solid dot centered at `(cx, cy)` with radius `r`.
/// Returned already shifted relative to stroke half-width so callers can take `.min(d - stroke_half)`.
#[inline]
fn sd_filled_circle(px: f32, py: f32, cx: f32, cy: f32, r: f32) -> f32 {
    (px - cx).hypot(py - cy) - r
}

/// Signed distance to the given Lucide-style icon at canonical `24×24` viewBox coordinates.
fn sample_icon_sd(icon: UiIcon, x: f32, y: f32, stroke_half: f32) -> f32 {
    let stroke_d = match icon {
        // Lucide `copy`: front rounded rect + back L-frame peeking top-left
        UiIcon::Copy => {
            let front = sd_rounded_box_outline(x, y, 14.2, 14.2, 6.0, 6.0, 1.8);
            let b_left = dist_segment(x, y, 4.0, 13.8, 4.0, 5.8);
            let b_top = dist_segment(x, y, 5.8, 4.0, 13.8, 4.0);
            let b_arc = dist_quarter_arc(x, y, 5.8, 5.8, 1.8, -1.0, -1.0);
            front.min(b_left).min(b_top).min(b_arc)
        }
        // Lucide `globe`: outer circle + equator + vertical meridian ellipse
        UiIcon::Globe => {
            let outer = dist_circle_outline(x, y, 12.0, 12.0, 8.8);
            let equator = dist_segment(x, y, 3.2, 12.0, 20.8, 12.0);
            let meridian = dist_ellipse_outline(x, y, 12.0, 12.0, 3.9, 8.8);
            outer.min(equator).min(meridian)
        }
        // Lucide `sparkles`: large 4-point star + small top-right accent star
        UiIcon::Sparkles => {
            let main_star = dist_star_outline(x, y, 10.6, 12.4, 7.2, 0.68);
            let plus_v = dist_segment(x, y, 19.0, 4.2, 19.0, 8.4);
            let plus_h = dist_segment(x, y, 16.9, 6.3, 21.1, 6.3);
            let dot = dist_circle_outline(x, y, 18.6, 18.2, 1.1);
            main_star.min(plus_v).min(plus_h).min(dot)
        }
        // Lucide `message-square`: rounded speech bubble with bottom-left tail
        UiIcon::MessageSquare => {
            let left = dist_segment(x, y, 4.2, 6.2, 4.2, 19.5);
            let top = dist_segment(x, y, 6.2, 4.2, 17.8, 4.2);
            let right = dist_segment(x, y, 19.8, 6.2, 19.8, 14.0);
            let bottom = dist_segment(x, y, 17.8, 16.0, 8.0, 16.0);
            let tail = dist_segment(x, y, 4.2, 19.5, 8.0, 16.0);
            let a_tl = dist_quarter_arc(x, y, 6.2, 6.2, 2.0, -1.0, -1.0);
            let a_tr = dist_quarter_arc(x, y, 17.8, 6.2, 2.0, 1.0, -1.0);
            let a_br = dist_quarter_arc(x, y, 17.8, 14.0, 2.0, 1.0, 1.0);
            left.min(top)
                .min(right)
                .min(bottom)
                .min(tail)
                .min(a_tl)
                .min(a_tr)
                .min(a_br)
        }
        // Lucide `search`: crisp circle + 45° handle
        UiIcon::Search => {
            let circle = dist_circle_outline(x, y, 10.6, 10.6, 6.6);
            let handle = dist_segment(x, y, 15.5, 15.5, 20.0, 20.0);
            circle.min(handle)
        }
        // Lucide `scan-text`: 4 rounded corner brackets + 3 text lines
        UiIcon::ScanText => {
            let c_r = 1.9;
            let tl = dist_segment(x, y, 3.6, 8.2, 3.6, 5.5)
                .min(dist_segment(x, y, 5.5, 3.6, 8.2, 3.6))
                .min(dist_quarter_arc(x, y, 5.5, 5.5, c_r, -1.0, -1.0));
            let tr = dist_segment(x, y, 15.8, 3.6, 18.5, 3.6)
                .min(dist_segment(x, y, 20.4, 5.5, 20.4, 8.2))
                .min(dist_quarter_arc(x, y, 18.5, 5.5, c_r, 1.0, -1.0));
            let bl = dist_segment(x, y, 3.6, 15.8, 3.6, 18.5)
                .min(dist_segment(x, y, 5.5, 20.4, 8.2, 20.4))
                .min(dist_quarter_arc(x, y, 5.5, 18.5, c_r, -1.0, 1.0));
            let br = dist_segment(x, y, 15.8, 20.4, 18.5, 20.4)
                .min(dist_segment(x, y, 20.4, 18.5, 20.4, 15.8))
                .min(dist_quarter_arc(x, y, 18.5, 18.5, c_r, 1.0, 1.0));
            let l1 = dist_segment(x, y, 7.6, 8.8, 14.4, 8.8);
            let l2 = dist_segment(x, y, 7.6, 12.0, 16.4, 12.0);
            let l3 = dist_segment(x, y, 7.6, 15.2, 13.0, 15.2);
            tl.min(tr).min(bl).min(br).min(l1).min(l2).min(l3)
        }
        // Lucide `x`: clean diagonal cross
        UiIcon::Close => {
            let a = dist_segment(x, y, 6.2, 6.2, 17.8, 17.8);
            let b = dist_segment(x, y, 17.8, 6.2, 6.2, 17.8);
            a.min(b)
        }
        // Lucide `check-circle-2`: circle + checkmark
        UiIcon::CheckCircle => {
            let circle = dist_circle_outline(x, y, 12.0, 12.0, 8.8);
            let chk_a = dist_segment(x, y, 8.4, 12.2, 10.9, 14.7);
            let chk_b = dist_segment(x, y, 10.9, 14.7, 15.8, 9.5);
            circle.min(chk_a).min(chk_b)
        }
        // Lucide `info`: circle + vertical stem + dot
        UiIcon::Info => {
            let circle = dist_circle_outline(x, y, 12.0, 12.0, 8.8);
            let stem = dist_segment(x, y, 12.0, 11.4, 12.0, 15.8);
            let dot = sd_filled_circle(x, y, 12.0, 8.2, 1.05);
            return (circle.min(stem) - stroke_half).min(dot);
        }
        // Lucide `alert-triangle`: rounded triangle + exclamation mark
        UiIcon::AlertTriangle => {
            let s1 = dist_segment(x, y, 12.0, 4.3, 20.1, 18.8);
            let s2 = dist_segment(x, y, 20.1, 18.8, 3.9, 18.8);
            let s3 = dist_segment(x, y, 3.9, 18.8, 12.0, 4.3);
            let stem = dist_segment(x, y, 12.0, 9.6, 12.0, 13.6);
            let dot = sd_filled_circle(x, y, 12.0, 16.4, 1.0);
            return (s1.min(s2).min(s3).min(stem) - stroke_half).min(dot);
        }
        // Lucide `alert-circle`: circle + exclamation mark
        UiIcon::AlertCircle => {
            let circle = dist_circle_outline(x, y, 12.0, 12.0, 8.8);
            let stem = dist_segment(x, y, 12.0, 8.0, 12.0, 12.4);
            let dot = sd_filled_circle(x, y, 12.0, 15.6, 1.05);
            return (circle.min(stem) - stroke_half).min(dot);
        }
    };
    stroke_d - stroke_half
}

/// Rasterize `icon` into a `size_px × size_px` grayscale alpha coverage mask (`0..=255`)
/// using 4×4 MSAA and tight analytic SDF anti-aliasing.
pub fn rasterize_icon_alpha(icon: UiIcon, size_px: u32) -> Vec<u8> {
    let sz = size_px.max(1);
    let mut out = vec![0u8; (sz * sz) as usize];
    let samples = 4u32;
    let px_units = VIEWBOX / sz as f32;
    let aa = 0.12 * px_units;
    let stroke_half = if sz <= 16 { 1.0 } else { 0.9 };
    let inv_samples = 1.0 / ((samples * samples) as f32);

    for y in 0..sz {
        for x in 0..sz {
            let mut acc = 0.0f32;
            for sy in 0..samples {
                let fy = (y as f32 + (sy as f32 + 0.5) / samples as f32) * px_units;
                for sx in 0..samples {
                    let fx = (x as f32 + (sx as f32 + 0.5) / samples as f32) * px_units;
                    let sd = sample_icon_sd(icon, fx, fy, stroke_half);
                    acc += 1.0 - smoothstep(-aa, aa, sd);
                }
            }
            let alpha = (acc * inv_samples).clamp(0.0, 1.0);
            out[(y * sz + x) as usize] = (alpha * 255.0).round() as u8;
        }
    }
    out
}

type IconAlphaCache = HashMap<(UiIcon, u32), Arc<Vec<u8>>>;

fn cached_icon_alpha(icon: UiIcon, size_px: u32) -> Arc<Vec<u8>> {
    static CACHE: OnceLock<Mutex<IconAlphaCache>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(hit) = cache.lock().get(&(icon, size_px)).cloned() {
        return hit;
    }
    let rendered = Arc::new(rasterize_icon_alpha(icon, size_px));
    let mut guard = cache.lock();
    if guard.len() >= 128 {
        guard.clear();
    }
    guard
        .entry((icon, size_px))
        .or_insert_with(|| rendered.clone())
        .clone()
}

/// Draw `icon` centered at `(cx, cy)` onto `hdc` with true per-pixel alpha blending
/// via `GdiAlphaBlend` (`AC_SRC_ALPHA`).
///
/// # Safety
/// `hdc` must be a valid Win32 GDI device context handle for the duration of the call.
#[cfg(windows)]
pub unsafe fn draw_ui_icon(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    icon: UiIcon,
    cx: i32,
    cy: i32,
    size_px: i32,
    color: windows::Win32::Foundation::COLORREF,
) {
    use std::ffi::c_void;
    use std::mem::size_of;
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiAlphaBlend, SelectObject,
        AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
        DIB_RGB_COLORS,
    };

    let sz = size_px.max(8) as u32;
    let alpha_mask = cached_icon_alpha(icon, sz);

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: sz as i32,
            biHeight: -(sz as i32), // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mem_dc = CreateCompatibleDC(Some(hdc));
    if mem_dc.is_invalid() {
        return;
    }

    let mut bits: *mut c_void = std::ptr::null_mut();
    let Ok(dib) = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
        let _ = DeleteDC(mem_dc);
        return;
    };
    if bits.is_null() {
        let _ = DeleteObject(dib.into());
        let _ = DeleteDC(mem_dc);
        return;
    }

    let r = (color.0 & 0xFF) as u16;
    let g = ((color.0 >> 8) & 0xFF) as u16;
    let b = ((color.0 >> 16) & 0xFF) as u16;

    let dst = std::slice::from_raw_parts_mut(bits as *mut u8, (sz * sz * 4) as usize);
    for (i, &a_u8) in alpha_mask.iter().enumerate() {
        let a = a_u8 as u16;
        let off = i * 4;
        // Premultiplied BGRA required by GdiAlphaBlend + AC_SRC_ALPHA
        dst[off] = ((b * a + 127) / 255) as u8;
        dst[off + 1] = ((g * a + 127) / 255) as u8;
        dst[off + 2] = ((r * a + 127) / 255) as u8;
        dst[off + 3] = a_u8;
    }

    let old = SelectObject(mem_dc, dib.into());
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let dx = cx - (sz as i32) / 2;
    let dy = cy - (sz as i32) / 2;
    let _ = GdiAlphaBlend(
        hdc,
        dx,
        dy,
        sz as i32,
        sz as i32,
        mem_dc,
        0,
        0,
        sz as i32,
        sz as i32,
        blend,
    );

    SelectObject(mem_dc, old);
    let _ = DeleteObject(dib.into());
    let _ = DeleteDC(mem_dc);
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_ICONS: [UiIcon; 11] = [
        UiIcon::Copy,
        UiIcon::Globe,
        UiIcon::Sparkles,
        UiIcon::MessageSquare,
        UiIcon::Search,
        UiIcon::ScanText,
        UiIcon::Close,
        UiIcon::CheckCircle,
        UiIcon::Info,
        UiIcon::AlertTriangle,
        UiIcon::AlertCircle,
    ];

    #[test]
    fn all_icons_rasterize_with_antialiasing_and_clean_padding() {
        for size in [14u32, 24u32] {
            for icon in ALL_ICONS {
                let mask = rasterize_icon_alpha(icon, size);
                assert_eq!(mask.len(), (size * size) as usize);
                let max_a = mask.iter().copied().max().unwrap_or(0);
                assert!(
                    max_a >= 200,
                    "icon {icon:?} at {size}px should have strong coverage, got max {max_a}"
                );
                let has_aa = mask.iter().any(|&a| a > 0 && a < 255);
                assert!(
                    has_aa,
                    "icon {icon:?} at {size}px should contain anti-aliased edge pixels"
                );
                // Four outer corner pixels must remain completely transparent
                let s = size as usize;
                assert_eq!(mask[0], 0, "icon {icon:?} top-left corner must be transparent");
                assert_eq!(mask[s - 1], 0, "icon {icon:?} top-right corner must be transparent");
                assert_eq!(mask[(s - 1) * s], 0, "icon {icon:?} bottom-left corner must be transparent");
                assert_eq!(
                    mask[s * s - 1],
                    0,
                    "icon {icon:?} bottom-right corner must be transparent"
                );
            }
        }
    }
}
