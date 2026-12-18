//! Phase 0 PoC 3: 4K 150% DPI Zero-Copy Screenshot & Dual-Format Clipboard Verification
//! Verifies on this live Windows 11 4K @ 150% DPI machine:
//! 1. PerMonitorV2 DPI awareness + physical display enumeration + virtual display adapter filtering
//! 2. Full virtual desktop capture (DXGI Desktop Duplication / fallback) latency <= 100ms
//! 3. Zero-Base64 BMP encoding latency for `snap://frame/{id}` transport
//! 4. 1:1 physical pixel cropping + dual-format clipboard (`CF_DIBV5` + `PNG` with DPI `pHYs`) readback

#[cfg(windows)]
fn main() {
    use snaplex_core::capture::clipboard::{
        read_clipboard_image_formats, write_image_dual_format,
    };
    use snaplex_core::capture::{
        capture_virtual_desktop, ensure_per_monitor_v2_dpi_awareness, enumerate_displays,
    };
    use snaplex_core::models::PhysicalRect;
    use std::time::Instant;

    ensure_per_monitor_v2_dpi_awareness();
    println!("=== Phase 0 PoC 3: 4K 150% DPI Zero-Copy Screenshot ===");

    let displays = enumerate_displays().expect("enumerate_displays");
    println!("[INFO] Detected {} display(s):", displays.len());
    for d in &displays {
        println!(
            "  - {} | adapter='{}' | pos=({},{}) size={}x{} | dpi={} ({:.0}%) | primary={} | virtual={} ({:?})",
            d.device_name,
            d.adapter_name,
            d.x,
            d.y,
            d.width,
            d.height,
            d.dpi_x,
            d.scale_factor * 100.0,
            d.is_primary,
            d.is_virtual,
            d.virtual_reason
        );
    }

    let frame_cold = capture_virtual_desktop().expect("capture_virtual_desktop cold");
    println!(
        "[INFO] Cold capture {}x{} ({:.2} MB BGRA) via '{}' in {} ms (primary scale {:.2}x)",
        frame_cold.width,
        frame_cold.height,
        frame_cold.bgra.len() as f64 / (1024.0 * 1024.0),
        frame_cold.capture_backend,
        frame_cold.capture_ms,
        frame_cold.primary_scale
    );

    let frame = capture_virtual_desktop().expect("capture_virtual_desktop warm");
    println!(
        "[INFO] Warm capture {}x{} ({:.2} MB BGRA) via '{}' in {} ms",
        frame.width,
        frame.height,
        frame.bgra.len() as f64 / (1024.0 * 1024.0),
        frame.capture_backend,
        frame.capture_ms
    );

    // Measure zero-Base64 BMP buffer build for `snap://frame/{id}`
    let t_bmp = Instant::now();
    let bmp = frame.to_bmp_bytes().expect("encode bmp");
    let bmp_ms = t_bmp.elapsed().as_millis();
    let warm_total_ms = frame.capture_ms + bmp_ms as u64;
    println!(
        "[INFO] Zero-Base64 BMP payload built: {:.2} MB in {} ms (warm capture+encode = {} ms)",
        bmp.len() as f64 / (1024.0 * 1024.0),
        bmp_ms,
        warm_total_ms
    );
    assert!(
        warm_total_ms <= 100,
        "Warm 4K capture+encode exceeded 100ms gate: {} ms",
        warm_total_ms
    );
    println!("[PASS] Warm 4K capture + zero-Base64 BMP encode = {} ms (<= 100 ms target)!", warm_total_ms);

    let gdi_ref = snaplex_core::capture::capture_virtual_desktop_gdi().expect("gdi ref");
    println!(
        "[INFO] Reference GDI BitBlt 4K capture: {} ms",
        gdi_ref.capture_ms
    );
    snaplex_core::capture::release_capture_gpu_resources();

    // Crop an 820x460 physical pixel region (clamped if screen is smaller)
    let crop_w = 820.min(frame.width);
    let crop_h = 460.min(frame.height);
    let (cw, ch, cropped) = frame
        .crop_local(PhysicalRect {
            x: 100.min((frame.width - crop_w) as i32),
            y: 100.min((frame.height - crop_h) as i32),
            width: crop_w,
            height: crop_h,
        })
        .expect("crop_local");
    assert_eq!((cw, ch), (crop_w, crop_h));
    println!("[PASS] Physical pixel crop exact: {}x{}", cw, ch);

    // Write CF_DIBV5 + PNG dual format with DPI metadata and read back
    let t_clip = Instant::now();
    write_image_dual_format(cw, ch, &cropped, frame.primary_scale).expect("write dual clipboard");
    let clip_ms = t_clip.elapsed().as_millis();
    let readback = read_clipboard_image_formats().expect("readback clipboard");
    println!("[INFO] Dual-format clipboard written in {}ms: {:?}", clip_ms, readback);

    assert!(readback.has_dibv5, "CF_DIBV5 must be present");
    assert_eq!(readback.dibv5_width, Some(cw as i32));
    assert_eq!(readback.dibv5_height, Some(ch as i32));
    assert!(readback.has_png, "PNG clipboard format must be present");
    assert_eq!(readback.png_width, Some(cw));
    assert_eq!(readback.png_height, Some(ch));
    assert!(
        readback.png_phys_x_ppm.is_some() && readback.dibv5_x_pels_per_meter.is_some(),
        "DPI metadata must be present in both CF_DIBV5 and PNG pHYs"
    );

    println!("[PASS] CF_DIBV5 + PNG dual-format clipboard verified with DPI metadata!");
    println!("=== PoC 3 PASSED ===");
}

#[cfg(not(windows))]
fn main() {
    eprintln!("PoC 3 requires Windows");
}
