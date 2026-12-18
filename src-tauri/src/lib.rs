mod commands;
mod state;

use parking_lot::{Condvar, Mutex};
use snaplex_core::action_bar::{NativeActionBar, NativeToast};
use snaplex_core::ai::{
    build_search_url, open_url_in_default_browser, IntensiveMode, DEFAULT_SEARCH_MAX_CHARS,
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
    emit_toast, open_ask_ai_window, open_or_focus_settings_window, open_result_card_window,
    shutdown_runtime_resources, spawn_idle_watchdog, start_screenshot_overlay_impl,
    ActionBarEventPayload, AppState, HotkeyConflict, ResultCardInitPayload, ResultCardKind,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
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
            let task = ResultCardInitPayload {
                task_id: uuid::Uuid::new_v4().to_string(),
                kind: ResultCardKind::Translate,
                payload: Some(payload),
                image_data_url: None,
                target_lang: cfg.screenshot.target_language,
                requested_mode: IntensiveMode::Auto,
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
                if let Err(e) = open_ask_ai_window(app_handle.clone(), Some(payload), cursor).await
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
                        "文本过长（{} 字），已截取前 {} 字发起 Google 搜索",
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
            bar.show_at(ev.cursor_x, ev.cursor_y);
        }
        let _ = app.emit("selection-detected", ev);
        Ok(true)
    } else {
        emit_toast(&app, "未检测到选中文本");
        Ok(false)
    }
}

pub(crate) fn register_configured_hotkeys(app: &AppHandle) -> Vec<HotkeyConflict> {
    use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

    let state = app.state::<AppState>();
    let hotkeys = state.config.lock().hotkeys.clone();

    // Unregister previously registered shortcuts safely
    let prev: Vec<String> = std::mem::take(&mut *state.registered_hotkeys.lock());
    for sc in prev {
        let _ = app.global_shortcut().unregister(sc.as_str());
    }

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
                let app_handle = app_hk.clone();
                tauri::async_runtime::spawn(async move {
                    match kind {
                        "screenshot" | "silent_ocr" | "translate" => {
                            let mode = match kind {
                                "silent_ocr" => "silent_ocr",
                                "translate" => "translate",
                                _ => "normal",
                            };
                            if let Err(e) =
                                start_screenshot_overlay_impl(app_handle.clone(), mode).await
                            {
                                tracing::error!(error = %e, mode, "hotkey screenshot failed");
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
    try_reg("静默识别文本", &hotkeys.silent_ocr, "silent_ocr");
    try_reg("截图翻译", &hotkeys.screenshot_translate, "translate");
    try_reg("手动划词呼出", &hotkeys.manual_selection, "manual_selection");
    try_reg("恢复问 AI 对话", &hotkeys.restore_ask_ai, "restore_ask_ai");

    *state.registered_hotkeys.lock() = active;
    conflicts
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
                MenuItem::with_id(app, "capture", "截图复制 / 取景", true, None::<&str>)?;
            let item_silent_ocr =
                MenuItem::with_id(app, "silent_ocr", "静默识别文本 (复制)", true, None::<&str>)?;
            let item_shot_translate =
                MenuItem::with_id(app, "shot_translate", "截图翻译", true, None::<&str>)?;
            let sep1 = PredefinedMenuItem::separator(app)?;
            let item_toggle_sel =
                MenuItem::with_id(app, "toggle_sel", "暂停 / 恢复全局划词", true, None::<&str>)?;
            let item_restore_ai =
                MenuItem::with_id(app, "restore_ai", "恢复上次 AI 对话", true, None::<&str>)?;
            let item_settings =
                MenuItem::with_id(app, "settings", "打开设置中心", true, None::<&str>)?;
            let sep2 = PredefinedMenuItem::separator(app)?;
            let item_quit = MenuItem::with_id(app, "quit", "退出 Snaplex", true, None::<&str>)?;

            let menu = Menu::with_items(
                app,
                &[
                    &item_capture,
                    &item_silent_ocr,
                    &item_shot_translate,
                    &sep1,
                    &item_toggle_sel,
                    &item_restore_ai,
                    &item_settings,
                    &sep2,
                    &item_quit,
                ],
            )?;

            let mut tray_builder = TrayIconBuilder::with_id("snaplex-tray")
                .menu(&menu)
                .tooltip("Snaplex — 桌面截图与划词助手")
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "capture" | "silent_ocr" | "shot_translate" => {
                        let mode = match event.id.as_ref() {
                            "silent_ocr" => "silent_ocr",
                            "shot_translate" => "translate",
                            _ => "normal",
                        };
                        let app_handle = app.clone();
                        tauri::async_runtime::spawn(async move {
                            if let Err(e) =
                                start_screenshot_overlay_impl(app_handle.clone(), mode).await
                            {
                                tracing::error!(error = %e, mode, "tray screenshot failed");
                                emit_toast(&app_handle, format!("截图失败: {e}"));
                            }
                        });
                    }
                    "toggle_sel" => {
                        let state = app.state::<AppState>();
                        let cur = commands::get_selection_paused(state.clone());
                        let next = commands::set_selection_paused(state, !cur);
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
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let app_handle = tray.app_handle().clone();
                        tauri::async_runtime::spawn(async move {
                            open_or_focus_settings_window(app_handle, None).await;
                        });
                    }
                });

            if let Some(icon) = app.default_window_icon().cloned() {
                tray_builder = tray_builder.icon(icon);
            }
            let _tray = tray_builder.build(app)?;

            // 5. Register configured global shortcuts asynchronously after event loop starts
            let app_for_hk = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let conflicts = register_configured_hotkeys(&app_for_hk);
                if !conflicts.is_empty() {
                    let msg = conflicts
                        .iter()
                        .map(|c| format!("{}({})", c.name, c.shortcut))
                        .collect::<Vec<_>>()
                        .join("、");
                    emit_toast(&app_for_hk, format!("以下快捷键注册冲突：{msg}"));
                }
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_displays,
            commands::get_memory_stats,
            commands::get_provider_presets,
            commands::get_selection_paused,
            commands::set_selection_paused,
            commands::start_screenshot_overlay,
            commands::get_frame_metadata,
            commands::copy_cropped_frame,
            commands::ocr_cropped_frame,
            commands::translate_cropped_frame,
            commands::retry_empty_ocr_with_vlm,
            commands::cancel_overlay,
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
            commands::open_ask_ai_with_payload,
            commands::restore_last_ask_ai,
            commands::set_window_pinned,
            commands::open_settings_window,
            commands::get_app_config,
            commands::save_app_config,
            commands::set_provider_api_key,
            commands::delete_provider_api_key,
            commands::get_configured_api_key_ids,
            commands::test_provider_connection,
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

    app.run(|app_handle, event| match event {
        tauri::RunEvent::ExitRequested { api, .. } => {
            if !app_handle.state::<AppState>().is_shutting_down() {
                // Keep tray resident when all WebView2 windows close to meet <=35-50 MB idle target.
                api.prevent_exit();
            }
        }
        tauri::RunEvent::Exit => {
            shutdown_runtime_resources(app_handle);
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
}
