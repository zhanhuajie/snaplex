mod commands;
mod state;

use parking_lot::{Condvar, Mutex};
use snaplex_core::action_bar::{NativeActionBar, NativeToast, SingleInstanceGuard};
use snaplex_core::ai::{
    build_search_url, open_url_in_default_browser, resolve_quick_translate_target_lang,
    IntensiveMode, DEFAULT_SEARCH_MAX_CHARS,
};
use snaplex_core::capture::clipboard::write_clipboard_unicode_text;
use snaplex_core::capture::{ensure_per_monitor_v2_dpi_awareness, FrameStore};
use snaplex_core::models::ActionBarAction;
use snaplex_core::ocr::worker::OcrWorkerClient;
use snaplex_core::selection::filter::SelectionBlacklist;
use snaplex_core::selection::{
    current_cursor_pos, merge_pdf_hard_linebreaks, SelectionMonitor,
};
use state::{
    emit_toast, open_ask_ai_window, open_or_focus_settings_window, open_quick_ask_ai_window,
    open_result_card_window, shutdown_runtime_resources, spawn_idle_watchdog,
    start_screenshot_overlay_impl, sync_all_themes, sync_tray_menu_labels, ActionBarEventPayload,
    AppState, HotkeyConflict, ResultCardInitPayload, ResultCardKind, TrayMenuItems,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager};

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
            let mac_res = d.join("Resources/models/ppocrv5");
            if mac_res.exists() {
                return mac_res;
            }
            dir = d.parent();
        }
    }
    cwd_candidate
}

pub(crate) fn handle_action_bar_click(app: &AppHandle, action: ActionBarAction) {
    let state = app.state::<AppState>();
    let sel = state.last_selection.lock().clone();
    let cfg = state.config.lock().clone();

    let _ = app.emit(
        "action-bar-clicked",
        ActionBarEventPayload {
            action,
            selection: sel.clone(),
        },
    );

    let Some(ev) = sel else {
        emit_toast(app, "当前没有可用的选中文本");
        return;
    };

    let mut payload = ev.payload.clone();
    if cfg.selection.merge_pdf_linebreaks {
        payload.text = merge_pdf_hard_linebreaks(&payload.text);
    }
    let cursor = Some((ev.cursor_x, ev.cursor_y));

    match action {
        ActionBarAction::Copy => {
            if let Err(e) = write_clipboard_unicode_text(&payload.text) {
                emit_toast(app, format!("复制失败：{e}"));
                return;
            }
            let preview: String = payload.text.trim().chars().take(18).collect();
            emit_toast(
                app,
                format!("已复制 {} 字：{}", payload.text.chars().count(), preview),
            );
        }
        ActionBarAction::Translate => {
            let app_handle = app.clone();
            let target_lang =
                resolve_quick_translate_target_lang(&payload.text, &cfg.screenshot.target_language);
            let task = ResultCardInitPayload {
                task_id: uuid::Uuid::new_v4().to_string(),
                kind: ResultCardKind::Translate,
                payload: Some(payload),
                image_data_url: None,
                target_lang,
                requested_mode: IntensiveMode::Auto,
                status_message: None,
            };
            tauri::async_runtime::spawn(async move {
                if let Err(e) = open_result_card_window(app_handle.clone(), task, cursor).await {
                    emit_toast(&app_handle, format!("打开翻译卡片失败：{e}"));
                }
            });
        }
        ActionBarAction::Intensive => {
            let app_handle = app.clone();
            let task = ResultCardInitPayload {
                task_id: uuid::Uuid::new_v4().to_string(),
                kind: ResultCardKind::Intensive,
                payload: Some(payload),
                image_data_url: None,
                target_lang: cfg.screenshot.target_language,
                requested_mode: IntensiveMode::Auto,
                status_message: None,
            };
            tauri::async_runtime::spawn(async move {
                if let Err(e) = open_result_card_window(app_handle.clone(), task, cursor).await {
                    emit_toast(&app_handle, format!("打开精翻卡片失败：{e}"));
                }
            });
        }
        ActionBarAction::AskAi => {
            let app_handle = app.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(e) =
                    open_quick_ask_ai_window(app_handle.clone(), payload, cursor).await
                {
                    emit_toast(&app_handle, format!("打开问 AI 窗口失败：{e}"));
                }
            });
        }
        ActionBarAction::Search => {
            let built = build_search_url(
                &payload.text,
                &cfg.general.search_url_template,
                DEFAULT_SEARCH_MAX_CHARS,
            );
            if built.query.cleaned.is_empty() {
                emit_toast(app, "选中内容为空，无法搜索");
                return;
            }
            if let Err(e) = open_url_in_default_browser(&built.url) {
                emit_toast(app, format!("无法打开浏览器：{e}"));
                return;
            }
            if built.query.truncated {
                emit_toast(
                    app,
                    format!(
                        "文本过长（{} 字），已截取前 {} 字发起网页搜索",
                        built.query.original_len, DEFAULT_SEARCH_MAX_CHARS
                    ),
                );
            }
        }
    }
}

pub(crate) async fn trigger_manual_selection_impl(app: AppHandle) -> Result<bool, String> {
    let (cx, cy) = current_cursor_pos();
    let app_clone = app.clone();
    let found = tokio::task::spawn_blocking(move || {
        let state = app_clone.state::<AppState>();
        let guard = state.selection_monitor.lock();
        let mon = guard.as_ref()?;
        mon.capture_manual_once(cx, cy)
    })
    .await
    .map_err(|e| format!("manual selection join error: {e}"))?;

    let state = app.state::<AppState>();
    if let Some(ev) = found {
        state.record_source_app(&ev.payload.source_app);
        *state.last_selection.lock() = Some(ev.clone());
        if let Some(bar) = state.native_bar.lock().as_ref() {
            bar.show_at_keyboard(ev.cursor_x, ev.cursor_y);
        }
        let _ = app.emit("selection-detected", ev);
        Ok(true)
    } else {
        emit_toast(&app, "未检测到选中文本");
        Ok(false)
    }
}

pub(crate) fn unregister_configured_hotkeys(app: &AppHandle) {
    use tauri_plugin_global_shortcut::GlobalShortcutExt;

    let state = app.state::<AppState>();
    let prev: Vec<String> = std::mem::take(&mut *state.registered_hotkeys.lock());
    for sc in prev {
        let _ = app.global_shortcut().unregister(sc.as_str());
    }
}

pub(crate) fn register_configured_hotkeys(app: &AppHandle) -> Vec<HotkeyConflict> {
    use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

    let state = app.state::<AppState>();
    let hotkeys = state.config.lock().hotkeys.clone();

    // Unregister previously registered shortcuts safely
    unregister_configured_hotkeys(app);

    let mut conflicts = Vec::new();
    let mut active = Vec::new();

    let mut try_reg = |name: &str, shortcut: &str, kind: &'static str| {
        let trimmed = shortcut.trim();
        if trimmed.is_empty() {
            return;
        }
        let app_hk = app.clone();
        let res = app
            .global_shortcut()
            .on_shortcut(trimmed, move |_app, _sc, ev| {
                if ev.state != ShortcutState::Pressed {
                    return;
                }
                tracing::info!(kind, shortcut = ?_sc, "global hotkey pressed");
                let app_handle = app_hk.clone();
                tauri::async_runtime::spawn(async move {
                    match kind {
                        "screenshot" => {
                            if let Err(e) =
                                start_screenshot_overlay_impl(app_handle.clone(), "normal").await
                            {
                                tracing::error!(error = %e, mode = "normal", "hotkey screenshot failed");
                                emit_toast(&app_handle, format!("截图失败: {e}"));
                            }
                        }
                        "manual_selection" => {
                            let _ = trigger_manual_selection_impl(app_handle).await;
                        }
                        "restore_ask_ai" => {
                            if let Err(e) = open_ask_ai_window(app_handle.clone(), None, None).await
                            {
                                emit_toast(&app_handle, format!("恢复问 AI 窗口失败: {e}"));
                            }
                        }
                        _ => {}
                    }
                });
            });

        match res {
            Ok(()) => active.push(trimmed.to_string()),
            Err(e) => {
                tracing::warn!(name, shortcut = trimmed, error = %e, "failed to register hotkey");
                conflicts.push(HotkeyConflict {
                    name: name.into(),
                    shortcut: trimmed.into(),
                    error: e.to_string(),
                });
            }
        }
    };

    try_reg("截图", &hotkeys.screenshot, "screenshot");
    try_reg("手动划词呼出", &hotkeys.manual_selection, "manual_selection");
    try_reg("恢复问 AI 对话", &hotkeys.restore_ask_ai, "restore_ask_ai");

    tracing::info!(
        registered = ?active,
        conflicts = conflicts.len(),
        "configured global hotkeys registered"
    );
    *state.registered_hotkeys.lock() = active;
    conflicts
}

struct DualLogWriter {
    file: Option<Arc<Mutex<std::fs::File>>>,
}

impl std::io::Write for DualLogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let _ = std::io::Write::write_all(&mut std::io::stderr(), buf);
        if let Some(f) = &self.file {
            let _ = std::io::Write::write_all(&mut *f.lock(), buf);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let _ = std::io::Write::flush(&mut std::io::stderr());
        if let Some(f) = &self.file {
            let _ = std::io::Write::flush(&mut *f.lock());
        }
        Ok(())
    }
}

fn init_logging() {
    let data_dir = snaplex_core::storage::default_data_dir();
    let _ = std::fs::create_dir_all(&data_dir);
    let log_path = data_dir.join("snaplex.log");
    if let Ok(meta) = std::fs::metadata(&log_path) {
        if meta.len() > 1_048_576 {
            let _ = std::fs::write(&log_path, b"");
        }
    }
    let log_file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .ok()
        .map(|f| Arc::new(Mutex::new(f)));

    let _ = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(move || DualLogWriter {
            file: log_file.clone(),
        })
        .try_init();
}

