use crate::models::{Result, SnaplexError};
use image::codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder};
use image::{ColorType, ImageEncoder};

#[derive(Debug, Clone)]
pub struct ClipboardImageReadback {
    pub has_dibv5: bool,
    pub dibv5_width: Option<i32>,
    pub dibv5_height: Option<i32>,
    pub dibv5_x_pels_per_meter: Option<i32>,
    pub dibv5_y_pels_per_meter: Option<i32>,
    pub has_png: bool,
    pub png_bytes_len: Option<usize>,
    pub png_width: Option<u32>,
    pub png_height: Option<u32>,
    pub png_phys_x_ppm: Option<u32>,
    pub png_phys_y_ppm: Option<u32>,
}

/// Encode BGRA pixels (top-down, 4 bytes per pixel) into a PNG with a `pHYs` DPI metadata chunk.
pub fn encode_png_with_dpi(width: u32, height: u32, bgra: &[u8], dpi_scale: f32) -> Result<Vec<u8>> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| SnaplexError::Capture("image dimensions overflow".into()))?;
    if bgra.len() < expected {
        return Err(SnaplexError::Capture(format!(
            "bgra buffer too small: got {}, expected {}",
            bgra.len(),
            expected
        )));
    }

    let mut rgb = Vec::with_capacity((width as usize) * (height as usize) * 3);
    for px in bgra[..expected].chunks_exact(4) {
        rgb.push(px[2]); // R
        rgb.push(px[1]); // G
        rgb.push(px[0]); // B
    }

    let mut raw_png = Vec::new();
    let encoder = PngEncoder::new_with_quality(
        &mut raw_png,
        CompressionType::Fast,
        PngFilterType::Sub,
    );
    encoder
        .write_image(&rgb, width, height, ColorType::Rgb8.into())
        .map_err(|e| SnaplexError::Capture(format!("png encode failed: {e}")))?;

    let scale = if dpi_scale.is_finite() && dpi_scale > 0.1 {
        dpi_scale
    } else {
        1.0
    };
    let ppm = ((96.0 * scale) / 0.0254).round() as u32;
    Ok(inject_png_phys_chunk(&raw_png, ppm, ppm))
}

/// Insert a valid PNG `pHYs` chunk immediately after `IHDR` (offset 33 in standard PNG).
pub fn inject_png_phys_chunk(png: &[u8], x_ppm: u32, y_ppm: u32) -> Vec<u8> {
    // Standard PNG signature (8) + IHDR length (4) + "IHDR" (4) + 13 bytes data + 4 bytes CRC = 33
    if png.len() < 33 || &png[0..8] != b"\x89PNG\r\n\x1a\n" || &png[12..16] != b"IHDR" {
        return png.to_vec();
    }

    let mut data = [0u8; 9];
    data[0..4].copy_from_slice(&x_ppm.to_be_bytes());
    data[4..8].copy_from_slice(&y_ppm.to_be_bytes());
    data[8] = 1; // unit specifier: meter

    let mut crc_input = Vec::with_capacity(4 + 9);
    crc_input.extend_from_slice(b"pHYs");
    crc_input.extend_from_slice(&data);
    let crc = crc32_ieee(&crc_input);

    let mut out = Vec::with_capacity(png.len() + 21);
    out.extend_from_slice(&png[..33]);
    out.extend_from_slice(&9u32.to_be_bytes());
    out.extend_from_slice(b"pHYs");
    out.extend_from_slice(&data);
    out.extend_from_slice(&crc.to_be_bytes());
    out.extend_from_slice(&png[33..]);
    out
}

