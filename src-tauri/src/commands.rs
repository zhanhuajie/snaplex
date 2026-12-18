use crate::state::{
    close_overlay_and_resume, emit_toast, open_ask_ai_window, open_or_focus_settings_window,
    open_result_card_window, start_screenshot_overlay_impl, AiStreamEvent, AppState,
    AskAiSessionState, FeatureSlot, ResultCardInitPayload, ResultCardKind, SaveConfigResult,
};
use snaplex_core::ai::{
    build_ask_ai_messages, build_intensive_messages, build_quick_translate_messages,
    build_vlm_ocr_messages, build_vlm_translate_messages, builtin_provider_presets,
    encode_bgra_for_vlm, resolve_intensive_mode, stream_chat_completion,
    test_provider_connection as core_test_provider, AiError, AiErrorKind, AskAiTurn,
    ConnectionTestResult, IntensiveMode, ProviderPreset,
};
use snaplex_core::capture::clipboard::{write_clipboard_unicode_text, write_image_dual_format};
use snaplex_core::capture::enumerate_displays;
use snaplex_core::models::{
    ActionBarAction, DisplayInfo, FrameMetadata, OcrOutput, PhysicalRect, ProcessMemoryStats,
    SourceType, TextPayload,
};
use snaplex_core::ocr::windows_ocr::recognize_bgra_windows_ocr;
use snaplex_core::ocr::{current_process_memory_stats, merge_paragraphs, RapidOcrModelConfig};
use snaplex_core::selection::filter::SelectionBlacklist;
use snaplex_core::selection::{current_cursor_pos, SelectionTrace};
use snaplex_core::storage::{
    compute_cache_key, normalize_cache_text, AppConfig, CacheStats, OcrEngineMode,
    ScreenshotTranslateEngine,
};
use std::sync::atomic::Ordering;
use std::time::Instant;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, PhysicalPosition, State, WebviewUrl, WebviewWindowBuilder};

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CropCopySummary {
    pub width: u32,
    pub height: u32,
    pub dpi_scale: f32,
}

