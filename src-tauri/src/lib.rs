use parking_lot::{Condvar, Mutex};
use snaplex_core::action_bar::NativeActionBar;
use snaplex_core::ai::{builtin_provider_presets, ProviderPreset};
use snaplex_core::capture::clipboard::write_image_dual_format;
use snaplex_core::capture::{
    capture_virtual_desktop, ensure_per_monitor_v2_dpi_awareness, enumerate_displays,
    release_capture_gpu_resources, release_capture_gpu_resources_if_idle, FrameStore,
};
use snaplex_core::models::{
    ActionBarAction, DisplayInfo, FrameMetadata, OcrOutput, PhysicalRect, ProcessMemoryStats,
    SelectionEvent,
};
use snaplex_core::ocr::windows_ocr::recognize_bgra_windows_ocr;
use snaplex_core::ocr::worker::OcrWorkerClient;
use snaplex_core::ocr::{
    current_process_memory_stats, trim_process_working_set, RapidOcrModelConfig,
};
use snaplex_core::selection::filter::SelectionBlacklist;
use snaplex_core::selection::SelectionMonitor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, State, WebviewUrl,
    WebviewWindowBuilder,
};

struct AppState {
    frames: Arc<FrameStore>,
    selection_monitor: Mutex<Option<SelectionMonitor>>,
    user_selection_paused: AtomicBool,
    native_bar: Mutex<Option<NativeActionBar>>,
    last_selection: Mutex<Option<SelectionEvent>>,
    ocr_worker: Arc<OcrWorkerClient>,
    ocr_model_dir: PathBuf,
    watchdog_stop: Arc<(Mutex<bool>, Condvar)>,
    watchdog_handle: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl AppState {
    fn is_shutting_down(&self) -> bool {
        *self.watchdog_stop.0.lock()
    }

    fn resume_selection_monitor(&self) {
        let user_paused = self.user_selection_paused.load(Ordering::Acquire);
        if let Some(mon) = self.selection_monitor.lock().as_ref() {
            mon.set_paused(user_paused);
        }
    }

    /// Idempotently tear down all background watchdogs, hooks, native windows, worker subprocesses,
    /// and cached GPU/frame buffers before exiting the application.
    fn shutdown(&self) {
        // 1. Signal and immediately wake the idle watchdog thread, then join it outside locks.
        {
            let (lock, cvar) = &*self.watchdog_stop;
            let mut stopped = lock.lock();
            *stopped = true;
            cvar.notify_all();
        }
        let wd = self.watchdog_handle.lock().take();
        if let Some(handle) = wd {
            let _ = handle.join();
        }

        // 2. Drop SelectionMonitor outside its mutex first so WH_MOUSE_LL unhooks and
        //    worker/dismiss threads finish before native_bar is destroyed.
        let mon = self.selection_monitor.lock().take();
        drop(mon);

        // 3. Destroy the native WS_EX_NOACTIVATE action bar window & message loop thread.
        let bar = self.native_bar.lock().take();
        drop(bar);

        // 4. Permanently close the `--ocr-worker` client (kills idle or in-flight child
        //    subprocesses without deadlocking and blocks any post-shutdown respawn).
        let _ = self.ocr_worker.close();

        // 5. Release cached frames and DXGI/D3D11 GPU duplication resources.
        self.frames.clear();
        release_capture_gpu_resources();
    }
}

fn spawn_idle_watchdog(
    watchdog_stop: Arc<(Mutex<bool>, Condvar)>,
    ocr_worker: Arc<OcrWorkerClient>,
) -> Option<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("snaplex-idle-watchdog".into())
        .spawn(move || {
            let (lock, cvar) = &*watchdog_stop;
            let mut stopped = lock.lock();
            while !*stopped {
                let wait_res = cvar.wait_for(&mut stopped, Duration::from_secs(10));
                if *stopped {
                    break;
                }
                if !wait_res.timed_out() {
                    continue;
                }
                drop(stopped);
                if ocr_worker.shutdown_if_idle() {
                    tracing::info!("RapidOCR worker auto-exited after 60s idle");
                }
                if release_capture_gpu_resources_if_idle(Duration::from_secs(60)) {
                    trim_process_working_set();
                    tracing::info!("DXGI capture GPU cache evicted after 60s idle");
                }
                stopped = lock.lock();
            }
        })
        .ok()
}

