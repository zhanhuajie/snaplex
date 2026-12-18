//! Phase 0 PoC 4: RapidOCR English Word Spacing & Memory Release Verification
//! Benchmarks:
//! 1. `ch_PP-OCRv5_rec_mobile.onnx` (ZH + EN) vs `en_PP-OCRv5_rec_mobile.onnx` (EN specialist)
//!    vs `en_PP-OCRv4_rec_mobile.onnx` on English prose, Code, and Mixed ZH/EN images
//! 2. Short-lived `OcrWorkerClient` child process (`--ocr-worker`) idle auto-shutdown
//! 3. In-process `RapidOcrManager` unload + `EmptyWorkingSet` comparison

#[cfg(windows)]
fn render_text_to_png(lines: &[&str], font_name: &str, font_px: i32, out_path: &std::path::Path) {
    use std::mem::size_of;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{COLORREF, RECT};
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreateSolidBrush, DeleteDC,
        DeleteObject, DrawTextW, FillRect, GetDC, GetDIBits, ReleaseDC, SelectObject, SetBkMode,
        SetTextColor, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
        DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DT_LEFT, DT_SINGLELINE, FW_NORMAL,
        OUT_DEFAULT_PRECIS, TRANSPARENT,
    };

    let width = 1200u32;
    let line_h = (font_px as u32) + 18;
    let height = 40 + (lines.len() as u32) * line_h + 40;
    let mut bgra = vec![255u8; (width * height * 4) as usize];

    unsafe {
        let screen_dc = GetDC(None);
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let hbm = CreateCompatibleBitmap(screen_dc, width as i32, height as i32);
        let old_bm = SelectObject(mem_dc, hbm.into());

        let bg = CreateSolidBrush(COLORREF(0x00FF_FFFF));
        let full = RECT {
            left: 0,
            top: 0,
            right: width as i32,
            bottom: height as i32,
        };
        FillRect(mem_dc, &full, bg);
        let _ = DeleteObject(bg.into());

        let mut fname: Vec<u16> = font_name.encode_utf16().collect();
        fname.push(0);
        let hfont = CreateFontW(
            -font_px,
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            DEFAULT_PITCH.0 as u32,
            PCWSTR(fname.as_ptr()),
        );
        let old_font = SelectObject(mem_dc, hfont.into());
        SetBkMode(mem_dc, TRANSPARENT);
        SetTextColor(mem_dc, COLORREF(0x0018_1818));

        for (i, line) in lines.iter().enumerate() {
            let mut u16_line: Vec<u16> = line.encode_utf16().collect();
            let top = 32 + (i as i32) * (line_h as i32);
            let mut rc = RECT {
                left: 36,
                top,
                right: (width as i32) - 36,
                bottom: top + (line_h as i32),
            };
            DrawTextW(mem_dc, &mut u16_line, &mut rc, DT_LEFT | DT_SINGLELINE);
        }

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        GetDIBits(
            mem_dc,
            hbm,
            0,
            height,
            Some(bgra.as_mut_ptr() as *mut _),
            &mut bmi,
            DIB_RGB_COLORS,
        );

        SelectObject(mem_dc, old_font);
        let _ = DeleteObject(hfont.into());
        SelectObject(mem_dc, old_bm);
        let _ = DeleteObject(hbm.into());
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(None, screen_dc);
    }

    let mut rgb = Vec::with_capacity((width * height * 3) as usize);
    for px in bgra.chunks_exact(4) {
        rgb.push(px[2]);
        rgb.push(px[1]);
        rgb.push(px[0]);
    }
    let img = image::RgbImage::from_raw(width, height, rgb).expect("rgb image");
    img.save(out_path).expect("save synthetic test png");
}