#[tauri::command]
pub fn get_displays() -> Result<Vec<DisplayInfo>, String> {
    enumerate_displays().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_memory_stats() -> ProcessMemoryStats {
    current_process_memory_stats()
}

#[tauri::command]
pub fn get_provider_presets() -> Vec<ProviderPreset> {
    builtin_provider_presets()
}

#[tauri::command]
pub fn get_selection_paused(state: State<'_, AppState>) -> bool {
    state.user_selection_paused.load(Ordering::Acquire)
}

#[tauri::command]
pub fn set_selection_paused(state: State<'_, AppState>, paused: bool) -> bool {
    state.user_selection_paused.store(paused, Ordering::SeqCst);
    if let Some(mon) = state.selection_monitor.lock().as_ref() {
        mon.set_paused(paused);
    }
    paused
}

#[tauri::command]
pub async fn start_screenshot_overlay(
    app: AppHandle,
    mode: Option<String>,
) -> Result<FrameMetadata, String> {
    let m = mode.as_deref().unwrap_or("normal");
    start_screenshot_overlay_impl(app, m).await
}

#[tauri::command]
pub fn get_frame_metadata(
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
pub async fn copy_cropped_frame(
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

    emit_toast(&app, format!("已复制图像 {}×{}", cw, ch));

    Ok(CropCopySummary {
        width: cw,
        height: ch,
        dpi_scale,
    })
}

async fn run_ocr_on_crop(
    state: &AppState,
    frame_id: &str,
    cw: u32,
    ch: u32,
    cropped: Vec<u8>,
    merge_paragraphs: bool,
) -> Result<OcrOutput, String> {
    let ocr_engine = state.config.lock().screenshot.ocr_engine;
    if ocr_engine == OcrEngineMode::Vlm {
        let t0 = Instant::now();
        let mut endpoint = state
            .resolve_endpoint(FeatureSlot::Vlm)
            .map_err(|e| e.message)?;
        endpoint.session_id = Some(format!("snaplex-ocr-{frame_id}"));
        let data_url =
            encode_bgra_for_vlm(cw, ch, &cropped, 2048).map_err(|e| e.to_string())?;
        let msgs = build_vlm_ocr_messages(&data_url, merge_paragraphs);
        let tok = tokio_util::sync::CancellationToken::new();
        let text = stream_chat_completion(&endpoint, &msgs, tok, |_| {})
            .await
            .map_err(|e| e.message)?;
        let cleaned = text.trim().to_string();
        return Ok(OcrOutput {
            raw_text: cleaned.clone(),
            merged_text: cleaned,
            blocks: Vec::new(),
            elapsed_ms: t0.elapsed().as_millis() as u64,
            engine: format!("vlm:{}", endpoint.model),
        });
    }

    let ocr_worker = state.ocr_worker.clone();
    let model_dir = state.ocr_model_dir.clone();
    let frame_id_clone = frame_id.to_string();

    tokio::task::spawn_blocking(move || -> Result<OcrOutput, String> {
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
            tracing::warn!(
                dir = %model_dir.display(),
                "RapidOCR models missing; falling back to Windows.Media.Ocr"
            );
            recognize_bgra_windows_ocr(cw, ch, &cropped).map_err(|e| e.to_string())
        }
    })
    .await
    .map_err(|e| format!("ocr task join error: {e}"))?
}

#[tauri::command]
pub async fn ocr_cropped_frame(
    app: AppHandle,
    state: State<'_, AppState>,
    frame_id: String,
    rect: PhysicalRect,
    merge_paragraphs: Option<bool>,
) -> Result<OcrOutput, String> {
    let frame = state
        .frames
        .get(&frame_id)
        .ok_or_else(|| format!("frame not found: {frame_id}"))?;
    let merge = merge_paragraphs.unwrap_or_else(|| state.config.lock().screenshot.merge_ocr_paragraphs);

    let (cw, ch, cropped) = tokio::task::spawn_blocking(move || {
        frame.crop_local(rect).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("crop join error: {e}"))??;

    let ocr_res = run_ocr_on_crop(&state, &frame_id, cw, ch, cropped, merge).await;
    state.frames.remove(&frame_id);
    close_overlay_and_resume(&app, &state);

    let output = match ocr_res {
        Ok(o) => o,
        Err(err) => {
            emit_toast(&app, format!("识别失败：{err}"));
            return Err(err);
        }
    };

    let text_to_copy = if merge {
        &output.merged_text
    } else {
        &output.raw_text
    };

    if !text_to_copy.trim().is_empty() {
        write_clipboard_unicode_text(text_to_copy).map_err(|e| e.to_string())?;
        let preview: String = text_to_copy.trim().chars().take(20).collect();
        emit_toast(
            &app,
            format!("已识别并复制 {} 字：{}", text_to_copy.chars().count(), preview),
        );
    } else {
        emit_toast(&app, "未识别到文本（已保留原有剪贴板）");
    }

    Ok(output)
}

#[tauri::command]
pub async fn translate_cropped_frame(
    app: AppHandle,
    state: State<'_, AppState>,
    frame_id: String,
    rect: PhysicalRect,
) -> Result<(), String> {
    let frame = state
        .frames
        .get(&frame_id)
        .ok_or_else(|| format!("frame not found: {frame_id}"))?;

    let (cw, ch, cropped) = tokio::task::spawn_blocking(move || {
        frame.crop_local(rect).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("crop join error: {e}"))??;

    let (translate_engine, merge_paragraphs, target_lang) = {
        let cfg = state.config.lock();
        (
            cfg.screenshot.translate_engine,
            cfg.screenshot.merge_ocr_paragraphs,
            cfg.screenshot.target_language.clone(),
        )
    };
    let cursor = current_cursor_pos();

    match translate_engine {
        ScreenshotTranslateEngine::VlmDirect => {
            let data_url =
                encode_bgra_for_vlm(cw, ch, &cropped, 2048).map_err(|e| e.to_string())?;
            state.frames.remove(&frame_id);
            close_overlay_and_resume(&app, &state);

            let task = ResultCardInitPayload {
                task_id: uuid::Uuid::new_v4().to_string(),
                kind: ResultCardKind::ScreenshotVlmTranslate,
                payload: None,
                image_data_url: Some(data_url),
                target_lang,
                requested_mode: IntensiveMode::Auto,
            };
            open_result_card_window(app, task, Some(cursor)).await
        }
        ScreenshotTranslateEngine::OcrLlm => {
            let data_url = encode_bgra_for_vlm(cw, ch, &cropped, 2048).ok();
            let ocr_res = run_ocr_on_crop(&state, &frame_id, cw, ch, cropped, merge_paragraphs).await;
            state.frames.remove(&frame_id);
            close_overlay_and_resume(&app, &state);

            let output = match ocr_res {
                Ok(o) => o,
                Err(err) => {
                    emit_toast(&app, format!("截图识别失败：{err}"));
                    return Err(err);
                }
            };
            let text = if merge_paragraphs {
                output.merged_text
            } else {
                output.raw_text
            };

            if text.trim().is_empty() {
                *state.last_ocr_crop_vlm_fallback.lock() = data_url.clone();
                emit_toast(&app, "未识别到可翻译文本，可改用视觉大模型识图翻译");
                let task = ResultCardInitPayload {
                    task_id: uuid::Uuid::new_v4().to_string(),
                    kind: ResultCardKind::ScreenshotOcrEmpty,
                    payload: None,
                    image_data_url: data_url,
                    target_lang,
                    requested_mode: IntensiveMode::Auto,
                };
                return open_result_card_window(app, task, Some(cursor)).await;
            }

            let task = ResultCardInitPayload {
                task_id: uuid::Uuid::new_v4().to_string(),
                kind: ResultCardKind::ScreenshotTranslate,
                payload: Some(TextPayload {
                    text: text.trim().to_string(),
                    surrounding_sentence: None,
                    source_app: "屏幕截图".into(),
                    source_type: SourceType::ScreenshotOcr,
                }),
                image_data_url: None,
                target_lang,
                requested_mode: IntensiveMode::Auto,
            };
            open_result_card_window(app, task, Some(cursor)).await
        }
    }
}

#[tauri::command]
pub async fn retry_empty_ocr_with_vlm(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let data_url = state
        .last_ocr_crop_vlm_fallback
        .lock()
        .clone()
        .ok_or_else(|| "没有可重试的截图缓存".to_string())?;
    let target_lang = state.config.lock().screenshot.target_language.clone();
    let task = ResultCardInitPayload {
        task_id: uuid::Uuid::new_v4().to_string(),
        kind: ResultCardKind::ScreenshotVlmTranslate,
        payload: None,
        image_data_url: Some(data_url),
        target_lang,
        requested_mode: IntensiveMode::Auto,
    };
    open_result_card_window(app, task, None).await
}

#[tauri::command]
pub fn cancel_overlay(app: AppHandle, state: State<'_, AppState>, frame_id: Option<String>) {
    if let Some(id) = frame_id {
        state.frames.remove(&id);
    }
    close_overlay_and_resume(&app, &state);
}

#[tauri::command]
pub fn show_native_action_bar(state: State<'_, AppState>, x: i32, y: i32) -> Result<(), String> {
    if let Some(bar) = state.native_bar.lock().as_ref() {
        bar.show_at(x, y);
        Ok(())
    } else {
        Err("native action bar unavailable".into())
    }
}

#[tauri::command]
pub fn hide_native_action_bar(state: State<'_, AppState>) {
    if let Some(bar) = state.native_bar.lock().as_ref() {
        bar.hide();
    }
}

#[tauri::command]
pub async fn show_webview_action_bar(app: AppHandle, x: i32, y: i32) -> Result<usize, String> {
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
pub fn hide_webview_action_bar(app: AppHandle) {
    if let Some(win) = app.get_webview_window("action-bar") {
        let _ = win.hide();
    }
}

#[tauri::command]
pub fn trigger_webview_action_bar_action(app: AppHandle, action: ActionBarAction) {
    if let Some(win) = app.get_webview_window("action-bar") {
        let _ = win.hide();
    }
    crate::handle_action_bar_click(&app, action);
}

#[tauri::command]
pub fn get_pending_card_task(state: State<'_, AppState>) -> Option<ResultCardInitPayload> {
    state.pending_card_task.lock().clone()
}

#[tauri::command]
pub async fn open_result_card(app: AppHandle, task: ResultCardInitPayload) -> Result<(), String> {
    open_result_card_window(app, task, None).await
}

#[tauri::command]
pub async fn start_translate_stream(
    state: State<'_, AppState>,
    request_id: String,
    payload: TextPayload,
    target_lang: Option<String>,
    channel: Channel<AiStreamEvent>,
) -> Result<(), String> {
    let t0 = Instant::now();
    let mut endpoint = match state.resolve_endpoint(FeatureSlot::Translate) {
        Ok(ep) => ep,
        Err(err) => {
            let _ = channel.send(AiStreamEvent::Error {
                request_id,
                error: err,
            });
            return Ok(());
        }
    };
    endpoint.session_id = Some(format!("snaplex-tr-{request_id}"));
    let lang = target_lang.unwrap_or_else(|| state.config.lock().screenshot.target_language.clone());
    let msgs = build_quick_translate_messages(&payload.text, &lang);
    let cancel_token = state.register_stream(&request_id);

    let _ = channel.send(AiStreamEvent::Started {
        request_id: request_id.clone(),
        model_id: endpoint.model.clone(),
        resolved_mode: None,
        from_cache: false,
    });

    let req_id_delta = request_id.clone();
    let ch_delta = channel.clone();
    let res = stream_chat_completion(&endpoint, &msgs, cancel_token, move |delta| {
        let _ = ch_delta.send(AiStreamEvent::Delta {
            request_id: req_id_delta.clone(),
            delta: delta.to_string(),
        });
    })
    .await;

    state.finish_stream(&request_id);
    match res {
        Ok(full_text) => {
            let _ = channel.send(AiStreamEvent::Done {
                request_id,
                full_text,
                elapsed_ms: t0.elapsed().as_millis() as u64,
                from_cache: false,
            });
        }
        Err(err) => {
            let _ = channel.send(AiStreamEvent::Error {
                request_id,
                error: err,
            });
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn start_intensive_stream(
    state: State<'_, AppState>,
    request_id: String,
    payload: TextPayload,
    requested_mode: IntensiveMode,
    bypass_cache: bool,
    channel: Channel<AiStreamEvent>,
) -> Result<(), String> {
    let t0 = Instant::now();
    let resolved_mode = resolve_intensive_mode(&payload.text, requested_mode);
    let norm = normalize_cache_text(&payload.text, resolved_mode.as_str());
    let cache_key = compute_cache_key(
        &norm,
        resolved_mode.as_str(),
        payload.surrounding_sentence.as_deref(),
    );

    if !bypass_cache {
        if let Ok(Some(hit)) = state.cache.lock().get(&cache_key) {
            let _ = channel.send(AiStreamEvent::Started {
                request_id: request_id.clone(),
                model_id: hit.model_id,
                resolved_mode: Some(resolved_mode),
                from_cache: true,
            });
            let _ = channel.send(AiStreamEvent::Delta {
                request_id: request_id.clone(),
                delta: hit.content_md.clone(),
            });
            let _ = channel.send(AiStreamEvent::Done {
                request_id,
                full_text: hit.content_md,
                elapsed_ms: t0.elapsed().as_millis() as u64,
                from_cache: true,
            });
            return Ok(());
        }
    }

    let mut endpoint = match state.resolve_endpoint(FeatureSlot::Intensive) {
        Ok(ep) => ep,
        Err(err) => {
            let _ = channel.send(AiStreamEvent::Error {
                request_id,
                error: err,
            });
            return Ok(());
        }
    };
    endpoint.session_id = Some(format!("snaplex-int-{request_id}"));
    let msgs = build_intensive_messages(&payload, resolved_mode);
    let cancel_token = state.register_stream(&request_id);

    let _ = channel.send(AiStreamEvent::Started {
        request_id: request_id.clone(),
        model_id: endpoint.model.clone(),
        resolved_mode: Some(resolved_mode),
        from_cache: false,
    });

    let req_id_delta = request_id.clone();
    let ch_delta = channel.clone();
    let res = stream_chat_completion(&endpoint, &msgs, cancel_token, move |delta| {
        let _ = ch_delta.send(AiStreamEvent::Delta {
            request_id: req_id_delta.clone(),
            delta: delta.to_string(),
        });
    })
    .await;

    state.finish_stream(&request_id);
    match res {
        Ok(full_text) => {
            if !full_text.trim().is_empty() {
                let _ = state.cache.lock().put(
                    &cache_key,
                    &norm,
                    resolved_mode.as_str(),
                    payload.surrounding_sentence.as_deref(),
                    &endpoint.model,
                    &full_text,
                );
            }
            let _ = channel.send(AiStreamEvent::Done {
                request_id,
                full_text,
                elapsed_ms: t0.elapsed().as_millis() as u64,
                from_cache: false,
            });
        }
        Err(err) => {
            let _ = channel.send(AiStreamEvent::Error {
                request_id,
                error: err,
            });
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn start_vlm_translate_stream(
    state: State<'_, AppState>,
    request_id: String,
    image_data_url: String,
    target_lang: Option<String>,
    channel: Channel<AiStreamEvent>,
) -> Result<(), String> {
    let t0 = Instant::now();
    let mut endpoint = match state.resolve_endpoint(FeatureSlot::Vlm) {
        Ok(ep) => ep,
        Err(err) => {
            let _ = channel.send(AiStreamEvent::Error {
                request_id,
                error: err,
            });
            return Ok(());
        }
    };
    endpoint.session_id = Some(format!("snaplex-vlm-{request_id}"));
    let lang = target_lang.unwrap_or_else(|| state.config.lock().screenshot.target_language.clone());
    let msgs = build_vlm_translate_messages(&image_data_url, &lang);
    let cancel_token = state.register_stream(&request_id);

    let _ = channel.send(AiStreamEvent::Started {
        request_id: request_id.clone(),
        model_id: endpoint.model.clone(),
        resolved_mode: None,
        from_cache: false,
    });

    let req_id_delta = request_id.clone();
    let ch_delta = channel.clone();
    let res = stream_chat_completion(&endpoint, &msgs, cancel_token, move |delta| {
        let _ = ch_delta.send(AiStreamEvent::Delta {
            request_id: req_id_delta.clone(),
            delta: delta.to_string(),
        });
    })
    .await;

    state.finish_stream(&request_id);
    match res {
        Ok(full_text) => {
            let _ = channel.send(AiStreamEvent::Done {
                request_id,
                full_text,
                elapsed_ms: t0.elapsed().as_millis() as u64,
                from_cache: false,
            });
        }
        Err(err) => {
            let _ = channel.send(AiStreamEvent::Error {
                request_id,
                error: err,
            });
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn start_ask_ai_stream(
    state: State<'_, AppState>,
    request_id: String,
    session_id: Option<String>,
    selected_text: Option<String>,
    history: Vec<AskAiTurn>,
    question: String,
    channel: Channel<AiStreamEvent>,
) -> Result<(), String> {
    let t0 = Instant::now();
    let mut endpoint = match state.resolve_endpoint(FeatureSlot::AskAi) {
        Ok(ep) => ep,
        Err(err) => {
            let _ = channel.send(AiStreamEvent::Error {
                request_id,
                error: err,
            });
            return Ok(());
        }
    };
    endpoint.session_id = Some(
        session_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("snaplex-ask-{s}"))
            .unwrap_or_else(|| format!("snaplex-ask-{request_id}")),
    );
    let msgs = build_ask_ai_messages(selected_text.as_deref(), &history, &question);
    let cancel_token = state.register_stream(&request_id);

    let _ = channel.send(AiStreamEvent::Started {
        request_id: request_id.clone(),
        model_id: endpoint.model.clone(),
        resolved_mode: None,
        from_cache: false,
    });

    let req_id_delta = request_id.clone();
    let ch_delta = channel.clone();
    let res = stream_chat_completion(&endpoint, &msgs, cancel_token, move |delta| {
        let _ = ch_delta.send(AiStreamEvent::Delta {
            request_id: req_id_delta.clone(),
            delta: delta.to_string(),
        });
    })
    .await;

    state.finish_stream(&request_id);
    match res {
        Ok(full_text) => {
            let _ = channel.send(AiStreamEvent::Done {
                request_id,
                full_text,
                elapsed_ms: t0.elapsed().as_millis() as u64,
                from_cache: false,
            });
        }
        Err(err) => {
            let _ = channel.send(AiStreamEvent::Error {
                request_id,
                error: err,
            });
        }
    }
    Ok(())
}

#[tauri::command]
pub fn cancel_ai_stream(state: State<'_, AppState>, request_id: String) -> bool {
    state.cancel_stream(&request_id)
}

#[tauri::command]
pub fn get_ask_ai_session(state: State<'_, AppState>) -> Option<AskAiSessionState> {
    state.ask_ai_session.lock().clone()
}

#[tauri::command]
pub fn save_ask_ai_session(state: State<'_, AppState>, session: AskAiSessionState) {
    *state.ask_ai_session.lock() = Some(session);
}

#[tauri::command]
pub async fn open_ask_ai_with_payload(
    app: AppHandle,
    payload: Option<TextPayload>,
) -> Result<(), String> {
    open_ask_ai_window(app, payload, None).await
}

#[tauri::command]
pub async fn restore_last_ask_ai(app: AppHandle) -> Result<(), String> {
    open_ask_ai_window(app, None, None).await
}

#[tauri::command]
pub fn set_window_pinned(app: AppHandle, label: String, pinned: bool) -> Result<(), String> {
    if let Some(w) = app.get_webview_window(&label) {
        w.set_always_on_top(pinned).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
pub async fn open_settings_window(app: AppHandle, section: Option<String>) {
    open_or_focus_settings_window(app, section).await;
}

#[tauri::command]
pub fn get_app_config(state: State<'_, AppState>) -> AppConfig {
    state.config.lock().clone()
}

#[tauri::command]
pub async fn save_app_config(
    app: AppHandle,
    state: State<'_, AppState>,
    mut config: AppConfig,
) -> Result<SaveConfigResult, String> {
    config.ensure_defaults();
    state
        .config_store
        .save(&config)
        .map_err(|e| e.to_string())?;

    if let Some(mon) = state.selection_monitor.lock().as_ref() {
        mon.update_blacklist(SelectionBlacklist::with_custom(
            &config.selection.custom_blacklist,
        ));
    }
    state
        .ocr_worker
        .set_idle_timeout(std::time::Duration::from_secs(
            config.screenshot.ocr_idle_unload_secs,
        ));

    *state.config.lock() = config.clone();

    let hotkey_conflicts = crate::register_configured_hotkeys(&app);
    Ok(SaveConfigResult {
        config,
        hotkey_conflicts,
    })
}

#[tauri::command]
pub fn set_provider_api_key(
    state: State<'_, AppState>,
    provider_id: String,
    api_key: String,
) -> Result<(), String> {
    let key_ref = {
        let cfg = state.config.lock();
        cfg.provider(&provider_id)
            .map(|p| p.key_ref.clone())
            .unwrap_or(provider_id)
    };
    state
        .vault
        .lock()
        .set_secret(&key_ref, &api_key)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn delete_provider_api_key(state: State<'_, AppState>, provider_id: String) -> Result<(), String> {
    let key_ref = {
        let cfg = state.config.lock();
        cfg.provider(&provider_id)
            .map(|p| p.key_ref.clone())
            .unwrap_or(provider_id)
    };
    state
        .vault
        .lock()
        .delete_secret(&key_ref)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_configured_api_key_ids(state: State<'_, AppState>) -> Vec<String> {
    let vault = state.vault.lock();
    let cfg = state.config.lock();
    cfg.providers
        .iter()
        .filter(|p| vault.has_secret(&p.key_ref))
        .map(|p| p.id.clone())
        .collect()
}

#[tauri::command]
pub async fn test_provider_connection(
    state: State<'_, AppState>,
    provider_id: String,
    api_key_override: Option<String>,
    model: String,
    test_vision: bool,
) -> Result<ConnectionTestResult, AiError> {
    let (provider, proxy, stored_key) = {
        let cfg = state.config.lock();
        let p = cfg.provider(&provider_id).cloned().ok_or_else(|| {
            AiError::new(
                AiErrorKind::MissingConfig,
                format!("未找到供应商 {provider_id}，请先保存配置后再测试。"),
            )
        })?;
        let key = state
            .vault
            .lock()
            .get_secret(&p.key_ref)
            .map_err(|e| AiError::new(AiErrorKind::MissingConfig, e.to_string()))?;
        (p, cfg.proxy.clone(), key)
    };

    let effective_key = api_key_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .or(stored_key);

    core_test_provider(&provider, effective_key.as_deref(), &model, &proxy, test_vision).await
}

#[tauri::command]
pub fn get_cache_stats(state: State<'_, AppState>) -> Result<CacheStats, String> {
    state.cache.lock().stats().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn clear_intensive_cache(state: State<'_, AppState>) -> Result<usize, String> {
    state.cache.lock().clear().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_recent_source_apps(state: State<'_, AppState>) -> Vec<String> {
    state.recent_source_apps.lock().clone()
}

#[tauri::command]
pub fn get_selection_traces(state: State<'_, AppState>) -> Vec<SelectionTrace> {
    state.selection_traces.lock().clone()
}

#[tauri::command]
pub fn get_builtin_blacklist() -> Vec<String> {
    SelectionBlacklist::builtin_protected_list()
        .into_iter()
        .map(str::to_string)
        .collect()
}

#[tauri::command]
pub async fn trigger_manual_selection(app: AppHandle) -> Result<bool, String> {
    crate::trigger_manual_selection_impl(app).await
}

#[tauri::command]
pub fn merge_text_paragraphs(text: String) -> String {
    let lines: Vec<String> = text.lines().map(str::to_string).collect();
    merge_paragraphs(&lines)
}