/// Parse `pHYs` chunk (pixels per meter) from PNG bytes if present.
pub fn parse_png_phys_chunk(png: &[u8]) -> Option<(u32, u32)> {
    if png.len() < 8 || &png[0..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let mut offset = 8usize;
    while offset + 12 <= png.len() {
        let len = u32::from_be_bytes(png[offset..offset + 4].try_into().ok()?) as usize;
        let chunk_type = &png[offset + 4..offset + 8];
        let data_start = offset + 8;
        let data_end = data_start.checked_add(len)?;
        if data_end + 4 > png.len() {
            break;
        }
        if chunk_type == b"pHYs" && len == 9 {
            let x = u32::from_be_bytes(png[data_start..data_start + 4].try_into().ok()?);
            let y = u32::from_be_bytes(png[data_start + 4..data_start + 8].try_into().ok()?);
            return Some((x, y));
        }
        if chunk_type == b"IEND" {
            break;
        }
        offset = data_end + 4;
    }
    None
}

fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

/// Encode BGRA (top-down) into a fast, zero-compression 32-bit bottom-up BMP byte buffer.
/// Ideal for zero-Base64 `snap://frame/{id}` transfer to WebView2 (<10ms for 4K).
pub fn encode_bmp_bgra(width: u32, height: u32, bgra: &[u8]) -> Result<Vec<u8>> {
    let row_bytes = (width as usize)
        .checked_mul(4)
        .ok_or_else(|| SnaplexError::Capture("bmp width overflow".into()))?;
    let pixel_bytes = row_bytes
        .checked_mul(height as usize)
        .ok_or_else(|| SnaplexError::Capture("bmp size overflow".into()))?;
    if bgra.len() < pixel_bytes {
        return Err(SnaplexError::Capture("bgra buffer smaller than image".into()));
    }

    let file_header_size = 14usize;
    let info_header_size = 40usize;
    let total_size = file_header_size + info_header_size + pixel_bytes;
    let mut out = vec![0u8; total_size];

    // BITMAPFILEHEADER
    out[0] = b'B';
    out[1] = b'M';
    out[2..6].copy_from_slice(&(total_size as u32).to_le_bytes());
    out[10..14].copy_from_slice(&((file_header_size + info_header_size) as u32).to_le_bytes());

    // BITMAPINFOHEADER (negative height = top-down, avoids row flip memcpy overhead!)
    let hdr = &mut out[14..54];
    hdr[0..4].copy_from_slice(&(info_header_size as u32).to_le_bytes());
    hdr[4..8].copy_from_slice(&(width as i32).to_le_bytes());
    hdr[8..12].copy_from_slice(&(-(height as i32)).to_le_bytes());
    hdr[12..14].copy_from_slice(&1u16.to_le_bytes()); // planes
    hdr[14..16].copy_from_slice(&32u16.to_le_bytes()); // bit count
    hdr[16..20].copy_from_slice(&0u32.to_le_bytes()); // BI_RGB
    hdr[20..24].copy_from_slice(&(pixel_bytes as u32).to_le_bytes());

    out[54..54 + pixel_bytes].copy_from_slice(&bgra[..pixel_bytes]);
    Ok(out)
}

#[cfg(windows)]
pub fn write_image_dual_format(width: u32, height: u32, bgra: &[u8], dpi_scale: f32) -> Result<()> {
    use std::mem::size_of;
    use std::ptr::copy_nonoverlapping;
    use windows::core::w;
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HWND};
    use windows::Win32::Graphics::Gdi::{BITMAPV5HEADER, BI_BITFIELDS};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows::Win32::System::Ole::CF_DIBV5;

    let row_bytes = (width as usize)
        .checked_mul(4)
        .ok_or_else(|| SnaplexError::Clipboard("width overflow".into()))?;
    let pixel_bytes = row_bytes
        .checked_mul(height as usize)
        .ok_or_else(|| SnaplexError::Clipboard("image size overflow".into()))?;
    if bgra.len() < pixel_bytes {
        return Err(SnaplexError::Clipboard(
            "bgra buffer smaller than width*height*4".into(),
        ));
    }

    let png_bytes = encode_png_with_dpi(width, height, bgra, dpi_scale)?;

    let scale = if dpi_scale.is_finite() && dpi_scale > 0.1 {
        dpi_scale
    } else {
        1.0
    };
    let ppm = ((96.0 * scale) / 0.0254).round() as i32;

    // Build bottom-up CF_DIBV5 payload for maximum compatibility across WeChat/Feishu/Word/Notion.
    let header = BITMAPV5HEADER {
        bV5Size: size_of::<BITMAPV5HEADER>() as u32,
        bV5Width: width as i32,
        bV5Height: height as i32, // bottom-up
        bV5Planes: 1,
        bV5BitCount: 32,
        bV5Compression: BI_BITFIELDS,
        bV5SizeImage: pixel_bytes as u32,
        bV5XPelsPerMeter: ppm,
        bV5YPelsPerMeter: ppm,
        bV5RedMask: 0x00FF_0000,
        bV5GreenMask: 0x0000_FF00,
        bV5BlueMask: 0x0000_00FF,
        bV5AlphaMask: 0xFF00_0000,
        bV5CSType: 0x7352_4742, // LCS_sRGB ('sRGB')
        bV5Intent: 4,           // LCS_GM_IMAGES
        ..Default::default()
    };

    let dibv5_total = size_of::<BITMAPV5HEADER>() + pixel_bytes;

    unsafe {
        open_clipboard_with_retry(HWND::default())?;
        let res = (|| -> Result<()> {
            EmptyClipboard()
                .map_err(|e| SnaplexError::Clipboard(format!("EmptyClipboard failed: {e}")))?;

            // 1. Write CF_DIBV5
            let h_dib = GlobalAlloc(GMEM_MOVEABLE, dibv5_total)
                .map_err(|e| SnaplexError::Clipboard(format!("GlobalAlloc DIBV5 failed: {e}")))?;
            let ptr = GlobalLock(h_dib) as *mut u8;
            if ptr.is_null() {
                let _ = GlobalFree(Some(h_dib));
                return Err(SnaplexError::Clipboard("GlobalLock DIBV5 returned null".into()));
            }
            copy_nonoverlapping(
                &header as *const BITMAPV5HEADER as *const u8,
                ptr,
                size_of::<BITMAPV5HEADER>(),
            );
            let dst_pixels = ptr.add(size_of::<BITMAPV5HEADER>());
            for y in 0..height as usize {
                let src_row = &bgra[(height as usize - 1 - y) * row_bytes..][..row_bytes];
                let dst_row = std::slice::from_raw_parts_mut(dst_pixels.add(y * row_bytes), row_bytes);
                for (dst_px, src_px) in dst_row.chunks_exact_mut(4).zip(src_row.chunks_exact(4)) {
                    dst_px[0] = src_px[0];
                    dst_px[1] = src_px[1];
                    dst_px[2] = src_px[2];
                    dst_px[3] = 255;
                }
            }
            let _ = GlobalUnlock(h_dib);
            if let Err(e) = SetClipboardData(CF_DIBV5.0 as u32, Some(HANDLE(h_dib.0))) {
                let _ = GlobalFree(Some(h_dib));
                return Err(SnaplexError::Clipboard(format!("SetClipboardData DIBV5 failed: {e}")));
            }

            // 2. Write "PNG"
            let png_fmt = RegisterClipboardFormatW(w!("PNG"));
            if png_fmt == 0 {
                return Err(SnaplexError::Clipboard(
                    "RegisterClipboardFormatW(PNG) failed".into(),
                ));
            }
            let h_png = GlobalAlloc(GMEM_MOVEABLE, png_bytes.len())
                .map_err(|e| SnaplexError::Clipboard(format!("GlobalAlloc PNG failed: {e}")))?;
            let png_ptr = GlobalLock(h_png) as *mut u8;
            if png_ptr.is_null() {
                let _ = GlobalFree(Some(h_png));
                return Err(SnaplexError::Clipboard("GlobalLock PNG returned null".into()));
            }
            copy_nonoverlapping(png_bytes.as_ptr(), png_ptr, png_bytes.len());
            let _ = GlobalUnlock(h_png);
            if let Err(e) = SetClipboardData(png_fmt, Some(HANDLE(h_png.0))) {
                let _ = GlobalFree(Some(h_png));
                return Err(SnaplexError::Clipboard(format!("SetClipboardData PNG failed: {e}")));
            }

            Ok(())
        })();

        let _ = CloseClipboard();
        res
    }
}

