use parking_lot::{Condvar, Mutex};
use serde::{Deserialize, Serialize};
use snaplex_core::action_bar::{clamp_window_near_cursor, NativeActionBar, NativeToast};
use snaplex_core::ai::{
    AiEndpointConfig, AiError, AiErrorKind, AskAiTurn, IntensiveMode, ResolvedIntensiveMode,
};
use snaplex_core::capture::{
    release_capture_gpu_resources, release_capture_gpu_resources_if_idle, FrameStore,
};
use snaplex_core::models::{
    ActionBarAction, FrameMetadata, SelectionEvent, TextPayload,
};
use snaplex_core::ocr::worker::OcrWorkerClient;
use snaplex_core::ocr::trim_process_working_set;
use snaplex_core::selection::{SelectionMonitor, SelectionTrace};
use snaplex_core::storage::{
    default_data_dir, AppConfig, ConfigStore, IntensiveCache, SecretVault,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, WebviewUrl, WebviewWindowBuilder};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeatureSlot {
    Translate,
    Intensive,
    AskAi,
    Vlm,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultCardKind {
    Translate,
    Intensive,
    ScreenshotTranslate,
    ScreenshotVlmTranslate,
    ScreenshotOcrEmpty,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResultCardInitPayload {
    pub task_id: String,
    pub kind: ResultCardKind,
    pub payload: Option<TextPayload>,
    pub image_data_url: Option<String>,
    pub target_lang: String,
    pub requested_mode: IntensiveMode,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AskAiSessionState {
    pub session_id: String,
    pub selected_text: Option<String>,
    pub source_app: Option<String>,
    pub turns: Vec<AskAiTurn>,
    pub pinned: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AiStreamEvent {
    #[serde(rename_all = "camelCase")]
    Started {
        request_id: String,
        model_id: String,
        resolved_mode: Option<ResolvedIntensiveMode>,
        from_cache: bool,
    },
    #[serde(rename_all = "camelCase")]
    Delta { request_id: String, delta: String },
    #[serde(rename_all = "camelCase")]
    Done {
        request_id: String,
        full_text: String,
        elapsed_ms: u64,
        from_cache: bool,
    },
    #[serde(rename_all = "camelCase")]
    Error { request_id: String, error: AiError },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HotkeyConflict {
    pub name: String,
    pub shortcut: String,
    pub error: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveConfigResult {
    pub config: AppConfig,
    pub hotkey_conflicts: Vec<HotkeyConflict>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionBarEventPayload {
    pub action: ActionBarAction,
    pub selection: Option<SelectionEvent>,
}

pub struct AppState {
    pub frames: Arc<FrameStore>,
    pub selection_monitor: Mutex<Option<SelectionMonitor>>,
    pub user_selection_paused: AtomicBool,
    pub native_bar: Mutex<Option<NativeActionBar>>,
    pub native_toast: Mutex<Option<NativeToast>>,
    pub last_selection: Mutex<Option<SelectionEvent>>,
    pub ocr_worker: Arc<OcrWorkerClient>,
    pub ocr_model_dir: PathBuf,
    pub watchdog_stop: Arc<(Mutex<bool>, Condvar)>,
    pub watchdog_handle: Mutex<Option<std::thread::JoinHandle<()>>>,
    pub config_store: ConfigStore,
    pub config: Mutex<AppConfig>,
    pub vault: Mutex<SecretVault>,
    pub cache: Mutex<IntensiveCache>,
    pub active_streams: Mutex<HashMap<String, CancellationToken>>,
    pub pending_card_task: Mutex<Option<ResultCardInitPayload>>,
    pub ask_ai_session: Mutex<Option<AskAiSessionState>>,
    pub recent_source_apps: Mutex<Vec<String>>,
    pub selection_traces: Mutex<Vec<SelectionTrace>>,
    pub last_ocr_crop_vlm_fallback: Mutex<Option<String>>,
    pub registered_hotkeys: Mutex<Vec<String>>,
}

impl AppState {
    pub fn new_default_storage(
        frames: Arc<FrameStore>,
        ocr_worker: Arc<OcrWorkerClient>,
        ocr_model_dir: PathBuf,
        watchdog_stop: Arc<(Mutex<bool>, Condvar)>,
    ) -> Self {
        let data_dir = default_data_dir();
        Self::with_data_dir(data_dir, frames, ocr_worker, ocr_model_dir, watchdog_stop)
    }

    pub fn with_data_dir(
        data_dir: PathBuf,
        frames: Arc<FrameStore>,
        ocr_worker: Arc<OcrWorkerClient>,
        ocr_model_dir: PathBuf,
        watchdog_stop: Arc<(Mutex<bool>, Condvar)>,
    ) -> Self {
        let _ = std::fs::create_dir_all(&data_dir);
        let config_store = ConfigStore::new(data_dir.join("config.json"));
        let config = config_store.load_or_default().unwrap_or_else(|e| {
            tracing::error!(error = %e, "failed to load config.json; using defaults");
            AppConfig::default()
        });
        let vault = SecretVault::open(data_dir.join("secrets.json")).unwrap_or_else(|e| {
            tracing::error!(error = %e, "failed to load secrets.json; using empty vault");
            SecretVault::open(data_dir.join("secrets_fallback.json")).expect("fallback vault")
        });
        let cache = IntensiveCache::open(data_dir.join("snaplex.db")).unwrap_or_else(|e| {
            tracing::error!(error = %e, "failed to open snaplex.db; falling back to temp db");
            IntensiveCache::open(std::env::temp_dir().join("snaplex_fallback.db"))
                .expect("fallback sqlite db")
        });

        Self {
            frames,
            selection_monitor: Mutex::new(None),
            user_selection_paused: AtomicBool::new(false),
            native_bar: Mutex::new(None),
            native_toast: Mutex::new(None),
            last_selection: Mutex::new(None),
            ocr_worker,
            ocr_model_dir,
            watchdog_stop,
            watchdog_handle: Mutex::new(None),
            config_store,
            config: Mutex::new(config),
            vault: Mutex::new(vault),
            cache: Mutex::new(cache),
            active_streams: Mutex::new(HashMap::new()),
            pending_card_task: Mutex::new(None),
            ask_ai_session: Mutex::new(None),
            recent_source_apps: Mutex::new(Vec::new()),
            selection_traces: Mutex::new(Vec::new()),
            last_ocr_crop_vlm_fallback: Mutex::new(None),
            registered_hotkeys: Mutex::new(Vec::new()),
        }
    }

    pub fn is_shutting_down(&self) -> bool {
        *self.watchdog_stop.0.lock()
    }

    pub fn resume_selection_monitor(&self) {
        let user_paused = self.user_selection_paused.load(Ordering::Acquire);
        if let Some(mon) = self.selection_monitor.lock().as_ref() {
            mon.set_paused(user_paused);
        }
    }

    pub fn record_source_app(&self, exe: &str) {
        let trimmed = exe.trim();
        if trimmed.is_empty() || trimmed.starts_with("pid:") {
            return;
        }
        let mut list = self.recent_source_apps.lock();
        if let Some(pos) = list.iter().position(|x| x.eq_ignore_ascii_case(trimmed)) {
            list.remove(pos);
        }
        list.insert(0, trimmed.to_string());
        if list.len() > 16 {
            list.truncate(16);
        }
    }

    pub fn record_selection_trace(&self, trace: SelectionTrace) {
        let mut traces = self.selection_traces.lock();
        traces.insert(0, trace);
        if traces.len() > 12 {
            traces.truncate(12);
        }
    }

    pub fn resolve_endpoint(&self, slot: FeatureSlot) -> Result<AiEndpointConfig, AiError> {
        let cfg = self.config.lock().clone();
        let binding = match slot {
            FeatureSlot::Translate => &cfg.bindings.translate,
            FeatureSlot::Intensive => &cfg.bindings.intensive,
            FeatureSlot::AskAi => &cfg.bindings.ask_ai,
            FeatureSlot::Vlm => &cfg.bindings.vlm,
        };

        let provider = cfg.provider(&binding.provider_id).ok_or_else(|| {
            AiError::new(
                AiErrorKind::MissingConfig,
                format!("未找到绑定供应商：{}", binding.provider_id),
            )
        })?;
        if !provider.enabled {
            return Err(AiError::new(
                AiErrorKind::MissingConfig,
                format!("供应商「{}」已停用，请在设置中心启用或切换绑定。", provider.name),
            ));
        }

        let api_key = self
            .vault
            .lock()
            .get_secret(&provider.key_ref)
            .map_err(|e| AiError::new(AiErrorKind::MissingConfig, e.to_string()))?;

        if provider.requires_api_key
            && api_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_none()
        {
            return Err(AiError::new(
                AiErrorKind::MissingConfig,
                format!("尚未配置「{}」的 API Key，请前往设置中心填写。", provider.name),
            ));
        }

        let model = if binding.model.trim().is_empty() {
            provider.models.first().cloned().unwrap_or_default()
        } else {
            binding.model.clone()
        };

        Ok(AiEndpointConfig {
            base_url: provider.base_url.clone(),
            api_key,
            model,
            temperature: binding.temperature,
            max_tokens: binding.max_tokens,
            proxy: cfg.proxy,
            session_id: None,
        })
    }

    pub fn register_stream(&self, request_id: &str) -> CancellationToken {
        let token = CancellationToken::new();
        if let Some(prev) = self
            .active_streams
            .lock()
            .insert(request_id.to_string(), token.clone())
        {
            prev.cancel();
        }
        token
    }

    pub fn finish_stream(&self, request_id: &str) {
        self.active_streams.lock().remove(request_id);
    }

    pub fn cancel_stream(&self, request_id: &str) -> bool {
        if let Some(token) = self.active_streams.lock().remove(request_id) {
            token.cancel();
            true
        } else {
            false
        }
    }

    pub fn cancel_all_streams(&self) {
        let mut map = self.active_streams.lock();
        for (_, tok) in map.drain() {
            tok.cancel();
        }
    }

    /// Idempotently tear down all background watchdogs, hooks, native windows, worker subprocesses,
    /// active HTTP streams, and cached GPU/frame buffers before exiting the application.
    pub fn shutdown(&self) {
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

        self.cancel_all_streams();

        let mon = self.selection_monitor.lock().take();
        drop(mon);

        let bar = self.native_bar.lock().take();
        drop(bar);

        let toast = self.native_toast.lock().take();
        drop(toast);

        let _ = self.ocr_worker.close();

        self.frames.clear();
        release_capture_gpu_resources();
    }
}

pub fn spawn_idle_watchdog(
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

pub fn shutdown_runtime_resources(app: &AppHandle) {
    app.state::<AppState>().shutdown();
}

pub fn emit_toast(app: &AppHandle, message: impl Into<String>) {
    let msg = message.into();
    let _ = app.emit("snaplex-toast", &msg);
    let state = app.state::<AppState>();
    let show_toast = state.config.lock().general.show_toast;
    if show_toast {
        if let Some(toast) = state.native_toast.lock().as_ref() {
            toast.show(&msg);
        }
    }
}

pub fn close_overlay_and_resume(app: &AppHandle, state: &AppState) {
    if let Some(win) = app.get_webview_window("overlay") {
        let _ = win.destroy();
    }
    state.resume_selection_monitor();
}

pub async fn open_or_focus_settings_window(app: AppHandle, section: Option<String>) {
    if let Some(w) = app.get_webview_window("settings") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        if let Some(sec) = section {
            let _ = w.emit("settings-navigate", sec);
        }
        return;
    }

    let url_str = match section.as_deref() {
        Some(sec) => format!("index.html?win=settings&section={sec}"),
        None => "index.html?win=settings".into(),
    };
    let url = WebviewUrl::App(url_str.into());
    match WebviewWindowBuilder::new(&app, "settings", url)
        .title("Snaplex — 设置中心与控制台")
        .inner_size(1040.0, 720.0)
        .min_inner_size(820.0, 560.0)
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

pub async fn open_result_card_window(
    app: AppHandle,
    task: ResultCardInitPayload,
    cursor: Option<(i32, i32)>,
) -> Result<(), String> {
    {
        let state = app.state::<AppState>();
        state.cancel_all_streams();
        *state.pending_card_task.lock() = Some(task.clone());
    }

    if let Some(w) = app.get_webview_window("result-card") {
        if let Some((cx, cy)) = cursor {
            let scale = w.scale_factor().unwrap_or(1.0);
            let pw = (540.0 * scale).round() as i32;
            let ph = (480.0 * scale).round() as i32;
            let (px, py) = clamp_window_near_cursor(cx, cy, pw, ph);
            let _ = w.set_position(PhysicalPosition::new(px, py));
        }
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        let _ = w.emit("result-card-update", &task);
        return Ok(());
    }

    let builder = WebviewWindowBuilder::new(
        &app,
        "result-card",
        WebviewUrl::App("index.html?win=result-card".into()),
    )
    .title("Snaplex — 翻译与精讲")
    .inner_size(540.0, 480.0)
    .min_inner_size(380.0, 300.0)
    .resizable(true)
    .always_on_top(true)
    .visible(false);

    let win = builder.build().map_err(|e| e.to_string())?;
    if let Some((cx, cy)) = cursor {
        let scale = win.scale_factor().unwrap_or(1.0);
        let pw = (540.0 * scale).round() as i32;
        let ph = (480.0 * scale).round() as i32;
        let (px, py) = clamp_window_near_cursor(cx, cy, pw, ph);
        let _ = win.set_position(PhysicalPosition::new(px, py));
    } else {
        let _ = win.center();
    }
    let _ = win.show();
    let _ = win.set_focus();
    Ok(())
}

pub async fn open_ask_ai_window(
    app: AppHandle,
    new_payload: Option<TextPayload>,
    cursor: Option<(i32, i32)>,
) -> Result<(), String> {
    let session = {
        let state = app.state::<AppState>();
        if let Some(p) = new_payload {
            let next = AskAiSessionState {
                session_id: uuid::Uuid::new_v4().to_string(),
                selected_text: Some(p.text),
                source_app: Some(p.source_app),
                turns: Vec::new(),
                pinned: false,
            };
            *state.ask_ai_session.lock() = Some(next.clone());
            next
        } else {
            let mut guard = state.ask_ai_session.lock();
            if let Some(existing) = guard.as_ref() {
                existing.clone()
            } else {
                let empty = AskAiSessionState {
                    session_id: uuid::Uuid::new_v4().to_string(),
                    ..Default::default()
                };
                *guard = Some(empty.clone());
                empty
            }
        }
    };

    if let Some(w) = app.get_webview_window("ask-ai") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        let _ = w.emit("ask-ai-session-update", &session);
        return Ok(());
    }

    let win = WebviewWindowBuilder::new(
        &app,
        "ask-ai",
        WebviewUrl::App("index.html?win=ask-ai".into()),
    )
    .title("Snaplex — 问 AI")
    .inner_size(580.0, 560.0)
    .min_inner_size(400.0, 380.0)
    .resizable(true)
    .always_on_top(true)
    .visible(false)
    .build()
    .map_err(|e| e.to_string())?;

    if let Some((cx, cy)) = cursor {
        let scale = win.scale_factor().unwrap_or(1.0);
        let pw = (580.0 * scale).round() as i32;
        let ph = (560.0 * scale).round() as i32;
        let (px, py) = clamp_window_near_cursor(cx, cy, pw, ph);
        let _ = win.set_position(PhysicalPosition::new(px, py));
    } else {
        let _ = win.center();
    }
    let _ = win.show();
    let _ = win.set_focus();
    Ok(())
}

pub async fn start_screenshot_overlay_impl(
    app: AppHandle,
    mode: &str,
) -> Result<FrameMetadata, String> {
    let state = app.state::<AppState>();
    if state.is_shutting_down() {
        return Err("application is shutting down".into());
    }

    if let Some(mon) = state.selection_monitor.lock().as_ref() {
        mon.set_paused(true);
    }
    if let Some(bar) = state.native_bar.lock().as_ref() {
        bar.hide();
    }
    if let Some(wb) = app.get_webview_window("action-bar") {
        let _ = wb.hide();
    }

    let frame = match tokio::task::spawn_blocking(snaplex_core::capture::capture_virtual_desktop).await
    {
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

    if let Some(existing) = app.get_webview_window("overlay") {
        let _ = existing.destroy();
    }

    let url = WebviewUrl::App(
        format!("index.html?win=overlay&frameId={frame_id}&mode={mode}").into(),
    );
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
            close_overlay_and_resume(&app, &state);
            e.to_string()
        })?;

    let _ = win.set_position(tauri::PhysicalPosition::new(meta.bounds.x, meta.bounds.y));
    let _ = win.set_size(tauri::PhysicalSize::new(meta.bounds.width, meta.bounds.height));
    let _ = win.show();
    let _ = win.set_focus();

    Ok(meta)
}