#[cfg(windows)]
fn main() {
    use snaplex_core::ocr::worker::{run_ocr_worker_stdio, OcrWorkerClient};
    use snaplex_core::ocr::{
        current_process_memory_stats, RapidOcrManager, RapidOcrModelConfig,
    };
    use std::path::PathBuf;
    use std::time::Duration;

    if std::env::args().any(|a| a == "--ocr-worker") {
        run_ocr_worker_stdio().expect("ocr worker stdio failed");
        return;
    }

    println!("=== Phase 0 PoC 4: RapidOCR English Spacing & Memory Recovery ===");

    let model_dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("models/ppocrv5"));
    let cfg_zh = RapidOcrModelConfig::from_dir(&model_dir);
    cfg_zh.validate_files().unwrap_or_else(|e| {
        panic!(
            "Models not found ({e}). Download PP-OCRv5 mobile ONNX models into {} first.",
            model_dir.display()
        )
    });

    let tmp_dir = std::env::temp_dir().join("snaplex_poc4");
    std::fs::create_dir_all(&tmp_dir).expect("create temp dir");

    let en_img = tmp_dir.join("en_prose.png");
    render_text_to_png(
        &[
            "Take it for granted. APIs & HTTP/2 work reliably.",
            "Modern desktop tools should respect memory budgets.",
        ],
        "Segoe UI",
        30,
        &en_img,
    );

    let code_img = tmp_dir.join("code_snippet.png");
    render_text_to_png(
        &[
            "fn main() {",
            "    println!(\"Hello, Snaplex!\");",
            "}",
        ],
        "Consolas",
        28,
        &code_img,
    );

    let mixed_img = tmp_dir.join("mixed_zh_en.png");
    render_text_to_png(
        &[
            "Snaplex 是一款轻量级桌面截图与划词工具。",
            "Supports 4K 150% DPI and offline RapidOCR.",
        ],
        "Microsoft YaHei",
        30,
        &mixed_img,
    );

    // Part A: Short-lived Worker Process (ZH+EN PP-OCRv5) + Memory Recovery
    let mem_before_worker = current_process_memory_stats();
    println!(
        "[MEM] Parent baseline before worker: WS={:.2} MB, Private={:.2} MB",
        mem_before_worker.working_set_mb(),
        mem_before_worker.private_usage_mb()
    );

    let self_exe = std::env::current_exe().expect("current_exe");
    let worker = OcrWorkerClient::new(
        self_exe.clone(),
        vec!["--ocr-worker".into()],
        Duration::from_secs(2),
    );

    let out_en = worker
        .recognize_file(en_img.clone(), cfg_zh.clone())
        .expect("worker ocr en");
    let out_code = worker
        .recognize_file(code_img.clone(), cfg_zh.clone())
        .expect("worker ocr code");
    let out_mixed = worker
        .recognize_file(mixed_img.clone(), cfg_zh.clone())
        .expect("worker ocr mixed");

    let worker_mem = worker
        .worker_memory_stats()
        .expect("worker mem")
        .expect("worker active");
    let parent_during_worker = current_process_memory_stats();
    println!(
        "[MEM] During active worker (ch_PP-OCRv5): Parent WS={:.2} MB, Worker WS={:.2} MB (Private={:.2} MB)",
        parent_during_worker.working_set_mb(),
        worker_mem.working_set_mb(),
        worker_mem.private_usage_mb()
    );

    println!("\n[ch_PP-OCRv5_rec_mobile] English Prose ({}ms):", out_en.elapsed_ms);
    println!("  RAW   : {}", out_en.raw_text.replace('\n', " | "));
    println!("  MERGED: {}", out_en.merged_text);
    println!("[ch_PP-OCRv5_rec_mobile] Code Snippet ({}ms):", out_code.elapsed_ms);
    println!("  RAW   : {}", out_code.raw_text.replace('\n', " | "));
    println!("[ch_PP-OCRv5_rec_mobile] Mixed ZH/EN ({}ms):", out_mixed.elapsed_ms);
    println!("  RAW   : {}", out_mixed.raw_text.replace('\n', " | "));

    // Wait past idle timeout (2s) and verify worker auto-shutdown!
    std::thread::sleep(Duration::from_millis(2100));
    let shut_down = worker.shutdown_if_idle();
    assert!(shut_down, "worker should shut down after idle timeout");
    assert!(!worker.is_running());

    let parent_after_worker = current_process_memory_stats();
    println!(
        "\n[MEM] Parent after worker idle exit: WS={:.2} MB, Private={:.2} MB",
        parent_after_worker.working_set_mb(),
        parent_after_worker.private_usage_mb()
    );
    assert!(
        parent_after_worker.working_set_mb() <= 50.0,
        "Parent WS exceeded 50 MB: {:.2} MB",
        parent_after_worker.working_set_mb()
    );
    assert!(
        out_en.raw_text.contains("Take it for granted."),
        "English word spacing broken! Got: {}",
        out_en.raw_text
    );
    println!("[PASS] Worker idle auto-exit kept parent WS <= 50 MB ({:.2} MB) & English spacing intact!", parent_after_worker.working_set_mb());

    // Part B: Compare dedicated English models (en_PP-OCRv5_rec_mobile / en_PP-OCRv4_rec_mobile) if downloaded
    for (label, filename) in [
        ("en_PP-OCRv5_rec_mobile", "en_PP-OCRv5_rec_mobile.onnx"),
        ("en_PP-OCRv4_rec_mobile", "en_PP-OCRv4_rec_mobile.onnx"),
    ] {
        let rec_path = model_dir.join(filename);
        if rec_path.exists() {
            let mut cfg_en = cfg_zh.clone();
            cfg_en.rec_model_path = rec_path;
            let en_worker = OcrWorkerClient::new(
                self_exe.clone(),
                vec!["--ocr-worker".into()],
                Duration::from_secs(10),
            );
            let en_prose = en_worker
                .recognize_file(en_img.clone(), cfg_en.clone())
                .expect("en worker prose");
            let en_code = en_worker
                .recognize_file(code_img.clone(), cfg_en)
                .expect("en worker code");
            println!("\n[{label}] English Prose ({}ms): {}", en_prose.elapsed_ms, en_prose.raw_text.replace('\n', " | "));
            println!("[{label}] Code Snippet  ({}ms): {}", en_code.elapsed_ms, en_code.raw_text.replace('\n', " | "));
            en_worker.shutdown();
        }
    }

    // Part C: Measure In-Process RapidOcrManager unload + EmptyWorkingSet for comparison
    let mgr = RapidOcrManager::new(cfg_zh);
    let _ = mgr.recognize_file(&en_img).expect("in-process ocr");
    let mem_inproc_loaded = current_process_memory_stats();
    mgr.unload();
    let mem_inproc_unloaded = current_process_memory_stats();
    println!(
        "\n[MEM] In-process comparison: Loaded WS={:.2} MB (Private={:.2} MB) -> Unloaded+Trim WS={:.2} MB (Private={:.2} MB)",
        mem_inproc_loaded.working_set_mb(),
        mem_inproc_loaded.private_usage_mb(),
        mem_inproc_unloaded.working_set_mb(),
        mem_inproc_unloaded.private_usage_mb()
    );

    // Part D: Verify Windows.Media.Ocr zero-footprint fallback (PRD §2.A2)
    {
        let dyn_img = image::open(&mixed_img).expect("open mixed img").to_rgba8();
        let mut bgra = Vec::with_capacity(dyn_img.len());
        for px in dyn_img.chunks_exact(4) {
            bgra.push(px[2]);
            bgra.push(px[1]);
            bgra.push(px[0]);
            bgra.push(255);
        }
        let win_ocr = snaplex_core::ocr::windows_ocr::recognize_bgra_windows_ocr(
            dyn_img.width(),
            dyn_img.height(),
            &bgra,
        )
        .expect("Windows.Media.Ocr fallback should succeed");
        println!(
            "\n[Windows.Media.Ocr fallback] Mixed ZH/EN ({}ms): {}",
            win_ocr.elapsed_ms,
            win_ocr.raw_text.replace('\n', " | ")
        );
        assert!(
            !win_ocr.raw_text.trim().is_empty(),
            "Windows.Media.Ocr fallback returned empty text"
        );
        println!("[PASS] Windows.Media.Ocr fallback verified!");
    }

    let _ = std::fs::remove_dir_all(&tmp_dir);
    println!("=== PoC 4 PASSED ===");
}

#[cfg(not(windows))]
fn main() {
    eprintln!("PoC 4 requires Windows");
}