fn shutdown_runtime_resources(app: &AppHandle) {
    app.state::<AppState>().shutdown();
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct CropCopySummary {
    width: u32,
    height: u32,
    dpi_scale: f32,
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ActionBarEventPayload {
    action: ActionBarAction,
    selection: Option<SelectionEvent>,
}

fn resolve_ocr_model_dir() -> PathBuf {
    let cwd_candidate = PathBuf::from("models/ppocrv5");
    if cwd_candidate.exists() {
        return cwd_candidate;
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut dir = exe.parent();
        for _ in 0..4 {
            let Some(d) = dir else { break };
            let candidate = d.join("models/ppocrv5");
            if candidate.exists() {
                return candidate;
            }
            dir = d.parent();
        }
    }
    cwd_candidate
}

fn handle_action_bar_click(app: &AppHandle, action: ActionBarAction) {
    let state = app.state::<AppState>();
    let sel = state.last_selection.lock().clone();
    if action == ActionBarAction::Copy {
        if let Some(ref ev) = sel {
            let _ = snaplex_core::capture::clipboard::write_clipboard_unicode_text(
                &ev.payload.text,
            );
            let _ = app.emit(
                "snaplex-toast",
                format!("已复制选中文本（{} 字）", ev.payload.text.chars().count()),
            );
        }
    }
    let _ = app.emit(
        "action-bar-clicked",
        ActionBarEventPayload {
            action,
            selection: sel,
        },
    );
}

async fn open_or_focus_settings_window(app: AppHandle) {
    if let Some(w) = app.get_webview_window("settings") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }

    let url = WebviewUrl::App("index.html?win=settings".into());
    match WebviewWindowBuilder::new(&app, "settings", url)
        .title("Snaplex — 控制台与 Phase 0 PoC 验证")
        .inner_size(980.0, 680.0)
        .resizable(true)
        .center()
        .build()
    {
        Ok(w) => {
            let _ = w.show();
            let _ = w.set_focus();
        }
        Err(e) => {
            tracing::error!(error = %e, "failed to recreate settings window");
        }
    }
}

async fn start_screenshot_overlay_impl(app: AppHandle) -> Result<FrameMetadata, String> {
    let state = app.state::<AppState>();
    if state.is_shutting_down() {
        return Err("application is shutting down".into());
    }

    // Temporarily suspend global selection detection while screenshot overlay is active (PRD §2.A0),
    // without modifying `user_selection_paused`.
    if let Some(mon) = state.selection_monitor.lock().as_ref() {
        mon.set_paused(true);
    }
    if let Some(bar) = state.native_bar.lock().as_ref() {
        bar.hide();
    }
    if let Some(wb) = app.get_webview_window("action-bar") {
        let _ = wb.hide();
    }

    let frame = match tokio::task::spawn_blocking(capture_virtual_desktop).await {
        Ok(Ok(frame)) => frame,
        Ok(Err(e)) => {
            state.resume_selection_monitor();
            return Err(e.to_string());
        }
        Err(e) => {
            state.resume_selection_monitor();
            return Err(format!("capture task join error: {e}"));
        }
    };
    if state.is_shutting_down() {
        release_capture_gpu_resources();
        return Err("application is shutting down".into());
    }
    let meta = frame.metadata();
    let frame_id = meta.id.clone();
    state.frames.insert(frame);

    // Close existing overlay if any
    if let Some(existing) = app.get_webview_window("overlay") {
        let _ = existing.destroy();
    }

    let url = WebviewUrl::App(format!("index.html?win=overlay&frameId={frame_id}").into());
    let win = WebviewWindowBuilder::new(&app, "overlay", url)
        .title("Snaplex Capture Overlay")
        .decorations(false)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .visible(false)
        .build()
        .map_err(|e| {
            // Restore selection monitor if window creation fails
            close_overlay_and_resume(&app, &state);
            e.to_string()
        })?;

    let _ = win.set_position(PhysicalPosition::new(meta.bounds.x, meta.bounds.y));
    let _ = win.set_size(PhysicalSize::new(meta.bounds.width, meta.bounds.height));
    let _ = win.show();
    let _ = win.set_focus();

    Ok(meta)
}

#[tauri::command]
fn get_displays() -> Result<Vec<DisplayInfo>, String> {
    enumerate_displays().map_err(|e| e.to_string())
}

#[tauri::command]
fn get_memory_stats() -> ProcessMemoryStats {
    current_process_memory_stats()
}

#[tauri::command]
fn get_provider_presets() -> Vec<ProviderPreset> {
    builtin_provider_presets()
}

#[tauri::command]
fn get_selection_paused(state: State<'_, AppState>) -> bool {
    state.user_selection_paused.load(Ordering::Acquire)
}

#[tauri::command]
fn set_selection_paused(state: State<'_, AppState>, paused: bool) -> bool {
    state.user_selection_paused.store(paused, Ordering::SeqCst);
    if let Some(mon) = state.selection_monitor.lock().as_ref() {
        mon.set_paused(paused);
    }
    paused
}

#[tauri::command]
async fn start_screenshot_overlay(app: AppHandle) -> Result<FrameMetadata, String> {
    start_screenshot_overlay_impl(app).await
}

#[tauri::command]
fn get_frame_metadata(
    state: State<'_, AppState>,
    frame_id: String,
) -> Result<FrameMetadata, String> {
    state
        .frames
        .get(&frame_id)
        .map(|f| f.metadata())
        .ok_or_else(|| format!("frame not found: {frame_id}"))
}

#[tauri::command]
async fn copy_cropped_frame(
    app: AppHandle,
    state: State<'_, AppState>,
    frame_id: String,
    rect: PhysicalRect,
) -> Result<CropCopySummary, String> {
    let frame = state
        .frames
        .get(&frame_id)
        .ok_or_else(|| format!("frame not found: {frame_id}"))?;
    let dpi_scale = frame.scale_for_rect(rect);

    let (cw, ch) = tokio::task::spawn_blocking(move || -> Result<(u32, u32), String> {
        let (cw, ch, cropped) = frame.crop_local(rect).map_err(|e| e.to_string())?;
        write_image_dual_format(cw, ch, &cropped, dpi_scale).map_err(|e| e.to_string())?;
        Ok((cw, ch))
    })
    .await
    .map_err(|e| format!("copy task join error: {e}"))??;

    state.frames.remove(&frame_id);
    close_overlay_and_resume(&app, &state);

    let _ = app.emit(
        "snaplex-toast",
        format!("已复制图像 {}×{} (CF_DIBV5 + PNG)", cw, ch),
    );

    Ok(CropCopySummary {
        width: cw,
        height: ch,
        dpi_scale,
    })
}

#[tauri::command]
async fn ocr_cropped_frame(
    app: AppHandle,
    state: State<'_, AppState>,
    frame_id: String,
    rect: PhysicalRect,
    merge_paragraphs: bool,
) -> Result<OcrOutput, String> {
    let frame = state
        .frames
        .get(&frame_id)
        .ok_or_else(|| format!("frame not found: {frame_id}"))?;
    let ocr_worker = state.ocr_worker.clone();
    let model_dir = state.ocr_model_dir.clone();
    let frame_id_clone = frame_id.clone();

    let ocr_res = tokio::task::spawn_blocking(move || -> Result<OcrOutput, String> {
        let (cw, ch, cropped) = frame.crop_local(rect).map_err(|e| e.to_string())?;
        let cfg = RapidOcrModelConfig::from_dir(&model_dir);

        if cfg.validate_files().is_ok() {
            let rgb = snaplex_core::ocr::bgra_to_rgb_image(cw, ch, &cropped)
                .map_err(|e| e.to_string())?;
            let tmp_path = std::env::temp_dir().join(format!("snaplex_ocr_{frame_id_clone}.png"));
            rgb.save(&tmp_path).map_err(|e| e.to_string())?;
            let res = ocr_worker.recognize_file(tmp_path.clone(), cfg);
            let _ = std::fs::remove_file(&tmp_path);
            res.map_err(|e| e.to_string())
        } else {
            // PRD §2.A2: zero-footprint Windows.Media.Ocr fallback when local RapidOCR models are missing
            tracing::warn!(
                dir = %model_dir.display(),
                "RapidOCR models missing; falling back to Windows.Media.Ocr"
            );
            recognize_bgra_windows_ocr(cw, ch, &cropped).map_err(|e| e.to_string())
        }
    })
    .await
    .map_err(|e| format!("ocr task join error: {e}"))?;

    state.frames.remove(&frame_id);
    close_overlay_and_resume(&app, &state);

    let output = ocr_res?;
    let text_to_copy = if merge_paragraphs {
        &output.merged_text
    } else {
        &output.raw_text
    };

    if !text_to_copy.trim().is_empty() {
        snaplex_core::capture::clipboard::write_clipboard_unicode_text(text_to_copy)
            .map_err(|e| e.to_string())?;
        let preview: String = text_to_copy.chars().take(24).collect();
        let _ = app.emit(
            "snaplex-toast",
            format!("已识别并复制 {} 字：{}", text_to_copy.chars().count(), preview),
        );
    } else {
        let _ = app.emit("snaplex-toast", "未识别到文本（已保留原有剪贴板）");
    }

    Ok(output)
}

#[tauri::command]
fn cancel_overlay(app: AppHandle, state: State<'_, AppState>, frame_id: Option<String>) {
    if let Some(id) = frame_id {
        state.frames.remove(&id);
    }
    close_overlay_and_resume(&app, &state);
}

fn close_overlay_and_resume(app: &AppHandle, state: &AppState) {
    if let Some(win) = app.get_webview_window("overlay") {
        let _ = win.destroy();
    }
    // Only resume selection monitor if the user did NOT explicitly pause global selection.
    state.resume_selection_monitor();
}

#[tauri::command]
fn show_native_action_bar(state: State<'_, AppState>, x: i32, y: i32) -> Result<(), String> {
    if let Some(bar) = state.native_bar.lock().as_ref() {
        bar.show_at(x, y);
        Ok(())
    } else {
        Err("native action bar unavailable".into())
    }
}

#[tauri::command]
fn hide_native_action_bar(state: State<'_, AppState>) {
    if let Some(bar) = state.native_bar.lock().as_ref() {
        bar.hide();
    }
}

#[tauri::command]
async fn show_webview_action_bar(app: AppHandle, x: i32, y: i32) -> Result<usize, String> {
    let win = if let Some(w) = app.get_webview_window("action-bar") {
        w
    } else {
        WebviewWindowBuilder::new(
            &app,
            "action-bar",
            WebviewUrl::App("index.html?win=action-bar".into()),
        )
        .title("Snaplex Action Bar")
        .decorations(false)
        .shadow(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .focused(false)
        .inner_size(280.0, 42.0)
        .build()
        .map_err(|e| e.to_string())?
    };

    let _ = win.set_position(PhysicalPosition::new(x, y));

    #[cfg(windows)]
    let subclassed = {
        let hwnd = win.hwnd().map_err(|e| e.to_string())?;
        snaplex_core::action_bar::apply_webview_noactivate_guard(hwnd.0 as isize)
            .map_err(|e| e.to_string())?
    };
    #[cfg(not(windows))]
    let subclassed = 0usize;

    let _ = win.show();
    Ok(subclassed)
}

#[tauri::command]
fn hide_webview_action_bar(app: AppHandle) {
    if let Some(win) = app.get_webview_window("action-bar") {
        let _ = win.hide();
    }
}

#[tauri::command]
fn trigger_webview_action_bar_action(app: AppHandle, action: ActionBarAction) {
    if let Some(win) = app.get_webview_window("action-bar") {
        let _ = win.hide();
    }
    handle_action_bar_click(&app, action);
}

pub fn run() {
    ensure_per_monitor_v2_dpi_awareness();
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .try_init();

    let frames = Arc::new(FrameStore::new(2));
    let frames_proto = frames.clone();

    let self_exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("snaplex.exe"));
    let ocr_worker = Arc::new(OcrWorkerClient::new(
        self_exe,
        vec!["--ocr-worker".into()],
        Duration::from_secs(60),
    ));
    let ocr_worker_bg = ocr_worker.clone();
    let watchdog_stop = Arc::new((Mutex::new(false), Condvar::new()));
    let watchdog_stop_bg = watchdog_stop.clone();

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .register_asynchronous_uri_scheme_protocol("snap", move |_ctx, request, responder| {
            let path = request.uri().path().trim_start_matches('/').to_string();
            let frames = frames_proto.clone();
            std::thread::spawn(move || {
                // Supported paths:
                //   frame/{id}.bmp  -> zero-Base64 raw 32-bit BMP image bytes
                //   frame/{id}/meta -> JSON frame metadata
                if let Some(rest) = path.strip_prefix("frame/") {
                    if let Some(id) = rest.strip_suffix(".bmp") {
                        if let Some(frame) = frames.get(id) {
                            if let Ok(bmp) = frame.to_bmp_bytes() {
                                responder.respond(
                                    tauri::http::Response::builder()
                                        .status(200)
                                        .header("Content-Type", "image/bmp")
                                        .header("Cache-Control", "no-store")
                                        .header("Access-Control-Allow-Origin", "*")
                                        .body(bmp)
                                        .unwrap(),
                                );
                                return;
                            }
                        }
                    } else if let Some(id) = rest.strip_suffix("/meta") {
                        if let Some(frame) = frames.get(id) {
                            let json = serde_json::to_vec(&frame.metadata()).unwrap_or_default();
                            responder.respond(
                                tauri::http::Response::builder()
                                    .status(200)
                                    .header("Content-Type", "application/json")
                                    .header("Access-Control-Allow-Origin", "*")
                                    .body(json)
                                    .unwrap(),
                            );
                            return;
                        }
                    }
                }

                responder.respond(
                    tauri::http::Response::builder()
                        .status(404)
                        .header("Access-Control-Allow-Origin", "*")
                        .body(b"frame not found".to_vec())
                        .unwrap(),
                );
            });
        })
        .manage(AppState {
            frames,
            selection_monitor: Mutex::new(None),
            user_selection_paused: AtomicBool::new(false),
            native_bar: Mutex::new(None),
            last_selection: Mutex::new(None),
            ocr_worker,
            ocr_model_dir: resolve_ocr_model_dir(),
            watchdog_stop,
            watchdog_handle: Mutex::new(None),
        })
        .setup(move |app| {
            // 1. Background idle watcher for short-lived RapidOCR worker + DXGI capture GPU resources (60s auto-unload)
            let wd = spawn_idle_watchdog(watchdog_stop_bg, ocr_worker_bg);
            *app.state::<AppState>().watchdog_handle.lock() = wd;

            // 2. Spawn Pure Rust Win32 WS_EX_NOACTIVATE Action Bar
            let app_for_bar = app.handle().clone();
            match NativeActionBar::spawn(move |action| {
                handle_action_bar_click(&app_for_bar, action);
            }) {
                Ok(bar) => {
                    *app.state::<AppState>().native_bar.lock() = Some(bar);
                }
                Err(e) => {
                    tracing::error!(error = %e, "failed to spawn NativeActionBar");
                }
            }

            // 3. Start global WH_MOUSE_LL selection monitor with outside-click / scroll auto-dismiss
            let app_for_sel = app.handle().clone();
            let app_for_dismiss = app.handle().clone();
            match SelectionMonitor::start_with_dismiss(
                SelectionBlacklist::default(),
                move |ev| {
                    let state = app_for_sel.state::<AppState>();
                    *state.last_selection.lock() = Some(ev.clone());
                    if let Some(bar) = state.native_bar.lock().as_ref() {
                        bar.show_at(ev.cursor_x, ev.cursor_y);
                    }
                    let _ = app_for_sel.emit("selection-detected", ev);
                },
                move |dismiss| {
                    let state = app_for_dismiss.state::<AppState>();
                    if let Some(bar) = state.native_bar.lock().as_ref() {
                        bar.dismiss_if_outside(dismiss.x, dismiss.y, dismiss.is_scroll);
                    };
                },
            ) {
                Ok(mon) => {
                    *app.state::<AppState>().selection_monitor.lock() = Some(mon);
                }
                Err(e) => {
                    tracing::error!(error = %e, "failed to start SelectionMonitor");
                }
            }

            // 4. System Tray
            let item_capture =
                MenuItem::with_id(app, "capture", "截图 (Ctrl+Alt+A)", true, None::<&str>)?;
            let item_toggle_sel =
                MenuItem::with_id(app, "toggle_sel", "暂停 / 恢复全局划词", true, None::<&str>)?;
            let item_settings =
                MenuItem::with_id(app, "settings", "打开控制台 / 设置", true, None::<&str>)?;
            let item_quit = MenuItem::with_id(app, "quit", "退出 Snaplex", true, None::<&str>)?;
            let menu = Menu::with_items(
                app,
                &[&item_capture, &item_toggle_sel, &item_settings, &item_quit],
            )?;

            let mut tray_builder = TrayIconBuilder::with_id("snaplex-tray")
                .menu(&menu)
                .tooltip("Snaplex — 桌面截图与划词助手")
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "capture" => {
                        let app_handle = app.clone();
                        tauri::async_runtime::spawn(async move {
                            if let Err(e) = start_screenshot_overlay_impl(app_handle.clone()).await
                            {
                                tracing::error!(error = %e, "tray screenshot capture failed");
                                let _ = app_handle.emit("snaplex-toast", format!("截图失败: {e}"));
                            }
                        });
                    }
                    "toggle_sel" => {
                        let state = app.state::<AppState>();
                        let cur = get_selection_paused(state.clone());
                        let next = set_selection_paused(state, !cur);
                        let _ = app.emit(
                            "snaplex-toast",
                            if next {
                                "全局划词已暂停"
                            } else {
                                "全局划词已恢复"
                            },
                        );
                    }
                    "settings" => {
                        let app_handle = app.clone();
                        tauri::async_runtime::spawn(async move {
                            open_or_focus_settings_window(app_handle).await;
                        });
                    }
                    "quit" => {
                        shutdown_runtime_resources(app);
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let app_handle = tray.app_handle().clone();
                        tauri::async_runtime::spawn(async move {
                            open_or_focus_settings_window(app_handle).await;
                        });
                    }
                });

            if let Some(icon) = app.default_window_icon().cloned() {
                tray_builder = tray_builder.icon(icon);
            }
            let _tray = tray_builder.build(app)?;

            // 5. Register default screenshot shortcut (Ctrl+Alt+A) best-effort
            {
                use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};
                let app_hk = app.handle().clone();
                if let Err(e) =
                    app.global_shortcut()
                        .on_shortcut("Ctrl+Alt+A", move |_app, _sc, ev| {
                            if ev.state == ShortcutState::Pressed {
                                let app_handle = app_hk.clone();
                                tauri::async_runtime::spawn(async move {
                                    if let Err(e) =
                                        start_screenshot_overlay_impl(app_handle.clone()).await
                                    {
                                        tracing::error!(
                                            error = %e,
                                            "hotkey screenshot capture failed"
                                        );
                                        let _ = app_handle
                                            .emit("snaplex-toast", format!("截图失败: {e}"));
                                    }
                                });
                            }
                        })
                {
                    tracing::warn!(error = %e, "failed to register global shortcut Ctrl+Alt+A");
                }
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_displays,
            get_memory_stats,
            get_provider_presets,
            get_selection_paused,
            set_selection_paused,
            start_screenshot_overlay,
            get_frame_metadata,
            copy_cropped_frame,
            ocr_cropped_frame,
            cancel_overlay,
            show_native_action_bar,
            hide_native_action_bar,
            show_webview_action_bar,
            hide_webview_action_bar,
            trigger_webview_action_bar_action,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Snaplex Tauri application");

    app.run(|app_handle, event| {
        if let tauri::RunEvent::Exit = event {
            shutdown_runtime_resources(app_handle);
        }
    });
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use snaplex_core::capture::CapturedFrame;
    use snaplex_core::models::VirtualDesktopBounds;
    use std::time::Instant;

    static MONITOR_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn app_state_shutdown_releases_all_resources_idempotently() {
        let _guard = MONITOR_TEST_LOCK.lock();
        let frames = Arc::new(FrameStore::new(2));
        frames.insert(CapturedFrame {
            id: "test-frame".into(),
            bounds: VirtualDesktopBounds {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
            },
            width: 2,
            height: 2,
            primary_scale: 1.0,
            bgra: vec![0u8; 16],
            capture_backend: "test".into(),
            capture_ms: 0,
            displays: Vec::new(),
        });

        let bar = NativeActionBar::spawn(|_| {}).expect("spawn native bar");
        let monitor =
            SelectionMonitor::start(SelectionBlacklist::default(), |_| {}).expect("start monitor");
        let ocr_worker = Arc::new(OcrWorkerClient::new(
            PathBuf::from("cmd.exe"),
            vec!["/C".into(), "more".into()],
            Duration::from_secs(60),
        ));

        // Spawn a real live worker child process via an in-flight call so shutdown must actually terminate it.
        let ocr_bg = ocr_worker.clone();
        let cfg = RapidOcrModelConfig::from_dir("models/ppocrv5");
        let cfg_bg = cfg.clone();
        let inflight = std::thread::spawn(move || {
            ocr_bg.recognize_file(PathBuf::from("dummy.png"), cfg_bg)
        });
        let spawn_deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < spawn_deadline && !ocr_worker.is_running() {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(ocr_worker.is_running(), "test worker subprocess should be live before shutdown");

        let watchdog_stop = Arc::new((Mutex::new(false), Condvar::new()));
        let watchdog_handle = spawn_idle_watchdog(watchdog_stop.clone(), ocr_worker.clone());
        assert!(watchdog_handle.is_some());

        let state = AppState {
            frames,
            selection_monitor: Mutex::new(Some(monitor)),
            user_selection_paused: AtomicBool::new(false),
            native_bar: Mutex::new(Some(bar)),
            last_selection: Mutex::new(None),
            ocr_worker,
            ocr_model_dir: PathBuf::from("models/ppocrv5"),
            watchdog_stop,
            watchdog_handle: Mutex::new(watchdog_handle),
        };

        assert!(state.frames.get("test-frame").is_some());
        assert!(state.selection_monitor.lock().is_some());
        assert!(state.native_bar.lock().is_some());

        // First shutdown tears down watchdog, hooks, native bar, live worker, frames & GPU cache fast
        let t0 = Instant::now();
        state.shutdown();
        let elapsed = t0.elapsed();
        assert!(
            elapsed < Duration::from_secs(2),
            "shutdown should wake watchdog & terminate worker promptly (took {:?})",
            elapsed
        );
        assert!(state.is_shutting_down());
        assert!(state.watchdog_handle.lock().is_none());
        assert!(state.selection_monitor.lock().is_none());
        assert!(state.native_bar.lock().is_none());
        assert!(state.ocr_worker.is_closed());
        assert!(!state.ocr_worker.is_running());
        assert!(state.frames.get("test-frame").is_none());

        assert!(
            inflight.join().expect("inflight join").is_err(),
            "in-flight OCR request should abort cleanly on shutdown"
        );
        // Post-shutdown OCR attempt must be rejected without respawning
        assert!(state
            .ocr_worker
            .recognize_file(PathBuf::from("dummy.png"), cfg)
            .is_err());
        assert!(!state.ocr_worker.is_running());

        // Second shutdown (e.g. RunEvent::Exit after tray quit) must be a safe no-op
        state.shutdown();
        assert!(state.selection_monitor.lock().is_none());
        assert!(state.native_bar.lock().is_none());
    }

    #[test]
    fn resume_selection_monitor_respects_user_pause_flag() {
        let _guard = MONITOR_TEST_LOCK.lock();
        let monitor =
            SelectionMonitor::start(SelectionBlacklist::default(), |_| {}).expect("start monitor");
        let state = AppState {
            frames: Arc::new(FrameStore::new(1)),
            selection_monitor: Mutex::new(Some(monitor)),
            user_selection_paused: AtomicBool::new(false),
            native_bar: Mutex::new(None),
            last_selection: Mutex::new(None),
            ocr_worker: Arc::new(OcrWorkerClient::new(
                PathBuf::from("snaplex.exe"),
                vec!["--ocr-worker".into()],
                Duration::from_secs(60),
            )),
            ocr_model_dir: PathBuf::from("models/ppocrv5"),
            watchdog_stop: Arc::new((Mutex::new(false), Condvar::new())),
            watchdog_handle: Mutex::new(None),
        };

        // Simulate screenshot start pausing monitor temporarily while user_selection_paused is false
        state.selection_monitor.lock().as_ref().unwrap().set_paused(true);
        assert!(state.selection_monitor.lock().as_ref().unwrap().is_paused());
        state.resume_selection_monitor();
        assert!(
            !state.selection_monitor.lock().as_ref().unwrap().is_paused(),
            "monitor must resume when user has not explicitly paused selection"
        );

        // When user explicitly paused selection, resume_selection_monitor must keep it paused
        state.user_selection_paused.store(true, Ordering::SeqCst);
        state.selection_monitor.lock().as_ref().unwrap().set_paused(true);
        state.resume_selection_monitor();
        assert!(
            state.selection_monitor.lock().as_ref().unwrap().is_paused(),
            "monitor must stay paused when user explicitly paused selection"
        );

        state.shutdown();
    }
}