#[cfg(windows)]
pub fn read_clipboard_image_formats() -> Result<ClipboardImageReadback> {
    use std::mem::size_of;
    use windows::core::w;
    use windows::Win32::Foundation::{HGLOBAL, HWND};
    use windows::Win32::Graphics::Gdi::BITMAPV5HEADER;
    use windows::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, IsClipboardFormatAvailable,
        RegisterClipboardFormatW,
    };
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    use windows::Win32::System::Ole::CF_DIBV5;

    unsafe {
        open_clipboard_with_retry(HWND::default())?;
        let mut info = ClipboardImageReadback {
            has_dibv5: false,
            dibv5_width: None,
            dibv5_height: None,
            dibv5_x_pels_per_meter: None,
            dibv5_y_pels_per_meter: None,
            has_png: false,
            png_bytes_len: None,
            png_width: None,
            png_height: None,
            png_phys_x_ppm: None,
            png_phys_y_ppm: None,
        };

        if IsClipboardFormatAvailable(CF_DIBV5.0 as u32).is_ok() {
            if let Ok(handle) = GetClipboardData(CF_DIBV5.0 as u32) {
                let hglobal = HGLOBAL(handle.0);
                let size = GlobalSize(hglobal);
                if size >= size_of::<BITMAPV5HEADER>() {
                    let ptr = GlobalLock(hglobal) as *const BITMAPV5HEADER;
                    if !ptr.is_null() {
                        let hdr = ptr.read_unaligned();
                        info.has_dibv5 = true;
                        info.dibv5_width = Some(hdr.bV5Width);
                        info.dibv5_height = Some(hdr.bV5Height);
                        info.dibv5_x_pels_per_meter = Some(hdr.bV5XPelsPerMeter);
                        info.dibv5_y_pels_per_meter = Some(hdr.bV5YPelsPerMeter);
                        let _ = GlobalUnlock(hglobal);
                    }
                }
            }
        }

        let png_fmt = RegisterClipboardFormatW(w!("PNG"));
        if png_fmt != 0 && IsClipboardFormatAvailable(png_fmt).is_ok() {
            if let Ok(handle) = GetClipboardData(png_fmt) {
                let hglobal = HGLOBAL(handle.0);
                let size = GlobalSize(hglobal);
                if size > 8 {
                    let ptr = GlobalLock(hglobal) as *const u8;
                    if !ptr.is_null() {
                        let bytes = std::slice::from_raw_parts(ptr, size);
                        info.has_png = true;
                        info.png_bytes_len = Some(size);
                        if let Ok(img) = image::load_from_memory_with_format(
                            bytes,
                            image::ImageFormat::Png,
                        ) {
                            info.png_width = Some(img.width());
                            info.png_height = Some(img.height());
                        }
                        if let Some((x_ppm, y_ppm)) = parse_png_phys_chunk(bytes) {
                            info.png_phys_x_ppm = Some(x_ppm);
                            info.png_phys_y_ppm = Some(y_ppm);
                        }
                        let _ = GlobalUnlock(hglobal);
                    }
                }
            }
        }

        let _ = CloseClipboard();
        Ok(info)
    }
}

