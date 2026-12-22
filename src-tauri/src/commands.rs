use crate::state::{
    close_overlay_and_resume, dismiss_result_card_if_matching, emit_toast, open_ask_ai_window,
    open_ask_ai_window_with_context, open_or_focus_settings_window,
    open_quick_ask_ai_window_with_context, open_quick_ask_ai_window_with_image,
    open_result_card_window, present_result_card_window, promote_quick_ask_to_formal_window,
    reveal_overlay_impl, start_screenshot_overlay_impl, sync_all_themes, sync_tray_menu_labels,
    transition_result_card_task, AiStreamEvent, AppState, AskAiSessionState, AskAiSessionSummary,
    AskAiTitleUpdatedPayload, FeatureSlot, HotkeyConflict, ResultCardInitPayload, ResultCardKind,
    SaveConfigResult, StreamScope,
};
use snaplex_core::ai::{
    build_ask_ai_messages_with_attachments, build_intensive_messages,
    build_quick_translate_messages, build_session_title_messages, build_vlm_ocr_messages,
    build_vlm_translate_messages_with_auto, builtin_provider_presets, deepseek_native_search_tools,
    dsml_prefix_guard_len, encode_bgra_for_vlm, encode_bgra_to_png_bytes, execute_read_url,
    execute_web_search, fetch_provider_models as core_fetch_provider_models, find_dsml_start,
    format_fetch_result_for_tool, format_search_results_for_tool, is_deepseek_official_url,
    is_search_tracker_url, merge_capabilities, normalize_source_dedup_key,
    normalize_target_language_code, open_url_in_default_browser, openai_web_search_tools,
    parse_dsml_tool_calls, perform_reverse_image_search, refresh_models_dev_catalog,
    resolve_intensive_mode, resolve_quick_translate_target_lang, sanitize_generated_title,
    stream_chat_completion, strip_dsml_markup,
    test_provider_connection as core_test_provider, validate_browser_url, AiError, AiErrorKind,
    AskAiTurn, ChatMessage, ConnectionTestResult, FetchModelsResult, IntensiveMode,
    ModelCapabilities, ProviderPreset, StreamChunk, StreamCompletionResult, WebSearchSource,
};
use std::collections::HashMap;
use snaplex_core::capture::clipboard::{write_clipboard_unicode_text, write_image_dual_format};
use snaplex_core::capture::enumerate_displays;
use snaplex_core::models::{
    ActionBarAction, DisplayInfo, FrameMetadata, OcrOutput, PhysicalRect, ProcessMemoryStats,
    SourceType, TextPayload,
};
use snaplex_core::ocr::windows_ocr::recognize_bgra_system_ocr;
use snaplex_core::ocr::{current_process_memory_stats, merge_paragraphs, RapidOcrModelConfig};
use snaplex_core::selection::filter::SelectionBlacklist;
use snaplex_core::selection::{current_cursor_pos, SelectionTrace};
use snaplex_core::storage::{
    compute_cache_key, default_quick_prompts, is_process_elevated, normalize_cache_text,
    open_path_in_explorer, set_launch_at_startup, AppConfig, CacheStats, OcrEngineMode,
    ProviderConfig, ProxyConfig, QuickPrompt, ScreenshotTranslateEngine,
};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, State, WebviewUrl, WebviewWindowBuilder};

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
pub fn is_running_as_admin() -> bool {
    is_process_elevated()
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformInfo {
    pub os: String,
    pub accessibility_granted: bool,
    pub screen_recording_granted: bool,
}

#[tauri::command]
pub fn get_platform_info() -> PlatformInfo {
    #[cfg(target_os = "macos")]
    {
        PlatformInfo {
            os: "macos".into(),
            accessibility_granted: snaplex_core::macos::is_accessibility_trusted(),
            screen_recording_granted: snaplex_core::macos::is_screen_recording_granted(),
        }
    }
    #[cfg(windows)]
    {
        PlatformInfo {
            os: "windows".into(),
            accessibility_granted: true,
            screen_recording_granted: true,
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        PlatformInfo {
            os: std::env::consts::OS.into(),
            accessibility_granted: true,
            screen_recording_granted: true,
        }
    }
}

#[tauri::command]
pub fn request_macos_permission(kind: String) -> bool {
    #[cfg(target_os = "macos")]
    {
        match kind.as_str() {
            "accessibility" => snaplex_core::macos::request_accessibility_permission(),
            "screen_recording" | "screen" => {
                snaplex_core::macos::request_screen_recording_permission()
            }
            _ => false,
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = kind;
        true
    }
}

#[tauri::command]
pub fn open_macos_privacy_settings(kind: String) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        snaplex_core::macos::open_privacy_settings(&kind).map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = kind;
        Ok(())
    }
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
pub fn set_selection_paused(app: AppHandle, state: State<'_, AppState>, paused: bool) -> bool {
    state.user_selection_paused.store(paused, Ordering::SeqCst);
    if let Some(mon) = state.selection_monitor.lock().as_ref() {
        mon.set_paused(paused);
    }
    sync_tray_menu_labels(&app);
    let _ = app.emit("selection-paused-changed", paused);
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

pub(crate) async fn execute_copy_cropped_frame(
    app: AppHandle,
    frame_id: String,
    rect: PhysicalRect,
) -> Result<CropCopySummary, String> {
    let state = app.state::<AppState>();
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

#[tauri::command]
pub async fn copy_cropped_frame(
    app: AppHandle,
    _state: State<'_, AppState>,
    frame_id: String,
    rect: PhysicalRect,
) -> Result<CropCopySummary, String> {
    execute_copy_cropped_frame(app, frame_id, rect).await
}

async fn run_ocr_on_crop(
    state: &AppState,
    frame_id: &str,
    cw: u32,
    ch: u32,
    cropped: std::sync::Arc<Vec<u8>>,
    merge_paragraphs: bool,
) -> Result<OcrOutput, String> {
    let ocr_engine = state.config.lock().screenshot.ocr_engine;
    if ocr_engine == OcrEngineMode::Vlm {
        let t0 = Instant::now();
        let mut endpoint = state
            .resolve_endpoint(FeatureSlot::Vlm)
            .map_err(|e| e.message)?;
        endpoint.session_id = Some(format!("snaplex-ocr-{frame_id}"));
        let data_url = tokio::task::spawn_blocking(move || {
            encode_bgra_for_vlm(cw, ch, &cropped, 2048).map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| format!("vlm encode join error: {e}"))??;
        let msgs = build_vlm_ocr_messages(&data_url, merge_paragraphs);
        let req_id = format!("vlm-ocr-{frame_id}");
        let (stream_id, tok) = state.register_stream_with_id(&req_id, StreamScope::ResultCard);
        let _stream_guard = StreamGuard::new(state, &req_id, stream_id);
        let res = stream_chat_completion(&endpoint, &msgs, tok, |_| {}).await;
        let out = res.map_err(|e| e.message)?;
        let cleaned = out.content.trim().to_string();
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
        struct TempFileGuard(std::path::PathBuf);
        impl Drop for TempFileGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }

        let cfg = RapidOcrModelConfig::from_dir(&model_dir);
        if cfg.validate_files().is_ok() {
            let rgb = snaplex_core::ocr::bgra_to_rgb_image(cw, ch, &cropped)
                .map_err(|e| e.to_string())?;
            let tmp_path = std::env::temp_dir().join(format!(
                "snaplex_ocr_{frame_id_clone}_{}.bmp",
                uuid::Uuid::new_v4().simple()
            ));
            let _cleanup = TempFileGuard(tmp_path.clone());
            rgb.save_with_format(&tmp_path, image::ImageFormat::Bmp)
                .map_err(|e| e.to_string())?;
            ocr_worker
                .recognize_file(tmp_path, cfg)
                .map_err(|e| e.to_string())
        } else {
            tracing::warn!(
                dir = %model_dir.display(),
                "RapidOCR models missing; falling back to system OCR"
            );
            recognize_bgra_system_ocr(cw, ch, &cropped).map_err(|e| e.to_string())
        }
    })
    .await
    .map_err(|e| format!("ocr task join error: {e}"))?
}

pub(crate) async fn execute_ocr_cropped_frame(
    app: AppHandle,
    frame_id: String,
    rect: PhysicalRect,
    merge_paragraphs: Option<bool>,
) -> Result<OcrOutput, String> {
    let state = app.state::<AppState>();
    let frame = state
        .frames
        .get(&frame_id)
        .ok_or_else(|| format!("frame not found: {frame_id}"))?;
    let (merge, target_lang) = {
        let cfg = state.config.lock();
        (
            merge_paragraphs.unwrap_or(cfg.screenshot.merge_ocr_paragraphs),
            cfg.screenshot.target_language.clone(),
        )
    };

    let (cw, ch, cropped) = tokio::task::spawn_blocking(move || {
        frame.crop_local(rect).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("crop join error: {e}"))??;

    // Hide overlay right after cropping so the desktop unfreezes before OCR completes.
    state.frames.remove(&frame_id);
    close_overlay_and_resume(&app, &state);

    let cursor = current_cursor_pos();
    let placeholder_id = uuid::Uuid::new_v4().to_string();
    let placeholder_task = ResultCardInitPayload {
        task_id: placeholder_id.clone(),
        kind: ResultCardKind::ScreenshotOcrRecognizing,
        payload: None,
        image_data_url: None,
        target_lang: target_lang.clone(),
        requested_mode: IntensiveMode::Auto,
        status_message: Some("正在识别截图文字...".into()),
    };
    // Cancel stale ResultCard streams & set pending task synchronously BEFORE spawning UI or VLM OCR,
    // so presenting the window can never cancel the newly registered `vlm-ocr-{frame_id}` stream.
    state.prepare_result_card_task(&placeholder_task);
    let open_handle = tauri::async_runtime::spawn(present_result_card_window(
        app.clone(),
        placeholder_task,
        Some(cursor),
    ));

    let ocr_res =
        run_ocr_on_crop(&state, &frame_id, cw, ch, std::sync::Arc::new(cropped), merge).await;

    open_handle
        .await
        .map_err(|e| format!("open card join error: {e}"))??;

    let output = match ocr_res {
        Ok(o) => o,
        Err(err) => {
            dismiss_result_card_if_matching(&app, &placeholder_id);
            emit_toast(&app, format!("识别失败：{err}"));
            return Err(err);
        }
    };

    let recognized_text = if merge {
        output.merged_text.trim()
    } else {
        output.raw_text.trim()
    };

    let final_task = ResultCardInitPayload {
        task_id: uuid::Uuid::new_v4().to_string(),
        kind: ResultCardKind::ScreenshotOcrResult,
        payload: Some(TextPayload {
            text: recognized_text.to_string(),
            surrounding_sentence: None,
            source_app: "屏幕截图".into(),
            source_type: SourceType::ScreenshotOcr,
        }),
        image_data_url: None,
        target_lang,
        requested_mode: IntensiveMode::Auto,
        status_message: None,
    };
    transition_result_card_task(&app, &placeholder_id, final_task);

    Ok(output)
}

#[tauri::command]
pub async fn ocr_cropped_frame(
    app: AppHandle,
    _state: State<'_, AppState>,
    frame_id: String,
    rect: PhysicalRect,
    merge_paragraphs: Option<bool>,
) -> Result<OcrOutput, String> {
    execute_ocr_cropped_frame(app, frame_id, rect, merge_paragraphs).await
}

pub(crate) async fn execute_translate_cropped_frame(
    app: AppHandle,
    frame_id: String,
    rect: PhysicalRect,
) -> Result<(), String> {
    let t_total = Instant::now();
    let state = app.state::<AppState>();
    let frame = state
        .frames
        .get(&frame_id)
        .ok_or_else(|| format!("frame not found: {frame_id}"))?;

    let t_crop = Instant::now();
    let (cw, ch, cropped) = tokio::task::spawn_blocking(move || {
        frame.crop_local(rect).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("crop join error: {e}"))??;
    let crop_ms = t_crop.elapsed().as_millis() as u64;

    // Release frame and hide overlay immediately so the desktop unfreezes and popup can appear fast.
    state.frames.remove(&frame_id);
    close_overlay_and_resume(&app, &state);

    let cropped = std::sync::Arc::new(cropped);
    let (translate_engine, merge_paragraphs, target_lang) = {
        let cfg = state.config.lock();
        (
            cfg.screenshot.translate_engine,
            cfg.screenshot.merge_ocr_paragraphs,
            cfg.screenshot.target_language.clone(),
        )
    };
    let cursor = current_cursor_pos();

    // Open the result card immediately in parallel with OCR / VLM image encoding.
    let placeholder_id = uuid::Uuid::new_v4().to_string();
    let placeholder_task = ResultCardInitPayload {
        task_id: placeholder_id.clone(),
        kind: ResultCardKind::ScreenshotRecognizing,
        payload: None,
        image_data_url: None,
        target_lang: target_lang.clone(),
        requested_mode: IntensiveMode::Auto,
        status_message: Some(
            if translate_engine == ScreenshotTranslateEngine::VlmDirect {
                "正在编码截图..."
            } else {
                "正在识别截图文字..."
            }
            .into(),
        ),
    };
    state.prepare_result_card_task(&placeholder_task);
    let open_handle = tauri::async_runtime::spawn(present_result_card_window(
        app.clone(),
        placeholder_task,
        Some(cursor),
    ));

    match translate_engine {
        ScreenshotTranslateEngine::VlmDirect => {
            let t_encode = Instant::now();
            let cropped_bg = cropped.clone();
            let encode_res = tokio::task::spawn_blocking(move || {
                encode_bgra_for_vlm(cw, ch, &cropped_bg, 2048).map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| format!("vlm encode join error: {e}"))
            .and_then(|r| r);
            let encode_ms = t_encode.elapsed().as_millis() as u64;

            open_handle
                .await
                .map_err(|e| format!("open card join error: {e}"))??;

            let data_url = match encode_res {
                Ok(url) => url,
                Err(err) => {
                    dismiss_result_card_if_matching(&app, &placeholder_id);
                    emit_toast(&app, format!("截图编码失败：{err}"));
                    return Err(err);
                }
            };

            let final_task = ResultCardInitPayload {
                task_id: uuid::Uuid::new_v4().to_string(),
                kind: ResultCardKind::ScreenshotVlmTranslate,
                payload: None,
                image_data_url: Some(data_url),
                target_lang,
                requested_mode: IntensiveMode::Auto,
                status_message: None,
            };
            transition_result_card_task(&app, &placeholder_id, final_task);
            tracing::info!(
                mode = "vlm_direct",
                crop_ms,
                encode_ms,
                total_ms = t_total.elapsed().as_millis() as u64,
                "screenshot translate ready"
            );
            Ok(())
        }
        ScreenshotTranslateEngine::OcrLlm => {
            let t_ocr = Instant::now();
            let ocr_res =
                run_ocr_on_crop(&state, &frame_id, cw, ch, cropped.clone(), merge_paragraphs).await;
            let ocr_ms = t_ocr.elapsed().as_millis() as u64;

            open_handle
                .await
                .map_err(|e| format!("open card join error: {e}"))??;

            let output = match ocr_res {
                Ok(o) => o,
                Err(err) => {
                    dismiss_result_card_if_matching(&app, &placeholder_id);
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
                // Lazily encode VLM fallback PNG only when OCR returns empty text.
                let data_url = tokio::task::spawn_blocking(move || {
                    encode_bgra_for_vlm(cw, ch, &cropped, 2048).ok()
                })
                .await
                .ok()
                .flatten();
                *state.last_ocr_crop_vlm_fallback.lock() = data_url.clone();
                emit_toast(&app, "未识别到可翻译文本，可改用视觉大模型识图翻译");
                let empty_task = ResultCardInitPayload {
                    task_id: uuid::Uuid::new_v4().to_string(),
                    kind: ResultCardKind::ScreenshotOcrEmpty,
                    payload: None,
                    image_data_url: data_url,
                    target_lang,
                    requested_mode: IntensiveMode::Auto,
                    status_message: None,
                };
                transition_result_card_task(&app, &placeholder_id, empty_task);
            } else {
                let resolved_target_lang =
                    resolve_quick_translate_target_lang(text.trim(), &target_lang);
                let final_task = ResultCardInitPayload {
                    task_id: uuid::Uuid::new_v4().to_string(),
                    kind: ResultCardKind::ScreenshotTranslate,
                    payload: Some(TextPayload {
                        text: text.trim().to_string(),
                        surrounding_sentence: None,
                        source_app: "屏幕截图".into(),
                        source_type: SourceType::ScreenshotOcr,
                    }),
                    image_data_url: None,
                    target_lang: resolved_target_lang,
                    requested_mode: IntensiveMode::Auto,
                    status_message: None,
                };
                transition_result_card_task(&app, &placeholder_id, final_task);
            }

            tracing::info!(
                mode = "ocr_llm",
                crop_ms,
                ocr_ms,
                total_ms = t_total.elapsed().as_millis() as u64,
                "screenshot translate ready"
            );
            Ok(())
        }
    }
}

#[tauri::command]
pub async fn translate_cropped_frame(
    app: AppHandle,
    _state: State<'_, AppState>,
    frame_id: String,
    rect: PhysicalRect,
) -> Result<(), String> {
    execute_translate_cropped_frame(app, frame_id, rect).await
}

pub async fn execute_ask_ai_cropped_frame(
    app: AppHandle,
    frame_id: String,
    rect: PhysicalRect,
) -> Result<(), String> {
    let state = app.state::<AppState>();
    let frame = state
        .frames
        .get(&frame_id)
        .ok_or_else(|| format!("frame not found: {frame_id}"))?;

    let (cw, ch, cropped) = tokio::task::spawn_blocking(move || {
        frame.crop_local(rect).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("crop join error: {e}"))??;

    state.frames.remove(&frame_id);
    close_overlay_and_resume(&app, &state);
    let cursor = current_cursor_pos();

    let data_url = tokio::task::spawn_blocking(move || {
        encode_bgra_for_vlm(cw, ch, &cropped, 1600).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("image encode join error: {e}"))??;

    open_quick_ask_ai_window_with_image(app, data_url, Some(cursor)).await
}

#[tauri::command]
pub async fn ask_ai_cropped_frame(
    app: AppHandle,
    _state: State<'_, AppState>,
    frame_id: String,
    rect: PhysicalRect,
) -> Result<(), String> {
    execute_ask_ai_cropped_frame(app, frame_id, rect).await
}

pub async fn execute_image_search_cropped_frame(
    app: AppHandle,
    frame_id: String,
    rect: PhysicalRect,
) -> Result<(), String> {
    let state = app.state::<AppState>();
    let frame = state
        .frames
        .get(&frame_id)
        .ok_or_else(|| format!("frame not found: {frame_id}"))?;
    let dpi_scale = frame.scale_for_rect(rect);

    let (cw, ch, cropped) = tokio::task::spawn_blocking(move || {
        frame.crop_local(rect).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("crop join error: {e}"))??;

    state.frames.remove(&frame_id);
    close_overlay_and_resume(&app, &state);

    let (engine, custom_url, proxy) = {
        let cfg = state.config.lock();
        (
            cfg.screenshot.image_search_engine,
            cfg.screenshot.image_search_custom_url.clone(),
            cfg.proxy.clone(),
        )
    };

    emit_toast(&app, "正在上传截图并打开搜图...");

    let cropped_arc = std::sync::Arc::new(cropped);
    let cropped_enc = cropped_arc.clone();
    let png_bytes = tokio::task::spawn_blocking(move || {
        encode_bgra_to_png_bytes(cw, ch, &cropped_enc, 1600).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("png encode join error: {e}"))??;

    match perform_reverse_image_search(&png_bytes, engine, &custom_url, &proxy).await {
        Ok(url) => {
            open_url_in_default_browser(&url).map_err(|e| e.to_string())?;
            Ok(())
        }
        Err(err) => {
            let cropped_cb = cropped_arc.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let _ = write_image_dual_format(cw, ch, &cropped_cb, dpi_scale);
            })
            .await;
            emit_toast(&app, format!("搜图失败，已将截图复制到剪贴板：{err}"));
            Err(err)
        }
    }
}

#[tauri::command]
pub async fn image_search_cropped_frame(
    app: AppHandle,
    _state: State<'_, AppState>,
    frame_id: String,
    rect: PhysicalRect,
) -> Result<(), String> {
    execute_image_search_cropped_frame(app, frame_id, rect).await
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
        status_message: None,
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
pub fn reveal_overlay(app: AppHandle, frame_id: String) -> bool {
    reveal_overlay_impl(&app, &frame_id)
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
    let build_guard = app
        .state::<AppState>()
        .window_build_lock
        .clone()
        .lock_owned()
        .await;
    let win = if let Some(w) = app.get_webview_window("action-bar") {
        w
    } else {
        let builder = WebviewWindowBuilder::new(
            &app,
            "action-bar",
            WebviewUrl::App("index.html?win=action-bar".into()),
        )
        .title("Snaplex Action Bar")
        .decorations(false)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .focused(false)
        .inner_size(280.0, 42.0);
        #[cfg(not(target_os = "macos"))]
        let builder = builder.transparent(true);
        builder.build().map_err(|e| e.to_string())?
    };
    drop(build_guard);

    #[cfg(target_os = "macos")]
    {
        if let Ok(ns_win) = win.ns_window() {
            snaplex_core::macos::position_nswindow_top_left(ns_win, x as f64, y as f64);
        } else {
            let _ = win.set_position(tauri::LogicalPosition::new(x as f64, y as f64));
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = win.set_position(PhysicalPosition::new(x, y));

    #[cfg(windows)]
    let subclassed = {
        let hwnd_raw = win.hwnd().map_err(|e| e.to_string())?.0 as isize;
        let (tx, rx) = tokio::sync::oneshot::channel::<Result<usize, String>>();
        let _ = app.run_on_main_thread(move || {
            let res = snaplex_core::action_bar::apply_webview_noactivate_guard(hwnd_raw)
                .map_err(|e| e.to_string());
            let _ = tx.send(res);
        });
        tokio::time::timeout(std::time::Duration::from_secs(2), rx)
            .await
            .map_err(|_| "main thread subclass task timed out".to_string())?
            .map_err(|_| "main thread subclass task cancelled".to_string())??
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

struct StreamGuard<'a> {
    state: &'a AppState,
    request_id: String,
    stream_id: u64,
    finished: bool,
}

impl<'a> StreamGuard<'a> {
    fn new(state: &'a AppState, request_id: impl Into<String>, stream_id: u64) -> Self {
        Self {
            state,
            request_id: request_id.into(),
            stream_id,
            finished: false,
        }
    }

    fn finish(&mut self) {
        if !self.finished {
            self.finished = true;
            self.state
                .finish_stream_with_id(&self.request_id, self.stream_id);
        }
    }
}

impl Drop for StreamGuard<'_> {
    fn drop(&mut self) {
        self.finish();
    }
}

fn empty_response_error(out: &StreamCompletionResult) -> AiError {
    let reason = out.finish_reason.as_deref();
    let has_reasoning = !out.reasoning.trim().is_empty();
    let msg = match (reason, has_reasoning) {
        (Some("length"), true) => {
            "模型在思考阶段耗尽了输出长度上限，未生成正文。可在设置中降低该场景的「思考等级」后重试。"
        }
        (Some("length"), false) => "模型已达到输出长度上限，未生成有效正文，请重试或缩短输入文本。",
        (Some("content_filter"), _) => "响应被上游内容安全策略拦截，未返回正文。",
        (_, true) => "模型仅返回了思考过程，未输出正文内容，请重试或调整该场景的「思考等级」。",
        _ => "上游模型未返回任何正文内容，请重试或检查模型配置。",
    };
    AiError::new(AiErrorKind::InvalidResponse, msg)
}

fn send_stream_chunk(channel: &Channel<AiStreamEvent>, request_id: &str, chunk: StreamChunk<'_>) {
    let ev = match chunk {
        StreamChunk::Content(delta) => AiStreamEvent::Delta {
            request_id: request_id.to_string(),
            delta: delta.to_string(),
        },
        StreamChunk::Reasoning(delta) => AiStreamEvent::ReasoningDelta {
            request_id: request_id.to_string(),
            delta: delta.to_string(),
        },
        StreamChunk::ServerToolStatus(msg) => AiStreamEvent::ToolStatus {
            request_id: request_id.to_string(),
            message: msg.to_string(),
        },
    };
    let _ = channel.send(ev);
}

fn push_unique_source(
    list: &mut Vec<WebSearchSource>,
    src: WebSearchSource,
    max_items: usize,
    prioritize: bool,
) {
    let raw_url = src.url.trim();
    if raw_url.is_empty() || is_search_tracker_url(raw_url) {
        return;
    }
    let (canon_url, host) = normalize_source_dedup_key(raw_url);
    let norm_title = src.title.trim().to_ascii_lowercase();
    let is_dup = list.iter().any(|existing| {
        let (ex_canon, ex_host) = normalize_source_dedup_key(&existing.url);
        if ex_canon == canon_url {
            return true;
        }
        !norm_title.is_empty()
            && !host.is_empty()
            && ex_host == host
            && existing.title.trim().to_ascii_lowercase() == norm_title
    });
    if is_dup {
        return;
    }
    if list.len() >= max_items {
        if prioritize && !list.is_empty() {
            let last = list.len() - 1;
            list[last] = src;
        }
        return;
    }
    list.push(src);
}

#[derive(Default)]
struct DsmlStreamFilter {
    pending: String,
    suppressing: bool,
}

impl DsmlStreamFilter {
    fn push_chunk(
        &mut self,
        channel: &Channel<AiStreamEvent>,
        request_id: &str,
        chunk: StreamChunk<'_>,
    ) {
        match chunk {
            StreamChunk::Content(delta) => {
                if self.suppressing {
                    return;
                }
                self.pending.push_str(delta);
                if let Some(pos) = find_dsml_start(&self.pending) {
                    if pos > 0 {
                        let safe = self.pending[..pos].to_string();
                        if !safe.is_empty() {
                            let _ = channel.send(AiStreamEvent::Delta {
                                request_id: request_id.to_string(),
                                delta: safe,
                            });
                        }
                    }
                    self.pending.clear();
                    self.suppressing = true;
                    let _ = channel.send(AiStreamEvent::ToolStatus {
                        request_id: request_id.to_string(),
                        message: "正在处理联网检索...".to_string(),
                    });
                    return;
                }
                let guard = dsml_prefix_guard_len(&self.pending);
                let mut safe_len = self.pending.len().saturating_sub(guard);
                while safe_len > 0 && !self.pending.is_char_boundary(safe_len) {
                    safe_len -= 1;
                }
                if safe_len > 0 {
                    let emit = self.pending[..safe_len].to_string();
                    self.pending.drain(..safe_len);
                    let _ = channel.send(AiStreamEvent::Delta {
                        request_id: request_id.to_string(),
                        delta: emit,
                    });
                }
            }
            other => send_stream_chunk(channel, request_id, other),
        }
    }

    fn flush(&mut self, channel: &Channel<AiStreamEvent>, request_id: &str) {
        if !self.suppressing && !self.pending.is_empty() {
            let emit = std::mem::take(&mut self.pending);
            let _ = channel.send(AiStreamEvent::Delta {
                request_id: request_id.to_string(),
                delta: emit,
            });
        } else {
            self.pending.clear();
        }
    }
}

fn append_tool_note(notes: &mut Vec<String>, total_chars: &mut usize, note: String) {
    const MAX_TOTAL_CHARS: usize = 16_000;
    if *total_chars >= MAX_TOTAL_CHARS {
        return;
    }
    let remaining = MAX_TOTAL_CHARS - *total_chars;
    let clipped: String = if note.chars().count() > remaining {
        note.chars().take(remaining).collect()
    } else {
        note
    };
    *total_chars += clipped.chars().count();
    notes.push(clipped);
}

fn display_host_or_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(after_scheme) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
    {
        let host = after_scheme
            .split(['/', '?', '#'])
            .next()
            .unwrap_or("")
            .trim();
        if !host.is_empty() {
            return host.to_string();
        }
    }
    trimmed.chars().take(60).collect()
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
    let lang = match target_lang {
        Some(raw) => normalize_target_language_code(&raw),
        None => {
            let default_lang = state.config.lock().screenshot.target_language.clone();
            resolve_quick_translate_target_lang(&payload.text, &default_lang)
        }
    };
    let msgs = build_quick_translate_messages(&payload.text, &lang);
    let (stream_id, cancel_token) =
        state.register_stream_with_id(&request_id, StreamScope::ResultCard);
    let _stream_guard = StreamGuard::new(&state, &request_id, stream_id);

    let _ = channel.send(AiStreamEvent::Started {
        request_id: request_id.clone(),
        model_id: endpoint.model.clone(),
        resolved_mode: None,
        from_cache: false,
    });

    let req_id_delta = request_id.clone();
    let ch_delta = channel.clone();
    let res = stream_chat_completion(&endpoint, &msgs, cancel_token, move |chunk| {
        send_stream_chunk(&ch_delta, &req_id_delta, chunk);
    })
    .await;

    match res {
        Ok(out) => {
            if out.content.trim().is_empty() {
                tracing::warn!(
                    model = %endpoint.model,
                    finish_reason = ?out.finish_reason,
                    reasoning_chars = out.reasoning.chars().count(),
                    "translate stream completed with empty content"
                );
                let _ = channel.send(AiStreamEvent::Error {
                    request_id,
                    error: empty_response_error(&out),
                });
            } else {
                if out.finish_reason.as_deref() == Some("length") {
                    tracing::warn!(
                        model = %endpoint.model,
                        content_chars = out.content.chars().count(),
                        "translate stream truncated by length limit"
                    );
                }
                let _ = channel.send(AiStreamEvent::Done {
                    request_id,
                    full_text: out.content,
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                    from_cache: false,
                    finish_reason: out.finish_reason,
                    sources: Vec::new(),
                });
            }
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
    app: AppHandle,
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
        let app_cache = app.clone();
        let key_bg = cache_key.clone();
        let hit_opt = tokio::task::spawn_blocking(move || {
            app_cache
                .state::<AppState>()
                .cache
                .lock()
                .get(&key_bg)
                .ok()
                .flatten()
        })
        .await
        .ok()
        .flatten();
        if let Some(hit) = hit_opt {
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
                finish_reason: None,
                sources: Vec::new(),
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
    let (stream_id, cancel_token) =
        state.register_stream_with_id(&request_id, StreamScope::ResultCard);
    let _stream_guard = StreamGuard::new(&state, &request_id, stream_id);

    let _ = channel.send(AiStreamEvent::Started {
        request_id: request_id.clone(),
        model_id: endpoint.model.clone(),
        resolved_mode: Some(resolved_mode),
        from_cache: false,
    });

    let req_id_delta = request_id.clone();
    let ch_delta = channel.clone();
    let res = stream_chat_completion(&endpoint, &msgs, cancel_token, move |chunk| {
        send_stream_chunk(&ch_delta, &req_id_delta, chunk);
    })
    .await;

    match res {
        Ok(out) => {
            if out.content.trim().is_empty() {
                tracing::warn!(
                    model = %endpoint.model,
                    finish_reason = ?out.finish_reason,
                    reasoning_chars = out.reasoning.chars().count(),
                    "intensive stream completed with empty content"
                );
                let _ = channel.send(AiStreamEvent::Error {
                    request_id,
                    error: empty_response_error(&out),
                });
            } else {
                let truncated = out.finish_reason.as_deref() == Some("length");
                if truncated {
                    tracing::warn!(
                        model = %endpoint.model,
                        content_chars = out.content.chars().count(),
                        "intensive stream truncated by length limit; skipping cache write"
                    );
                } else {
                    let app_cache = app.clone();
                    let cache_key_bg = cache_key.clone();
                    let norm_bg = norm.clone();
                    let mode_str = resolved_mode.as_str();
                    let ctx_bg = payload.surrounding_sentence.clone();
                    let model_bg = endpoint.model.clone();
                    let content_bg = out.content.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = app_cache.state::<AppState>().cache.lock().put(
                            &cache_key_bg,
                            &norm_bg,
                            mode_str,
                            ctx_bg.as_deref(),
                            &model_bg,
                            &content_bg,
                        );
                    })
                    .await;
                }
                let _ = channel.send(AiStreamEvent::Done {
                    request_id,
                    full_text: out.content,
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                    from_cache: false,
                    finish_reason: out.finish_reason,
                    sources: Vec::new(),
                });
            }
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
    explicit_target_lang: Option<bool>,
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
    let allow_auto_zh_to_en = !explicit_target_lang.unwrap_or(false);
    let msgs =
        build_vlm_translate_messages_with_auto(&image_data_url, &lang, allow_auto_zh_to_en);
    let (stream_id, cancel_token) =
        state.register_stream_with_id(&request_id, StreamScope::ResultCard);
    let _stream_guard = StreamGuard::new(&state, &request_id, stream_id);

    let _ = channel.send(AiStreamEvent::Started {
        request_id: request_id.clone(),
        model_id: endpoint.model.clone(),
        resolved_mode: None,
        from_cache: false,
    });

    let req_id_delta = request_id.clone();
    let ch_delta = channel.clone();
    let res = stream_chat_completion(&endpoint, &msgs, cancel_token, move |chunk| {
        send_stream_chunk(&ch_delta, &req_id_delta, chunk);
    })
    .await;

    match res {
        Ok(out) => {
            if out.content.trim().is_empty() {
                tracing::warn!(
                    model = %endpoint.model,
                    finish_reason = ?out.finish_reason,
                    reasoning_chars = out.reasoning.chars().count(),
                    "vlm translate stream completed with empty content"
                );
                let _ = channel.send(AiStreamEvent::Error {
                    request_id,
                    error: empty_response_error(&out),
                });
            } else {
                if out.finish_reason.as_deref() == Some("length") {
                    tracing::warn!(
                        model = %endpoint.model,
                        content_chars = out.content.chars().count(),
                        "vlm translate stream truncated by length limit"
                    );
                }
                let _ = channel.send(AiStreamEvent::Done {
                    request_id,
                    full_text: out.content,
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                    from_cache: false,
                    finish_reason: out.finish_reason,
                    sources: Vec::new(),
                });
            }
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

struct TitleGenGuard {
    app: AppHandle,
    session_id: String,
}

impl Drop for TitleGenGuard {
    fn drop(&mut self) {
        self.app
            .state::<AppState>()
            .finish_session_title_generation(&self.session_id);
    }
}

fn maybe_spawn_session_title_generation(
    app: &AppHandle,
    session_id: Option<&str>,
    history: &[AskAiTurn],
    question: &str,
    answer: &str,
    selected_text: Option<&str>,
    has_image: bool,
) {
    let Some(sid) = session_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    let state = app.state::<AppState>();
    if !state.try_begin_session_title_generation(sid) {
        return;
    }

    let mut endpoint = match state
        .resolve_endpoint(FeatureSlot::Translate)
        .or_else(|_| state.resolve_endpoint(FeatureSlot::AskAi))
    {
        Ok(ep) => ep,
        Err(err) => {
            tracing::debug!(session_id = %sid, error = %err.message, "skipping session title generation: no usable endpoint");
            state.finish_session_title_generation(sid);
            return;
        }
    };
    endpoint.tools = None;
    endpoint.tool_choice = None;
    endpoint.max_tokens = None;
    endpoint.session_id = Some(format!("snaplex-title-{sid}"));

    let first_question = history
        .iter()
        .find(|t| t.role == "user" && !t.content.trim().is_empty())
        .map(|t| t.content.as_str())
        .or_else(|| (!question.trim().is_empty()).then_some(question))
        .unwrap_or(if has_image { "图片提问" } else { question });
    let msgs = build_session_title_messages(first_question, answer, selected_text, has_image);

    let app_handle = app.clone();
    let sid_owned = sid.to_string();
    tauri::async_runtime::spawn(async move {
        let _guard = TitleGenGuard {
            app: app_handle.clone(),
            session_id: sid_owned.clone(),
        };
        let title_req_id = format!("title-gen-{sid_owned}");
        let st = app_handle.state::<AppState>();
        let (title_stream_id, cancel) =
            st.register_stream_with_id(&title_req_id, StreamScope::Background);
        let _stream_guard = StreamGuard::new(&st, &title_req_id, title_stream_id);
        let res = tokio::time::timeout(
            Duration::from_secs(25),
            stream_chat_completion(&endpoint, &msgs, cancel, |_| {}),
        )
        .await;

        match res {
            Ok(Ok(out)) => {
                if app_handle.state::<AppState>().is_shutting_down() {
                    return;
                }
                if let Some(title) = sanitize_generated_title(&out.content) {
                    let app_save = app_handle.clone();
                    let sid_save = sid_owned.clone();
                    let title_save = title.clone();
                    let updated = tokio::task::spawn_blocking(move || {
                        app_save
                            .state::<AppState>()
                            .set_ask_ai_session_title(&sid_save, title_save)
                    })
                    .await
                    .unwrap_or(false);
                    if updated {
                        let payload = AskAiTitleUpdatedPayload {
                            session_id: sid_owned,
                            title,
                        };
                        if let Some(formal) = app_handle.get_webview_window("ask-ai") {
                            let _ = formal.emit("ask-ai-title-updated", &payload);
                            let _ = formal.emit("ask-ai-history-updated", ());
                        }
                        if let Some(quick) = app_handle.get_webview_window("quick-ask-ai") {
                            let _ = quick.emit("ask-ai-title-updated", &payload);
                        }
                    }
                } else {
                    tracing::debug!(
                        session_id = %sid_owned,
                        model = %endpoint.model,
                        "session title generation returned empty content after sanitization"
                    );
                }
            }
            Ok(Err(err)) => {
                tracing::debug!(
                    session_id = %sid_owned,
                    model = %endpoint.model,
                    error = %err.message,
                    "session title generation failed"
                );
            }
            Err(_) => {
                tracing::debug!(
                    session_id = %sid_owned,
                    model = %endpoint.model,
                    "session title generation timed out"
                );
            }
        }
    });
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn start_ask_ai_stream(
    app: AppHandle,
    state: State<'_, AppState>,
    request_id: String,
    session_id: Option<String>,
    selected_text: Option<String>,
    image_data_url: Option<String>,
    history: Vec<AskAiTurn>,
    question: String,
    question_images: Option<Vec<String>>,
    stream_scope: Option<String>,
    channel: Channel<AiStreamEvent>,
) -> Result<(), String> {
    let t0 = Instant::now();
    let clean_question_images: Vec<String> = question_images
        .unwrap_or_default()
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .take(8)
        .collect();
    let has_image = image_data_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_some()
        || !clean_question_images.is_empty()
        || history
            .iter()
            .any(|t| t.images.iter().any(|u| !u.trim().is_empty()));
    let mut endpoint = match state.resolve_ask_ai_endpoint(has_image) {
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
    let search_backend = state.resolve_web_search_backend();
    let mut msgs = build_ask_ai_messages_with_attachments(
        selected_text.as_deref(),
        image_data_url.as_deref(),
        &history,
        &question,
        &clean_question_images,
        true,
    );
    let scope = if stream_scope.as_deref() == Some("quick_ask_ai") {
        StreamScope::QuickAskAi
    } else {
        StreamScope::AskAi
    };
    let (stream_id, cancel_token) = state.register_stream_with_id(&request_id, scope);
    let mut stream_guard = StreamGuard::new(&state, &request_id, stream_id);

    let _ = channel.send(AiStreamEvent::Started {
        request_id: request_id.clone(),
        model_id: endpoint.model.clone(),
        resolved_mode: None,
        from_cache: false,
    });

    // Path A: Active Ask AI provider is DeepSeek official API -> try native server-side web search first.
    if is_deepseek_official_url(&endpoint.base_url) {
        endpoint.tools = Some(deepseek_native_search_tools());
        endpoint.tool_choice = None;
        let filter = std::sync::Arc::new(std::sync::Mutex::new(DsmlStreamFilter::default()));
        let filter_cb = filter.clone();
        let req_id_delta = request_id.clone();
        let ch_delta = channel.clone();
        let res = stream_chat_completion(&endpoint, &msgs, cancel_token.clone(), move |chunk| {
            if let Ok(mut f) = filter_cb.lock() {
                f.push_chunk(&ch_delta, &req_id_delta, chunk);
            }
        })
        .await;

        match res {
            Ok(out) => {
                if let Ok(mut f) = filter.lock() {
                    f.flush(&channel, &request_id);
                }
                let clean_content = strip_dsml_markup(&out.content);
                stream_guard.finish();
                if clean_content.trim().is_empty() {
                    tracing::warn!(
                        model = %endpoint.model,
                        finish_reason = ?out.finish_reason,
                        reasoning_chars = out.reasoning.chars().count(),
                        "ask ai native search stream completed with empty content"
                    );
                    let _ = channel.send(AiStreamEvent::Error {
                        request_id,
                        error: empty_response_error(&out),
                    });
                } else {
                    if out.finish_reason.as_deref() == Some("length") {
                        tracing::warn!(
                            model = %endpoint.model,
                            content_chars = clean_content.chars().count(),
                            "ask ai stream truncated by length limit"
                        );
                    }
                    let _ = channel.send(AiStreamEvent::Done {
                        request_id,
                        full_text: clean_content.clone(),
                        elapsed_ms: t0.elapsed().as_millis() as u64,
                        from_cache: false,
                        finish_reason: out.finish_reason,
                        sources: out.citations,
                    });
                    maybe_spawn_session_title_generation(
                        &app,
                        session_id.as_deref(),
                        &history,
                        &question,
                        &clean_content,
                        selected_text.as_deref(),
                        has_image,
                    );
                }
                return Ok(());
            }
            Err(err) if matches!(err.status_code, Some(400) | Some(422)) => {
                tracing::warn!(
                    model = %endpoint.model,
                    status = ?err.status_code,
                    error = %err.message,
                    "DeepSeek native web search rejected; falling back to function tool calling"
                );
            }
            Err(err) => {
                stream_guard.finish();
                let _ = channel.send(AiStreamEvent::Error {
                    request_id,
                    error: err,
                });
                return Ok(());
            }
        }
    }

    // Path B: OpenAI-compatible function tool loop backed by DeepSeek Search API (or keyless fallback).
    const MAX_TOOL_ROUNDS: usize = 6;
    const MAX_SOURCE_ITEMS: usize = 10;
    let mut collected_sources: Vec<WebSearchSource> = Vec::new();
    let mut tools_enabled = true;
    let mut used_any_tool = false;
    let mut synthesis_note_appended = false;
    let mut tool_notes: Vec<String> = Vec::new();
    let mut tool_notes_chars = 0usize;

    for round in 0..=MAX_TOOL_ROUNDS {
        if cancel_token.is_cancelled() {
            stream_guard.finish();
            let _ = channel.send(AiStreamEvent::Error {
                request_id,
                error: AiError::new(AiErrorKind::Cancelled, "已停止生成"),
            });
            return Ok(());
        }

        let allow_tools = tools_enabled && round < MAX_TOOL_ROUNDS;
        if allow_tools {
            endpoint.tools = Some(openai_web_search_tools());
            endpoint.tool_choice = None;
        } else if tools_enabled && used_any_tool {
            if !synthesis_note_appended {
                if let Some(last_tool) = msgs.iter_mut().rev().find(|m| m.role == "tool") {
                    last_tool.append_text("\n\n[系统提示：本轮联网检索次数已达上限，请勿再调用任何工具，直接根据以上已收集的信息用中文 Markdown 给出完整、结构化的最终回答。]");
                }
                synthesis_note_appended = true;
            }
            endpoint.tools = Some(openai_web_search_tools());
            endpoint.tool_choice = Some(serde_json::json!("none"));
        } else {
            endpoint.tools = None;
            endpoint.tool_choice = None;
        }

        let filter = std::sync::Arc::new(std::sync::Mutex::new(DsmlStreamFilter::default()));
        let filter_cb = filter.clone();
        let req_id_delta = request_id.clone();
        let ch_delta = channel.clone();
        let res = stream_chat_completion(&endpoint, &msgs, cancel_token.clone(), move |chunk| {
            if let Ok(mut f) = filter_cb.lock() {
                f.push_chunk(&ch_delta, &req_id_delta, chunk);
            }
        })
        .await;

        let out = match res {
            Ok(out) => out,
            Err(err) if allow_tools && round == 0 && matches!(err.status_code, Some(400) | Some(422)) => {
                tracing::warn!(
                    model = %endpoint.model,
                    status = ?err.status_code,
                    error = %err.message,
                    "model/gateway rejected function tools; retrying without web search tools"
                );
                tools_enabled = false;
                continue;
            }
            Err(err)
                if !allow_tools
                    && endpoint.tool_choice.is_some()
                    && matches!(err.status_code, Some(400) | Some(422)) =>
            {
                tracing::warn!(
                    model = %endpoint.model,
                    status = ?err.status_code,
                    error = %err.message,
                    "model/gateway rejected tool_choice=none; retrying final synthesis without tools"
                );
                endpoint.tools = None;
                endpoint.tool_choice = None;
                let retry_filter =
                    std::sync::Arc::new(std::sync::Mutex::new(DsmlStreamFilter::default()));
                let retry_filter_cb = retry_filter.clone();
                let req_id_retry = request_id.clone();
                let ch_retry = channel.clone();
                match stream_chat_completion(&endpoint, &msgs, cancel_token.clone(), move |chunk| {
                    if let Ok(mut f) = retry_filter_cb.lock() {
                        f.push_chunk(&ch_retry, &req_id_retry, chunk);
                    }
                })
                .await
                {
                    Ok(retry_out) => {
                        if let Ok(mut f) = retry_filter.lock() {
                            f.flush(&channel, &request_id);
                        }
                        retry_out
                    }
                    Err(retry_err) => {
                        stream_guard.finish();
                        let _ = channel.send(AiStreamEvent::Error {
                            request_id,
                            error: retry_err,
                        });
                        return Ok(());
                    }
                }
            }
            Err(err) => {
                stream_guard.finish();
                let _ = channel.send(AiStreamEvent::Error {
                    request_id,
                    error: err,
                });
                return Ok(());
            }
        };

        for cite in out.citations.iter().cloned() {
            push_unique_source(&mut collected_sources, cite, MAX_SOURCE_ITEMS, false);
        }

        let (clean_content, dsml_calls) = if out.tool_calls.is_empty() {
            parse_dsml_tool_calls(&out.content)
        } else {
            (strip_dsml_markup(&out.content), Vec::new())
        };
        let effective_calls = if !out.tool_calls.is_empty() {
            out.tool_calls.clone()
        } else {
            dsml_calls
        };

        if allow_tools && !effective_calls.is_empty() {
            used_any_tool = true;
            let reasoning_opt = (!out.reasoning.is_empty()).then_some(out.reasoning);
            msgs.push(ChatMessage::assistant_tool_calls(
                clean_content,
                reasoning_opt,
                effective_calls.clone(),
            ));

            for tc in &effective_calls {
                if cancel_token.is_cancelled() {
                    stream_guard.finish();
                    let _ = channel.send(AiStreamEvent::Error {
                        request_id,
                        error: AiError::new(AiErrorKind::Cancelled, "已停止生成"),
                    });
                    return Ok(());
                }

                let args: serde_json::Value =
                    serde_json::from_str(&tc.function.arguments).unwrap_or_default();
                match tc.function.name.as_str() {
                    "web_search" => {
                        let query = args
                            .get("query")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        let count = args
                            .get("count")
                            .and_then(|v| v.as_u64())
                            .map(|n| n as usize)
                            .unwrap_or(6);
                        let status_msg = if query.is_empty() {
                            "正在联网搜索...".to_string()
                        } else {
                            format!("正在联网搜索：{query}")
                        };
                        let _ = channel.send(AiStreamEvent::ToolStatus {
                            request_id: request_id.clone(),
                            message: status_msg,
                        });
                        let tool_text = match execute_web_search(
                            &search_backend,
                            &endpoint.proxy,
                            cancel_token.clone(),
                            &query,
                            Some(&question),
                            count,
                        )
                        .await
                        {
                            Ok(items) => {
                                for item in items.iter().take(4) {
                                    push_unique_source(
                                        &mut collected_sources,
                                        WebSearchSource {
                                            title: item.title.clone(),
                                            url: item.url.clone(),
                                            snippet: (!item.snippet.is_empty())
                                                .then(|| item.snippet.clone()),
                                        },
                                        MAX_SOURCE_ITEMS,
                                        false,
                                    );
                                }
                                let formatted = format_search_results_for_tool(&query, &items);
                                append_tool_note(
                                    &mut tool_notes,
                                    &mut tool_notes_chars,
                                    formatted.clone(),
                                );
                                formatted
                            }
                            Err(err) if err == "cancelled" => {
                                stream_guard.finish();
                                let _ = channel.send(AiStreamEvent::Error {
                                    request_id,
                                    error: AiError::new(AiErrorKind::Cancelled, "已停止生成"),
                                });
                                return Ok(());
                            }
                            Err(err) => format!("Web search error: {err}"),
                        };
                        msgs.push(ChatMessage::tool_result(&tc.id, "web_search", tool_text));
                    }
                    "read_url" => {
                        let url = args
                            .get("url")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        let _ = channel.send(AiStreamEvent::ToolStatus {
                            request_id: request_id.clone(),
                            message: format!("正在阅读网页：{}", display_host_or_url(&url)),
                        });
                        let tool_text = match execute_read_url(
                            &search_backend,
                            &endpoint.proxy,
                            cancel_token.clone(),
                            &url,
                        )
                        .await
                        {
                            Ok(fetched) => {
                                push_unique_source(
                                    &mut collected_sources,
                                    WebSearchSource {
                                        title: if fetched.title.trim().is_empty() {
                                            display_host_or_url(&fetched.url)
                                        } else {
                                            fetched.title.clone()
                                        },
                                        url: fetched.url.clone(),
                                        snippet: None,
                                    },
                                    MAX_SOURCE_ITEMS,
                                    true,
                                );
                                let formatted = format_fetch_result_for_tool(&fetched);
                                append_tool_note(
                                    &mut tool_notes,
                                    &mut tool_notes_chars,
                                    formatted.clone(),
                                );
                                formatted
                            }
                            Err(err) if err == "cancelled" => {
                                stream_guard.finish();
                                let _ = channel.send(AiStreamEvent::Error {
                                    request_id,
                                    error: AiError::new(AiErrorKind::Cancelled, "已停止生成"),
                                });
                                return Ok(());
                            }
                            Err(err) => format!("Failed to read URL: {err}"),
                        };
                        msgs.push(ChatMessage::tool_result(&tc.id, "read_url", tool_text));
                    }
                    other => {
                        msgs.push(ChatMessage::tool_result(
                            &tc.id,
                            other,
                            format!("Unsupported tool: {other}"),
                        ));
                    }
                }
            }
            continue;
        }

        // DSML-escape synthesis call: model produced only DSML / empty text after tool calls
        if used_any_tool && clean_content.trim().is_empty() {
            let _ = channel.send(AiStreamEvent::ToolStatus {
                request_id: request_id.clone(),
                message: "正在汇总检索结果...".to_string(),
            });
            let joined_notes = if tool_notes.is_empty() {
                "(无有效检索摘要)".to_string()
            } else {
                tool_notes.join("\n\n---\n\n")
            };
            let synth_question = format!(
                "{question}\n\n<web_search_context>\n{joined_notes}\n</web_search_context>\n\n请基于以上检索资料直接回答用户问题，不要调用任何工具或输出 DSML 标签。"
            );
            let fallback_msgs = build_ask_ai_messages_with_attachments(
                selected_text.as_deref(),
                image_data_url.as_deref(),
                &history,
                &synth_question,
                &clean_question_images,
                false,
            );
            endpoint.tools = None;
            endpoint.tool_choice = None;
            let synth_filter =
                std::sync::Arc::new(std::sync::Mutex::new(DsmlStreamFilter::default()));
            let synth_filter_cb = synth_filter.clone();
            let req_id_synth = request_id.clone();
            let ch_synth = channel.clone();
            let synth_res =
                stream_chat_completion(&endpoint, &fallback_msgs, cancel_token.clone(), move |chunk| {
                    if let Ok(mut f) = synth_filter_cb.lock() {
                        f.push_chunk(&ch_synth, &req_id_synth, chunk);
                    }
                })
                .await;
            stream_guard.finish();
            match synth_res {
                Ok(synth_out) => {
                    if let Ok(mut f) = synth_filter.lock() {
                        f.flush(&channel, &request_id);
                    }
                    let final_text = strip_dsml_markup(&synth_out.content);
                    if final_text.trim().is_empty() {
                        let _ = channel.send(AiStreamEvent::Error {
                            request_id,
                            error: empty_response_error(&synth_out),
                        });
                    } else {
                        let _ = channel.send(AiStreamEvent::Done {
                            request_id,
                            full_text: final_text.clone(),
                            elapsed_ms: t0.elapsed().as_millis() as u64,
                            from_cache: false,
                            finish_reason: synth_out.finish_reason,
                            sources: collected_sources,
                        });
                        maybe_spawn_session_title_generation(
                            &app,
                            session_id.as_deref(),
                            &history,
                            &question,
                            &final_text,
                            selected_text.as_deref(),
                            has_image,
                        );
                    }
                }
                Err(synth_err) => {
                    let _ = channel.send(AiStreamEvent::Error {
                        request_id,
                        error: synth_err,
                    });
                }
            }
            return Ok(());
        }

        if let Ok(mut f) = filter.lock() {
            f.flush(&channel, &request_id);
        }
        stream_guard.finish();
        if clean_content.trim().is_empty() {
            tracing::warn!(
                model = %endpoint.model,
                finish_reason = ?out.finish_reason,
                reasoning_chars = out.reasoning.chars().count(),
                "ask ai stream completed with empty content"
            );
            let _ = channel.send(AiStreamEvent::Error {
                request_id,
                error: empty_response_error(&out),
            });
        } else {
            if out.finish_reason.as_deref() == Some("length") {
                tracing::warn!(
                    model = %endpoint.model,
                    content_chars = clean_content.chars().count(),
                    "ask ai stream truncated by length limit"
                );
            }
            let _ = channel.send(AiStreamEvent::Done {
                request_id,
                full_text: clean_content.clone(),
                elapsed_ms: t0.elapsed().as_millis() as u64,
                from_cache: false,
                finish_reason: out.finish_reason,
                sources: collected_sources,
            });
            maybe_spawn_session_title_generation(
                &app,
                session_id.as_deref(),
                &history,
                &question,
                &clean_content,
                selected_text.as_deref(),
                has_image,
            );
        }
        return Ok(());
    }

    stream_guard.finish();
    Ok(())
}

#[tauri::command]
pub fn cancel_ai_stream(state: State<'_, AppState>, request_id: String) -> bool {
    state.cancel_stream(&request_id)
}

#[tauri::command]
pub async fn get_ask_ai_session(
    app: AppHandle,
    _state: State<'_, AppState>,
    window_label: Option<String>,
) -> Result<Option<AskAiSessionState>, String> {
    if window_label.as_deref() == Some("quick-ask-ai") {
        let actual_pinned = app
            .get_webview_window("quick-ask-ai")
            .and_then(|w| w.is_always_on_top().ok())
            .unwrap_or_else(|| app.state::<AppState>().is_window_pinned("quick-ask-ai"));
        let app_bg = app.clone();
        return tokio::task::spawn_blocking(move || {
            let state = app_bg.state::<AppState>();
            state.set_window_pinned_state("quick-ask-ai", actual_pinned);
            let qid = state.quick_ask_ai_session_id.lock().clone();
            state.get_session_by_id_or_active(qid.as_deref()).map(|mut s| {
                s.pinned = actual_pinned;
                s
            })
        })
        .await
        .map_err(|e| format!("get_ask_ai_session join error: {e}"));
    }
    let app_bg = app.clone();
    tokio::task::spawn_blocking(move || {
        let state = app_bg.state::<AppState>();
        state.get_session_by_id_or_active(None).map(|mut s| {
            s.pinned = false;
            s
        })
    })
    .await
    .map_err(|e| format!("get_ask_ai_session join error: {e}"))
}

#[tauri::command]
pub async fn save_ask_ai_session(
    app: AppHandle,
    _state: State<'_, AppState>,
    session: AskAiSessionState,
) -> Result<(), String> {
    let app_bg = app.clone();
    tokio::task::spawn_blocking(move || {
        app_bg.state::<AppState>().save_ask_ai_session_state(session);
    })
    .await
    .map_err(|e| format!("save_ask_ai_session join error: {e}"))?;
    if let Some(formal) = app.get_webview_window("ask-ai") {
        let _ = formal.emit("ask-ai-history-updated", ());
    }
    Ok(())
}

#[tauri::command]
pub fn get_ask_ai_history(state: State<'_, AppState>) -> Vec<AskAiSessionSummary> {
    state.get_ask_ai_history_summaries()
}

#[tauri::command]
pub async fn switch_ask_ai_session(
    app: AppHandle,
    _state: State<'_, AppState>,
    session_id: String,
) -> Result<AskAiSessionState, String> {
    let actual_pinned = app
        .get_webview_window("ask-ai")
        .and_then(|w| w.is_always_on_top().ok())
        .unwrap_or_else(|| app.state::<AppState>().is_window_pinned("ask-ai"));
    let app_bg = app.clone();
    tokio::task::spawn_blocking(move || {
        app_bg
            .state::<AppState>()
            .switch_ask_ai_session_state(&session_id, actual_pinned)
    })
    .await
    .map_err(|e| format!("switch_ask_ai_session join error: {e}"))?
}

#[tauri::command]
pub async fn create_new_ask_ai_session(
    app: AppHandle,
    _state: State<'_, AppState>,
) -> Result<AskAiSessionState, String> {
    let actual_pinned = app
        .get_webview_window("ask-ai")
        .and_then(|w| w.is_always_on_top().ok())
        .unwrap_or_else(|| app.state::<AppState>().is_window_pinned("ask-ai"));
    let app_bg = app.clone();
    tokio::task::spawn_blocking(move || {
        app_bg
            .state::<AppState>()
            .create_new_ask_ai_session_state(actual_pinned)
    })
    .await
    .map_err(|e| format!("create_new_ask_ai_session join error: {e}"))
}

#[tauri::command]
pub async fn delete_ask_ai_session(
    app: AppHandle,
    _state: State<'_, AppState>,
    session_id: String,
) -> Result<AskAiSessionState, String> {
    let actual_pinned = app
        .get_webview_window("ask-ai")
        .and_then(|w| w.is_always_on_top().ok())
        .unwrap_or_else(|| app.state::<AppState>().is_window_pinned("ask-ai"));
    let app_bg = app.clone();
    tokio::task::spawn_blocking(move || {
        app_bg
            .state::<AppState>()
            .delete_ask_ai_session_state(&session_id, actual_pinned)
    })
    .await
    .map_err(|e| format!("delete_ask_ai_session join error: {e}"))
}

#[tauri::command]
pub async fn promote_quick_ask_to_formal(
    app: AppHandle,
    session_id: Option<String>,
) -> Result<(), String> {
    promote_quick_ask_to_formal_window(app, session_id).await
}

#[tauri::command]
pub async fn open_ask_ai_with_payload(
    app: AppHandle,
    payload: Option<TextPayload>,
    image_data_url: Option<String>,
    initial_turns: Option<Vec<AskAiTurn>>,
    initial_question: Option<String>,
    open_formal: Option<bool>,
) -> Result<(), String> {
    let turns = initial_turns.unwrap_or_default();
    let has_context = payload.is_some()
        || image_data_url
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        || !turns.is_empty()
        || initial_question
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
    if open_formal.unwrap_or(false) {
        if has_context {
            open_ask_ai_window_with_context(app, payload, image_data_url, turns, initial_question)
                .await
        } else {
            open_ask_ai_window(app, None, None).await
        }
    } else if has_context {
        open_quick_ask_ai_window_with_context(
            app,
            payload,
            image_data_url,
            turns,
            initial_question,
            None,
        )
        .await
    } else {
        open_ask_ai_window(app, None, None).await
    }
}

#[tauri::command]
pub fn take_pending_ask_ai_question(
    state: State<'_, AppState>,
    session_id: String,
) -> Option<String> {
    state.take_pending_ask_ai_question(&session_id)
}

#[tauri::command]
pub async fn restore_last_ask_ai(app: AppHandle) -> Result<(), String> {
    open_ask_ai_window(app, None, None).await
}

#[tauri::command]
pub fn get_window_pinned(app: AppHandle, state: State<'_, AppState>, label: String) -> bool {
    if let Some(actual) = app
        .get_webview_window(&label)
        .and_then(|w| w.is_always_on_top().ok())
    {
        state.set_window_pinned_state(&label, actual);
        return actual;
    }
    state.is_window_pinned(&label)
}

#[tauri::command]
pub fn set_window_pinned(
    app: AppHandle,
    state: State<'_, AppState>,
    label: String,
    pinned: bool,
) -> Result<(), String> {
    if let Some(w) = app.get_webview_window(&label) {
        w.set_always_on_top(pinned).map_err(|e| e.to_string())?;
    }
    state.set_window_pinned_state(&label, pinned);
    Ok(())
}

#[tauri::command]
pub fn sync_system_theme(app: AppHandle) {
    sync_all_themes(&app);
}

#[tauri::command]
pub fn preview_settings_window_theme(app: AppHandle, state: State<'_, AppState>, theme: String) {
    let dark = snaplex_core::storage::resolve_theme_is_dark(&theme);
    if let Some(bar) = state.native_bar.lock().as_ref() {
        bar.set_dark_mode(dark);
    }
    if let Some(toast) = state.native_toast.lock().as_ref() {
        toast.set_dark_mode(dark);
    }
    #[cfg(any(windows, target_os = "macos"))]
    if let Some(ov) = state.native_overlay.lock().as_ref() {
        ov.set_dark_mode(dark);
    }
    if let Some(w) = app.get_webview_window("settings") {
        crate::state::apply_window_chrome(&w, dark, false);
    }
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
pub fn get_default_quick_prompts() -> Vec<QuickPrompt> {
    default_quick_prompts()
}

#[tauri::command]
pub fn has_any_usable_provider(state: State<'_, AppState>) -> bool {
    state.has_any_usable_provider()
}

#[tauri::command]
pub fn get_hotkey_conflicts(state: State<'_, AppState>) -> Vec<HotkeyConflict> {
    state.hotkey_conflicts.lock().clone()
}

#[tauri::command]
pub async fn set_hotkey_recording(app: AppHandle, active: bool) -> Result<(), String> {
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let state = app.state::<AppState>();
        let _save_guard = state.config_save_lock.lock();
        if active {
            state.hotkey_recording.store(true, Ordering::SeqCst);
            crate::unregister_configured_hotkeys(&app);
            #[cfg(target_os = "macos")]
            {
                let app_emit = app.clone();
                snaplex_core::macos::start_hotkey_capture(move |sc| {
                    let _ = app_emit.emit("native-hotkey-recorded", sc);
                });
            }
        } else {
            state.hotkey_recording.store(false, Ordering::SeqCst);
            #[cfg(target_os = "macos")]
            snaplex_core::macos::stop_hotkey_capture();
            let conflicts = crate::register_configured_hotkeys(&app);
            *state.hotkey_conflicts.lock() = conflicts.clone();
            let _ = app.emit("hotkey-conflicts-updated", &conflicts);
        }
        Ok(())
    })
    .await
    .map_err(|e| format!("set_hotkey_recording task join error: {e}"))?
}

#[tauri::command]
pub async fn save_app_config(
    app: AppHandle,
    _state: State<'_, AppState>,
    mut config: AppConfig,
) -> Result<SaveConfigResult, String> {
    config.ensure_defaults();
    tokio::task::spawn_blocking(move || -> Result<SaveConfigResult, String> {
        let state = app.state::<AppState>();
        let _save_guard = state.config_save_lock.lock();
        let prev_cfg = state.config.lock().clone();
        state
            .config_store
            .save(&config)
            .map_err(|e| e.to_string())?;
        *state.config.lock() = config.clone();

        if config.selection.custom_blacklist != prev_cfg.selection.custom_blacklist {
            if let Some(mon) = state.selection_monitor.lock().as_ref() {
                mon.update_blacklist(SelectionBlacklist::with_custom(
                    &config.selection.custom_blacklist,
                ));
            }
        }
        if config.screenshot.ocr_idle_unload_secs != prev_cfg.screenshot.ocr_idle_unload_secs {
            state
                .ocr_worker
                .set_idle_timeout(std::time::Duration::from_secs(
                    config.screenshot.ocr_idle_unload_secs,
                ));
        }

        if config.general.launch_at_startup != prev_cfg.general.launch_at_startup {
            if let Err(e) = set_launch_at_startup(config.general.launch_at_startup) {
                tracing::warn!(error = %e, "failed to sync launch-at-startup registry entry");
            }
        }

        if config.general.theme != prev_cfg.general.theme {
            sync_all_themes(&app);
        }

        let has_hotkey_conflicts = !state.hotkey_conflicts.lock().is_empty();
        let is_recording = state.hotkey_recording.load(Ordering::Acquire);
        let hotkey_conflicts = if is_recording {
            if config.hotkeys != prev_cfg.hotkeys {
                sync_tray_menu_labels(&app);
            }
            state.hotkey_conflicts.lock().clone()
        } else if config.hotkeys != prev_cfg.hotkeys || has_hotkey_conflicts {
            let conflicts = crate::register_configured_hotkeys(&app);
            *state.hotkey_conflicts.lock() = conflicts.clone();
            sync_tray_menu_labels(&app);
            conflicts
        } else {
            state.hotkey_conflicts.lock().clone()
        };
        let _ = app.emit("config-updated", &config);

        Ok(SaveConfigResult {
            config,
            hotkey_conflicts,
        })
    })
    .await
    .map_err(|e| format!("save_app_config task join error: {e}"))?
}

#[tauri::command]
pub async fn set_provider_api_key(
    app: AppHandle,
    _state: State<'_, AppState>,
    provider_id: String,
    api_key: String,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let state = app.state::<AppState>();
        let key_ref = {
            let cfg = state.config.lock();
            cfg.provider(&provider_id)
                .map(|p| p.key_ref.clone())
                .unwrap_or(provider_id)
        };
        let res = state
            .vault
            .lock()
            .set_secret(&key_ref, &api_key)
            .map_err(|e| e.to_string());
        res
    })
    .await
    .map_err(|e| format!("set_provider_api_key join error: {e}"))?
}

#[tauri::command]
pub async fn delete_provider_api_key(
    app: AppHandle,
    _state: State<'_, AppState>,
    provider_id: String,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let state = app.state::<AppState>();
        let key_ref = {
            let cfg = state.config.lock();
            cfg.provider(&provider_id)
                .map(|p| p.key_ref.clone())
                .unwrap_or(provider_id)
        };
        let res = state
            .vault
            .lock()
            .delete_secret(&key_ref)
            .map_err(|e| e.to_string());
        res
    })
    .await
    .map_err(|e| format!("delete_provider_api_key join error: {e}"))?
}

#[tauri::command]
pub fn get_configured_api_key_ids(state: State<'_, AppState>) -> Vec<String> {
    let provider_refs: Vec<(String, String)> = {
        let cfg = state.config.lock();
        cfg.providers
            .iter()
            .map(|p| (p.id.clone(), p.key_ref.clone()))
            .collect()
    };
    let vault = state.vault.lock();
    provider_refs
        .into_iter()
        .filter(|(_, key_ref)| vault.has_secret(key_ref))
        .map(|(id, _)| id)
        .collect()
}

#[tauri::command]
pub async fn test_provider_connection(
    state: State<'_, AppState>,
    provider_id: String,
    api_key_override: Option<String>,
    provider_override: Option<ProviderConfig>,
    proxy_override: Option<ProxyConfig>,
    model: String,
    test_vision: bool,
) -> Result<ConnectionTestResult, AiError> {
    let (provider, proxy) = {
        let cfg = state.config.lock();
        let p = match provider_override {
            Some(ov) => ov,
            None => cfg.provider(&provider_id).cloned().ok_or_else(|| {
                AiError::new(
                    AiErrorKind::MissingConfig,
                    format!("未找到供应商 {provider_id}，请先保存配置后再测试。"),
                )
            })?,
        };
        (p, proxy_override.unwrap_or_else(|| cfg.proxy.clone()))
    };
    let stored_key = state
        .vault
        .lock()
        .get_secret(&provider.key_ref)
        .map_err(|e| AiError::new(AiErrorKind::MissingConfig, e.to_string()))?;

    let effective_key = match api_key_override {
        Some(ov) => {
            let trimmed = ov.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        None => stored_key,
    };

    core_test_provider(&provider, effective_key.as_deref(), &model, &proxy, test_vision).await
}

#[tauri::command]
pub async fn fetch_provider_models(
    state: State<'_, AppState>,
    provider_id: String,
    api_key_override: Option<String>,
    provider_override: Option<ProviderConfig>,
    proxy_override: Option<ProxyConfig>,
) -> Result<FetchModelsResult, AiError> {
    let (provider, proxy) = {
        let cfg = state.config.lock();
        let p = match provider_override {
            Some(ov) => ov,
            None => cfg.provider(&provider_id).cloned().ok_or_else(|| {
                AiError::new(
                    AiErrorKind::MissingConfig,
                    format!("未找到供应商 {provider_id}，请先保存配置后再拉取模型。"),
                )
            })?,
        };
        (p, proxy_override.unwrap_or_else(|| cfg.proxy.clone()))
    };
    let stored_key = state
        .vault
        .lock()
        .get_secret(&provider.key_ref)
        .map_err(|e| AiError::new(AiErrorKind::MissingConfig, e.to_string()))?;

    let effective_key = match api_key_override {
        Some(ov) => {
            let trimmed = ov.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        None => stored_key,
    };

    let mut result = core_fetch_provider_models(&provider, effective_key.as_deref(), &proxy).await?;
    let catalog = state.model_catalog.lock();
    for m in &mut result.models {
        let catalog_caps = catalog.lookup(&provider.id, &provider.base_url, &m.id);
        m.capabilities = merge_capabilities(m.capabilities.take(), catalog_caps);
    }
    Ok(result)
}

#[tauri::command]
pub fn get_configured_model_capabilities(
    state: State<'_, AppState>,
) -> HashMap<String, ModelCapabilities> {
    let cfg = state.config.lock().clone();
    let catalog = state.model_catalog.lock();
    let mut out = HashMap::new();

    for p in &cfg.providers {
        for m in &p.models {
            if let Some(caps) = catalog.lookup(&p.id, &p.base_url, m) {
                out.insert(format!("{}\0{}", p.id, m), caps);
            }
        }
    }

    for b in [
        &cfg.bindings.translate,
        &cfg.bindings.intensive,
        &cfg.bindings.ask_ai,
        &cfg.bindings.vlm,
    ] {
        let pid = b.provider_id.trim();
        let model = b.model.trim();
        if pid.is_empty() || model.is_empty() {
            continue;
        }
        let key = format!("{pid}\0{model}");
        if out.contains_key(&key) {
            continue;
        }
        let base_url = cfg
            .provider(pid)
            .map(|p| p.base_url.as_str())
            .unwrap_or("");
        if let Some(caps) = catalog.lookup(pid, base_url, model) {
            out.insert(key, caps);
        }
    }

    out
}

#[tauri::command]
pub async fn refresh_model_catalog(
    app: AppHandle,
    state: State<'_, AppState>,
    force: Option<bool>,
) -> Result<bool, String> {
    if !force.unwrap_or(false) && !state.model_catalog.lock().is_stale() {
        return Ok(false);
    }
    let proxy = state.config.lock().proxy.clone();
    let fetched = refresh_models_dev_catalog(&proxy)
        .await
        .map_err(|e| e.message)?;
    tokio::task::spawn_blocking(move || {
        app.state::<AppState>()
            .model_catalog
            .lock()
            .save_cache(fetched)
    })
    .await
    .map_err(|e| format!("refresh_model_catalog join error: {e}"))??;
    Ok(true)
}

#[tauri::command]
pub fn copy_text_to_clipboard(text: String) -> Result<(), String> {
    write_clipboard_unicode_text(&text).map_err(|e| e.to_string())
}

pub(crate) fn validate_external_url(raw: &str) -> Result<String, String> {
    validate_browser_url(raw)
}

#[tauri::command]
pub fn open_external_url(url: String) -> Result<(), String> {
    let validated = validate_external_url(&url)?;
    open_url_in_default_browser(&validated).map_err(|e| e.to_string())
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogInfo {
    pub data_dir: String,
    pub log_path: String,
    pub content: String,
}

#[tauri::command]
pub fn open_data_dir(state: State<'_, AppState>) -> Result<(), String> {
    let _ = std::fs::create_dir_all(&state.data_dir);
    open_path_in_explorer(&state.data_dir).map_err(|e| e.to_string())
}

pub(crate) fn read_log_tail(path: &std::path::Path, max_lines: usize) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};

    const MAX_TAIL_BYTES: u64 = 256 * 1024;
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let truncated = len > MAX_TAIL_BYTES;
    if truncated {
        file.seek(SeekFrom::End(-(MAX_TAIL_BYTES as i64))).ok()?;
    }
    let mut buf = Vec::with_capacity(len.min(MAX_TAIL_BYTES) as usize);
    file.read_to_end(&mut buf).ok()?;
    let raw = String::from_utf8_lossy(&buf);
    // Drop a potentially half-sliced leading line when reading from an arbitrary byte offset
    let slice = if truncated {
        raw.split_once('\n').map(|(_, rest)| rest).unwrap_or(&raw)
    } else {
        &raw
    };
    let lines: Vec<&str> = slice.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    Some(lines[start..].join("\n"))
}

#[tauri::command]
pub async fn get_recent_logs(
    app: AppHandle,
    _state: State<'_, AppState>,
    max_lines: Option<usize>,
) -> Result<LogInfo, String> {
    tokio::task::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let log_path = state.data_dir.join("snaplex.log");
        let limit = max_lines.unwrap_or(160).clamp(20, 1000);
        let content = read_log_tail(&log_path, limit)
            .unwrap_or_else(|| "暂无运行日志（日志文件将在运行过程中自动生成）。".into());
        LogInfo {
            data_dir: state.data_dir.display().to_string(),
            log_path: log_path.display().to_string(),
            content,
        }
    })
    .await
    .map_err(|e| format!("get_recent_logs join error: {e}"))
}

#[tauri::command]
pub fn get_cache_stats(state: State<'_, AppState>) -> Result<CacheStats, String> {
    state.cache.lock().stats().map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn clear_intensive_cache(
    app: AppHandle,
    _state: State<'_, AppState>,
) -> Result<usize, String> {
    tokio::task::spawn_blocking(move || {
        app.state::<AppState>()
            .cache
            .lock()
            .clear()
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("clear_intensive_cache join error: {e}"))?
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
