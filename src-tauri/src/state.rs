use parking_lot::{Condvar, Mutex};
use serde::{Deserialize, Serialize};
use snaplex_core::action_bar::{
    apply_dwm_window_theme, attach_outside_deactivate_guard, clamp_window_near_cursor,
    is_hwnd_or_owned_foreground, monitor_scale_at_point, NativeActionBar, NativeToast,
};
#[cfg(not(windows))]
use snaplex_core::action_bar::reveal_overlay_window;
#[cfg(windows)]
use snaplex_core::capture::{NativeOverlay, OverlayMode};
use snaplex_core::ai::{
    is_deepseek_official_url, resolve_reasoning_param, resolve_temperature, AiEndpointConfig,
    AiError, AiErrorKind, AskAiTurn, AutoParamScenario, IntensiveMode, ModelCatalog,
    ResolvedIntensiveMode, WebSearchBackend, WebSearchSource,
};
use snaplex_core::capture::{
    release_capture_gpu_resources, release_capture_gpu_resources_if_idle, FrameStore,
};
use snaplex_core::models::{ActionBarAction, FrameMetadata, SelectionEvent, TextPayload};
#[cfg(not(windows))]
use snaplex_core::models::VirtualDesktopBounds;
use snaplex_core::ocr::worker::OcrWorkerClient;
use snaplex_core::ocr::{trim_process_working_set, RapidOcrModelConfig};
use snaplex_core::selection::{SelectionMonitor, SelectionTrace};
use snaplex_core::storage::{
    default_data_dir, resolve_theme_is_dark, AppConfig, ConfigStore, IntensiveCache,
    OcrEngineMode, ScreenshotTranslateEngine, SecretVault,
};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::menu::MenuItem;
use tauri::window::Color;
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    WindowEvent,
};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeatureSlot {
    Translate,
    Intensive,
    AskAi,
    Vlm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamScope {
    ResultCard,
    AskAi,
    QuickAskAi,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultCardKind {
    Translate,
    Intensive,
    ScreenshotTranslate,
    ScreenshotVlmTranslate,
    ScreenshotOcrEmpty,
    ScreenshotRecognizing,
    ScreenshotOcrRecognizing,
    ScreenshotOcrResult,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_message: Option<String>,
}

const MAX_ASK_AI_HISTORY: usize = 50;

pub fn now_unix_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AskAiSessionState {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_data_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub turns: Vec<AskAiTurn>,
    pub pinned: bool,
    #[serde(default)]
    pub updated_at: i64,
}

fn session_has_content(s: &AskAiSessionState) -> bool {
    s.turns.iter().any(|t| !t.content.trim().is_empty())
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct AskAiSessionsDisk {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    active: Option<AskAiSessionState>,
    #[serde(default)]
    history: Vec<AskAiSessionState>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AskAiTitleUpdatedPayload {
    pub session_id: String,
    pub title: String,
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
    ReasoningDelta { request_id: String, delta: String },
    #[serde(rename_all = "camelCase")]
    ToolStatus { request_id: String, message: String },
    #[serde(rename_all = "camelCase")]
    Done {
        request_id: String,
        full_text: String,
        elapsed_ms: u64,
        from_cache: bool,
        finish_reason: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        sources: Vec<WebSearchSource>,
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

#[derive(Debug, Clone)]
pub struct ActiveOverlayState {
    pub frame_id: String,
    #[cfg(not(windows))]
    pub bounds: VirtualDesktopBounds,
    #[cfg(not(windows))]
    pub cloaked: bool,
    #[cfg(not(windows))]
    pub revealed: bool,
}

pub struct TrayMenuItems {
    pub capture: MenuItem<tauri::Wry>,
    pub toggle_sel: MenuItem<tauri::Wry>,
    pub restore_ai: MenuItem<tauri::Wry>,
}

pub struct AppState {
    pub data_dir: PathBuf,
    pub frames: Arc<FrameStore>,
    pub selection_monitor: Mutex<Option<SelectionMonitor>>,
    pub user_selection_paused: AtomicBool,
    pub native_bar: Mutex<Option<NativeActionBar>>,
    pub native_toast: Mutex<Option<NativeToast>>,
    #[cfg(windows)]
    pub native_overlay: Mutex<Option<NativeOverlay>>,
    pub window_build_lock: Arc<tokio::sync::Mutex<()>>,
    pub last_selection: Mutex<Option<SelectionEvent>>,
    pub ocr_worker: Arc<OcrWorkerClient>,
    pub ocr_model_dir: PathBuf,
    pub watchdog_stop: Arc<(Mutex<bool>, Condvar)>,
    pub watchdog_handle: Mutex<Option<std::thread::JoinHandle<()>>>,
    pub config_store: ConfigStore,
    pub config: Mutex<AppConfig>,
    pub vault: Mutex<SecretVault>,
    pub cache: Mutex<IntensiveCache>,
    pub model_catalog: Mutex<ModelCatalog>,
    pub active_streams: Mutex<HashMap<String, (StreamScope, CancellationToken)>>,
    pub pending_card_task: Mutex<Option<ResultCardInitPayload>>,
    pub ask_ai_session: Mutex<Option<AskAiSessionState>>,
    pub ask_ai_history: Mutex<Vec<AskAiSessionState>>,
    pub ask_ai_title_inflight: Mutex<HashSet<String>>,
    pub result_card_pinned: AtomicBool,
    pub ask_ai_pinned: AtomicBool,
    pub quick_ask_ai_pinned: AtomicBool,
    pub result_card_opened_at: Mutex<Option<Instant>>,
    pub ask_ai_opened_at: Mutex<Option<Instant>>,
    pub quick_ask_ai_opened_at: Mutex<Option<Instant>>,
    pub quick_ask_ai_session_id: Mutex<Option<String>>,
    pub recent_source_apps: Mutex<Vec<String>>,
    pub selection_traces: Mutex<Vec<SelectionTrace>>,
    pub last_ocr_crop_vlm_fallback: Mutex<Option<String>>,
    pub registered_hotkeys: Mutex<Vec<String>>,
    pub hotkey_conflicts: Mutex<Vec<HotkeyConflict>>,
    pub tray_items: Mutex<Option<TrayMenuItems>>,
    pub active_overlay: Mutex<Option<ActiveOverlayState>>,
    pub overlay_capturing: AtomicBool,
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
        let mut config = config_store.load_or_default().unwrap_or_else(|e| {
            tracing::error!(error = %e, "failed to load config.json; using defaults");
            AppConfig::default()
        });
        let vault = SecretVault::open(data_dir.join("secrets.json")).unwrap_or_else(|e| {
            tracing::error!(error = %e, "failed to load secrets.json; using empty vault");
            SecretVault::open(data_dir.join("secrets_fallback.json")).expect("fallback vault")
        });
        if config.migrate_v1_if_needed(&vault) {
            if let Err(e) = config_store.save(&config) {
                tracing::warn!(error = %e, "failed to persist migrated v2 config.json");
            }
        }
        let cache = IntensiveCache::open(data_dir.join("snaplex.db")).unwrap_or_else(|e| {
            tracing::error!(error = %e, "failed to open snaplex.db; falling back to temp db");
            IntensiveCache::open(std::env::temp_dir().join("snaplex_fallback.db"))
                .expect("fallback sqlite db")
        });

        let model_catalog = ModelCatalog::open(data_dir.join("models_catalog.json"));

        let sessions_path = data_dir.join("ask_ai_sessions.json");
        let (loaded_active, loaded_history) = std::fs::read_to_string(&sessions_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<AskAiSessionsDisk>(&raw).ok())
            .map(|disk| {
                let mut hist = disk.history;
                hist.retain(session_has_content);
                if hist.len() > MAX_ASK_AI_HISTORY {
                    hist.truncate(MAX_ASK_AI_HISTORY);
                }
                (disk.active, hist)
            })
            .unwrap_or((None, Vec::new()));

        Self {
            data_dir,
            frames,
            selection_monitor: Mutex::new(None),
            user_selection_paused: AtomicBool::new(false),
            native_bar: Mutex::new(None),
            native_toast: Mutex::new(None),
            #[cfg(windows)]
            native_overlay: Mutex::new(None),
            window_build_lock: Arc::new(tokio::sync::Mutex::new(())),
            last_selection: Mutex::new(None),
            ocr_worker,
            ocr_model_dir,
            watchdog_stop,
            watchdog_handle: Mutex::new(None),
            config_store,
            config: Mutex::new(config),
            vault: Mutex::new(vault),
            cache: Mutex::new(cache),
            model_catalog: Mutex::new(model_catalog),
            active_streams: Mutex::new(HashMap::new()),
            pending_card_task: Mutex::new(None),
            ask_ai_session: Mutex::new(loaded_active),
            ask_ai_history: Mutex::new(loaded_history),
            ask_ai_title_inflight: Mutex::new(HashSet::new()),
            result_card_pinned: AtomicBool::new(false),
            ask_ai_pinned: AtomicBool::new(false),
            quick_ask_ai_pinned: AtomicBool::new(false),
            result_card_opened_at: Mutex::new(None),
            ask_ai_opened_at: Mutex::new(None),
            quick_ask_ai_opened_at: Mutex::new(None),
            quick_ask_ai_session_id: Mutex::new(None),
            recent_source_apps: Mutex::new(Vec::new()),
            selection_traces: Mutex::new(Vec::new()),
            last_ocr_crop_vlm_fallback: Mutex::new(None),
            registered_hotkeys: Mutex::new(Vec::new()),
            hotkey_conflicts: Mutex::new(Vec::new()),
            tray_items: Mutex::new(None),
            active_overlay: Mutex::new(None),
            overlay_capturing: AtomicBool::new(false),
        }
    }

    pub fn is_shutting_down(&self) -> bool {
        *self.watchdog_stop.0.lock()
    }

    pub fn resolved_dark_mode(&self) -> bool {
        let theme = self.config.lock().general.theme.clone();
        resolve_theme_is_dark(&theme)
    }

    pub fn has_any_usable_provider(&self) -> bool {
        let cfg = self.config.lock();
        let vault = self.vault.lock();
        cfg.has_any_usable_provider(&vault)
    }

    pub fn is_window_pinned(&self, label: &str) -> bool {
        match label {
            "result-card" => self.result_card_pinned.load(Ordering::Acquire),
            "ask-ai" => self.ask_ai_pinned.load(Ordering::Acquire),
            "quick-ask-ai" => self.quick_ask_ai_pinned.load(Ordering::Acquire),
            _ => false,
        }
    }

    pub fn set_window_pinned_state(&self, label: &str, pinned: bool) {
        match label {
            "result-card" => self.result_card_pinned.store(pinned, Ordering::SeqCst),
            "ask-ai" => {
                self.ask_ai_pinned.store(pinned, Ordering::SeqCst);
                if let Some(sess) = self.ask_ai_session.lock().as_mut() {
                    sess.pinned = pinned;
                }
            }
            "quick-ask-ai" => {
                self.quick_ask_ai_pinned.store(pinned, Ordering::SeqCst);
            }
            _ => {}
        }
    }

    pub fn persist_ask_ai_sessions(&self) {
        let active = self.ask_ai_session.lock().clone();
        let mut history = self.ask_ai_history.lock().clone();
        history.retain(session_has_content);
        let disk = AskAiSessionsDisk { active, history };
        let Ok(json) = serde_json::to_string_pretty(&disk) else {
            return;
        };
        let path = self.data_dir.join("ask_ai_sessions.json");
        let tmp = self.data_dir.join("ask_ai_sessions.json.tmp");
        let _ = std::fs::create_dir_all(&self.data_dir);
        if std::fs::write(&tmp, &json).is_ok() {
            if std::fs::rename(&tmp, &path).is_err() {
                let _ = std::fs::write(&path, &json);
                let _ = std::fs::remove_file(&tmp);
            }
        } else {
            let _ = std::fs::write(&path, &json);
        }
    }

    pub fn archive_ask_ai_session(&self, mut session: AskAiSessionState) {
        if !session_has_content(&session) {
            return;
        }
        if session.updated_at == 0 {
            session.updated_at = now_unix_secs();
        }
        {
            let mut hist = self.ask_ai_history.lock();
            if let Some(pos) = hist.iter().position(|s| s.session_id == session.session_id) {
                hist.remove(pos);
            }
            hist.insert(0, session);
            if hist.len() > MAX_ASK_AI_HISTORY {
                hist.truncate(MAX_ASK_AI_HISTORY);
            }
        }
        self.persist_ask_ai_sessions();
    }

    /// Persist updates to the active Ask AI session while preserving authoritative window pin state
    /// and preventing stale async saves from a previous session from clobbering a newly switched one.
    pub fn save_ask_ai_session_state(&self, mut session: AskAiSessionState) {
        let pinned = self.is_window_pinned("ask-ai");
        session.pinned = pinned;
        session.updated_at = now_unix_secs();
        let incoming_has_title = session
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_some();

        {
            let mut active = self.ask_ai_session.lock();
            if let Some(cur) = active.as_ref() {
                if !cur.session_id.is_empty() && cur.session_id != session.session_id {
                    drop(active);
                    let mut hist = self.ask_ai_history.lock();
                    if let Some(archived) =
                        hist.iter_mut().find(|s| s.session_id == session.session_id)
                    {
                        if !incoming_has_title {
                            if let Some(existing_title) = archived
                                .title
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                session.title = Some(existing_title.to_string());
                            }
                        }
                        *archived = session;
                    } else {
                        if session_has_content(&session) {
                            hist.insert(0, session);
                            if hist.len() > MAX_ASK_AI_HISTORY {
                                hist.truncate(MAX_ASK_AI_HISTORY);
                            }
                        }
                    }
                    drop(hist);
                    self.persist_ask_ai_sessions();
                    return;
                }
                if !incoming_has_title {
                    if let Some(existing_title) = cur
                        .title
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        session.title = Some(existing_title.to_string());
                    }
                }
            }
            *active = Some(session);
        }
        self.persist_ask_ai_sessions();
    }

    /// Mark a titleless session as having title generation in-flight. Never holds two locks at once.
    pub fn try_begin_session_title_generation(&self, session_id: &str) -> bool {
        let sid = session_id.trim();
        if sid.is_empty() || self.is_shutting_down() {
            return false;
        }
        let has_title = |s: &AskAiSessionState| {
            s.title
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .is_some()
        };

        let found_in_active = {
            let active = self.ask_ai_session.lock();
            active
                .as_ref()
                .filter(|s| s.session_id == sid)
                .map(has_title)
        };
        let already_titled = match found_in_active {
            Some(titled) => titled,
            None => {
                let hist = self.ask_ai_history.lock();
                match hist.iter().find(|s| s.session_id == sid) {
                    Some(s) => has_title(s),
                    None => return false,
                }
            }
        };
        if already_titled {
            return false;
        }
        self.ask_ai_title_inflight.lock().insert(sid.to_string())
    }

    pub fn finish_session_title_generation(&self, session_id: &str) {
        self.ask_ai_title_inflight.lock().remove(session_id.trim());
    }

    /// Persist a generated title onto either the active session or an archived history session.
    pub fn set_ask_ai_session_title(&self, session_id: &str, title: String) -> bool {
        let sid = session_id.trim();
        let trimmed = title.trim();
        if sid.is_empty() || trimmed.is_empty() {
            return false;
        }
        let updated = {
            let mut active = self.ask_ai_session.lock();
            if let Some(cur) = active.as_mut() {
                if cur.session_id == sid {
                    cur.title = Some(trimmed.to_string());
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if updated {
            self.persist_ask_ai_sessions();
            return true;
        }
        let updated_hist = {
            let mut hist = self.ask_ai_history.lock();
            if let Some(archived) = hist.iter_mut().find(|s| s.session_id == sid) {
                archived.title = Some(trimmed.to_string());
                true
            } else {
                false
            }
        };
        if updated_hist {
            self.persist_ask_ai_sessions();
        }
        updated_hist
    }

    /// Switch the active Ask AI session to an archived history entry, archiving the current
    /// non-empty session and syncing both `AppState` and the returned session to `actual_pinned`.
    pub fn switch_ask_ai_session_state(
        &self,
        session_id: &str,
        actual_pinned: bool,
    ) -> Result<AskAiSessionState, String> {
        {
            let mut active = self.ask_ai_session.lock();
            if let Some(cur) = active.as_mut() {
                if cur.session_id == session_id {
                    cur.pinned = actual_pinned;
                    let ret = cur.clone();
                    drop(active);
                    self.set_window_pinned_state("ask-ai", actual_pinned);
                    self.persist_ask_ai_sessions();
                    return Ok(ret);
                }
            }
        }

        let mut chosen = {
            let mut hist = self.ask_ai_history.lock();
            let Some(pos) = hist.iter().position(|s| s.session_id == session_id) else {
                return Err("未找到指定历史会话".into());
            };
            let chosen = hist.remove(pos);
            let current = self.ask_ai_session.lock().clone();
            if let Some(mut cur) = current {
                if session_has_content(&cur) && !hist.iter().any(|s| s.session_id == cur.session_id)
                {
                    if cur.updated_at == 0 {
                        cur.updated_at = now_unix_secs();
                    }
                    hist.insert(0, cur);
                    if hist.len() > MAX_ASK_AI_HISTORY {
                        hist.truncate(MAX_ASK_AI_HISTORY);
                    }
                }
            }
            chosen
        };
        self.set_window_pinned_state("ask-ai", actual_pinned);
        chosen.pinned = actual_pinned;
        *self.ask_ai_session.lock() = Some(chosen.clone());
        self.persist_ask_ai_sessions();
        Ok(chosen)
    }

    /// Create a brand-new empty Ask AI session, archiving the current non-empty session first.
    pub fn create_new_ask_ai_session_state(&self, actual_pinned: bool) -> AskAiSessionState {
        self.cancel_streams_in_scope(StreamScope::AskAi);
        let prev = self.ask_ai_session.lock().clone();
        if let Some(prev) = prev {
            if session_has_content(&prev) {
                let mut archived = prev;
                if archived.updated_at == 0 {
                    archived.updated_at = now_unix_secs();
                }
                let mut hist = self.ask_ai_history.lock();
                if let Some(pos) = hist
                    .iter()
                    .position(|s| s.session_id == archived.session_id)
                {
                    hist.remove(pos);
                }
                hist.insert(0, archived);
                if hist.len() > MAX_ASK_AI_HISTORY {
                    hist.truncate(MAX_ASK_AI_HISTORY);
                }
            }
        }
        let next = AskAiSessionState {
            session_id: uuid::Uuid::new_v4().to_string(),
            selected_text: None,
            image_data_url: None,
            source_app: None,
            title: None,
            turns: Vec::new(),
            pinned: actual_pinned,
            updated_at: now_unix_secs(),
        };
        self.set_window_pinned_state("ask-ai", actual_pinned);
        *self.ask_ai_session.lock() = Some(next.clone());
        self.persist_ask_ai_sessions();
        next
    }

    /// Start a new Ask AI session from a selection / screenshot payload without holding any lock
    /// across `archive_ask_ai_session` / `persist_ask_ai_sessions` (prevents same-thread deadlock).
    pub fn start_selection_ask_ai_session(
        &self,
        payload: TextPayload,
        pinned: bool,
    ) -> AskAiSessionState {
        self.cancel_streams_in_scope(StreamScope::QuickAskAi);
        let prev = self.ask_ai_session.lock().clone();
        if let Some(prev) = prev {
            self.archive_ask_ai_session(prev);
        }
        let next = AskAiSessionState {
            session_id: uuid::Uuid::new_v4().to_string(),
            selected_text: Some(payload.text),
            image_data_url: None,
            source_app: Some(payload.source_app),
            title: None,
            turns: Vec::new(),
            pinned,
            updated_at: now_unix_secs(),
        };
        *self.ask_ai_session.lock() = Some(next.clone());
        *self.quick_ask_ai_session_id.lock() = Some(next.session_id.clone());
        self.persist_ask_ai_sessions();
        next
    }

    /// Start a new Ask AI session with an attached screenshot image without holding any lock
    /// across `archive_ask_ai_session` / `persist_ask_ai_sessions`.
    pub fn start_image_ask_ai_session(
        &self,
        image_data_url: String,
        source_app: String,
        pinned: bool,
    ) -> AskAiSessionState {
        self.cancel_streams_in_scope(StreamScope::QuickAskAi);
        let prev = self.ask_ai_session.lock().clone();
        if let Some(prev) = prev {
            self.archive_ask_ai_session(prev);
        }
        let next = AskAiSessionState {
            session_id: uuid::Uuid::new_v4().to_string(),
            selected_text: None,
            image_data_url: Some(image_data_url),
            source_app: Some(source_app),
            title: None,
            turns: Vec::new(),
            pinned,
            updated_at: now_unix_secs(),
        };
        *self.ask_ai_session.lock() = Some(next.clone());
        *self.quick_ask_ai_session_id.lock() = Some(next.session_id.clone());
        self.persist_ask_ai_sessions();
        next
    }

    /// Lookup a session by ID across active session and history, falling back to active session.
    pub fn get_session_by_id_or_active(&self, session_id: Option<&str>) -> Option<AskAiSessionState> {
        let active = self.ask_ai_session.lock().clone();
        if let Some(target_id) = session_id.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(ref cur) = active {
                if cur.session_id == target_id {
                    return Some(cur.clone());
                }
            }
            if let Some(found) = self
                .ask_ai_history
                .lock()
                .iter()
                .find(|s| s.session_id == target_id)
                .cloned()
            {
                return Some(found);
            }
        }
        active
    }

    /// Return all non-empty sessions (active + archived history), deduplicated by `session_id`.
    pub fn get_all_ask_ai_sessions(&self) -> Vec<AskAiSessionState> {
        let active = self.ask_ai_session.lock().clone();
        let history = self.ask_ai_history.lock().clone();
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        if let Some(act) = active {
            if session_has_content(&act) && seen.insert(act.session_id.clone()) {
                out.push(act);
            }
        }
        for item in history {
            if session_has_content(&item) && seen.insert(item.session_id.clone()) {
                out.push(item);
            }
        }
        out
    }

    /// Delete an Ask AI session (active or archived) and return the resulting active session.
    pub fn delete_ask_ai_session_state(
        &self,
        session_id: &str,
        actual_pinned: bool,
    ) -> AskAiSessionState {
        let is_active = self
            .ask_ai_session
            .lock()
            .as_ref()
            .map(|s| s.session_id == session_id)
            .unwrap_or(false);

        let result = if is_active {
            self.cancel_streams_in_scope(StreamScope::AskAi);
            let mut next = {
                let mut hist = self.ask_ai_history.lock();
                hist.retain(|s| s.session_id != session_id);
                if !hist.is_empty() {
                    hist.remove(0)
                } else {
                    AskAiSessionState {
                        session_id: uuid::Uuid::new_v4().to_string(),
                        selected_text: None,
                        image_data_url: None,
                        source_app: None,
                        title: None,
                        turns: Vec::new(),
                        pinned: actual_pinned,
                        updated_at: now_unix_secs(),
                    }
                }
            };
            next.pinned = actual_pinned;
            self.set_window_pinned_state("ask-ai", actual_pinned);
            *self.ask_ai_session.lock() = Some(next.clone());
            next
        } else {
            self.ask_ai_history
                .lock()
                .retain(|s| s.session_id != session_id);
            let mut active = self.ask_ai_session.lock();
            if let Some(cur) = active.as_mut() {
                cur.pinned = actual_pinned;
                cur.clone()
            } else {
                let fresh = AskAiSessionState {
                    session_id: uuid::Uuid::new_v4().to_string(),
                    selected_text: None,
                    image_data_url: None,
                    source_app: None,
                    title: None,
                    turns: Vec::new(),
                    pinned: actual_pinned,
                    updated_at: now_unix_secs(),
                };
                *active = Some(fresh.clone());
                fresh
            }
        };
        self.persist_ask_ai_sessions();
        result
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

    pub fn resolve_ask_ai_endpoint(&self, has_image: bool) -> Result<AiEndpointConfig, AiError> {
        if !has_image {
            return self.resolve_endpoint(FeatureSlot::AskAi);
        }
        let ask_ai_is_vision = {
            let cfg = self.config.lock().clone();
            let binding = &cfg.bindings.ask_ai;
            if let Some(provider) = cfg.provider(&binding.provider_id) {
                let model = if binding.model.trim().is_empty() {
                    provider.models.first().cloned().unwrap_or_default()
                } else {
                    binding.model.clone()
                };
                let caps = self
                    .model_catalog
                    .lock()
                    .lookup(&provider.id, &provider.base_url, &model);
                match caps.and_then(|c| c.supports_vision) {
                    Some(v) => v,
                    None => provider.supports_vision,
                }
            } else {
                false
            }
        };
        if ask_ai_is_vision {
            return self.resolve_endpoint(FeatureSlot::AskAi);
        }
        self.resolve_endpoint(FeatureSlot::Vlm)
            .or_else(|_| self.resolve_endpoint(FeatureSlot::AskAi))
    }

    pub fn resolve_endpoint(&self, slot: FeatureSlot) -> Result<AiEndpointConfig, AiError> {
        let cfg = self.config.lock().clone();
        let (binding, scenario) = match slot {
            FeatureSlot::Translate => (&cfg.bindings.translate, AutoParamScenario::Fast),
            FeatureSlot::Intensive => (
                if !cfg.bindings.ask_ai.provider_id.trim().is_empty() {
                    &cfg.bindings.ask_ai
                } else {
                    &cfg.bindings.intensive
                },
                AutoParamScenario::Intensive,
            ),
            FeatureSlot::AskAi => (&cfg.bindings.ask_ai, AutoParamScenario::Chat),
            FeatureSlot::Vlm => (&cfg.bindings.vlm, AutoParamScenario::Vision),
        };

        if binding.provider_id.trim().is_empty() {
            return Err(AiError::new(
                AiErrorKind::MissingConfig,
                "尚未为该场景绑定 AI 模型，请前往设置中心配置。",
            ));
        }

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

        let caps = self
            .model_catalog
            .lock()
            .lookup(&provider.id, &provider.base_url, &model);
        let temperature = resolve_temperature(&model, scenario, caps.as_ref());
        let reasoning_param = resolve_reasoning_param(binding.reasoning_effort, caps.as_ref());

        Ok(AiEndpointConfig {
            base_url: provider.base_url.clone(),
            api_key,
            model,
            temperature,
            max_tokens: None,
            reasoning_param,
            tools: None,
            tool_choice: None,
            proxy: cfg.proxy,
            session_id: None,
        })
    }

    /// Resolve the best available web search backend automatically without requiring a settings toggle:
    /// prefers any configured DeepSeek official API key (enabled first), falling back to keyless search.
    pub fn resolve_web_search_backend(&self) -> WebSearchBackend {
        let cfg = self.config.lock().clone();
        let vault = self.vault.lock();

        let pick = |only_enabled: bool| -> Option<WebSearchBackend> {
            for p in &cfg.providers {
                if only_enabled && !p.enabled {
                    continue;
                }
                let is_ds = is_deepseek_official_url(&p.base_url)
                    || (p.id.to_ascii_lowercase().starts_with("deepseek")
                        && p.base_url.trim().is_empty());
                if !is_ds {
                    continue;
                }
                if let Ok(Some(key)) = vault.get_secret(&p.key_ref) {
                    let trimmed = key.trim();
                    if !trimmed.is_empty() {
                        let base = if p.base_url.trim().is_empty() {
                            "https://api.deepseek.com/v1".to_string()
                        } else {
                            p.base_url.clone()
                        };
                        return Some(WebSearchBackend::DeepSeekApi {
                            base_url: base,
                            api_key: trimmed.to_string(),
                        });
                    }
                }
            }
            None
        };

        pick(true)
            .or_else(|| pick(false))
            .unwrap_or(WebSearchBackend::KeylessFallback)
    }

    pub fn register_stream(&self, request_id: &str, scope: StreamScope) -> CancellationToken {
        let token = CancellationToken::new();
        if let Some((_, prev)) = self
            .active_streams
            .lock()
            .insert(request_id.to_string(), (scope, token.clone()))
        {
            prev.cancel();
        }
        token
    }

    pub fn finish_stream(&self, request_id: &str) {
        self.active_streams.lock().remove(request_id);
    }

    pub fn cancel_stream(&self, request_id: &str) -> bool {
        if let Some((_, token)) = self.active_streams.lock().remove(request_id) {
            token.cancel();
            true
        } else {
            false
        }
    }

    pub fn cancel_streams_in_scope(&self, scope: StreamScope) {
        let mut map = self.active_streams.lock();
        let keys: Vec<String> = map
            .iter()
            .filter(|(_, (sc, _))| *sc == scope)
            .map(|(k, _)| k.clone())
            .collect();
        for k in keys {
            if let Some((_, tok)) = map.remove(&k) {
                tok.cancel();
            }
        }
    }

    pub fn cancel_all_streams(&self) {
        let mut map = self.active_streams.lock();
        for (_, (_, tok)) in map.drain() {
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

        #[cfg(windows)]
        {
            let ov = self.native_overlay.lock().take();
            drop(ov);
        }

        let _ = self.ocr_worker.close();

        self.frames.clear();
        release_capture_gpu_resources();
    }
}

pub fn window_bg_color(dark: bool) -> Color {
    if dark {
        Color(10, 10, 10, 255) // #0A0A0A
    } else {
        Color(255, 255, 255, 255) // #FFFFFF
    }
}

pub fn apply_window_chrome(win: &WebviewWindow, dark: bool, round_corners: bool) {
    let _ = win.set_background_color(Some(window_bg_color(dark)));
    #[cfg(windows)]
    if let Ok(hwnd) = win.hwnd() {
        apply_dwm_window_theme(hwnd.0 as isize, dark, round_corners);
    }
}

pub fn sync_all_themes(app: &AppHandle) {
    let state = app.state::<AppState>();
    let dark = state.resolved_dark_mode();
    if let Some(bar) = state.native_bar.lock().as_ref() {
        bar.set_dark_mode(dark);
    }
    if let Some(toast) = state.native_toast.lock().as_ref() {
        toast.set_dark_mode(dark);
    }
    #[cfg(windows)]
    if let Some(ov) = state.native_overlay.lock().as_ref() {
        ov.set_dark_mode(dark);
    }
    for (label, round) in [
        ("settings", false),
        ("ask-ai", false),
        ("result-card", true),
        ("quick-ask-ai", true),
    ] {
        if let Some(w) = app.get_webview_window(label) {
            apply_window_chrome(&w, dark, round);
        }
    }
}

pub fn sync_tray_menu_labels(app: &AppHandle) {
    let state = app.state::<AppState>();
    let paused = state.user_selection_paused.load(Ordering::Acquire);
    let hk = state.config.lock().hotkeys.clone();
    let guard = state.tray_items.lock();
    if let Some(items) = guard.as_ref() {
        let fmt_sc = |label: &str, sc: &str| {
            let trimmed = sc.trim();
            if trimmed.is_empty() {
                label.to_string()
            } else {
                format!("{label} ({trimmed})")
            }
        };
        let _ = items.capture.set_text(fmt_sc("截图", &hk.screenshot));
        let _ = items.toggle_sel.set_text(if paused {
            "全局划词：已暂停（点击恢复）"
        } else {
            "全局划词：已开启（点击暂停）"
        });
        let _ = items
            .restore_ai
            .set_text(fmt_sc("打开 AI 会话", &hk.restore_ask_ai));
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

/// Show a single non-overlapping desktop notification when `show_toast` is enabled.
/// Prefers `NativeToast` (always-on-top, multi-monitor, DPI-aware, zero WebView overlap)
/// and falls back to the WebView event only if `NativeToast` failed to initialize.
pub fn emit_toast(app: &AppHandle, message: impl Into<String>) {
    let state = app.state::<AppState>();
    let show_toast = state.config.lock().general.show_toast;
    if !show_toast {
        return;
    }
    let msg = message.into();
    let guard = state.native_toast.lock();
    if let Some(toast) = guard.as_ref() {
        toast.show(&msg);
    } else {
        drop(guard);
        let _ = app.emit("snaplex-toast", &msg);
    }
}

pub fn close_overlay_and_resume(app: &AppHandle, state: &AppState) {
    if let Some(active) = state.active_overlay.lock().take() {
        state.frames.remove(&active.frame_id);
    }
    #[cfg(windows)]
    if let Some(ov) = state.native_overlay.lock().as_ref() {
        ov.hide();
    }
    if let Some(win) = app.get_webview_window("overlay") {
        let _ = win.destroy();
    }
    state.resume_selection_monitor();
}

/// Reveal the prepared screenshot overlay once WebView2 has decoded and painted the frozen desktop
/// frame into the GPU swapchain (or from the safety fallback timeout). Idempotent per `frame_id`.
/// On Windows, `NativeOverlay` renders natively without WebView2 so this is a harmless no-op.
#[cfg(windows)]
pub fn reveal_overlay_impl(_app: &AppHandle, _frame_id: &str) -> bool {
    false
}

#[cfg(not(windows))]
pub fn reveal_overlay_impl(app: &AppHandle, frame_id: &str) -> bool {
    let (bounds, was_cloaked) = {
        let state = app.state::<AppState>();
        let mut guard = state.active_overlay.lock();
        let Some(active) = guard.as_mut() else {
            return false;
        };
        if active.frame_id != frame_id || active.revealed {
            return false;
        }
        active.revealed = true;
        (active.bounds, active.cloaked)
    };

    let app_main = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(win) = app_main.get_webview_window("overlay") {
            if !was_cloaked {
                let _ = win.show();
            }
            let _ = win.set_position(tauri::PhysicalPosition::new(bounds.x, bounds.y));
            let _ = win.set_size(tauri::PhysicalSize::new(bounds.width, bounds.height));
            let _ = win.set_focus();
        }
    });
    true
}

/// Schedule an auto-dismiss check for unpinned floating card windows (`result-card` / `ask-ai`)
/// after `WM_ACTIVATE(WA_INACTIVE)` fires on the top-level HWND.
fn schedule_floating_card_deactivate_check(
    app: AppHandle,
    label: &'static str,
    scope: StreamScope,
) {
    tauri::async_runtime::spawn(async move {
        // Short settle lets Windows finalize GetForegroundWindow & any owned popup transition
        tokio::time::sleep(Duration::from_millis(35)).await;
        let state = app.state::<AppState>();
        if state.is_window_pinned(label) {
            return;
        }
        let opened_at = match label {
            "result-card" => *state.result_card_opened_at.lock(),
            "ask-ai" => *state.ask_ai_opened_at.lock(),
            "quick-ask-ai" => *state.quick_ask_ai_opened_at.lock(),
            _ => None,
        };
        if opened_at
            .map(|t| t.elapsed() < Duration::from_millis(350))
            .unwrap_or(false)
        {
            return;
        }
        if let Some(w) = app.get_webview_window(label) {
            #[cfg(windows)]
            if let Ok(hwnd) = w.hwnd() {
                if is_hwnd_or_owned_foreground(hwnd.0 as isize) {
                    return;
                }
            }
            state.cancel_streams_in_scope(scope);
            let _ = w.close();
        }
    });
}

/// Install the Win32 `WM_ACTIVATE(WA_INACTIVE)` outside-click guard on the Win32 UI thread
/// that owns `win`.
#[cfg(windows)]
async fn install_card_deactivate_guard_on_main_thread(
    app: &AppHandle,
    win: &WebviewWindow,
    label: &'static str,
    scope: StreamScope,
) {
    let Some(hwnd_raw) = win.hwnd().ok().map(|h| h.0 as isize) else {
        return;
    };
    let app_cb = app.clone();
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let _ = app.run_on_main_thread(move || {
        if let Err(e) = attach_outside_deactivate_guard(hwnd_raw, move || {
            schedule_floating_card_deactivate_check(app_cb.clone(), label, scope);
        }) {
            tracing::warn!(label, error = %e, "failed to attach outside deactivate guard");
        }
        let _ = tx.send(());
    });
    if tokio::time::timeout(Duration::from_secs(2), rx).await.is_err() {
        tracing::warn!(label, "timed out waiting for outside deactivate guard install");
    }
}

pub async fn open_or_focus_settings_window(app: AppHandle, section: Option<String>) {
    let build_guard = app
        .state::<AppState>()
        .window_build_lock
        .clone()
        .lock_owned()
        .await;
    let dark = app.state::<AppState>().resolved_dark_mode();
    if let Some(w) = app.get_webview_window("settings") {
        apply_window_chrome(&w, dark, false);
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
        .title("Snaplex — 设置中心")
        .inner_size(1040.0, 720.0)
        .min_inner_size(820.0, 560.0)
        .background_color(window_bg_color(dark))
        .resizable(true)
        .center()
        .visible(false)
        .build()
    {
        Ok(w) => {
            apply_window_chrome(&w, dark, false);
            let _ = w.show();
            let _ = w.set_focus();
        }
        Err(e) => {
            tracing::error!(error = %e, "failed to recreate settings window");
        }
    }
    drop(build_guard);
}

pub fn transition_result_card_task(
    app: &AppHandle,
    expected_task_id: &str,
    next_task: ResultCardInitPayload,
) -> bool {
    let Some(win) = app.get_webview_window("result-card") else {
        return false;
    };
    let state = app.state::<AppState>();
    let mut guard = state.pending_card_task.lock();
    let matches = guard
        .as_ref()
        .map(|cur| cur.task_id == expected_task_id)
        .unwrap_or(false);
    if !matches {
        return false;
    }
    *guard = Some(next_task.clone());
    drop(guard);
    let _ = win.emit("result-card-update", &next_task);
    true
}

pub fn dismiss_result_card_if_matching(app: &AppHandle, expected_task_id: &str) {
    let should_close = {
        let state = app.state::<AppState>();
        let mut guard = state.pending_card_task.lock();
        let matches = guard
            .as_ref()
            .map(|cur| cur.task_id == expected_task_id)
            .unwrap_or(false);
        if matches {
            *guard = None;
            true
        } else {
            false
        }
    };
    if should_close {
        if let Some(win) = app.get_webview_window("result-card") {
            let _ = win.close();
        }
    }
}

pub async fn open_result_card_window(
    app: AppHandle,
    task: ResultCardInitPayload,
    cursor: Option<(i32, i32)>,
) -> Result<(), String> {
    let (dark, pinned) = {
        let state = app.state::<AppState>();
        // Only cancel ResultCard-scoped streams so active Ask AI streams are never interrupted!
        state.cancel_streams_in_scope(StreamScope::ResultCard);
        *state.pending_card_task.lock() = Some(task.clone());
        *state.result_card_opened_at.lock() = Some(Instant::now());
        (
            state.resolved_dark_mode(),
            state.is_window_pinned("result-card"),
        )
    };

    let build_guard = app
        .state::<AppState>()
        .window_build_lock
        .clone()
        .lock_owned()
        .await;
    if let Some(w) = app.get_webview_window("result-card") {
        apply_window_chrome(&w, dark, true);
        let _ = w.set_always_on_top(pinned);
        // Only reposition if NOT pinned; pinned cards keep the user's chosen screen position.
        if !pinned {
            if let Some((cx, cy)) = cursor {
                let scale = monitor_scale_at_point(cx, cy);
                let pw = (540.0 * scale).round() as i32;
                let ph = (480.0 * scale).round() as i32;
                let (px, py) = clamp_window_near_cursor(cx, cy, pw, ph);
                let _ = w.set_position(PhysicalPosition::new(px, py));
            }
        }
        *app.state::<AppState>().result_card_opened_at.lock() = Some(Instant::now());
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
    .decorations(false)
    .shadow(true)
    .background_color(window_bg_color(dark))
    .inner_size(540.0, 480.0)
    .min_inner_size(380.0, 300.0)
    .resizable(true)
    .always_on_top(pinned)
    .visible(false);

    let win = builder.build().map_err(|e| e.to_string())?;
    drop(build_guard);
    apply_window_chrome(&win, dark, true);

    // On Windows, install a Win32 WM_ACTIVATE(WA_INACTIVE) subclass on the UI thread instead of
    // relying on tao 0.38's WindowEvent::Focused(false), which misfires on WebView2 child WM_KILLFOCUS.
    #[cfg(windows)]
    {
        install_card_deactivate_guard_on_main_thread(
            &app,
            &win,
            "result-card",
            StreamScope::ResultCard,
        )
        .await;
    }

    let app_ev = app.clone();
    win.on_window_event(move |event| match event {
        #[cfg(not(windows))]
        WindowEvent::Focused(false) => {
            schedule_floating_card_deactivate_check(
                app_ev.clone(),
                "result-card",
                StreamScope::ResultCard,
            );
        }
        WindowEvent::Destroyed => {
            app_ev
                .state::<AppState>()
                .cancel_streams_in_scope(StreamScope::ResultCard);
        }
        _ => {}
    });

    if let Some((cx, cy)) = cursor {
        let scale = monitor_scale_at_point(cx, cy);
        let pw = (540.0 * scale).round() as i32;
        let ph = (480.0 * scale).round() as i32;
        let (px, py) = clamp_window_near_cursor(cx, cy, pw, ph);
        let _ = win.set_position(PhysicalPosition::new(px, py));
    } else {
        let _ = win.center();
    }
    // Refresh grace timestamp right when showing (builder.build() can take 200-500ms on cold start)
    *app.state::<AppState>().result_card_opened_at.lock() = Some(Instant::now());
    let _ = win.show();
    let _ = win.set_focus();
    Ok(())
}

/// Open or focus the formal decorated Ask AI session window (`label: "ask-ai"`).
/// Uses standard OS titlebar (min/max/close), no always-on-top, and no outside-click auto-close.
pub async fn open_ask_ai_window(
    app: AppHandle,
    new_payload: Option<TextPayload>,
    _cursor: Option<(i32, i32)>,
) -> Result<(), String> {
    let is_new_session = new_payload.is_some();
    let (session, dark) = {
        let state = app.state::<AppState>();
        let sess = if let Some(p) = new_payload {
            state.start_selection_ask_ai_session(p, false)
        } else {
            let mut need_persist = false;
            let sess_val = {
                let mut guard = state.ask_ai_session.lock();
                if let Some(existing) = guard.as_ref() {
                    existing.clone()
                } else {
                    need_persist = true;
                    let empty = AskAiSessionState {
                        session_id: uuid::Uuid::new_v4().to_string(),
                        pinned: false,
                        updated_at: now_unix_secs(),
                        ..Default::default()
                    };
                    *guard = Some(empty.clone());
                    empty
                }
            };
            if need_persist {
                state.persist_ask_ai_sessions();
            }
            sess_val
        };
        (sess, state.resolved_dark_mode())
    };

    let build_guard = app
        .state::<AppState>()
        .window_build_lock
        .clone()
        .lock_owned()
        .await;
    if let Some(w) = app.get_webview_window("ask-ai") {
        apply_window_chrome(&w, dark, false);
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        if is_new_session {
            let _ = w.emit("ask-ai-session-update", &session);
        }
        return Ok(());
    }

    let win = WebviewWindowBuilder::new(
        &app,
        "ask-ai",
        WebviewUrl::App("index.html?win=ask-ai".into()),
    )
    .title("Snaplex — AI 会话")
    .inner_size(960.0, 680.0)
    .min_inner_size(640.0, 460.0)
    .background_color(window_bg_color(dark))
    .resizable(true)
    .center()
    .visible(false)
    .build()
    .map_err(|e| e.to_string())?;
    drop(build_guard);
    apply_window_chrome(&win, dark, false);

    let app_ev = app.clone();
    win.on_window_event(move |event| {
        if let WindowEvent::Destroyed = event {
            app_ev
                .state::<AppState>()
                .cancel_streams_in_scope(StreamScope::AskAi);
        }
    });

    let _ = win.show();
    let _ = win.set_focus();
    Ok(())
}

async fn present_quick_ask_ai_window(
    app: AppHandle,
    session: AskAiSessionState,
    dark: bool,
    pinned: bool,
    cursor: Option<(i32, i32)>,
) -> Result<(), String> {
    if let Some(formal) = app.get_webview_window("ask-ai") {
        let _ = formal.emit("ask-ai-history-updated", ());
    }

    let build_guard = app
        .state::<AppState>()
        .window_build_lock
        .clone()
        .lock_owned()
        .await;
    if let Some(w) = app.get_webview_window("quick-ask-ai") {
        apply_window_chrome(&w, dark, true);
        let _ = w.set_always_on_top(pinned);
        if !pinned {
            if let Some((cx, cy)) = cursor {
                let scale = monitor_scale_at_point(cx, cy);
                let pw = (580.0 * scale).round() as i32;
                let ph = (560.0 * scale).round() as i32;
                let (px, py) = clamp_window_near_cursor(cx, cy, pw, ph);
                let _ = w.set_position(PhysicalPosition::new(px, py));
            }
        }
        *app.state::<AppState>().quick_ask_ai_opened_at.lock() = Some(Instant::now());
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        let _ = w.emit("quick-ask-ai-session-update", &session);
        return Ok(());
    }

    let win = WebviewWindowBuilder::new(
        &app,
        "quick-ask-ai",
        WebviewUrl::App("index.html?win=quick-ask-ai".into()),
    )
    .title("Snaplex — 快速问 AI")
    .decorations(false)
    .shadow(true)
    .background_color(window_bg_color(dark))
    .inner_size(580.0, 560.0)
    .min_inner_size(420.0, 380.0)
    .resizable(true)
    .always_on_top(pinned)
    .visible(false)
    .build()
    .map_err(|e| e.to_string())?;
    drop(build_guard);
    apply_window_chrome(&win, dark, true);

    #[cfg(windows)]
    {
        install_card_deactivate_guard_on_main_thread(
            &app,
            &win,
            "quick-ask-ai",
            StreamScope::QuickAskAi,
        )
        .await;
    }

    let app_ev = app.clone();
    win.on_window_event(move |event| match event {
        #[cfg(not(windows))]
        WindowEvent::Focused(false) => {
            schedule_floating_card_deactivate_check(
                app_ev.clone(),
                "quick-ask-ai",
                StreamScope::QuickAskAi,
            );
        }
        WindowEvent::Destroyed => {
            app_ev
                .state::<AppState>()
                .cancel_streams_in_scope(StreamScope::QuickAskAi);
        }
        _ => {}
    });

    if let Some((cx, cy)) = cursor {
        let scale = monitor_scale_at_point(cx, cy);
        let pw = (580.0 * scale).round() as i32;
        let ph = (560.0 * scale).round() as i32;
        let (px, py) = clamp_window_near_cursor(cx, cy, pw, ph);
        let _ = win.set_position(PhysicalPosition::new(px, py));
    } else {
        let _ = win.center();
    }
    *app.state::<AppState>().quick_ask_ai_opened_at.lock() = Some(Instant::now());
    let _ = win.show();
    let _ = win.set_focus();
    Ok(())
}

/// Open or focus the compact frameless Quick AI floating window (`label: "quick-ask-ai"`)
/// triggered from selection or screenshot flows. Shows only the active session and offers a
/// titlebar button to promote the session into the formal AI session window.
pub async fn open_quick_ask_ai_window(
    app: AppHandle,
    payload: TextPayload,
    cursor: Option<(i32, i32)>,
) -> Result<(), String> {
    let (session, dark, pinned) = {
        let state = app.state::<AppState>();
        let is_pinned = state.is_window_pinned("quick-ask-ai");
        let sess = state.start_selection_ask_ai_session(payload, is_pinned);
        *state.quick_ask_ai_opened_at.lock() = Some(Instant::now());
        (sess, state.resolved_dark_mode(), is_pinned)
    };
    present_quick_ask_ai_window(app, session, dark, pinned, cursor).await
}

/// Open or focus the compact frameless Quick AI floating window with an attached screenshot image.
pub async fn open_quick_ask_ai_window_with_image(
    app: AppHandle,
    image_data_url: String,
    cursor: Option<(i32, i32)>,
) -> Result<(), String> {
    let (session, dark, pinned) = {
        let state = app.state::<AppState>();
        let is_pinned = state.is_window_pinned("quick-ask-ai");
        let sess = state.start_image_ask_ai_session(image_data_url, "屏幕截图".into(), is_pinned);
        *state.quick_ask_ai_opened_at.lock() = Some(Instant::now());
        (sess, state.resolved_dark_mode(), is_pinned)
    };
    present_quick_ask_ai_window(app, session, dark, pinned, cursor).await
}

/// Promote a Quick AI session into the formal AI session window and close the floating quick card.
pub async fn promote_quick_ask_to_formal_window(
    app: AppHandle,
    session_id: Option<String>,
) -> Result<(), String> {
    let target_session = {
        let state = app.state::<AppState>();
        let tid = session_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| state.quick_ask_ai_session_id.lock().clone());
        if let Some(id) = tid {
            match state.switch_ask_ai_session_state(&id, false) {
                Ok(s) => Some(s),
                Err(_) => state.get_session_by_id_or_active(Some(&id)),
            }
        } else {
            state.ask_ai_session.lock().clone()
        }
    };

    app.state::<AppState>()
        .cancel_streams_in_scope(StreamScope::QuickAskAi);
    if let Some(quick) = app.get_webview_window("quick-ask-ai") {
        let _ = quick.close();
    }

    open_ask_ai_window(app.clone(), None, None).await?;
    if let Some(formal) = app.get_webview_window("ask-ai") {
        if let Some(ref sess) = target_session {
            let _ = formal.emit("ask-ai-session-update", sess);
        }
        let _ = formal.emit("ask-ai-history-updated", ());
    }
    Ok(())
}

struct OverlayCaptureGuard<'a>(&'a AtomicBool);
impl Drop for OverlayCaptureGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

pub async fn start_screenshot_overlay_impl(
    app: AppHandle,
    mode: &str,
) -> Result<FrameMetadata, String> {
    let t_ov = Instant::now();
    let state = app.state::<AppState>();
    if state.is_shutting_down() {
        return Err("application is shutting down".into());
    }

    // Prevent concurrent hotkey double-trigger from racing on the single overlay instance
    if state
        .overlay_capturing
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        if let Some(active) = state.active_overlay.lock().as_ref() {
            if let Some(frame) = state.frames.get(&active.frame_id) {
                return Ok(frame.metadata());
            }
        }
        return Err("screenshot capture already in progress".into());
    }
    let _capture_guard = OverlayCaptureGuard(&state.overlay_capturing);

    if let Some(mon) = state.selection_monitor.lock().as_ref() {
        mon.set_paused(true);
    }

    // Hide our own floating UI & any active overlay BEFORE capturing the desktop
    // so neither the ActionBar nor a previous dimmed overlay ever leaks into the new screenshot.
    let mut hid_any_ui = false;
    if let Some(bar) = state.native_bar.lock().as_ref() {
        if bar.is_visible() {
            hid_any_ui = true;
        }
        bar.hide();
    }
    if let Some(toast) = state.native_toast.lock().as_ref() {
        if toast.is_visible() {
            hid_any_ui = true;
        }
        toast.hide();
    }
    #[cfg(windows)]
    if let Some(ov) = state.native_overlay.lock().as_ref() {
        if ov.is_visible() {
            hid_any_ui = true;
        }
        ov.hide();
    }
    if let Some(wb) = app.get_webview_window("action-bar") {
        if wb.is_visible().unwrap_or(false) {
            hid_any_ui = true;
        }
        let _ = wb.hide();
    }
    if let Some(prev) = state.active_overlay.lock().take() {
        state.frames.remove(&prev.frame_id);
        hid_any_ui = true;
    }
    if let Some(existing) = app.get_webview_window("overlay") {
        hid_any_ui = true;
        let _ = existing.destroy();
    }
    if hid_any_ui {
        // Let DWM finish removing hidden/destroyed Snaplex windows before desktop capture
        tokio::time::sleep(Duration::from_millis(45)).await;
    }

    let frame =
        match tokio::task::spawn_blocking(snaplex_core::capture::capture_virtual_desktop).await {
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
    let frame_arc = state.frames.insert(frame);
    *state.active_overlay.lock() = Some(ActiveOverlayState {
        frame_id: frame_id.clone(),
        #[cfg(not(windows))]
        bounds: meta.bounds,
        #[cfg(not(windows))]
        cloaked: false,
        #[cfg(not(windows))]
        revealed: false,
    });

    // Windows: display immediately with pure-Rust Win32 NativeOverlay (zero WebView2 / zero hang / zero black flash)
    #[cfg(windows)]
    {
        let ov_mode = OverlayMode::from_str_lossy(mode);
        let showed = {
            let guard = state.native_overlay.lock();
            if let Some(ov) = guard.as_ref() {
                ov.show(frame_arc, ov_mode);
                true
            } else {
                false
            }
        };
        if showed {
            tracing::info!(
                mode,
                frame_id = %frame_id,
                capture_backend = %meta.capture_backend,
                capture_ms = meta.capture_ms,
                total_ms = t_ov.elapsed().as_millis() as u64,
                "native screenshot overlay shown"
            );

            // Pre-warm the RapidOCR worker subprocess while the user drags the selection
            // (adds 0 ms to overlay appearance).
            let should_warmup = {
                let cfg = state.config.lock();
                cfg.screenshot.ocr_engine == OcrEngineMode::RapidOcr
                    && (ov_mode != OverlayMode::Translate
                        || cfg.screenshot.translate_engine == ScreenshotTranslateEngine::OcrLlm)
            };
            if should_warmup && !state.ocr_worker.is_running() {
                let worker = state.ocr_worker.clone();
                let model_dir = state.ocr_model_dir.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = tokio::task::spawn_blocking(move || {
                        let cfg = RapidOcrModelConfig::from_dir(&model_dir);
                        if cfg.validate_files().is_ok() {
                            let _ = worker.warmup(cfg);
                        }
                    })
                    .await;
                });
            }

            return Ok(meta);
        }
        close_overlay_and_resume(&app, &state);
        Err("native screenshot overlay unavailable".into())
    }

    #[cfg(not(windows))]
    {
        let _ = frame_arc;
        let _ = t_ov;
        let url = WebviewUrl::App(
            format!("index.html?win=overlay&frameId={frame_id}&mode={mode}").into(),
        );
        let build_guard = state.window_build_lock.clone().lock_owned().await;
        let win = WebviewWindowBuilder::new(&app, "overlay", url)
            .title("Snaplex Capture Overlay")
            .decorations(false)
            .shadow(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .resizable(false)
            .focused(false)
            .visible(false)
            .build()
            .map_err(|e| {
                close_overlay_and_resume(&app, &state);
                e.to_string()
            })?;
        drop(build_guard);

        let app_destroy = app.clone();
        let frame_id_destroy = frame_id.clone();
        win.on_window_event(move |event| {
            if let WindowEvent::Destroyed = event {
                let st = app_destroy.state::<AppState>();
                st.frames.remove(&frame_id_destroy);
                let should_resume = {
                    let mut guard = st.active_overlay.lock();
                    if guard
                        .as_ref()
                        .map(|a| a.frame_id == frame_id_destroy)
                        .unwrap_or(false)
                    {
                        *guard = None;
                        true
                    } else {
                        false
                    }
                };
                if should_resume {
                    st.resume_selection_monitor();
                }
            }
        });

        let _ = win.set_position(tauri::PhysicalPosition::new(meta.bounds.x, meta.bounds.y));
        let _ = win.set_size(tauri::PhysicalSize::new(
            meta.bounds.width,
            meta.bounds.height,
        ));

        let app_fallback = app.clone();
        let frame_id_fallback = frame_id.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(3000)).await;
            if reveal_overlay_impl(&app_fallback, &frame_id_fallback) {
                tracing::warn!(
                    frame_id = %frame_id_fallback,
                    "overlay reveal fallback timer fired after 3000ms"
                );
            }
        });

        Ok(meta)
    }
}