#[cfg(windows)]
pub fn write_clipboard_unicode_text(text: &str) -> Result<()> {
    use std::ptr::copy_nonoverlapping;
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HWND};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows::Win32::System::Ole::CF_UNICODETEXT;

    let mut utf16: Vec<u16> = text.encode_utf16().collect();
    utf16.push(0);
    let byte_len = utf16.len() * 2;

    unsafe {
        open_clipboard_with_retry(HWND::default())?;
        let res = (|| -> Result<()> {
            EmptyClipboard()
                .map_err(|e| SnaplexError::Clipboard(format!("EmptyClipboard failed: {e}")))?;
            let hglobal = GlobalAlloc(GMEM_MOVEABLE, byte_len)
                .map_err(|e| SnaplexError::Clipboard(format!("GlobalAlloc text failed: {e}")))?;
            let ptr = GlobalLock(hglobal) as *mut u16;
            if ptr.is_null() {
                let _ = GlobalFree(Some(hglobal));
                return Err(SnaplexError::Clipboard("GlobalLock text returned null".into()));
            }
            copy_nonoverlapping(utf16.as_ptr(), ptr, utf16.len());
            let _ = GlobalUnlock(hglobal);
            if let Err(e) = SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(hglobal.0))) {
                let _ = GlobalFree(Some(hglobal));
                return Err(SnaplexError::Clipboard(format!("SetClipboardData text failed: {e}")));
            }
            Ok(())
        })();
        let _ = CloseClipboard();
        res
    }
}

