// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Support short-lived `--ocr-worker` subprocess mode without starting Tauri/WebView2.
    if std::env::args().any(|a| a == "--ocr-worker") {
        if let Err(e) = snaplex_core::ocr::worker::run_ocr_worker_stdio() {
            eprintln!("snaplex ocr worker error: {e}");
            std::process::exit(1);
        }
        return;
    }

    snaplex_lib::run();
}