pub fn run() {
    ensure_per_monitor_v2_dpi_awareness();
    init_logging();

    let Some(_single_instance_guard) =
        SingleInstanceGuard::try_acquire("Local\\SnaplexDesktopSingleInstance")
    else {
        tracing::warn!(
            "another Snaplex instance is already running; exiting duplicate instance to avoid hotkey/hook conflicts"
        );
        return;
    };

    let frames = Arc::new(FrameStore::new(2));
    let frames_proto = frames.clone();

    let default_exe_name = if cfg!(windows) {
        "snaplex.exe"
    } else {
        "snaplex"
    };
    let self_exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from(default_exe_name));
    let ocr_model_dir = resolve_ocr_model_dir();
    let watchdog_stop = Arc::new((Mutex::new(false), Condvar::new()));

    let ocr_worker = Arc::new(OcrWorkerClient::new(
        self_exe,
        vec!["--ocr-worker".into()],
        Duration::from_secs(60),
    ));
    let app_state = AppState::new_default_storage(
        frames,
        ocr_worker.clone(),
        ocr_model_dir,
        watchdog_stop.clone(),
    );
    let idle_secs = app_state
        .config
        .lock()
        .screenshot
        .ocr_idle_unload_secs
        .max(10);
    app_state
        .ocr_worker
        .set_idle_timeout(Duration::from_secs(idle_secs));

    let watchdog_stop_bg = watchdog_stop;
    let ocr_worker_bg = ocr_worker;

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .register_asynchronous_uri_scheme_protocol("snap", move |_ctx, request, responder| {
            let path = request.uri().path().trim_start_matches('/').to_string();
            let frames = frames_proto.clone();
            std::thread::spawn(move || {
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
        .manage(app_state)
        .setup(move |app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            // 1. Background idle watcher for RapidOCR worker & DXGI GPU cache
            let wd = spawn_idle_watchdog(watchdog_stop_bg, ocr_worker_bg);
            *app.state::<AppState>().watchdog_handle.lock() = wd;

            // 2. Pure Rust Win32 WS_EX_NOACTIVATE Action Bar & Native Toast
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
            match NativeToast::spawn() {
                Ok(toast) => {
                    *app.state::<AppState>().native_toast.lock() = Some(toast);
                }
                Err(e) => {
                    tracing::warn!(error = %e, "failed to spawn NativeToast");
                }
            }
            #[cfg(any(windows, target_os = "macos"))]
            {
                let app_for_overlay = app.handle().clone();
                match snaplex_core::capture::NativeOverlay::spawn(move |ev| match ev {
                    snaplex_core::capture::OverlayEvent::Cancel { frame_id } => {
                        let st = app_for_overlay.state::<AppState>();
                        st.frames.remove(&frame_id);
                        state::close_overlay_and_resume(&app_for_overlay, &st);
                    }
                    snaplex_core::capture::OverlayEvent::Action {
                        frame_id,
                        action,
                        rect,
                    } => {
                        let app_handle = app_for_overlay.clone();
                        tauri::async_runtime::spawn(async move {
                            let res = match action {
                                snaplex_core::capture::OverlayAction::Copy => {
                                    commands::execute_copy_cropped_frame(
                                        app_handle.clone(),
                                        frame_id,
                                        rect,
                                    )
                                    .await
                                    .map(|_| ())
                                }
                                snaplex_core::capture::OverlayAction::OcrCopy => {
                                    commands::execute_ocr_cropped_frame(
                                        app_handle.clone(),
                                        frame_id,
                                        rect,
                                        None,
                                    )
                                    .await
                                    .map(|_| ())
                                }
                                snaplex_core::capture::OverlayAction::Translate => {
                                    commands::execute_translate_cropped_frame(
                                        app_handle.clone(),
                                        frame_id,
                                        rect,
                                    )
                                    .await
                                }
                                snaplex_core::capture::OverlayAction::AskAi => {
                                    commands::execute_ask_ai_cropped_frame(
                                        app_handle.clone(),
                                        frame_id,
                                        rect,
                                    )
                                    .await
                                }
                                snaplex_core::capture::OverlayAction::ImageSearch => {
                                    commands::execute_image_search_cropped_frame(
                                        app_handle.clone(),
                                        frame_id,
                                        rect,
                                    )
                                    .await
                                }
                            };
                            if let Err(e) = res {
                                tracing::error!(error = %e, ?action, "native overlay action failed");
                                let st = app_handle.state::<AppState>();
                                state::close_overlay_and_resume(&app_handle, &st);
                                emit_toast(&app_handle, format!("操作失败：{e}"));
                            }
                        });
                    }
                }) {
                    Ok(ov) => {
                        *app.state::<AppState>().native_overlay.lock() = Some(ov);
                    }
                    Err(e) => {
                        tracing::error!(error = %e, "failed to spawn NativeOverlay");
                    }
                }
            }
            sync_all_themes(app.handle());

            // 3. Global WH_MOUSE_LL selection monitor with custom blacklist from config
            let initial_blacklist = {
                let st = app.state::<AppState>();
                let cfg = st.config.lock();
                SelectionBlacklist::with_custom(&cfg.selection.custom_blacklist)
            };
            let app_for_sel = app.handle().clone();
            let app_for_dismiss = app.handle().clone();
            let app_for_trace = app.handle().clone();
            match SelectionMonitor::start_with_callbacks(
                initial_blacklist,
                move |ev| {
                    let state = app_for_sel.state::<AppState>();
                    state.record_source_app(&ev.payload.source_app);
                    *state.last_selection.lock() = Some(ev.clone());
                    let auto_popup = state.config.lock().selection.auto_popup_action_bar;
                    if auto_popup {
                        if let Some(bar) = state.native_bar.lock().as_ref() {
                            bar.show_at(ev.cursor_x, ev.cursor_y);
                        }
                    }
                    let _ = app_for_sel.emit("selection-detected", ev);
                },
                move |dismiss| {
                    let state = app_for_dismiss.state::<AppState>();
                    if let Some(bar) = state.native_bar.lock().as_ref() {
                        bar.dismiss_if_outside(dismiss.x, dismiss.y, dismiss.is_scroll);
                    };
                },
                move |trace| {
                    let state = app_for_trace.state::<AppState>();
                    state.record_selection_trace(trace.clone());
                    let _ = app_for_trace.emit("selection-trace", trace);
                },
            ) {
                Ok(mon) => {
                    *app.state::<AppState>().selection_monitor.lock() = Some(mon);
                }
                Err(e) => {
                    tracing::error!(error = %e, "failed to start SelectionMonitor");
                }
            }

            // 4. System Tray Menu (PRD §2.C2)
            let item_capture =
                MenuItem::with_id(app, "capture", "截图", true, None::<&str>)?;
            let sep1 = PredefinedMenuItem::separator(app)?;
            let item_toggle_sel =
                MenuItem::with_id(app, "toggle_sel", "暂停 / 恢复全局划词", true, None::<&str>)?;
            let item_restore_ai =
                MenuItem::with_id(app, "restore_ai", "打开 AI 会话", true, None::<&str>)?;
            let item_settings =
                MenuItem::with_id(app, "settings", "打开设置中心", true, None::<&str>)?;
            let sep2 = PredefinedMenuItem::separator(app)?;
            let item_quit = MenuItem::with_id(app, "quit", "退出 Snaplex", true, None::<&str>)?;

            let menu = Menu::with_items(
                app,
                &[
                    &item_capture,
                    &sep1,
                    &item_toggle_sel,
                    &item_restore_ai,
                    &item_settings,
                    &sep2,
                    &item_quit,
                ],
            )?;

            *app.state::<AppState>().tray_items.lock() = Some(TrayMenuItems {
                capture: item_capture,
                toggle_sel: item_toggle_sel,
                restore_ai: item_restore_ai,
            });
            sync_tray_menu_labels(app.handle());

            let mut tray_builder = TrayIconBuilder::with_id("snaplex-tray")
                .menu(&menu)
                .show_menu_on_left_click(cfg!(target_os = "macos"))
                .tooltip("Snaplex — 桌面截图与划词助手")
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "capture" => {
                        let app_handle = app.clone();
                        tauri::async_runtime::spawn(async move {
                            // Let the Win32 system tray popup menu finish closing before capturing
                            tokio::time::sleep(Duration::from_millis(160)).await;
                            if let Err(e) =
                                start_screenshot_overlay_impl(app_handle.clone(), "normal").await
                            {
                                tracing::error!(error = %e, mode = "normal", "tray screenshot failed");
                                emit_toast(&app_handle, format!("截图失败: {e}"));
                            }
                        });
                    }
                    "toggle_sel" => {
                        let state = app.state::<AppState>();
                        let cur = commands::get_selection_paused(state.clone());
                        let next = commands::set_selection_paused(app.clone(), state, !cur);
                        emit_toast(
                            app,
                            if next {
                                "全局划词已暂停"
                            } else {
                                "全局划词已恢复"
                            },
                        );
                    }
                    "restore_ai" => {
                        let app_handle = app.clone();
                        tauri::async_runtime::spawn(async move {
                            if let Err(e) = open_ask_ai_window(app_handle.clone(), None, None).await
                            {
                                emit_toast(&app_handle, format!("恢复 AI 对话失败: {e}"));
                            }
                        });
                    }
                    "settings" => {
                        let app_handle = app.clone();
                        tauri::async_runtime::spawn(async move {
                            open_or_focus_settings_window(app_handle, None).await;
                        });
                    }
                    "quit" => {
                        shutdown_runtime_resources(app);
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::DoubleClick {
                        button: MouseButton::Left,
                        ..
                    } = event
                    {
                        let app_handle = tray.app_handle().clone();
                        tauri::async_runtime::spawn(async move {
                            if let Err(e) = open_ask_ai_window(app_handle.clone(), None, None).await
                            {
                                emit_toast(&app_handle, format!("打开 AI 会话窗口失败: {e}"));
                            }
                        });
                    }
                });

            if let Some(icon) = app.default_window_icon().cloned() {
                tray_builder = tray_builder.icon(icon);
            }
            let _tray = tray_builder.build(app)?;

            // 5. Cold-start window policy:
            // Never create-then-destroy a pre-declared WebView2 window inside setup().
            // Stay silently tray-resident when configured; lazily open settings if no usable provider exists.
            let has_provider = app.state::<AppState>().has_any_usable_provider();
            if !has_provider {
                let app_for_settings = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    open_or_focus_settings_window(app_for_settings, None).await;
                });
            }

            // Global shortcuts are registered on RunEvent::Ready so the macOS main runloop is active.
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_displays,
            commands::get_platform_info,
            commands::request_macos_permission,
            commands::open_macos_privacy_settings,
            commands::get_memory_stats,
            commands::is_running_as_admin,
            commands::get_provider_presets,
            commands::get_selection_paused,
            commands::set_selection_paused,
            commands::start_screenshot_overlay,
            commands::get_frame_metadata,
            commands::copy_cropped_frame,
            commands::ocr_cropped_frame,
            commands::translate_cropped_frame,
            commands::ask_ai_cropped_frame,
            commands::image_search_cropped_frame,
            commands::retry_empty_ocr_with_vlm,
            commands::cancel_overlay,
            commands::reveal_overlay,
            commands::show_native_action_bar,
            commands::hide_native_action_bar,
            commands::show_webview_action_bar,
            commands::hide_webview_action_bar,
            commands::trigger_webview_action_bar_action,
            commands::get_pending_card_task,
            commands::open_result_card,
            commands::start_translate_stream,
            commands::start_intensive_stream,
            commands::start_vlm_translate_stream,
            commands::start_ask_ai_stream,
            commands::cancel_ai_stream,
            commands::get_ask_ai_session,
            commands::save_ask_ai_session,
            commands::get_ask_ai_history,
            commands::switch_ask_ai_session,
            commands::create_new_ask_ai_session,
            commands::delete_ask_ai_session,
            commands::promote_quick_ask_to_formal,
            commands::open_ask_ai_with_payload,
            commands::take_pending_ask_ai_question,
            commands::restore_last_ask_ai,
            commands::get_window_pinned,
            commands::set_window_pinned,
            commands::sync_system_theme,
            commands::preview_settings_window_theme,
            commands::open_settings_window,
            commands::get_app_config,
            commands::get_default_quick_prompts,
            commands::has_any_usable_provider,
            commands::get_hotkey_conflicts,
            commands::set_hotkey_recording,
            commands::save_app_config,
            commands::set_provider_api_key,
            commands::delete_provider_api_key,
            commands::get_configured_api_key_ids,
            commands::test_provider_connection,
            commands::fetch_provider_models,
            commands::get_configured_model_capabilities,
            commands::refresh_model_catalog,
            commands::copy_text_to_clipboard,
            commands::open_external_url,
            commands::open_data_dir,
            commands::get_recent_logs,
            commands::get_cache_stats,
            commands::clear_intensive_cache,
            commands::get_recent_source_apps,
            commands::get_selection_traces,
            commands::get_builtin_blacklist,
            commands::trigger_manual_selection,
            commands::merge_text_paragraphs,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Snaplex Tauri application");

    let hotkeys_registered = Arc::new(std::sync::atomic::AtomicBool::new(false));
    app.run(move |app_handle, event| match event {
        tauri::RunEvent::Ready => {
            if !hotkeys_registered.swap(true, std::sync::atomic::Ordering::SeqCst) {
                let app_for_hk = app_handle.clone();
                tauri::async_runtime::spawn(async move {
                    let app_blocking = app_for_hk.clone();
                    let Ok(conflicts) = tokio::task::spawn_blocking(move || {
                        let st = app_blocking.state::<AppState>();
                        let _save_guard = st.config_save_lock.lock();
                        if st.hotkey_recording.load(std::sync::atomic::Ordering::Acquire) {
                            return Vec::new();
                        }
                        let conflicts = register_configured_hotkeys(&app_blocking);
                        *st.hotkey_conflicts.lock() = conflicts.clone();
                        conflicts
                    })
                    .await
                    else {
                        return;
                    };
                    let _ = app_for_hk.emit("hotkey-conflicts-updated", &conflicts);
                    if !conflicts.is_empty() {
                        let msg = conflicts
                            .iter()
                            .map(|c| format!("{}({})", c.name, c.shortcut))
                            .collect::<Vec<_>>()
                            .join("、");
                        emit_toast(&app_for_hk, format!("以下快捷键注册冲突：{msg}"));
                    }
                });
            }
        }
        tauri::RunEvent::ExitRequested { api, .. } => {
            if !app_handle.state::<AppState>().is_shutting_down() {
                // Keep tray resident when all WebView2 windows close to meet <=35-50 MB idle target.
                api.prevent_exit();
            }
        }
        tauri::RunEvent::Exit => {
            shutdown_runtime_resources(app_handle);
        }
        #[cfg(target_os = "macos")]
        tauri::RunEvent::Reopen {
            has_visible_windows,
            ..
        } => {
            if !has_visible_windows {
                let app_h = app_handle.clone();
                tauri::async_runtime::spawn(async move {
                    let has_provider = app_h.state::<AppState>().has_any_usable_provider();
                    if has_provider {
                        let _ = open_ask_ai_window(app_h, None, None).await;
                    } else {
                        open_or_focus_settings_window(app_h, None).await;
                    }
                });
            }
        }
        _ => {}
    });
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use snaplex_core::capture::CapturedFrame;
    use snaplex_core::models::VirtualDesktopBounds;
    use snaplex_core::ocr::RapidOcrModelConfig;
    use std::sync::atomic::Ordering;
    use std::time::Instant;

    static MONITOR_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn app_state_shutdown_releases_all_resources_idempotently() {
        let _guard = MONITOR_TEST_LOCK.lock();
        let data_dir =
            std::env::temp_dir().join(format!("snaplex_app_test_{}", uuid::Uuid::new_v4()));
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
        assert!(ocr_worker.is_running(), "worker subprocess should be live");

        let watchdog_stop = Arc::new((Mutex::new(false), Condvar::new()));
        let watchdog_handle = spawn_idle_watchdog(watchdog_stop.clone(), ocr_worker.clone());
        assert!(watchdog_handle.is_some());

        let state = AppState::with_data_dir(
            data_dir.clone(),
            frames,
            ocr_worker,
            PathBuf::from("models/ppocrv5"),
            watchdog_stop,
        );
        *state.selection_monitor.lock() = Some(monitor);
        *state.native_bar.lock() = Some(bar);
        *state.watchdog_handle.lock() = watchdog_handle;

        let t0 = Instant::now();
        state.shutdown();
        assert!(t0.elapsed() < Duration::from_secs(2));
        assert!(state.is_shutting_down());
        assert!(state.watchdog_handle.lock().is_none());
        assert!(state.selection_monitor.lock().is_none());
        assert!(state.native_bar.lock().is_none());
        assert!(state.ocr_worker.is_closed());
        assert!(!state.ocr_worker.is_running());
        assert!(state.frames.get("test-frame").is_none());

        assert!(inflight.join().expect("inflight join").is_err());
        assert!(state
            .ocr_worker
            .recognize_file(PathBuf::from("dummy.png"), cfg)
            .is_err());
        assert!(!state.ocr_worker.is_running());

        state.shutdown();
        drop(state);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn resume_selection_monitor_respects_user_pause_flag() {
        let _guard = MONITOR_TEST_LOCK.lock();
        let data_dir =
            std::env::temp_dir().join(format!("snaplex_app_pause_{}", uuid::Uuid::new_v4()));
        let monitor =
            SelectionMonitor::start(SelectionBlacklist::default(), |_| {}).expect("start monitor");
        let state = AppState::with_data_dir(
            data_dir.clone(),
            Arc::new(FrameStore::new(1)),
            Arc::new(OcrWorkerClient::new(
                PathBuf::from("snaplex.exe"),
                vec!["--ocr-worker".into()],
                Duration::from_secs(60),
            )),
            PathBuf::from("models/ppocrv5"),
            Arc::new((Mutex::new(false), Condvar::new())),
        );
        *state.selection_monitor.lock() = Some(monitor);

        state.selection_monitor.lock().as_ref().unwrap().set_paused(true);
        state.resume_selection_monitor();
        assert!(!state.selection_monitor.lock().as_ref().unwrap().is_paused());

        state.user_selection_paused.store(true, Ordering::SeqCst);
        state.selection_monitor.lock().as_ref().unwrap().set_paused(true);
        state.resume_selection_monitor();
        assert!(state.selection_monitor.lock().as_ref().unwrap().is_paused());

        state.shutdown();
        drop(state);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn scoped_stream_cancel_does_not_kill_other_window_streams() {
        let data_dir =
            std::env::temp_dir().join(format!("snaplex_scope_test_{}", uuid::Uuid::new_v4()));
        let state = AppState::with_data_dir(
            data_dir.clone(),
            Arc::new(FrameStore::new(1)),
            Arc::new(OcrWorkerClient::new(
                PathBuf::from("snaplex.exe"),
                vec!["--ocr-worker".into()],
                Duration::from_secs(60),
            )),
            PathBuf::from("models/ppocrv5"),
            Arc::new((Mutex::new(false), Condvar::new())),
        );

        let tok_card = state.register_stream("req-card", state::StreamScope::ResultCard);
        let tok_ai = state.register_stream("req-ai", state::StreamScope::AskAi);
        assert!(!tok_card.is_cancelled());
        assert!(!tok_ai.is_cancelled());

        state.cancel_streams_in_scope(state::StreamScope::ResultCard);
        assert!(tok_card.is_cancelled(), "ResultCard stream should be cancelled");
        assert!(!tok_ai.is_cancelled(), "AskAi stream must survive ResultCard reset");

        // Verify pin state & history archiving
        assert!(!state.is_window_pinned("result-card"));
        state.set_window_pinned_state("result-card", true);
        assert!(state.is_window_pinned("result-card"));

        state.archive_ask_ai_session(state::AskAiSessionState {
            session_id: "s1".into(),
            selected_text: Some("hello".into()),
            image_data_url: None,
            source_app: Some("Code.exe".into()),
            title: None,
            turns: vec![snaplex_core::ai::AskAiTurn {
                role: "user".into(),
                content: "explain".into(),
                images: Vec::new(),
                sources: Vec::new(),
            }],
            pinned: false,
            updated_at: 0,
        });
        assert_eq!(state.ask_ai_history.lock().len(), 1);

        state.shutdown();
        assert!(tok_ai.is_cancelled(), "shutdown cancels all streams");
        drop(state);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn ask_ai_history_switch_preserves_real_pin_state_and_guards_stale_saves() {
        let data_dir =
            std::env::temp_dir().join(format!("snaplex_ask_pin_test_{}", uuid::Uuid::new_v4()));
        let state = AppState::with_data_dir(
            data_dir.clone(),
            Arc::new(FrameStore::new(1)),
            Arc::new(OcrWorkerClient::new(
                PathBuf::from("snaplex.exe"),
                vec!["--ocr-worker".into()],
                Duration::from_secs(60),
            )),
            PathBuf::from("models/ppocrv5"),
            Arc::new((Mutex::new(false), Condvar::new())),
        );

        let session_a = state::AskAiSessionState {
            session_id: "sess-a".into(),
            selected_text: Some("alpha".into()),
            image_data_url: None,
            source_app: Some("Code.exe".into()),
            title: None,
            turns: vec![snaplex_core::ai::AskAiTurn {
                role: "user".into(),
                content: "question A".into(),
                images: Vec::new(),
                sources: Vec::new(),
            }],
            pinned: true,
            updated_at: 0,
        };
        let session_b = state::AskAiSessionState {
            session_id: "sess-b".into(),
            selected_text: Some("beta".into()),
            image_data_url: None,
            source_app: Some("Chrome.exe".into()),
            title: None,
            turns: vec![snaplex_core::ai::AskAiTurn {
                role: "user".into(),
                content: "question B".into(),
                images: Vec::new(),
                sources: Vec::new(),
            }],
            pinned: false,
            updated_at: 0,
        };

        state.set_window_pinned_state("ask-ai", true);
        *state.ask_ai_session.lock() = Some(session_a.clone());
        state.archive_ask_ai_session(session_b.clone());

        // Switching from a pinned window to an archived session with pinned=false must keep pinned=true
        let switched = state
            .switch_ask_ai_session_state("sess-b", true)
            .expect("switch to sess-b");
        assert_eq!(switched.session_id, "sess-b");
        assert!(switched.pinned, "switched session must inherit true real window pin state");
        assert!(state.is_window_pinned("ask-ai"));
        assert_eq!(
            state.ask_ai_session.lock().as_ref().map(|s| (s.session_id.as_str(), s.pinned)),
            Some(("sess-b", true))
        );
        assert_eq!(state.ask_ai_history.lock()[0].session_id, "sess-a");

        // A stale async save from sess-a with pinned=false must NOT clobber active sess-b,
        // and should update archived sess-a in history instead.
        let mut stale_a = session_a;
        stale_a.pinned = false;
        stale_a.turns.push(snaplex_core::ai::AskAiTurn {
            role: "assistant".into(),
            content: "partial reply\n\n*(已中断)*".into(),
            images: Vec::new(),
            sources: Vec::new(),
        });
        state.save_ask_ai_session_state(stale_a);
        assert_eq!(
            state.ask_ai_session.lock().as_ref().map(|s| (s.session_id.as_str(), s.pinned)),
            Some(("sess-b", true)),
            "stale save from archived session must never overwrite active session"
        );
        assert_eq!(
            state.ask_ai_history.lock()[0].turns.len(),
            2,
            "archived session should retain its late interrupted turn"
        );

        // Switching back while unpinned (actual_pinned=false) must propagate false cleanly
        let switched_back = state
            .switch_ask_ai_session_state("sess-a", false)
            .expect("switch back to sess-a");
        assert_eq!(switched_back.session_id, "sess-a");
        assert!(!switched_back.pinned, "switched session must reflect unpinned window");
        assert!(!state.is_window_pinned("ask-ai"));
        assert_eq!(switched_back.turns.len(), 2);

        state.shutdown();
        drop(state);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn ask_ai_sessions_create_delete_and_persist_to_disk() {
        let _guard = MONITOR_TEST_LOCK.lock();

        // Default AskAiSessionState must omit null optional fields when serialized
        let empty = state::AskAiSessionState {
            session_id: "empty-1".into(),
            ..Default::default()
        };
        let json_val = serde_json::to_value(&empty).expect("serialize session");
        assert!(
            json_val.get("selectedText").is_none(),
            "selectedText must be omitted instead of null, got: {json_val}"
        );
        assert!(json_val.get("sourceApp").is_none());
        assert!(json_val.get("title").is_none());

        let data_dir =
            std::env::temp_dir().join(format!("snaplex_sess_test_{}", uuid::Uuid::new_v4()));
        let make_state = || {
            AppState::with_data_dir(
                data_dir.clone(),
                Arc::new(FrameStore::new(1)),
                Arc::new(OcrWorkerClient::new(
                    PathBuf::from("snaplex.exe"),
                    vec!["--ocr-worker".into()],
                    Duration::from_secs(60),
                )),
                PathBuf::from("models/ppocrv5"),
                Arc::new((Mutex::new(false), Condvar::new())),
            )
        };

        let st = make_state();
        let first = st.create_new_ask_ai_session_state(false);
        let mut with_turn = first.clone();
        with_turn.turns.push(snaplex_core::ai::AskAiTurn {
            role: "user".into(),
            content: "first question".into(),
            images: Vec::new(),
            sources: Vec::new(),
        });
        st.save_ask_ai_session_state(with_turn.clone());

        let second = st.create_new_ask_ai_session_state(true);
        assert_ne!(second.session_id, first.session_id);
        assert!(second.turns.is_empty());
        assert!(second.pinned);
        assert_eq!(st.ask_ai_history.lock().len(), 1);
        assert_eq!(st.ask_ai_history.lock()[0].session_id, first.session_id);

        // Save a turn in second, then reload AppState from disk
        let mut second_turn = second.clone();
        second_turn.turns.push(snaplex_core::ai::AskAiTurn {
            role: "user".into(),
            content: "second question".into(),
            images: Vec::new(),
            sources: Vec::new(),
        });
        st.save_ask_ai_session_state(second_turn.clone());
        st.shutdown();
        drop(st);

        let reloaded = make_state();
        assert_eq!(
            reloaded.ask_ai_session.lock().as_ref().map(|s| s.session_id.as_str()),
            Some(second.session_id.as_str())
        );
        assert_eq!(reloaded.ask_ai_history.lock().len(), 1);
        assert_eq!(reloaded.ask_ai_history.lock()[0].session_id, first.session_id);

        // Delete active session -> promotes archived session
        let after_del_active = reloaded.delete_ask_ai_session_state(&second.session_id, false);
        assert_eq!(after_del_active.session_id, first.session_id);
        assert!(reloaded.ask_ai_history.lock().is_empty());

        // Delete remaining session -> yields fresh empty session
        let after_del_last = reloaded.delete_ask_ai_session_state(&first.session_id, false);
        assert_ne!(after_del_last.session_id, first.session_id);
        assert!(after_del_last.turns.is_empty());

        reloaded.shutdown();
        drop(reloaded);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn selection_ask_ai_session_archives_previous_without_deadlock() {
        let _guard = MONITOR_TEST_LOCK.lock();
        let data_dir =
            std::env::temp_dir().join(format!("snaplex_sel_ai_test_{}", uuid::Uuid::new_v4()));
        let state = AppState::with_data_dir(
            data_dir.clone(),
            Arc::new(FrameStore::new(1)),
            Arc::new(OcrWorkerClient::new(
                PathBuf::from("snaplex.exe"),
                vec!["--ocr-worker".into()],
                Duration::from_secs(60),
            )),
            PathBuf::from("models/ppocrv5"),
            Arc::new((Mutex::new(false), Condvar::new())),
        );

        let p1 = snaplex_core::models::TextPayload {
            text: "first selection".into(),
            surrounding_sentence: None,
            source_app: "Chrome.exe".into(),
            source_type: snaplex_core::models::SourceType::Selection,
        };
        let s1 = state.start_selection_ask_ai_session(p1, false);
        assert_eq!(s1.selected_text.as_deref(), Some("first selection"));

        // Starting s2 when s1 has NO sent messages must NOT archive s1 into history or deadlock.
        let p2 = snaplex_core::models::TextPayload {
            text: "second selection".into(),
            surrounding_sentence: None,
            source_app: "Code.exe".into(),
            source_type: snaplex_core::models::SourceType::ScreenshotOcr,
        };
        let mut s2 = state.start_selection_ask_ai_session(p2, true);
        assert_ne!(s1.session_id, s2.session_id);
        assert_eq!(s2.selected_text.as_deref(), Some("second selection"));
        assert!(
            state.ask_ai_history.lock().is_empty(),
            "sessions without sent messages must not appear in history"
        );

        // Once s2 has a sent message, starting s3 must archive s2 without deadlocking.
        s2.turns.push(snaplex_core::ai::AskAiTurn {
            role: "user".into(),
            content: "explain this".into(),
            images: Vec::new(),
            sources: Vec::new(),
        });
        state.save_ask_ai_session_state(s2.clone());

        let p3 = snaplex_core::models::TextPayload {
            text: "third selection".into(),
            surrounding_sentence: None,
            source_app: "Code.exe".into(),
            source_type: snaplex_core::models::SourceType::Selection,
        };
        let s3 = state.start_selection_ask_ai_session(p3, true);
        assert_ne!(s2.session_id, s3.session_id);
        assert_eq!(
            state.quick_ask_ai_session_id.lock().as_deref(),
            Some(s3.session_id.as_str())
        );
        assert_eq!(state.ask_ai_history.lock().len(), 1);
        assert_eq!(state.ask_ai_history.lock()[0].session_id, s2.session_id);
        assert!(data_dir.join("ask_ai_sessions.json").exists());

        state.shutdown();
        drop(state);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn ask_ai_session_title_lifecycle_and_preservation() {
        let data_dir =
            std::env::temp_dir().join(format!("snaplex_title_test_{}", uuid::Uuid::new_v4()));
        let state = AppState::with_data_dir(
            data_dir.clone(),
            Arc::new(FrameStore::new(1)),
            Arc::new(OcrWorkerClient::new(
                PathBuf::from("snaplex.exe"),
                vec!["--ocr-worker".into()],
                Duration::from_secs(60),
            )),
            PathBuf::from("models/ppocrv5"),
            Arc::new((Mutex::new(false), Condvar::new())),
        );

        let mut s1 = state.create_new_ask_ai_session_state(false);
        s1.turns.push(snaplex_core::ai::AskAiTurn {
            role: "user".into(),
            content: "什么是 Rust 的所有权".into(),
            images: Vec::new(),
            sources: Vec::new(),
        });
        state.save_ask_ai_session_state(s1.clone());

        // First begin succeeds, second while inflight returns false.
        assert!(state.try_begin_session_title_generation(&s1.session_id));
        assert!(!state.try_begin_session_title_generation(&s1.session_id));

        // Saving generated title succeeds and blocks future generation.
        assert!(state.set_ask_ai_session_title(&s1.session_id, "Rust 所有权概念".into()));
        state.finish_session_title_generation(&s1.session_id);
        assert!(!state.try_begin_session_title_generation(&s1.session_id));

        // Stale frontend save with title: None preserves the generated title on active session.
        let mut stale_s1 = s1.clone();
        stale_s1.title = None;
        stale_s1.turns.push(snaplex_core::ai::AskAiTurn {
            role: "assistant".into(),
            content: "所有权是 Rust 管理内存的核心机制。".into(),
            images: Vec::new(),
            sources: Vec::new(),
        });
        state.save_ask_ai_session_state(stale_s1);
        assert_eq!(
            state
                .ask_ai_session
                .lock()
                .as_ref()
                .and_then(|s| s.title.as_deref()),
            Some("Rust 所有权概念")
        );

        // Archive s1 by creating s2, then verify stale save preserves s1's title in history.
        let mut s2 = state.create_new_ask_ai_session_state(false);
        s2.turns.push(snaplex_core::ai::AskAiTurn {
            role: "user".into(),
            content: "解释异步 runtime".into(),
            images: Vec::new(),
            sources: Vec::new(),
        });
        state.save_ask_ai_session_state(s2.clone());

        let mut stale_archived = s1.clone();
        stale_archived.title = None;
        state.save_ask_ai_session_state(stale_archived);
        assert_eq!(
            state
                .ask_ai_history
                .lock()
                .iter()
                .find(|s| s.session_id == s1.session_id)
                .and_then(|s| s.title.as_deref()),
            Some("Rust 所有权概念")
        );

        // Updating title on an archived session works; unknown/deleted session returns false.
        assert!(state.set_ask_ai_session_title(&s1.session_id, "Rust 所有权机制".into()));
        assert_eq!(
            state
                .ask_ai_history
                .lock()
                .iter()
                .find(|s| s.session_id == s1.session_id)
                .and_then(|s| s.title.as_deref()),
            Some("Rust 所有权机制")
        );
        assert!(!state.set_ask_ai_session_title("non-existent-id", "无效标题".into()));

        state.shutdown();
        drop(state);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn concurrent_ask_ai_persistence_and_switching_never_corrupts_or_deadlocks() {
        let data_dir =
            std::env::temp_dir().join(format!("snaplex_conc_test_{}", uuid::Uuid::new_v4()));
        let frames = Arc::new(FrameStore::new(2));
        let ocr_worker = Arc::new(OcrWorkerClient::new(
            PathBuf::from("cmd.exe"),
            vec!["/C".into(), "exit".into()],
            Duration::from_secs(60),
        ));
        let watchdog_stop = Arc::new((Mutex::new(false), Condvar::new()));
        let state = Arc::new(AppState::with_data_dir(
            data_dir.clone(),
            frames,
            ocr_worker,
            PathBuf::from("models/ppocrv5"),
            watchdog_stop,
        ));

        let mut s1 = state.create_new_ask_ai_session_state(false);
        s1.turns.push(snaplex_core::ai::AskAiTurn {
            role: "user".into(),
            content: "Question 1".into(),
            images: Vec::new(),
            sources: Vec::new(),
        });
        state.save_ask_ai_session_state(s1.clone());

        let mut s2 = state.create_new_ask_ai_session_state(false);
        s2.turns.push(snaplex_core::ai::AskAiTurn {
            role: "user".into(),
            content: "Question 2".into(),
            images: Vec::new(),
            sources: Vec::new(),
        });
        state.save_ask_ai_session_state(s2.clone());

        let mut handles = Vec::new();
        for t in 0..4 {
            let st = state.clone();
            let id1 = s1.session_id.clone();
            let id2 = s2.session_id.clone();
            let mut copy1 = s1.clone();
            handles.push(std::thread::spawn(move || {
                for i in 0..20 {
                    if t % 2 == 0 {
                        let _ = st.switch_ask_ai_session_state(
                            if i % 2 == 0 { &id1 } else { &id2 },
                            false,
                        );
                    } else {
                        copy1.title = Some(format!("Title {t}-{i}"));
                        st.save_ask_ai_session_state(copy1.clone());
                        let _ = st.set_ask_ai_session_title(&id2, format!("Hist {t}-{i}"));
                    }
                    let _ = st.has_any_usable_provider();
                }
            }));
        }

        for h in handles {
            h.join().expect("worker thread completed without panic or deadlock");
        }

        let raw = std::fs::read_to_string(data_dir.join("ask_ai_sessions.json"))
            .expect("sessions file exists");
        let parsed: serde_json::Value =
            serde_json::from_str(&raw).expect("sessions json must remain valid after concurrent writes");
        assert!(parsed.is_object());

        state.shutdown();
        drop(state);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn concurrent_ask_ai_switches_never_lose_sessions() {
        let data_dir =
            std::env::temp_dir().join(format!("snaplex_switch_test_{}", uuid::Uuid::new_v4()));
        let frames = Arc::new(FrameStore::new(2));
        let ocr_worker = Arc::new(OcrWorkerClient::new(
            PathBuf::from("cmd.exe"),
            vec!["/C".into(), "exit".into()],
            Duration::from_secs(60),
        ));
        let watchdog_stop = Arc::new((Mutex::new(false), Condvar::new()));
        let state = Arc::new(AppState::with_data_dir(
            data_dir.clone(),
            frames,
            ocr_worker,
            PathBuf::from("models/ppocrv5"),
            watchdog_stop,
        ));

        let mut ids = Vec::new();
        for idx in 0..3 {
            let mut s = state.create_new_ask_ai_session_state(false);
            s.turns.push(snaplex_core::ai::AskAiTurn {
                role: "user".into(),
                content: format!("Session {idx} question"),
                images: Vec::new(),
                sources: Vec::new(),
            });
            state.save_ask_ai_session_state(s.clone());
            ids.push(s.session_id);
        }

        let mut handles = Vec::new();
        for t in 0..6 {
            let st = state.clone();
            let ids_clone = ids.clone();
            handles.push(std::thread::spawn(move || {
                for i in 0..30 {
                    let target = &ids_clone[(t + i) % ids_clone.len()];
                    let switched = st.switch_ask_ai_session_state(target, false);
                    assert!(
                        switched.is_ok(),
                        "atomic switch must never lose session {target}: {switched:?}"
                    );
                    let titled = st.set_ask_ai_session_title(
                        &ids_clone[(t + i + 1) % ids_clone.len()],
                        format!("T-{t}-{i}"),
                    );
                    assert!(
                        titled,
                        "atomic title update must never miss an existing session during switches"
                    );
                }
            }));
        }

        for h in handles {
            h.join().expect("thread finished cleanly");
        }

        let all = state.get_all_ask_ai_sessions();
        assert_eq!(
            all.len(),
            3,
            "all 3 non-empty sessions must survive concurrent switching"
        );
        for id in &ids {
            assert!(
                all.iter().any(|s| &s.session_id == id),
                "missing session {id} after concurrent switches"
            );
        }

        state.shutdown();
        drop(state);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn prepare_result_card_cancels_stale_stream_without_cancelling_new_vlm_ocr_stream() {
        let data_dir =
            std::env::temp_dir().join(format!("snaplex_vlm_ocr_test_{}", uuid::Uuid::new_v4()));
        let frames = Arc::new(FrameStore::new(2));
        let ocr_worker = Arc::new(OcrWorkerClient::new(
            PathBuf::from("cmd.exe"),
            vec!["/C".into(), "exit".into()],
            Duration::from_secs(60),
        ));
        let watchdog_stop = Arc::new((Mutex::new(false), Condvar::new()));
        let state = AppState::with_data_dir(
            data_dir.clone(),
            frames,
            ocr_worker,
            PathBuf::from("models/ppocrv5"),
            watchdog_stop,
        );

        let stale_card_tok = state.register_stream("stale-card-stream", state::StreamScope::ResultCard);
        let ask_ai_tok = state.register_stream("active-ask-ai", state::StreamScope::AskAi);

        let placeholder = ResultCardInitPayload {
            task_id: "placeholder-1".into(),
            kind: ResultCardKind::ScreenshotOcrRecognizing,
            payload: None,
            image_data_url: None,
            target_lang: "简体中文".into(),
            requested_mode: IntensiveMode::Auto,
            status_message: Some("正在识别截图文字...".into()),
        };
        state.prepare_result_card_task(&placeholder);

        assert!(stale_card_tok.is_cancelled(), "stale ResultCard stream must be cancelled");
        assert!(!ask_ai_tok.is_cancelled(), "AskAi stream must not be affected");

        // Now register the new VLM OCR stream after prepare_result_card_task
        let new_vlm_tok = state.register_stream("vlm-ocr-frame1", state::StreamScope::ResultCard);
        assert!(
            !new_vlm_tok.is_cancelled(),
            "newly registered VLM OCR stream must remain active"
        );
        assert_eq!(
            state
                .pending_card_task
                .lock()
                .as_ref()
                .map(|t| t.task_id.as_str()),
            Some("placeholder-1")
        );

        state.shutdown();
        drop(state);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn open_external_url_validation_rejects_control_chars_and_bad_schemes() {
        assert!(commands::validate_external_url("https://example.com/docs?q=1").is_ok());
        assert!(commands::validate_external_url("http://example.org/").is_ok());
        assert!(commands::validate_external_url("mailto:hello@example.com").is_ok());
        assert!(commands::validate_external_url("file:///C:/Windows/win.ini").is_err());
        assert!(commands::validate_external_url("javascript:alert(1)").is_err());
        assert!(commands::validate_external_url("https://example.com/\0bad").is_err());
        assert!(commands::validate_external_url("https://example.com/\r\nbad").is_err());
        assert!(commands::validate_external_url("https://").is_err());
    }

    #[test]
    fn read_log_tail_handles_large_files_and_utf8_boundaries() {
        let dir = std::env::temp_dir().join(format!("snaplex_log_tail_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let log_path = dir.join("snaplex.log");

        let mut content = String::new();
        for i in 0..10_000 {
            content.push_str(&format!("2026-01-01 INFO 日志条目 number={i} 中文测试\n"));
        }
        assert!(content.len() > 300 * 1024);
        std::fs::write(&log_path, &content).unwrap();

        let tail = commands::read_log_tail(&log_path, 25).expect("tail read");
        let lines: Vec<&str> = tail.lines().collect();
        assert_eq!(lines.len(), 25);
        assert!(lines.last().unwrap().contains("number=9999"));
        assert!(lines.first().unwrap().contains("number=9975"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ask_ai_session_image_offload_hydration_migration_and_orphan_cleanup() {
        use base64::Engine as _;

        let data_dir =
            std::env::temp_dir().join(format!("snaplex_img_offload_{}", uuid::Uuid::new_v4()));
        let make_state = || {
            AppState::with_data_dir(
                data_dir.clone(),
                Arc::new(FrameStore::new(1)),
                Arc::new(OcrWorkerClient::new(
                    PathBuf::from("cmd.exe"),
                    vec!["/C".into(), "exit".into()],
                    Duration::from_secs(60),
                )),
                PathBuf::from("models/ppocrv5"),
                Arc::new((Mutex::new(false), Condvar::new())),
            )
        };

        let png_bytes_a = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4];
        let img_a = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&png_bytes_a)
        );
        let png_bytes_b = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 9, 8, 7, 6];
        let img_b = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&png_bytes_b)
        );

        let list_session_images = || -> Vec<String> {
            let dir = data_dir.join("session_images");
            let Ok(rd) = std::fs::read_dir(dir) else {
                return Vec::new();
            };
            let mut names: Vec<String> = rd
                .flatten()
                .filter(|e| e.path().is_file())
                .filter_map(|e| e.file_name().into_string().ok())
                .collect();
            names.sort();
            names
        };

        // 1. Offload image on start_image_ask_ai_session and verify JSON has no inline base64
        let st = make_state();
        let mut s1 = st.start_image_ask_ai_session(img_a.clone(), "屏幕截图".into(), false);
        s1.turns.push(snaplex_core::ai::AskAiTurn {
            role: "user".into(),
            content: "分析这张截图里的报错信息".into(),
            images: Vec::new(),
            sources: Vec::new(),
        });
        st.save_ask_ai_session_state(s1.clone());

        let json_raw = std::fs::read_to_string(data_dir.join("ask_ai_sessions.json")).unwrap();
        assert!(
            !json_raw.contains("data:image/png;base64,"),
            "ask_ai_sessions.json must not inline base64 image data: {json_raw}"
        );
        assert!(json_raw.contains("\"imageFile\""));
        let imgs = list_session_images();
        assert_eq!(imgs.len(), 1);
        assert!(imgs[0].ends_with(".png"));

        // 2. Archive s1 by starting s2 with img_b; archived s1 image is evicted from RAM but preserved on disk
        let mut s2 = st.start_image_ask_ai_session(img_b.clone(), "屏幕截图".into(), false);
        s2.turns.push(snaplex_core::ai::AskAiTurn {
            role: "user".into(),
            content: "翻译图中的英文段落".into(),
            images: Vec::new(),
            sources: Vec::new(),
        });
        s2.turns.push(snaplex_core::ai::AskAiTurn {
            role: "assistant".into(),
            content: "这是非常长的 Markdown 回复内容...".repeat(200),
            images: Vec::new(),
            sources: Vec::new(),
        });
        st.save_ask_ai_session_state(s2.clone());
        assert_eq!(list_session_images().len(), 2);
        assert!(
            st.ask_ai_history.lock()[0].image_data_url.is_none(),
            "archived history entry should evict in-memory base64 blob after offload"
        );

        // 3. Lightweight history summaries expose title/preview/turnCount/hasImage without heavy blobs
        let summaries = st.get_ask_ai_history_summaries();
        assert_eq!(summaries.len(), 2);
        assert_eq!(summaries[0].session_id, s2.session_id);
        assert_eq!(summaries[0].turn_count, 2);
        assert!(summaries[0].has_image);
        assert_eq!(summaries[0].source_app.as_deref(), Some("屏幕截图"));
        assert_eq!(summaries[0].preview, "翻译图中的英文段落");
        assert_eq!(summaries[1].session_id, s1.session_id);
        assert_eq!(summaries[1].turn_count, 1);
        assert!(summaries[1].has_image);
        let summary_json = serde_json::to_string(&summaries).unwrap();
        assert!(!summary_json.contains("data:image/"));
        assert!(!summary_json.contains("这是非常长的 Markdown"));

        // 4. Reload from disk and verify active hydration + lazy switch hydration
        st.shutdown();
        drop(st);
        let reloaded = make_state();
        let active_reloaded = reloaded
            .get_session_by_id_or_active(None)
            .expect("active session restored");
        assert_eq!(active_reloaded.session_id, s2.session_id);
        assert_eq!(active_reloaded.image_data_url.as_deref(), Some(img_b.as_str()));

        let switched = reloaded
            .switch_ask_ai_session_state(&s1.session_id, false)
            .expect("switch to s1");
        assert_eq!(switched.image_data_url.as_deref(), Some(img_a.as_str()));

        // 5. Deleting s1 promotes s2 (hydrating img_b) and cleans up orphaned img_a file
        let after_del = reloaded.delete_ask_ai_session_state(&s1.session_id, false);
        assert_eq!(after_del.session_id, s2.session_id);
        assert_eq!(after_del.image_data_url.as_deref(), Some(img_b.as_str()));
        assert_eq!(
            list_session_images().len(),
            1,
            "deleted session image must be cleaned up"
        );

        // 6. Removing image from active session cleans up its image file too
        let mut s2_no_img = after_del.clone();
        s2_no_img.image_data_url = None;
        reloaded.save_ask_ai_session_state(s2_no_img);
        assert!(
            list_session_images().is_empty(),
            "removed image must be cleaned up from session_images"
        );

        // 7. Eviction past MAX_ASK_AI_HISTORY (50) cleans up evicted session's image file
        let mut evicted_sess = reloaded.start_image_ask_ai_session(img_a.clone(), "屏幕截图".into(), false);
        evicted_sess.turns.push(snaplex_core::ai::AskAiTurn {
            role: "user".into(),
            content: "will be evicted".into(),
            images: Vec::new(),
            sources: Vec::new(),
        });
        reloaded.save_ask_ai_session_state(evicted_sess);
        assert_eq!(list_session_images().len(), 1);
        for i in 0..51 {
            let mut filler = reloaded.create_new_ask_ai_session_state(false);
            filler.turns.push(snaplex_core::ai::AskAiTurn {
                role: "user".into(),
                content: format!("filler turn {i}"),
                images: Vec::new(),
                sources: Vec::new(),
            });
            reloaded.save_ask_ai_session_state(filler);
        }
        assert!(
            list_session_images().is_empty(),
            "evicted session image beyond MAX_ASK_AI_HISTORY must be cleaned up"
        );

        reloaded.shutdown();
        drop(reloaded);

        // 8. Backward-compatible migration of legacy inline `ask_ai_sessions.json`
        let legacy_json = serde_json::json!({
            "active": {
                "sessionId": "legacy-active",
                "imageDataUrl": img_a,
                "sourceApp": "屏幕截图",
                "turns": [{ "role": "user", "content": "legacy active q" }],
                "pinned": false,
                "updatedAt": 1700000002
            },
            "history": [{
                "sessionId": "legacy-hist",
                "imageDataUrl": img_b,
                "sourceApp": "屏幕截图",
                "turns": [{ "role": "user", "content": "legacy hist q" }],
                "pinned": false,
                "updatedAt": 1700000001
            }]
        });
        std::fs::write(
            data_dir.join("ask_ai_sessions.json"),
            serde_json::to_string_pretty(&legacy_json).unwrap(),
        )
        .unwrap();

        let migrated = make_state();
        let migrated_raw =
            std::fs::read_to_string(data_dir.join("ask_ai_sessions.json")).unwrap();
        assert!(
            !migrated_raw.contains("data:image/png;base64,"),
            "legacy inline imageDataUrl must be migrated out of ask_ai_sessions.json on load"
        );
        assert_eq!(list_session_images().len(), 2);

        let mig_active = migrated.get_session_by_id_or_active(None).unwrap();
        assert_eq!(mig_active.session_id, "legacy-active");
        assert_eq!(mig_active.image_data_url.as_deref(), Some(img_a.as_str()));

        let mig_hist = migrated
            .switch_ask_ai_session_state("legacy-hist", false)
            .expect("switch to migrated history session");
        assert_eq!(mig_hist.image_data_url.as_deref(), Some(img_b.as_str()));

        migrated.shutdown();
        drop(migrated);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn concurrent_image_session_switches_replacements_and_gc_never_lose_images() {
        use base64::Engine as _;

        let data_dir =
            std::env::temp_dir().join(format!("snaplex_img_race_{}", uuid::Uuid::new_v4()));
        let state = Arc::new(AppState::with_data_dir(
            data_dir.clone(),
            Arc::new(FrameStore::new(1)),
            Arc::new(OcrWorkerClient::new(
                PathBuf::from("cmd.exe"),
                vec!["/C".into(), "exit".into()],
                Duration::from_secs(60),
            )),
            PathBuf::from("models/ppocrv5"),
            Arc::new((Mutex::new(false), Condvar::new())),
        ));

        let make_png = |tag: u8| -> String {
            let bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, tag, tag ^ 0x55];
            format!(
                "data:image/png;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(&bytes)
            )
        };
        let img1 = make_png(1);
        let img2 = make_png(2);
        let img3 = make_png(3);

        // 1. Replacing an existing session's image then archiving must never revert to the old image
        let mut s_rep = state.start_image_ask_ai_session(img1.clone(), "屏幕截图".into(), false);
        s_rep.turns.push(snaplex_core::ai::AskAiTurn {
            role: "user".into(),
            content: "first image".into(),
            images: Vec::new(),
            sources: Vec::new(),
        });
        state.save_ask_ai_session_state(s_rep.clone());
        s_rep.image_data_url = Some(img2.clone());
        state.save_ask_ai_session_state(s_rep.clone());

        let mut s_other = state.start_image_ask_ai_session(img3.clone(), "屏幕截图".into(), false);
        s_other.turns.push(snaplex_core::ai::AskAiTurn {
            role: "user".into(),
            content: "other image".into(),
            images: Vec::new(),
            sources: Vec::new(),
        });
        state.save_ask_ai_session_state(s_other.clone());

        let switched_back = state
            .switch_ask_ai_session_state(&s_rep.session_id, false)
            .expect("switch back to replaced-image session");
        assert_eq!(
            switched_back.image_data_url.as_deref(),
            Some(img2.as_str()),
            "replaced image img2 must survive archiving and re-hydration without reverting to img1"
        );

        // 2. Concurrent switches + saves + persists across threads must NEVER drop a live session's image
        let mut handles = Vec::new();
        for t in 0..6 {
            let st = state.clone();
            let id_a = s_rep.session_id.clone();
            let id_b = s_other.session_id.clone();
            let expected_a = img2.clone();
            let expected_b = img3.clone();
            handles.push(std::thread::spawn(move || {
                for i in 0..25 {
                    let (target_id, expected_img) = if (t + i) % 2 == 0 {
                        (&id_a, &expected_a)
                    } else {
                        (&id_b, &expected_b)
                    };
                    let switched = st
                        .switch_ask_ai_session_state(target_id, false)
                        .expect("concurrent switch must succeed");
                    assert_eq!(
                        switched.image_data_url.as_deref(),
                        Some(expected_img.as_str()),
                        "concurrent switch must never lose hydrated image for {target_id}"
                    );
                    if i % 3 == 0 {
                        st.persist_ask_ai_sessions();
                    }
                }
            }));
        }
        for h in handles {
            h.join().expect("stress worker finished cleanly");
        }

        // Verify both sessions still hydrate their exact expected images and no orphaned img1 file exists
        let final_a = state
            .get_session_by_id_or_active(Some(&s_rep.session_id))
            .expect("s_rep exists");
        let final_b = state
            .get_session_by_id_or_active(Some(&s_other.session_id))
            .expect("s_other exists");
        assert_eq!(final_a.image_data_url.as_deref(), Some(img2.as_str()));
        assert_eq!(final_b.image_data_url.as_deref(), Some(img3.as_str()));

        let img_files: Vec<String> = std::fs::read_dir(data_dir.join("session_images"))
            .unwrap()
            .flatten()
            .filter(|e| e.path().is_file())
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        assert_eq!(
            img_files.len(),
            2,
            "only img2 and img3 should remain on disk; old img1 must be GC'd, got: {img_files:?}"
        );

        state.shutdown();
        drop(state);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn ask_ai_turn_images_offload_hydrate_preserve_image_only_and_gc() {
        use base64::Engine;
        let data_dir =
            std::env::temp_dir().join(format!("snaplex_turn_img_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&data_dir).unwrap();

        let make_state = || {
            let frames = Arc::new(FrameStore::new(4));
            let ocr_worker = Arc::new(OcrWorkerClient::new(
                PathBuf::from("nonexistent-worker.exe"),
                Vec::new(),
                Duration::from_secs(30),
            ));
            let wd_stop = Arc::new((Mutex::new(false), Condvar::new()));
            AppState::with_data_dir(
                data_dir.clone(),
                frames,
                ocr_worker,
                PathBuf::from("models/ppocrv5"),
                wd_stop,
            )
        };
        let make_png = |tag: u8| -> String {
            let bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, tag, tag ^ 0xAA];
            format!(
                "data:image/png;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(&bytes)
            )
        };
        let list_images = || -> Vec<String> {
            let Ok(rd) = std::fs::read_dir(data_dir.join("session_images")) else {
                return Vec::new();
            };
            rd.flatten()
                .filter(|e| e.path().is_file())
                .filter_map(|e| e.file_name().into_string().ok())
                .collect()
        };

        let img_a = make_png(11);
        let img_b = make_png(22);
        let img_c = make_png(33);

        // 1. Save an image-only first user turn + follow-up turn with a pasted image
        let state = make_state();
        let mut s_img = state.create_new_ask_ai_session_state(false);
        s_img.turns.push(snaplex_core::ai::AskAiTurn {
            role: "user".into(),
            content: "".into(),
            images: vec![img_a.clone(), img_b.clone()],
            sources: Vec::new(),
        });
        s_img.turns.push(snaplex_core::ai::AskAiTurn {
            role: "assistant".into(),
            content: "分析完成。".into(),
            images: Vec::new(),
            sources: Vec::new(),
        });
        s_img.turns.push(snaplex_core::ai::AskAiTurn {
            role: "user".into(),
            content: "再看这一张".into(),
            images: vec![img_c.clone()],
            sources: Vec::new(),
        });
        state.save_ask_ai_session_state(s_img.clone());

        let json_raw = std::fs::read_to_string(data_dir.join("ask_ai_sessions.json")).unwrap();
        assert!(
            !json_raw.contains("data:image/"),
            "ask_ai_sessions.json must offload turn images instead of inlining base64: {json_raw}"
        );
        assert!(json_raw.contains("\"imageFiles\""));
        assert_eq!(list_images().len(), 3);

        // 2. Archive the session; verify RAM eviction & that image-only session stays alive in summaries
        let mut s_text = state.create_new_ask_ai_session_state(false);
        s_text.turns.push(snaplex_core::ai::AskAiTurn {
            role: "user".into(),
            content: "普通文本会话".into(),
            images: Vec::new(),
            sources: Vec::new(),
        });
        state.save_ask_ai_session_state(s_text.clone());

        {
            let hist = state.ask_ai_history.lock();
            assert_eq!(hist.len(), 1);
            assert!(
                hist[0].turns.iter().all(|t| t.images.is_empty()),
                "archived turn images should be evicted from RAM after offload"
            );
        }

        // Extra persist must NOT drop the archived session or GC its images
        state.persist_ask_ai_sessions();
        assert_eq!(list_images().len(), 3);
        let summaries = state.get_ask_ai_history_summaries();
        assert_eq!(summaries.len(), 2);
        let img_summary = summaries
            .iter()
            .find(|s| s.session_id == s_img.session_id)
            .expect("archived turn-image session preserved");
        assert!(img_summary.has_image);
        assert_eq!(img_summary.turn_count, 3);

        // 3. Reload from disk, switch back to s_img, verify all 3 turn images hydrate intact
        state.shutdown();
        drop(state);
        let reloaded = make_state();
        let hydrated = reloaded
            .switch_ask_ai_session_state(&s_img.session_id, false)
            .expect("switch back to reloaded turn-image session");
        assert_eq!(hydrated.turns.len(), 3);
        assert_eq!(hydrated.turns[0].images, vec![img_a.clone(), img_b.clone()]);
        assert_eq!(hydrated.turns[2].images, vec![img_c.clone()]);

        // 4. Delete session and verify all 3 image files are GC'd
        reloaded.delete_ask_ai_session_state(&s_img.session_id, false);
        assert!(
            list_images().is_empty(),
            "all turn image blobs must be cleaned up on session delete"
        );

        // 5. Image-only session with ONLY an image-only user turn (no assistant reply) survives archive & reload
        let mut s_only = reloaded.create_new_ask_ai_session_state(false);
        s_only.turns.push(snaplex_core::ai::AskAiTurn {
            role: "user".into(),
            content: "   ".into(),
            images: vec![img_a.clone()],
            sources: Vec::new(),
        });
        reloaded.save_ask_ai_session_state(s_only.clone());
        let mut s_next = reloaded.create_new_ask_ai_session_state(false);
        s_next.turns.push(snaplex_core::ai::AskAiTurn {
            role: "user".into(),
            content: "next".into(),
            images: Vec::new(),
            sources: Vec::new(),
        });
        reloaded.save_ask_ai_session_state(s_next);
        reloaded.persist_ask_ai_sessions();
        let sums2 = reloaded.get_ask_ai_history_summaries();
        let only_sum = sums2
            .iter()
            .find(|s| s.session_id == s_only.session_id)
            .expect("image-only single-turn session must not be dropped after RAM eviction");
        assert!(only_sum.has_image);
        assert_eq!(only_sum.preview, "截图提问");

        reloaded.shutdown();
        drop(reloaded);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn deleted_ask_ai_session_cannot_be_resurrected_by_stale_save_and_clears_quick_ref() {
        let data_dir =
            std::env::temp_dir().join(format!("snaplex_tombstone_test_{}", uuid::Uuid::new_v4()));
        let state = AppState::with_data_dir(
            data_dir.clone(),
            Arc::new(FrameStore::new(1)),
            Arc::new(OcrWorkerClient::new(
                PathBuf::from("cmd.exe"),
                vec!["/C".into(), "exit".into()],
                Duration::from_secs(60),
            )),
            PathBuf::from("models/ppocrv5"),
            Arc::new((Mutex::new(false), Condvar::new())),
        );

        let mut s1 = state.start_selection_ask_ai_session(
            snaplex_core::models::TextPayload {
                text: "selected".into(),
                surrounding_sentence: None,
                source_app: "Code.exe".into(),
                source_type: snaplex_core::models::SourceType::Selection,
            },
            false,
        );
        s1.turns.push(snaplex_core::ai::AskAiTurn {
            role: "user".into(),
            content: "Explain this".into(),
            images: Vec::new(),
            sources: Vec::new(),
        });
        state.save_ask_ai_session_state(s1.clone());
        assert_eq!(
            state.quick_ask_ai_session_id.lock().as_deref(),
            Some(s1.session_id.as_str())
        );

        // Register active QuickAskAi + background title-gen streams for s1 before deleting it;
        // deleting s1 must cancel both and clear quick_ask_ai_session_id.
        let quick_tok = state.register_stream("quick-req-s1", state::StreamScope::QuickAskAi);
        let title_tok =
            state.register_stream(&format!("title-gen-{}", s1.session_id), state::StreamScope::Background);

        // Delete s1, then replay a stale late save for s1 (e.g. from debounced timer or quick window)
        let after = state.delete_ask_ai_session_state(&s1.session_id, false);
        assert_ne!(after.session_id, s1.session_id);
        assert!(
            state.quick_ask_ai_session_id.lock().is_none(),
            "deleting quick session must clear quick_ask_ai_session_id"
        );
        assert!(
            quick_tok.is_cancelled(),
            "deleting active quick session must cancel QuickAskAi stream"
        );
        assert!(
            title_tok.is_cancelled(),
            "deleting session must cancel its in-flight title-gen stream"
        );

        let mut stale_save = s1.clone();
        stale_save.turns.push(snaplex_core::ai::AskAiTurn {
            role: "assistant".into(),
            content: "late reply".into(),
            images: Vec::new(),
            sources: Vec::new(),
        });
        state.save_ask_ai_session_state(stale_save);

        assert!(
            state
                .get_all_ask_ai_sessions()
                .iter()
                .all(|s| s.session_id != s1.session_id),
            "late save must never resurrect a deleted session"
        );

        // Verify finish_stream_with_id from a superseded older stream never evicts a newer stream
        let (old_id, old_tok) = state.register_stream_with_id("reused-req", state::StreamScope::AskAi);
        let (new_id, new_tok) = state.register_stream_with_id("reused-req", state::StreamScope::AskAi);
        assert!(old_tok.is_cancelled(), "superseded stream must be cancelled");
        assert!(!new_tok.is_cancelled());
        state.finish_stream_with_id("reused-req", old_id);
        assert!(
            state.cancel_stream("reused-req"),
            "finishing stale stream_id must not evict replacement stream"
        );
        assert!(new_tok.is_cancelled());
        state.finish_stream_with_id("reused-req", new_id);

        // Also verify StreamScope::Background survives AskAi cancel but cancels on shutdown
        let bg_tok = state.register_stream("title-gen-s1", state::StreamScope::Background);
        state.cancel_streams_in_scope(state::StreamScope::AskAi);
        assert!(!bg_tok.is_cancelled());
        state.shutdown();
        assert!(bg_tok.is_cancelled());

        drop(state);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn contextual_ask_ai_session_seeds_intensive_turns_and_consumes_pending_question_once() {
        let data_dir = std::env::temp_dir().join(format!(
            "snaplex_test_ctx_turns_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let frames = Arc::new(FrameStore::default());
        let ocr_worker = Arc::new(OcrWorkerClient::new(
            PathBuf::from("nonexistent-ocr-worker.exe"),
            Vec::new(),
            Duration::from_secs(60),
        ));
        let watchdog_stop = Arc::new((Mutex::new(false), Condvar::new()));
        let state = AppState::with_data_dir(
            data_dir.clone(),
            frames,
            ocr_worker,
            data_dir.join("models"),
            watchdog_stop,
        );

        let payload = snaplex_core::models::TextPayload {
            text: "take for granted".into(),
            surrounding_sentence: Some("Never take their kindness for granted.".into()),
            source_app: "Edge".into(),
            source_type: snaplex_core::models::SourceType::Selection,
        };
        let seeded_turns = vec![
            snaplex_core::ai::AskAiTurn {
                role: "user".into(),
                content: "英语精翻（短语）：take for granted\n所在句语境：Never take their kindness for granted.".into(),
                images: Vec::new(),
                sources: Vec::new(),
            },
            snaplex_core::ai::AskAiTurn {
                role: "assistant".into(),
                content: "认为……理所当然".into(),
                images: Vec::new(),
                sources: Vec::new(),
            },
            snaplex_core::ai::AskAiTurn {
                role: "user".into(),
                content: "   ".into(),
                images: Vec::new(),
                sources: Vec::new(),
            },
        ];

        let sess = state.start_contextual_ask_ai_session(
            Some(payload),
            None,
            seeded_turns,
            Some("  还有哪些近义表达？  ".into()),
            state::StreamScope::AskAi,
            false,
        );
        assert_eq!(sess.selected_text.as_deref(), Some("take for granted"));
        assert_eq!(sess.turns.len(), 2, "blank seeded turns must be filtered out");
        assert_eq!(sess.turns[1].content, "认为……理所当然");

        // Wrong session ID must not consume the pending question
        assert_eq!(state.take_pending_ask_ai_question("wrong-id"), None);
        // Matching session ID consumes it exactly once
        assert_eq!(
            state.take_pending_ask_ai_question(&sess.session_id).as_deref(),
            Some("还有哪些近义表达？")
        );
        assert_eq!(state.take_pending_ask_ai_question(&sess.session_id), None);

        // Deleting a session with an unconsumed pending question clears it
        let sess2 = state.start_contextual_ask_ai_session(
            None,
            None,
            Vec::new(),
            Some("待删除会话追问".into()),
            state::StreamScope::AskAi,
            false,
        );
        let _ = state.delete_ask_ai_session_state(&sess2.session_id, false);
        assert_eq!(state.take_pending_ask_ai_question(&sess2.session_id), None);

        drop(state);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn contextual_ask_ai_session_preserves_surrounding_sentence_when_no_initial_turns() {
        let data_dir = std::env::temp_dir().join(format!(
            "snaplex_test_ctx_surrounding_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let frames = Arc::new(FrameStore::default());
        let ocr_worker = Arc::new(OcrWorkerClient::new(
            PathBuf::from("nonexistent-ocr-worker.exe"),
            Vec::new(),
            Duration::from_secs(60),
        ));
        let watchdog_stop = Arc::new((Mutex::new(false), Condvar::new()));
        let state = AppState::with_data_dir(
            data_dir.clone(),
            frames,
            ocr_worker,
            data_dir.join("models"),
            watchdog_stop,
        );

        let payload = snaplex_core::models::TextPayload {
            text: "ephemeral".into(),
            surrounding_sentence: Some("Fame is often ephemeral.".into()),
            source_app: "PDF".into(),
            source_type: snaplex_core::models::SourceType::Selection,
        };
        let sess = state.start_contextual_ask_ai_session(
            Some(payload),
            None,
            Vec::new(),
            None,
            state::StreamScope::QuickAskAi,
            false,
        );
        assert_eq!(
            sess.selected_text.as_deref(),
            Some("ephemeral\n\n所在句语境：Fame is often ephemeral.")
        );

        drop(state);
        let _ = std::fs::remove_dir_all(&data_dir);
    }
}