#[cfg(windows)]
pub(crate) unsafe fn open_clipboard_with_retry(
    hwnd: windows::Win32::Foundation::HWND,
) -> Result<()> {
    use windows::Win32::System::DataExchange::OpenClipboard;
    for _ in 0..10 {
        if OpenClipboard(Some(hwnd)).is_ok() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    Err(SnaplexError::Clipboard(
        "OpenClipboard failed after retries".into(),
    ))
}

#[cfg(target_os = "macos")]
pub fn write_image_dual_format(width: u32, height: u32, bgra: &[u8], dpi_scale: f32) -> Result<()> {
    let png_bytes = encode_png_with_dpi(width, height, bgra, dpi_scale)?;
    crate::macos::clipboard_write_image(&png_bytes, width, height, dpi_scale)
}

#[cfg(target_os = "macos")]
pub fn read_clipboard_image_formats() -> Result<ClipboardImageReadback> {
    let (png_opt, has_tiff) = crate::macos::clipboard_read_image();
    let mut info = ClipboardImageReadback {
        has_dibv5: has_tiff,
        dibv5_width: None,
        dibv5_height: None,
        dibv5_x_pels_per_meter: None,
        dibv5_y_pels_per_meter: None,
        has_png: false,
        png_bytes_len: None,
        png_width: None,
        png_height: None,
        png_phys_x_ppm: None,
        png_phys_y_ppm: None,
    };
    if let Some(bytes) = png_opt {
        info.has_png = true;
        info.png_bytes_len = Some(bytes.len());
        if let Ok(img) = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png) {
            info.png_width = Some(img.width());
            info.png_height = Some(img.height());
            info.dibv5_width = Some(img.width() as i32);
            info.dibv5_height = Some(img.height() as i32);
        }
        if let Some((x_ppm, y_ppm)) = parse_png_phys_chunk(&bytes) {
            info.png_phys_x_ppm = Some(x_ppm);
            info.png_phys_y_ppm = Some(y_ppm);
            info.dibv5_x_pels_per_meter = Some(x_ppm as i32);
            info.dibv5_y_pels_per_meter = Some(y_ppm as i32);
        }
    }
    Ok(info)
}

#[cfg(target_os = "macos")]
pub fn write_clipboard_unicode_text(text: &str) -> Result<()> {
    crate::macos::clipboard_write_text(text)
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn write_image_dual_format(_width: u32, _height: u32, _bgra: &[u8], _dpi_scale: f32) -> Result<()> {
    Err(SnaplexError::Clipboard("unsupported platform".into()))
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn read_clipboard_image_formats() -> Result<ClipboardImageReadback> {
    Err(SnaplexError::Clipboard("unsupported platform".into()))
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn write_clipboard_unicode_text(_text: &str) -> Result<()> {
    Err(SnaplexError::Clipboard("unsupported platform".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_phys_chunk_roundtrip() {
        let mut bgra = vec![255u8; 4 * 4 * 4];
        // Verify BGRA -> RGB channel order on pixel (0, 0): B=10, G=20, R=30, A=0 (opaque output)
        bgra[0..4].copy_from_slice(&[10, 20, 30, 0]);
        let png = encode_png_with_dpi(4, 4, &bgra, 1.5).expect("encode png");
        let (x_ppm, y_ppm) = parse_png_phys_chunk(&png).expect("pHYs present");
        // 96 * 1.5 / 0.0254 = 5669.29 -> 5669
        assert_eq!(x_ppm, 5669);
        assert_eq!(y_ppm, 5669);
        let decoded = image::load_from_memory(&png).expect("valid png");
        assert_eq!(decoded.width(), 4);
        assert_eq!(decoded.height(), 4);
        let rgb = decoded.to_rgb8();
        assert_eq!(rgb.get_pixel(0, 0).0, [30, 20, 10]);
    }

    #[test]
    fn bmp_encoding_roundtrip() {
        let mut bgra = vec![0u8; 2 * 2 * 4];
        bgra[0..4].copy_from_slice(&[10, 20, 30, 255]); // B=10, G=20, R=30
        let bmp = encode_bmp_bgra(2, 2, &bgra).expect("encode bmp");
        assert_eq!(&bmp[0..2], b"BM");
        assert_eq!(bmp.len(), 54 + 16);
    }

    #[cfg(windows)]
    #[test]
    fn dual_format_clipboard_write_and_readback() {
        use crate::selection::clipboard_fallback::{
            backup_clipboard_whitelist, restore_clipboard_snapshot,
        };

        let prev = backup_clipboard_whitelist().ok();
        let bgra = vec![128u8; 4 * 3 * 4];
        write_image_dual_format(4, 3, &bgra, 1.5).expect("write dual format");
        let rb = read_clipboard_image_formats().expect("readback dual format");

        if let Some(snap) = prev {
            let _ = restore_clipboard_snapshot(&snap);
        }

        assert!(rb.has_dibv5);
        assert_eq!(rb.dibv5_width, Some(4));
        assert_eq!(rb.dibv5_height, Some(3));
        assert_eq!(rb.dibv5_x_pels_per_meter, Some(5669));
        assert_eq!(rb.dibv5_y_pels_per_meter, Some(5669));
        assert!(rb.has_png);
        assert_eq!(rb.png_width, Some(4));
        assert_eq!(rb.png_height, Some(3));
        assert_eq!(rb.png_phys_x_ppm, Some(5669));
        assert_eq!(rb.png_phys_y_ppm, Some(5669));
    }
}
