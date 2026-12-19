mod commands;
mod state;

use parking_lot::{Condvar, Mutex};
use snaplex_core::action_bar::{NativeActionBar, NativeToast, SingleInstanceGuard};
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
            bar.show_at_keyboard(ev.cursor_x, ev.cursor_y);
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
            #[cfg(windows)]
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
                .show_menu_on_left_click(false)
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

            // 6. Register configured global shortcuts asynchronously after event loop starts
            let app_for_hk = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let conflicts = register_configured_hotkeys(&app_for_hk);
                *app_for_hk.state::<AppState>().hotkey_conflicts.lock() = conflicts.clone();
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

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_displays,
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
}
