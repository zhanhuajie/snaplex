use base64::Engine as _;
use parking_lot::{Condvar, Mutex};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use snaplex_core::action_bar::{
    apply_dwm_window_theme, attach_outside_deactivate_guard, clamp_window_near_cursor,
    is_hwnd_or_owned_foreground, monitor_scale_at_point, NativeActionBar, NativeToast,
};
#[cfg(not(any(windows, target_os = "macos")))]
use snaplex_core::action_bar::reveal_overlay_window;
#[cfg(any(windows, target_os = "macos"))]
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
#[cfg(not(any(windows, target_os = "macos")))]
use snaplex_core::models::VirtualDesktopBounds;
use snaplex_core::ocr::worker::OcrWorkerClient;
use snaplex_core::ocr::{trim_process_working_set, RapidOcrModelConfig};
use snaplex_core::selection::{SelectionMonitor, SelectionTrace};
use snaplex_core::storage::{
    atomic_write_file, default_data_dir, resolve_theme_is_dark, AppConfig, ConfigStore,
    IntensiveCache, OcrEngineMode, ScreenshotTranslateEngine, SecretVault,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
    Background,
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
const MAX_DELETED_SESSION_TOMBSTONES: usize = 256;
const SESSION_IMAGES_DIR: &str = "session_images";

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

/// Lightweight sidebar summary for Ask AI history IPC (omits multi-MB screenshots and full Markdown turns).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AskAiSessionSummary {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub preview: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_app: Option<String>,
    pub turn_count: usize,
    pub has_image: bool,
    pub updated_at: i64,
}

fn truncate_preview_line(raw: &str, max_chars: usize) -> String {
    let Some(first_line) = raw.lines().map(str::trim).find(|l| !l.is_empty()) else {
        return String::new();
    };
    let mut chars = first_line.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

impl AskAiSessionSummary {
    pub fn from_session(s: &AskAiSessionState, has_offloaded_image: bool) -> Self {
        let has_image = has_offloaded_image
            || s.image_data_url
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty())
                .is_some()
            || s.turns
                .iter()
                .any(|t| t.images.iter().any(|u| !u.trim().is_empty()));

        let title = s
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_string);

        let preview = if let Some(first_user) = s
            .turns
            .iter()
            .find(|t| t.role == "user" && !t.content.trim().is_empty())
        {
            truncate_preview_line(&first_user.content, 34)
        } else if let Some(sel) = s
            .selected_text
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            format!("引用: {}", truncate_preview_line(sel, 28))
        } else if has_image {
            "截图提问".to_string()
        } else {
            "新会话".to_string()
        };

        let source_app = s
            .source_app
            .as_deref()
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .map(str::to_string);

        Self {
            session_id: s.session_id.clone(),
            title,
            preview,
            source_app,
            turn_count: s.turns.len(),
            has_image,
            updated_at: s.updated_at,
        }
    }
}

const MAX_IMAGES_PER_TURN: usize = 8;

fn session_has_content(s: &AskAiSessionState) -> bool {
    s.turns
        .iter()
        .any(|t| !t.content.trim().is_empty() || t.images.iter().any(|u| !u.trim().is_empty()))
}

fn session_has_content_with_refs(s: &AskAiSessionState, refs: Option<&SessionImageRefs>) -> bool {
    session_has_content(s) || refs.map(|r| r.has_turn_images()).unwrap_or(false)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionImageRef {
    pub filename: String,
    pub url_hash: Option<[u8; 32]>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionImageRefs {
    pub header_image: Option<SessionImageRef>,
    /// Offloaded image refs aligned by turn index (`turn_images[i]` corresponds to `turns[i].images`).
    pub turn_images: Vec<Vec<SessionImageRef>>,
}

impl SessionImageRefs {
    pub fn has_turn_images(&self) -> bool {
        self.turn_images.iter().any(|imgs| !imgs.is_empty())
    }

    pub fn has_any_image(&self) -> bool {
        self.header_image.is_some() || self.has_turn_images()
    }

    pub fn is_empty(&self) -> bool {
        !self.has_any_image()
    }

    pub fn collect_filenames(&self, out: &mut HashSet<String>) {
        if let Some(ref h) = self.header_image {
            out.insert(h.filename.clone());
        }
        for turn_imgs in &self.turn_images {
            for r in turn_imgs {
                out.insert(r.filename.clone());
            }
        }
    }
}

struct SessionHydrationPlan {
    session_id: String,
    header_file: Option<String>,
    turn_files: Vec<(usize, Vec<String>)>,
}

impl SessionHydrationPlan {
    fn is_empty(&self) -> bool {
        self.header_file.is_none() && self.turn_files.is_empty()
    }
}

struct LoadedImageBlob {
    filename: String,
    url: String,
    hash: [u8; 32],
}

struct LoadedHydration {
    session_id: String,
    header: Option<LoadedImageBlob>,
    turns: Vec<(usize, Vec<LoadedImageBlob>)>,
}

fn collect_hydration_plan(
    sess: &AskAiSessionState,
    refs: Option<&SessionImageRefs>,
) -> SessionHydrationPlan {
    let mut header_file = None;
    let mut turn_files = Vec::new();
    if let Some(r) = refs {
        if sess.image_data_url.is_none() {
            header_file = r.header_image.as_ref().map(|h| h.filename.clone());
        }
        for (idx, turn_refs) in r.turn_images.iter().enumerate() {
            if turn_refs.is_empty() {
                continue;
            }
            let needs_hydrate = sess
                .turns
                .get(idx)
                .map(|t| t.images.is_empty())
                .unwrap_or(false);
            if needs_hydrate {
                let files: Vec<String> = turn_refs.iter().map(|ir| ir.filename.clone()).collect();
                turn_files.push((idx, files));
            }
        }
    }
    SessionHydrationPlan {
        session_id: sess.session_id.clone(),
        header_file,
        turn_files,
    }
}

fn load_hydration_plan(data_dir: &std::path::Path, plan: SessionHydrationPlan) -> LoadedHydration {
    let header = plan.header_file.and_then(|filename| {
        let url = load_session_image_blob(data_dir, &filename)?;
        let hash = sha256_bytes(url.as_bytes());
        Some(LoadedImageBlob {
            filename,
            url,
            hash,
        })
    });
    let mut turns = Vec::new();
    for (idx, fnames) in plan.turn_files {
        let mut loaded_imgs = Vec::new();
        for filename in fnames {
            if let Some(url) = load_session_image_blob(data_dir, &filename) {
                let hash = sha256_bytes(url.as_bytes());
                loaded_imgs.push(LoadedImageBlob {
                    filename,
                    url,
                    hash,
                });
            }
        }
        if !loaded_imgs.is_empty() {
            turns.push((idx, loaded_imgs));
        }
    }
    LoadedHydration {
        session_id: plan.session_id,
        header,
        turns,
    }
}

fn apply_hydration_to_session(
    sess: &mut AskAiSessionState,
    active: &mut Option<AskAiSessionState>,
    refs: &mut HashMap<String, SessionImageRefs>,
    loaded: LoadedHydration,
) {
    if sess.session_id != loaded.session_id {
        return;
    }
    let Some(entry) = refs.get_mut(&loaded.session_id) else {
        return;
    };

    if let Some(blob) = loaded.header {
        let matches = entry
            .header_image
            .as_ref()
            .map(|r| r.filename == blob.filename)
            .unwrap_or(false);
        if matches {
            if let Some(h) = entry.header_image.as_mut() {
                h.url_hash = Some(blob.hash);
            }
            if sess.image_data_url.is_none() {
                sess.image_data_url = Some(blob.url.clone());
            }
            if let Some(cur) = active
                .as_mut()
                .filter(|s| s.session_id == loaded.session_id && s.image_data_url.is_none())
            {
                cur.image_data_url = Some(blob.url);
            }
        }
    }

    for (idx, loaded_imgs) in loaded.turns {
        let Some(turn_ref_slot) = entry.turn_images.get_mut(idx) else {
            continue;
        };
        let matches = turn_ref_slot.len() == loaded_imgs.len()
            && turn_ref_slot
                .iter()
                .zip(loaded_imgs.iter())
                .all(|(r, blob)| r.filename == blob.filename);
        if !matches {
            continue;
        }
        let mut urls = Vec::with_capacity(loaded_imgs.len());
        for (slot, blob) in turn_ref_slot.iter_mut().zip(loaded_imgs) {
            slot.url_hash = Some(blob.hash);
            urls.push(blob.url);
        }
        if let Some(turn) = sess.turns.get_mut(idx).filter(|t| t.images.is_empty()) {
            turn.images = urls.clone();
        }
        if let Some(cur) = active.as_mut().filter(|s| s.session_id == loaded.session_id) {
            if let Some(turn) = cur.turns.get_mut(idx).filter(|t| t.images.is_empty()) {
                turn.images = urls;
            }
        }
    }
}

fn sha256_bytes(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().into()
}

fn hex_lower_prefix(bytes: &[u8], max_bytes: usize) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let take = bytes.len().min(max_bytes);
    let mut out = String::with_capacity(take * 2);
    for &b in &bytes[..take] {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn is_safe_session_image_filename(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('.')
        && !name.contains("..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
}

fn parse_base64_image_data_url(data_url: &str) -> Option<(&'static str, Vec<u8>)> {
    let trimmed = data_url.trim();
    let rest = trimmed.strip_prefix("data:")?;
    let (meta, payload) = rest.split_once(',')?;
    let mime = meta.strip_suffix(";base64")?.trim().to_ascii_lowercase();
    let ext = match mime.as_str() {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/bmp" => "bmp",
        _ => return None,
    };
    let clean_b64: String = payload.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(clean_b64.as_bytes())
        .ok()?;
    if bytes.is_empty() {
        return None;
    }
    Some((ext, bytes))
}

fn save_session_image_blob(data_dir: &std::path::Path, data_url: &str) -> Result<String, String> {
    let trimmed = data_url.trim();
    if trimmed.is_empty() {
        return Err("empty image data url".into());
    }
    let (ext, payload_bytes) = match parse_base64_image_data_url(trimmed) {
        Some((ext, bytes)) => (ext, bytes),
        None => ("dataurl", trimmed.as_bytes().to_vec()),
    };

    let mut hasher = Sha256::new();
    hasher.update(ext.as_bytes());
    hasher.update(b":");
    hasher.update(&payload_bytes);
    let digest = hasher.finalize();
    let filename = format!("img_{}.{ext}", hex_lower_prefix(&digest, 16));

    let images_dir = data_dir.join(SESSION_IMAGES_DIR);
    let target = images_dir.join(&filename);
    if !target.exists() {
        atomic_write_file(&target, &payload_bytes).map_err(|e| e.to_string())?;
    }
    Ok(filename)
}

fn load_session_image_blob(data_dir: &std::path::Path, filename: &str) -> Option<String> {
    if !is_safe_session_image_filename(filename) {
        return None;
    }
    let path = data_dir.join(SESSION_IMAGES_DIR).join(filename);
    let bytes = std::fs::read(&path).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some(format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&bytes)
        )),
        "jpg" | "jpeg" => Some(format!(
            "data:image/jpeg;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&bytes)
        )),
        "webp" => Some(format!(
            "data:image/webp;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&bytes)
        )),
        "gif" => Some(format!(
            "data:image/gif;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&bytes)
        )),
        "bmp" => Some(format!(
            "data:image/bmp;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&bytes)
        )),
        "dataurl" => String::from_utf8(bytes)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        _ => None,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct AskAiTurnDisk {
    pub role: String,
    pub content: String,
    /// Legacy inline base64 image data URLs (migrated to `image_files` on load/save).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
    /// Content-addressed filenames inside `data_dir/session_images/`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub image_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<WebSearchSource>,
}

impl AskAiTurnDisk {
    fn has_content(&self) -> bool {
        !self.content.trim().is_empty() || !self.images.is_empty() || !self.image_files.is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct AskAiSessionDisk {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_text: Option<String>,
    /// Legacy inline base64 data URL (migrated to `image_file` on load/save).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_data_url: Option<String>,
    /// Content-addressed filename inside `data_dir/session_images/`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub turns: Vec<AskAiTurnDisk>,
    pub pinned: bool,
    #[serde(default)]
    pub updated_at: i64,
}

impl AskAiSessionDisk {
    fn has_content(&self) -> bool {
        self.turns.iter().any(|t| t.has_content())
    }

    fn into_state(self, image_data_url: Option<String>, turns: Vec<AskAiTurn>) -> AskAiSessionState {
        AskAiSessionState {
            session_id: self.session_id,
            selected_text: self.selected_text,
            image_data_url,
            source_app: self.source_app,
            title: self.title,
            turns,
            pinned: self.pinned,
            updated_at: self.updated_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct AskAiSessionsDisk {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    active: Option<AskAiSessionDisk>,
    #[serde(default)]
    history: Vec<AskAiSessionDisk>,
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
    #[cfg(not(any(windows, target_os = "macos")))]
    pub bounds: VirtualDesktopBounds,
    #[cfg(not(any(windows, target_os = "macos")))]
    pub cloaked: bool,
    #[cfg(not(any(windows, target_os = "macos")))]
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
    #[cfg(any(windows, target_os = "macos"))]
    pub native_overlay: Mutex<Option<NativeOverlay>>,
    pub window_build_lock: Arc<tokio::sync::Mutex<()>>,
    pub last_selection: Mutex<Option<SelectionEvent>>,
    pub ocr_worker: Arc<OcrWorkerClient>,
    pub ocr_model_dir: PathBuf,
    pub watchdog_stop: Arc<(Mutex<bool>, Condvar)>,
    pub watchdog_handle: Mutex<Option<std::thread::JoinHandle<()>>>,
    pub config_store: ConfigStore,
    pub config_save_lock: Mutex<()>,
    pub config: Mutex<AppConfig>,
    pub vault: Mutex<SecretVault>,
    pub cache: Mutex<IntensiveCache>,
    pub model_catalog: Mutex<ModelCatalog>,
    pub active_streams: Mutex<HashMap<String, (u64, StreamScope, CancellationToken)>>,
    pub next_stream_id: AtomicU64,
    pub pending_card_task: Mutex<Option<ResultCardInitPayload>>,
    pub ask_ai_session: Mutex<Option<AskAiSessionState>>,
    pub ask_ai_history: Mutex<Vec<AskAiSessionState>>,
    pub ask_ai_image_refs: Mutex<HashMap<String, SessionImageRefs>>,
    pub deleted_ask_ai_session_ids: Mutex<VecDeque<String>>,
    pub ask_ai_persist_lock: Mutex<()>,
    pub ask_ai_title_inflight: Mutex<HashSet<String>>,
    pub result_card_pinned: AtomicBool,
    pub ask_ai_pinned: AtomicBool,
    pub quick_ask_ai_pinned: AtomicBool,
    pub result_card_opened_at: Mutex<Option<Instant>>,
    pub ask_ai_opened_at: Mutex<Option<Instant>>,
    pub quick_ask_ai_opened_at: Mutex<Option<Instant>>,
    pub quick_ask_ai_session_id: Mutex<Option<String>>,
    pub pending_ask_ai_question: Mutex<Option<(String, String)>>,
    pub recent_source_apps: Mutex<Vec<String>>,
    pub selection_traces: Mutex<Vec<SelectionTrace>>,
    pub last_ocr_crop_vlm_fallback: Mutex<Option<String>>,
    pub registered_hotkeys: Mutex<Vec<String>>,
    pub hotkey_conflicts: Mutex<Vec<HotkeyConflict>>,
    pub hotkey_recording: AtomicBool,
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
        let mut loaded_image_refs: HashMap<String, SessionImageRefs> = HashMap::new();
        let mut needs_session_migration = false;
        let (loaded_active, loaded_history) = std::fs::read_to_string(&sessions_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<AskAiSessionsDisk>(&raw).ok())
            .map(|disk| {
                let active_state = disk.active.map(|mut d| {
                    let mut sess_refs = SessionImageRefs::default();
                    let inline_img = d
                        .image_data_url
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    let img_url = if let Some(inline) = inline_img {
                        needs_session_migration = true;
                        Some(inline)
                    } else if let Some(fname) = d
                        .image_file
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| is_safe_session_image_filename(s))
                    {
                        if let Some(loaded) = load_session_image_blob(&data_dir, fname) {
                            let url_hash = Some(sha256_bytes(loaded.as_bytes()));
                            sess_refs.header_image = Some(SessionImageRef {
                                filename: fname.to_string(),
                                url_hash,
                            });
                            Some(loaded)
                        } else {
                            None
                        }
                    } else {
                        None
                    };

                    let mut turns_out = Vec::with_capacity(d.turns.len());
                    let mut turn_refs_all = Vec::with_capacity(d.turns.len());
                    for t in std::mem::take(&mut d.turns) {
                        let inline_turn_imgs: Vec<String> = t
                            .images
                            .into_iter()
                            .map(|u| u.trim().to_string())
                            .filter(|u| !u.is_empty())
                            .take(MAX_IMAGES_PER_TURN)
                            .collect();
                        let mut this_turn_refs = Vec::new();
                        let turn_images = if !inline_turn_imgs.is_empty() {
                            needs_session_migration = true;
                            inline_turn_imgs
                        } else {
                            let mut hydrated = Vec::new();
                            for fname in t
                                .image_files
                                .iter()
                                .map(|s| s.trim())
                                .filter(|s| is_safe_session_image_filename(s))
                            {
                                if let Some(loaded) = load_session_image_blob(&data_dir, fname) {
                                    let url_hash = Some(sha256_bytes(loaded.as_bytes()));
                                    this_turn_refs.push(SessionImageRef {
                                        filename: fname.to_string(),
                                        url_hash,
                                    });
                                    hydrated.push(loaded);
                                }
                            }
                            hydrated
                        };
                        turn_refs_all.push(this_turn_refs);
                        turns_out.push(AskAiTurn {
                            role: t.role,
                            content: t.content,
                            images: turn_images,
                            sources: t.sources,
                        });
                    }
                    sess_refs.turn_images = turn_refs_all;
                    if sess_refs.has_any_image() {
                        loaded_image_refs.insert(d.session_id.clone(), sess_refs);
                    }
                    d.into_state(img_url, turns_out)
                });

                let mut raw_hist = disk.history;
                let before_len = raw_hist.len();
                raw_hist.retain(|d| d.has_content());
                if raw_hist.len() > MAX_ASK_AI_HISTORY {
                    raw_hist.truncate(MAX_ASK_AI_HISTORY);
                    needs_session_migration = true;
                } else if raw_hist.len() != before_len {
                    needs_session_migration = true;
                }

                let hist_states: Vec<AskAiSessionState> = raw_hist
                    .into_iter()
                    .map(|mut d| {
                        let mut sess_refs = SessionImageRefs::default();
                        let inline_img = d
                            .image_data_url
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                        let img_url = if let Some(inline) = inline_img {
                            // Keep inline temporarily so `persist_ask_ai_sessions()` migrates it to disk and evicts from RAM.
                            needs_session_migration = true;
                            Some(inline)
                        } else {
                            if let Some(fname) = d
                                .image_file
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| is_safe_session_image_filename(s))
                            {
                                let path = data_dir.join(SESSION_IMAGES_DIR).join(fname);
                                if path.is_file() {
                                    sess_refs.header_image = Some(SessionImageRef {
                                        filename: fname.to_string(),
                                        url_hash: None,
                                    });
                                }
                            }
                            None
                        };

                        let mut turns_out = Vec::with_capacity(d.turns.len());
                        let mut turn_refs_all = Vec::with_capacity(d.turns.len());
                        for t in std::mem::take(&mut d.turns) {
                            let inline_turn_imgs: Vec<String> = t
                                .images
                                .into_iter()
                                .map(|u| u.trim().to_string())
                                .filter(|u| !u.is_empty())
                                .take(MAX_IMAGES_PER_TURN)
                                .collect();
                            let mut this_turn_refs = Vec::new();
                            let turn_images = if !inline_turn_imgs.is_empty() {
                                needs_session_migration = true;
                                inline_turn_imgs
                            } else {
                                for fname in t
                                    .image_files
                                    .iter()
                                    .map(|s| s.trim())
                                    .filter(|s| is_safe_session_image_filename(s))
                                {
                                    let path = data_dir.join(SESSION_IMAGES_DIR).join(fname);
                                    if path.is_file() {
                                        this_turn_refs.push(SessionImageRef {
                                            filename: fname.to_string(),
                                            url_hash: None,
                                        });
                                    }
                                }
                                Vec::new()
                            };
                            turn_refs_all.push(this_turn_refs);
                            turns_out.push(AskAiTurn {
                                role: t.role,
                                content: t.content,
                                images: turn_images,
                                sources: t.sources,
                            });
                        }
                        sess_refs.turn_images = turn_refs_all;
                        if sess_refs.has_any_image() {
                            loaded_image_refs.insert(d.session_id.clone(), sess_refs);
                        }
                        d.into_state(img_url, turns_out)
                    })
                    .collect();

                (active_state, hist_states)
            })
            .unwrap_or((None, Vec::new()));

        let state = Self {
            data_dir,
            frames,
            selection_monitor: Mutex::new(None),
            user_selection_paused: AtomicBool::new(false),
            native_bar: Mutex::new(None),
            native_toast: Mutex::new(None),
            #[cfg(any(windows, target_os = "macos"))]
            native_overlay: Mutex::new(None),
            window_build_lock: Arc::new(tokio::sync::Mutex::new(())),
            last_selection: Mutex::new(None),
            ocr_worker,
            ocr_model_dir,
            watchdog_stop,
            watchdog_handle: Mutex::new(None),
            config_store,
            config_save_lock: Mutex::new(()),
            config: Mutex::new(config),
            vault: Mutex::new(vault),
            cache: Mutex::new(cache),
            model_catalog: Mutex::new(model_catalog),
            active_streams: Mutex::new(HashMap::new()),
            next_stream_id: AtomicU64::new(1),
            pending_card_task: Mutex::new(None),
            ask_ai_session: Mutex::new(loaded_active),
            ask_ai_history: Mutex::new(loaded_history),
            ask_ai_image_refs: Mutex::new(loaded_image_refs),
            deleted_ask_ai_session_ids: Mutex::new(VecDeque::new()),
            ask_ai_persist_lock: Mutex::new(()),
            ask_ai_title_inflight: Mutex::new(HashSet::new()),
            result_card_pinned: AtomicBool::new(false),
            ask_ai_pinned: AtomicBool::new(false),
            quick_ask_ai_pinned: AtomicBool::new(false),
            result_card_opened_at: Mutex::new(None),
            ask_ai_opened_at: Mutex::new(None),
            quick_ask_ai_opened_at: Mutex::new(None),
            quick_ask_ai_session_id: Mutex::new(None),
            pending_ask_ai_question: Mutex::new(None),
            recent_source_apps: Mutex::new(Vec::new()),
            selection_traces: Mutex::new(Vec::new()),
            last_ocr_crop_vlm_fallback: Mutex::new(None),
            registered_hotkeys: Mutex::new(Vec::new()),
            hotkey_conflicts: Mutex::new(Vec::new()),
            hotkey_recording: AtomicBool::new(false),
            tray_items: Mutex::new(None),
            active_overlay: Mutex::new(None),
            overlay_capturing: AtomicBool::new(false),
        };
        if needs_session_migration {
            state.persist_ask_ai_sessions();
        }
        state
    }

    pub fn is_shutting_down(&self) -> bool {
        *self.watchdog_stop.0.lock()
    }

    pub fn resolved_dark_mode(&self) -> bool {
        let theme = self.config.lock().general.theme.clone();
        resolve_theme_is_dark(&theme)
    }

    pub fn has_any_usable_provider(&self) -> bool {
        let cfg = self.config.lock().clone();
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

    /// Persist Ask AI sessions to `ask_ai_sessions.json`, offloading screenshot `imageDataUrl`
    /// and per-turn `images` blobs into `data_dir/session_images/`, evicting offloaded images from
    /// archived in-memory history entries, and cleaning up orphaned image files.
    /// Lock order is strictly `ask_ai_persist_lock` -> `ask_ai_session` -> `ask_ai_history` -> `ask_ai_image_refs`.
    pub fn persist_ask_ai_sessions(&self) {
        let _persist_guard = self.ask_ai_persist_lock.lock();
        let (active, mut history, image_refs_snapshot) = {
            let active = self.ask_ai_session.lock();
            let history = self.ask_ai_history.lock();
            let image_refs = self.ask_ai_image_refs.lock();
            (active.clone(), history.clone(), image_refs.clone())
        };
        history.retain(|s| session_has_content_with_refs(s, image_refs_snapshot.get(&s.session_id)));
        if history.len() > MAX_ASK_AI_HISTORY {
            history.truncate(MAX_ASK_AI_HISTORY);
        }

        let mut newly_offloaded_headers: Vec<(String, SessionImageRef, String)> = Vec::new();
        let mut newly_offloaded_turns: Vec<(String, usize, Vec<SessionImageRef>, Vec<String>)> =
            Vec::new();
        let mut live_files: HashSet<String> = HashSet::new();
        let images_dir = self.data_dir.join(SESSION_IMAGES_DIR);

        let mut to_disk = |s: AskAiSessionState| -> AskAiSessionDisk {
            let sid = s.session_id.clone();
            let existing_sess_refs = image_refs_snapshot.get(&sid);

            let inline_img = s
                .image_data_url
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty())
                .map(str::to_string);

            let (disk_inline, disk_file) = if let Some(url) = inline_img {
                let url_hash = sha256_bytes(url.as_bytes());
                let cached_existing = existing_sess_refs
                    .and_then(|r| r.header_image.as_ref())
                    .filter(|r| {
                        r.url_hash == Some(url_hash)
                            && is_safe_session_image_filename(&r.filename)
                            && images_dir.join(&r.filename).is_file()
                    })
                    .map(|r| r.filename.clone());

                if let Some(fname) = cached_existing {
                    live_files.insert(fname.clone());
                    newly_offloaded_headers.push((
                        sid.clone(),
                        SessionImageRef {
                            filename: fname.clone(),
                            url_hash: Some(url_hash),
                        },
                        url,
                    ));
                    (None, Some(fname))
                } else {
                    match save_session_image_blob(&self.data_dir, &url) {
                        Ok(fname) => {
                            live_files.insert(fname.clone());
                            newly_offloaded_headers.push((
                                sid.clone(),
                                SessionImageRef {
                                    filename: fname.clone(),
                                    url_hash: Some(url_hash),
                                },
                                url,
                            ));
                            (None, Some(fname))
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "failed to offload session image; keeping inline fallback");
                            (Some(url), None)
                        }
                    }
                }
            } else if let Some(existing_header) =
                existing_sess_refs.and_then(|r| r.header_image.as_ref())
            {
                if is_safe_session_image_filename(&existing_header.filename) {
                    live_files.insert(existing_header.filename.clone());
                    (None, Some(existing_header.filename.clone()))
                } else {
                    (None, None)
                }
            } else {
                (None, None)
            };

            let mut disk_turns = Vec::with_capacity(s.turns.len());
            for (idx, t) in s.turns.into_iter().enumerate() {
                let inline_turn_imgs: Vec<String> = t
                    .images
                    .into_iter()
                    .map(|u| u.trim().to_string())
                    .filter(|u| !u.is_empty())
                    .take(MAX_IMAGES_PER_TURN)
                    .collect();
                let existing_turn_refs = existing_sess_refs
                    .and_then(|r| r.turn_images.get(idx))
                    .map(|v| v.as_slice());

                let (disk_turn_inline, disk_turn_files) = if !inline_turn_imgs.is_empty() {
                    let mut offloaded_refs = Vec::with_capacity(inline_turn_imgs.len());
                    let mut offloaded_files = Vec::with_capacity(inline_turn_imgs.len());
                    let mut all_offloaded = true;
                    for (img_i, url) in inline_turn_imgs.iter().enumerate() {
                        let url_hash = sha256_bytes(url.as_bytes());
                        let cached_fname = existing_turn_refs
                            .and_then(|refs| refs.get(img_i))
                            .filter(|r| {
                                r.url_hash == Some(url_hash)
                                    && is_safe_session_image_filename(&r.filename)
                                    && images_dir.join(&r.filename).is_file()
                            })
                            .map(|r| r.filename.clone());
                        let fname_res = match cached_fname {
                            Some(f) => Ok(f),
                            None => save_session_image_blob(&self.data_dir, url),
                        };
                        match fname_res {
                            Ok(fname) => {
                                live_files.insert(fname.clone());
                                offloaded_files.push(fname.clone());
                                offloaded_refs.push(SessionImageRef {
                                    filename: fname,
                                    url_hash: Some(url_hash),
                                });
                            }
                            Err(e) => {
                                tracing::warn!(error = %e, "failed to offload turn image; keeping inline fallback");
                                all_offloaded = false;
                                break;
                            }
                        }
                    }
                    if all_offloaded {
                        newly_offloaded_turns.push((
                            sid.clone(),
                            idx,
                            offloaded_refs,
                            inline_turn_imgs,
                        ));
                        (Vec::new(), offloaded_files)
                    } else {
                        (inline_turn_imgs, Vec::new())
                    }
                } else if let Some(refs) = existing_turn_refs.filter(|v| !v.is_empty()) {
                    let mut kept_files = Vec::with_capacity(refs.len());
                    for r in refs {
                        if is_safe_session_image_filename(&r.filename) {
                            live_files.insert(r.filename.clone());
                            kept_files.push(r.filename.clone());
                        }
                    }
                    (Vec::new(), kept_files)
                } else {
                    (Vec::new(), Vec::new())
                };

                disk_turns.push(AskAiTurnDisk {
                    role: t.role,
                    content: t.content,
                    images: disk_turn_inline,
                    image_files: disk_turn_files,
                    sources: t.sources,
                });
            }

            AskAiSessionDisk {
                session_id: s.session_id,
                selected_text: s.selected_text,
                image_data_url: disk_inline,
                image_file: disk_file,
                source_app: s.source_app,
                title: s.title,
                turns: disk_turns,
                pinned: s.pinned,
                updated_at: s.updated_at,
            }
        };

        let disk = AskAiSessionsDisk {
            active: active.map(&mut to_disk),
            history: history.into_iter().map(&mut to_disk).collect(),
        };

        let Ok(json) = serde_json::to_string_pretty(&disk) else {
            return;
        };
        let path = self.data_dir.join("ask_ai_sessions.json");
        if let Err(e) = atomic_write_file(&path, json.as_bytes()) {
            tracing::warn!(error = %e, "failed to persist ask_ai_sessions.json");
            return;
        }

        // Sync confirmed offloaded refs, safely evict archived history image blobs from RAM
        // ONLY when their inline URL(s) still match the confirmed offloaded payload,
        // prune stale session refs, and collect any concurrently added refs before GC.
        {
            let active = self.ask_ai_session.lock();
            let mut hist = self.ask_ai_history.lock();
            let mut refs = self.ask_ai_image_refs.lock();

            let mut live_ids: HashSet<String> = HashSet::new();
            if let Some(cur) = active.as_ref() {
                live_ids.insert(cur.session_id.clone());
            }
            for item in hist.iter() {
                live_ids.insert(item.session_id.clone());
            }

            for (sid, img_ref, orig_url) in newly_offloaded_headers {
                if let Some(cur) = active.as_ref().filter(|s| s.session_id == sid) {
                    if cur.image_data_url.as_deref().map(str::trim) == Some(orig_url.as_str()) {
                        refs.entry(sid).or_default().header_image = Some(img_ref);
                    }
                } else if let Some(archived) = hist.iter_mut().find(|s| s.session_id == sid) {
                    if archived.image_data_url.as_deref().map(str::trim) == Some(orig_url.as_str())
                    {
                        refs.entry(sid).or_default().header_image = Some(img_ref);
                        archived.image_data_url = None;
                    }
                }
            }

            for (sid, turn_idx, img_refs, orig_urls) in newly_offloaded_turns {
                let matches_urls = |turn: &AskAiTurn| {
                    let cur_trimmed: Vec<&str> = turn
                        .images
                        .iter()
                        .map(|u| u.trim())
                        .filter(|u| !u.is_empty())
                        .collect();
                    cur_trimmed.len() == orig_urls.len()
                        && cur_trimmed
                            .iter()
                            .zip(orig_urls.iter())
                            .all(|(a, b)| *a == b.as_str())
                };
                if let Some(cur) = active.as_ref().filter(|s| s.session_id == sid) {
                    if let Some(turn) = cur.turns.get(turn_idx) {
                        if matches_urls(turn) {
                            let slot = refs.entry(sid).or_default();
                            if slot.turn_images.len() <= turn_idx {
                                slot.turn_images.resize_with(turn_idx + 1, Vec::new);
                            }
                            slot.turn_images[turn_idx] = img_refs;
                        }
                    }
                } else if let Some(archived) = hist.iter_mut().find(|s| s.session_id == sid) {
                    if let Some(turn) = archived.turns.get_mut(turn_idx) {
                        if matches_urls(turn) {
                            let slot = refs.entry(sid).or_default();
                            if slot.turn_images.len() <= turn_idx {
                                slot.turn_images.resize_with(turn_idx + 1, Vec::new);
                            }
                            slot.turn_images[turn_idx] = img_refs;
                            turn.images.clear();
                        }
                    }
                }
            }

            refs.retain(|sid, r| live_ids.contains(sid) && !r.is_empty());
            for img_refs in refs.values() {
                img_refs.collect_filenames(&mut live_files);
            }
        }

        // Clean up orphaned image files under `data_dir/session_images/`
        if let Ok(entries) = std::fs::read_dir(&images_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if !p.is_file() {
                    continue;
                }
                let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if name.starts_with('.') {
                    continue;
                }
                if !live_files.contains(name) {
                    let _ = std::fs::remove_file(&p);
                }
            }
        }
    }

    fn archive_session_into_history(
        hist: &mut Vec<AskAiSessionState>,
        refs: &HashMap<String, SessionImageRefs>,
        mut session: AskAiSessionState,
    ) {
        if !session_has_content_with_refs(&session, refs.get(&session.session_id)) {
            return;
        }
        if session.updated_at == 0 {
            session.updated_at = now_unix_secs();
        }
        if let Some(pos) = hist.iter().position(|s| s.session_id == session.session_id) {
            hist.remove(pos);
        }
        hist.insert(0, session);
        if hist.len() > MAX_ASK_AI_HISTORY {
            hist.truncate(MAX_ASK_AI_HISTORY);
        }
    }

    #[cfg(test)]
    pub fn archive_ask_ai_session(&self, session: AskAiSessionState) {
        let refs_snap = self.ask_ai_image_refs.lock().clone();
        if !session_has_content_with_refs(&session, refs_snap.get(&session.session_id)) {
            return;
        }
        {
            let mut hist = self.ask_ai_history.lock();
            let refs = self.ask_ai_image_refs.lock();
            Self::archive_session_into_history(&mut hist, &refs, session);
        }
        self.persist_ask_ai_sessions();
    }

    /// Persist updates to the active Ask AI session while preserving authoritative window pin state
    /// and preventing stale async saves from a previous session from clobbering a newly switched one.
    /// Lock order is strictly `ask_ai_session` -> `ask_ai_history` -> `ask_ai_image_refs`.
    pub fn save_ask_ai_session_state(&self, mut session: AskAiSessionState) {
        let pinned = self.is_window_pinned("ask-ai");
        session.pinned = pinned;
        session.updated_at = now_unix_secs();
        session.image_data_url = session
            .image_data_url
            .take()
            .map(|u| u.trim().to_string())
            .filter(|u| !u.is_empty());
        for t in &mut session.turns {
            t.images = std::mem::take(&mut t.images)
                .into_iter()
                .map(|u| u.trim().to_string())
                .filter(|u| !u.is_empty())
                .take(MAX_IMAGES_PER_TURN)
                .collect();
        }
        let incoming_img_hash = session
            .image_data_url
            .as_deref()
            .map(|u| sha256_bytes(u.as_bytes()));
        let incoming_turn_hashes: Vec<Vec<[u8; 32]>> = session
            .turns
            .iter()
            .map(|t| t.images.iter().map(|u| sha256_bytes(u.as_bytes())).collect())
            .collect();

        let sync_image_refs = |refs: &mut HashMap<String, SessionImageRefs>, sid: &str| {
            let Some(entry) = refs.get_mut(sid) else {
                return;
            };
            match incoming_img_hash {
                None => entry.header_image = None,
                Some(hash) => {
                    if entry.header_image.as_ref().and_then(|r| r.url_hash) != Some(hash) {
                        entry.header_image = None;
                    }
                }
            }
            if entry.turn_images.len() > incoming_turn_hashes.len() {
                entry.turn_images.truncate(incoming_turn_hashes.len());
            }
            for (idx, turn_hashes) in incoming_turn_hashes.iter().enumerate() {
                if let Some(slot) = entry.turn_images.get_mut(idx) {
                    let matches = slot.len() == turn_hashes.len()
                        && slot
                            .iter()
                            .zip(turn_hashes.iter())
                            .all(|(r, h)| r.url_hash == Some(*h));
                    if !matches {
                        slot.clear();
                    }
                }
            }
            if entry.is_empty() {
                refs.remove(sid);
            }
        };
        let incoming_has_title = session
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_some();

        {
            let mut active = self.ask_ai_session.lock();
            if self
                .deleted_ask_ai_session_ids
                .lock()
                .iter()
                .any(|id| id == &session.session_id)
            {
                return;
            }
            if let Some(cur) = active.as_ref() {
                if !cur.session_id.is_empty() && cur.session_id != session.session_id {
                    let mut hist = self.ask_ai_history.lock();
                    sync_image_refs(&mut self.ask_ai_image_refs.lock(), &session.session_id);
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
                    } else if session_has_content(&session) {
                        hist.insert(0, session);
                        if hist.len() > MAX_ASK_AI_HISTORY {
                            hist.truncate(MAX_ASK_AI_HISTORY);
                        }
                    }
                    drop(hist);
                    drop(active);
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
            sync_image_refs(&mut self.ask_ai_image_refs.lock(), &session.session_id);
            *active = Some(session);
        }
        self.persist_ask_ai_sessions();
    }

    /// Mark a titleless session as having title generation in-flight.
    /// Lock order is strictly `ask_ai_session` -> `ask_ai_history` (released before `ask_ai_title_inflight`).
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

        let already_titled = {
            let active = self.ask_ai_session.lock();
            if let Some(cur) = active.as_ref().filter(|s| s.session_id == sid) {
                has_title(cur)
            } else {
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

    /// Persist a generated title onto either the active session or an archived history session atomically.
    pub fn set_ask_ai_session_title(&self, session_id: &str, title: String) -> bool {
        let sid = session_id.trim();
        let trimmed = title.trim();
        if sid.is_empty() || trimmed.is_empty() {
            return false;
        }
        let updated = {
            let mut active = self.ask_ai_session.lock();
            if let Some(cur) = active.as_mut().filter(|s| s.session_id == sid) {
                cur.title = Some(trimmed.to_string());
                true
            } else {
                let mut hist = self.ask_ai_history.lock();
                if let Some(archived) = hist.iter_mut().find(|s| s.session_id == sid) {
                    archived.title = Some(trimmed.to_string());
                    true
                } else {
                    false
                }
            }
        };
        if updated {
            self.persist_ask_ai_sessions();
        }
        updated
    }

    /// Switch the active Ask AI session to an archived history entry atomically, archiving the current
    /// non-empty session, hydrating any offloaded screenshot/turn image blobs without TOCTOU races,
    /// and syncing both `AppState` and the returned session to `actual_pinned`.
    /// Lock order is strictly `ask_ai_session` -> `ask_ai_history` -> `ask_ai_image_refs`.
    pub fn switch_ask_ai_session_state(
        &self,
        session_id: &str,
        actual_pinned: bool,
    ) -> Result<AskAiSessionState, String> {
        let (mut chosen, plan) = {
            let mut active = self.ask_ai_session.lock();
            if let Some(cur) = active.as_mut() {
                if cur.session_id == session_id {
                    self.ask_ai_pinned.store(actual_pinned, Ordering::SeqCst);
                    cur.pinned = actual_pinned;
                    let refs = self.ask_ai_image_refs.lock();
                    let plan = collect_hydration_plan(cur, refs.get(session_id));
                    (cur.clone(), plan)
                } else {
                    let mut hist = self.ask_ai_history.lock();
                    let refs = self.ask_ai_image_refs.lock();
                    let Some(pos) = hist.iter().position(|s| s.session_id == session_id) else {
                        return Err("未找到指定历史会话".into());
                    };
                    let mut chosen = hist.remove(pos);
                    if let Some(prev) = active.take() {
                        Self::archive_session_into_history(&mut hist, &refs, prev);
                    }
                    self.ask_ai_pinned.store(actual_pinned, Ordering::SeqCst);
                    chosen.pinned = actual_pinned;
                    let plan = collect_hydration_plan(&chosen, refs.get(&chosen.session_id));
                    *active = Some(chosen.clone());
                    (chosen, plan)
                }
            } else {
                let mut hist = self.ask_ai_history.lock();
                let refs = self.ask_ai_image_refs.lock();
                let Some(pos) = hist.iter().position(|s| s.session_id == session_id) else {
                    return Err("未找到指定历史会话".into());
                };
                let mut chosen = hist.remove(pos);
                self.ask_ai_pinned.store(actual_pinned, Ordering::SeqCst);
                chosen.pinned = actual_pinned;
                let plan = collect_hydration_plan(&chosen, refs.get(&chosen.session_id));
                *active = Some(chosen.clone());
                (chosen, plan)
            }
        };

        if !plan.is_empty() {
            let loaded = load_hydration_plan(&self.data_dir, plan);
            let mut active = self.ask_ai_session.lock();
            let mut refs = self.ask_ai_image_refs.lock();
            apply_hydration_to_session(&mut chosen, &mut active, &mut refs, loaded);
        }

        self.persist_ask_ai_sessions();
        Ok(chosen)
    }

    /// Create a brand-new empty Ask AI session atomically, archiving the current non-empty session first.
    pub fn create_new_ask_ai_session_state(&self, actual_pinned: bool) -> AskAiSessionState {
        self.cancel_streams_in_scope(StreamScope::AskAi);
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
        {
            let mut active = self.ask_ai_session.lock();
            if let Some(prev) = active.take() {
                let mut hist = self.ask_ai_history.lock();
                let refs = self.ask_ai_image_refs.lock();
                Self::archive_session_into_history(&mut hist, &refs, prev);
            }
            self.ask_ai_pinned.store(actual_pinned, Ordering::SeqCst);
            *active = Some(next.clone());
        }
        self.persist_ask_ai_sessions();
        next
    }

    pub fn set_pending_ask_ai_question(&self, session_id: String, question: Option<String>) {
        let cleaned = question
            .map(|q| q.trim().to_string())
            .filter(|q| !q.is_empty());
        let mut guard = self.pending_ask_ai_question.lock();
        *guard = cleaned.map(|q| (session_id, q));
    }

    pub fn take_pending_ask_ai_question(&self, session_id: &str) -> Option<String> {
        let tid = session_id.trim();
        if tid.is_empty() {
            return None;
        }
        let mut guard = self.pending_ask_ai_question.lock();
        if guard.as_ref().is_some_and(|(sid, _)| sid == tid) {
            guard.take().map(|(_, q)| q)
        } else {
            None
        }
    }

    /// Start a new Ask AI session with optional quoted text/surrounding context, image, seeded turns,
    /// and a one-shot pending follow-up question, atomically with a single disk flush.
    pub fn start_contextual_ask_ai_session(
        &self,
        payload: Option<TextPayload>,
        image_data_url: Option<String>,
        initial_turns: Vec<AskAiTurn>,
        initial_question: Option<String>,
        target_scope: StreamScope,
        pinned: bool,
    ) -> AskAiSessionState {
        self.cancel_streams_in_scope(target_scope);
        let cleaned_turns: Vec<AskAiTurn> = initial_turns
            .into_iter()
            .filter(|t| !t.content.trim().is_empty() || t.images.iter().any(|u| !u.trim().is_empty()))
            .collect();
        let selected_text = {
            let raw_text = payload
                .as_ref()
                .map(|p| p.text.trim().to_string())
                .filter(|s| !s.is_empty());
            if cleaned_turns.is_empty() {
                let surrounding = payload
                    .as_ref()
                    .and_then(|p| p.surrounding_sentence.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                match (raw_text, surrounding) {
                    (Some(text), Some(ctx)) if ctx != text => {
                        Some(format!("{text}\n\n所在句语境：{ctx}"))
                    }
                    (Some(text), _) => Some(text),
                    (None, Some(ctx)) => Some(ctx.to_string()),
                    (None, None) => None,
                }
            } else {
                raw_text
            }
        };
        let cleaned_image = image_data_url
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let source_app = payload
            .as_ref()
            .map(|p| p.source_app.trim().to_string())
            .filter(|s| !s.is_empty());
        let next = AskAiSessionState {
            session_id: uuid::Uuid::new_v4().to_string(),
            selected_text,
            image_data_url: cleaned_image,
            source_app,
            title: None,
            turns: cleaned_turns,
            pinned,
            updated_at: now_unix_secs(),
        };
        {
            let mut active = self.ask_ai_session.lock();
            if let Some(prev) = active.take() {
                let mut hist = self.ask_ai_history.lock();
                let refs = self.ask_ai_image_refs.lock();
                Self::archive_session_into_history(&mut hist, &refs, prev);
            }
            *active = Some(next.clone());
        }
        if target_scope == StreamScope::QuickAskAi {
            *self.quick_ask_ai_session_id.lock() = Some(next.session_id.clone());
        }
        self.set_pending_ask_ai_question(next.session_id.clone(), initial_question);
        self.persist_ask_ai_sessions();
        next
    }

    /// Start a new Ask AI session from a selection / screenshot payload atomically with a single disk flush.
    pub fn start_selection_ask_ai_session(
        &self,
        payload: TextPayload,
        pinned: bool,
    ) -> AskAiSessionState {
        self.start_contextual_ask_ai_session(
            Some(payload),
            None,
            Vec::new(),
            None,
            StreamScope::QuickAskAi,
            pinned,
        )
    }

    /// Start a new Ask AI session with an attached screenshot image atomically with a single disk flush.
    pub fn start_image_ask_ai_session(
        &self,
        image_data_url: String,
        source_app: String,
        pinned: bool,
    ) -> AskAiSessionState {
        self.cancel_streams_in_scope(StreamScope::QuickAskAi);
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
        {
            let mut active = self.ask_ai_session.lock();
            if let Some(prev) = active.take() {
                let mut hist = self.ask_ai_history.lock();
                let refs = self.ask_ai_image_refs.lock();
                Self::archive_session_into_history(&mut hist, &refs, prev);
            }
            *active = Some(next.clone());
        }
        *self.quick_ask_ai_session_id.lock() = Some(next.session_id.clone());
        self.persist_ask_ai_sessions();
        next
    }

    /// Lookup a session by ID across active session and history atomically, falling back to active session,
    /// hydrating any offloaded screenshot/turn image blobs from disk when needed.
    pub fn get_session_by_id_or_active(&self, session_id: Option<&str>) -> Option<AskAiSessionState> {
        let (mut found, plan) = {
            let active = self.ask_ai_session.lock();
            let hist = self.ask_ai_history.lock();
            let refs = self.ask_ai_image_refs.lock();
            let target = if let Some(target_id) = session_id.map(str::trim).filter(|s| !s.is_empty())
            {
                if let Some(cur) = active.as_ref().filter(|s| s.session_id == target_id) {
                    Some(cur.clone())
                } else {
                    hist.iter().find(|s| s.session_id == target_id).cloned()
                }
                .or_else(|| active.clone())
            } else {
                active.clone()
            };
            let sess = target?;
            let plan = collect_hydration_plan(&sess, refs.get(&sess.session_id));
            (sess, plan)
        };
        if !plan.is_empty() {
            let loaded = load_hydration_plan(&self.data_dir, plan);
            let mut active = self.ask_ai_session.lock();
            let mut refs = self.ask_ai_image_refs.lock();
            apply_hydration_to_session(&mut found, &mut active, &mut refs, loaded);
        }
        Some(found)
    }

    /// Return lightweight summaries of all non-empty sessions (active + archived history) atomically,
    /// deduplicated by `session_id`, without cloning full Markdown turns or screenshot data URLs.
    pub fn get_ask_ai_history_summaries(&self) -> Vec<AskAiSessionSummary> {
        let active = self.ask_ai_session.lock();
        let history = self.ask_ai_history.lock();
        let image_refs = self.ask_ai_image_refs.lock();
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        if let Some(act) = active.as_ref() {
            let r = image_refs.get(&act.session_id);
            if session_has_content_with_refs(act, r) && seen.insert(act.session_id.clone()) {
                out.push(AskAiSessionSummary::from_session(
                    act,
                    r.map(|ir| ir.has_any_image()).unwrap_or(false),
                ));
            }
        }
        for item in history.iter() {
            let r = image_refs.get(&item.session_id);
            if session_has_content_with_refs(item, r) && seen.insert(item.session_id.clone()) {
                out.push(AskAiSessionSummary::from_session(
                    item,
                    r.map(|ir| ir.has_any_image()).unwrap_or(false),
                ));
            }
        }
        out
    }

    /// Return all non-empty sessions (active + archived history) atomically, deduplicated by `session_id`.
    #[cfg(test)]
    pub fn get_all_ask_ai_sessions(&self) -> Vec<AskAiSessionState> {
        let (active, history, refs) = {
            let active = self.ask_ai_session.lock();
            let history = self.ask_ai_history.lock();
            let refs = self.ask_ai_image_refs.lock();
            (active.clone(), history.clone(), refs.clone())
        };
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        if let Some(act) = active {
            if session_has_content_with_refs(&act, refs.get(&act.session_id))
                && seen.insert(act.session_id.clone())
            {
                out.push(act);
            }
        }
        for item in history {
            if session_has_content_with_refs(&item, refs.get(&item.session_id))
                && seen.insert(item.session_id.clone())
            {
                out.push(item);
            }
        }
        out
    }

    /// Delete an Ask AI session (active or archived) atomically and return the resulting active session
    /// (hydrating its offloaded screenshot and per-turn images if a history entry was promoted).
    pub fn delete_ask_ai_session_state(
        &self,
        session_id: &str,
        actual_pinned: bool,
    ) -> AskAiSessionState {
        let mut cancelled_active = false;
        let (mut result, plan) = {
            let mut active = self.ask_ai_session.lock();
            let mut hist = self.ask_ai_history.lock();
            let mut refs = self.ask_ai_image_refs.lock();
            {
                let mut deleted = self.deleted_ask_ai_session_ids.lock();
                if !session_id.is_empty() && !deleted.iter().any(|id| id == session_id) {
                    if deleted.len() >= MAX_DELETED_SESSION_TOMBSTONES {
                        deleted.pop_front();
                    }
                    deleted.push_back(session_id.to_string());
                }
            }
            refs.remove(session_id);

            let is_active = active
                .as_ref()
                .map(|s| s.session_id == session_id)
                .unwrap_or(false);

            hist.retain(|s| s.session_id != session_id);
            let next_sess = if is_active {
                cancelled_active = true;
                let mut next = if !hist.is_empty() {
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
                };
                next.pinned = actual_pinned;
                self.ask_ai_pinned.store(actual_pinned, Ordering::SeqCst);
                *active = Some(next.clone());
                next
            } else if let Some(cur) = active.as_mut() {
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
            };
            let plan = collect_hydration_plan(&next_sess, refs.get(&next_sess.session_id));
            (next_sess, plan)
        };
        if !plan.is_empty() {
            let loaded = load_hydration_plan(&self.data_dir, plan);
            let mut active = self.ask_ai_session.lock();
            let mut refs = self.ask_ai_image_refs.lock();
            apply_hydration_to_session(&mut result, &mut active, &mut refs, loaded);
        }
        let mut cleared_quick = false;
        {
            let mut qid = self.quick_ask_ai_session_id.lock();
            if qid.as_deref() == Some(session_id) {
                *qid = None;
                cleared_quick = true;
            }
        }
        {
            let mut pending_q = self.pending_ask_ai_question.lock();
            if pending_q.as_ref().is_some_and(|(sid, _)| sid == session_id) {
                *pending_q = None;
            }
        }
        if !session_id.is_empty() {
            let _ = self.cancel_stream(&format!("title-gen-{session_id}"));
        }
        if cleared_quick {
            self.cancel_streams_in_scope(StreamScope::QuickAskAi);
        }
        if cancelled_active {
            self.cancel_streams_in_scope(StreamScope::AskAi);
        }
        self.persist_ask_ai_sessions();
        result
    }

    /// Cancel stale ResultCard streams and install `task` as the pending card task synchronously.
    /// Call this BEFORE spawning parallel background work (such as VLM OCR) that registers its own
    /// `StreamScope::ResultCard` stream, so presenting the card window never cancels the new stream.
    pub fn prepare_result_card_task(&self, task: &ResultCardInitPayload) {
        self.cancel_streams_in_scope(StreamScope::ResultCard);
        *self.pending_card_task.lock() = Some(task.clone());
        *self.result_card_opened_at.lock() = Some(Instant::now());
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

    #[cfg(test)]
    pub fn register_stream(&self, request_id: &str, scope: StreamScope) -> CancellationToken {
        self.register_stream_with_id(request_id, scope).1
    }

    pub fn register_stream_with_id(
        &self,
        request_id: &str,
        scope: StreamScope,
    ) -> (u64, CancellationToken) {
        let id = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
        let token = CancellationToken::new();
        if let Some((_, _, prev)) = self
            .active_streams
            .lock()
            .insert(request_id.to_string(), (id, scope, token.clone()))
        {
            prev.cancel();
        }
        (id, token)
    }

    pub fn finish_stream_with_id(&self, request_id: &str, stream_id: u64) {
        let mut map = self.active_streams.lock();
        if map
            .get(request_id)
            .map(|(id, _, _)| *id == stream_id)
            .unwrap_or(false)
        {
            map.remove(request_id);
        }
    }

    pub fn cancel_stream(&self, request_id: &str) -> bool {
        if let Some((_, _, token)) = self.active_streams.lock().remove(request_id) {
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
            .filter(|(_, (_, sc, _))| *sc == scope)
            .map(|(k, _)| k.clone())
            .collect();
        for k in keys {
            if let Some((_, _, tok)) = map.remove(&k) {
                tok.cancel();
            }
        }
    }

    pub fn cancel_all_streams(&self) {
        let mut map = self.active_streams.lock();
        for (_, (_, _, tok)) in map.drain() {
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

        #[cfg(any(windows, target_os = "macos"))]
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
    #[cfg(target_os = "macos")]
    {
        let _ = round_corners;
        let _ = win.set_theme(Some(if dark {
            tauri::Theme::Dark
        } else {
            tauri::Theme::Light
        }));
    }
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
    #[cfg(any(windows, target_os = "macos"))]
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

#[cfg(target_os = "macos")]
fn position_window_at_quartz_point(win: &WebviewWindow, lx: i32, ly: i32) {
    if let Ok(ns_win) = win.ns_window() {
        snaplex_core::macos::position_nswindow_top_left(ns_win, lx as f64, ly as f64);
    } else {
        let _ = win.set_position(tauri::LogicalPosition::new(lx as f64, ly as f64));
    }
}

#[cfg(target_os = "macos")]
fn format_tray_shortcut(shortcut: &str) -> String {
    shortcut
        .trim()
        .split('+')
        .map(|part| match part.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => "⌃",
            "alt" | "option" => "⌥",
            "shift" => "⇧",
            "super" | "meta" | "cmd" | "command" | "commandorcontrol" => "⌘",
            _ => part.trim(),
        })
        .collect::<String>()
}

#[cfg(not(target_os = "macos"))]
fn format_tray_shortcut(shortcut: &str) -> String {
    shortcut.trim().to_string()
}

pub fn sync_tray_menu_labels(app: &AppHandle) {
    let state = app.state::<AppState>();
    let paused = state.user_selection_paused.load(Ordering::Acquire);
    let hk = state.config.lock().hotkeys.clone();
    // Clone Arc-backed MenuItem handles and release `tray_items` lock BEFORE calling `.set_text()`,
    // because Tauri's `MenuItem::set_text` dispatches synchronously to the main thread (holding
    // `tray_items` across it would AB-BA deadlock against main-thread tray menu clicks).
    let items = {
        let guard = state.tray_items.lock();
        guard
            .as_ref()
            .map(|i| (i.capture.clone(), i.toggle_sel.clone(), i.restore_ai.clone()))
    };
    if let Some((capture, toggle_sel, restore_ai)) = items {
        let fmt_sc = |label: &str, sc: &str| {
            let trimmed = format_tray_shortcut(sc);
            if trimmed.is_empty() {
                label.to_string()
            } else {
                format!("{label} ({trimmed})")
            }
        };
        let _ = capture.set_text(fmt_sc("截图", &hk.screenshot));
        let _ = toggle_sel.set_text(if paused {
            "全局划词：已暂停（点击恢复）"
        } else {
            "全局划词：已开启（点击暂停）"
        });
        let _ = restore_ai.set_text(fmt_sc("打开 AI 会话", &hk.restore_ask_ai));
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
                    tracing::info!("RapidOCR worker auto-exited after idle timeout");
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
    #[cfg(target_os = "macos")]
    snaplex_core::macos::stop_hotkey_capture();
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
    #[cfg(any(windows, target_os = "macos"))]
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
#[cfg(any(windows, target_os = "macos"))]
pub fn reveal_overlay_impl(_app: &AppHandle, _frame_id: &str) -> bool {
    false
}

#[cfg(not(any(windows, target_os = "macos")))]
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
            #[cfg(target_os = "macos")]
            if w.is_focused().unwrap_or(false)
                || snaplex_core::macos::app_has_modal_or_panel_focus()
            {
                return;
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
        #[cfg(target_os = "macos")]
        snaplex_core::macos::activate_app();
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
            let app_ev = app.clone();
            w.on_window_event(move |event| {
                if matches!(event, WindowEvent::CloseRequested { .. } | WindowEvent::Destroyed) {
                    let was_rec = app_ev
                        .state::<AppState>()
                        .hotkey_recording
                        .swap(false, Ordering::SeqCst);
                    if was_rec {
                        #[cfg(target_os = "macos")]
                        snaplex_core::macos::stop_hotkey_capture();
                        let app_re = app_ev.clone();
                        tauri::async_runtime::spawn(async move {
                            let app_bg = app_re.clone();
                            if let Ok(conflicts) = tokio::task::spawn_blocking(move || {
                                let st = app_bg.state::<AppState>();
                                let _guard = st.config_save_lock.lock();
                                let conflicts = crate::register_configured_hotkeys(&app_bg);
                                *st.hotkey_conflicts.lock() = conflicts.clone();
                                conflicts
                            })
                            .await
                            {
                                let _ = app_re.emit("hotkey-conflicts-updated", &conflicts);
                            }
                        });
                    }
                }
            });
            #[cfg(target_os = "macos")]
            snaplex_core::macos::activate_app();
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

pub async fn present_result_card_window(
    app: AppHandle,
    task: ResultCardInitPayload,
    cursor: Option<(i32, i32)>,
) -> Result<(), String> {
    let (dark, pinned) = {
        let state = app.state::<AppState>();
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
                #[cfg(target_os = "macos")]
                {
                    let (lx, ly) = clamp_window_near_cursor(cx, cy, 540, 480);
                    position_window_at_quartz_point(&w, lx, ly);
                }
                #[cfg(not(target_os = "macos"))]
                {
                    let scale = monitor_scale_at_point(cx, cy);
                    let pw = (540.0 * scale).round() as i32;
                    let ph = (480.0 * scale).round() as i32;
                    let (px, py) = clamp_window_near_cursor(cx, cy, pw, ph);
                    let _ = w.set_position(PhysicalPosition::new(px, py));
                }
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
        #[cfg(target_os = "macos")]
        {
            let (lx, ly) = clamp_window_near_cursor(cx, cy, 540, 480);
            position_window_at_quartz_point(&win, lx, ly);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let scale = monitor_scale_at_point(cx, cy);
            let pw = (540.0 * scale).round() as i32;
            let ph = (480.0 * scale).round() as i32;
            let (px, py) = clamp_window_near_cursor(cx, cy, pw, ph);
            let _ = win.set_position(PhysicalPosition::new(px, py));
        }
    } else {
        let _ = win.center();
    }
    // Refresh grace timestamp right when showing (builder.build() can take 200-500ms on cold start)
    *app.state::<AppState>().result_card_opened_at.lock() = Some(Instant::now());
    let _ = win.show();
    let _ = win.set_focus();
    Ok(())
}

pub async fn open_result_card_window(
    app: AppHandle,
    task: ResultCardInitPayload,
    cursor: Option<(i32, i32)>,
) -> Result<(), String> {
    app.state::<AppState>().prepare_result_card_task(&task);
    present_result_card_window(app, task, cursor).await
}

/// Open or focus the formal decorated Ask AI session window (`label: "ask-ai"`).
/// Uses standard OS titlebar (min/max/close), no always-on-top, and no outside-click auto-close.
async fn present_formal_ask_ai_window(
    app: AppHandle,
    session: AskAiSessionState,
    dark: bool,
    is_new_session: bool,
) -> Result<(), String> {
    let build_guard = app
        .state::<AppState>()
        .window_build_lock
        .clone()
        .lock_owned()
        .await;
    if let Some(w) = app.get_webview_window("ask-ai") {
        apply_window_chrome(&w, dark, false);
        #[cfg(target_os = "macos")]
        snaplex_core::macos::activate_app();
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        if is_new_session {
            let _ = w.emit("ask-ai-session-update", &session);
            let _ = w.emit("ask-ai-history-updated", ());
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

    #[cfg(target_os = "macos")]
    snaplex_core::macos::activate_app();
    let _ = win.show();
    let _ = win.set_focus();
    Ok(())
}

pub async fn open_ask_ai_window_with_context(
    app: AppHandle,
    payload: Option<TextPayload>,
    image_data_url: Option<String>,
    initial_turns: Vec<AskAiTurn>,
    initial_question: Option<String>,
) -> Result<(), String> {
    let app_bg = app.clone();
    let (session, dark) = tokio::task::spawn_blocking(move || {
        let state = app_bg.state::<AppState>();
        let sess = state.start_contextual_ask_ai_session(
            payload,
            image_data_url,
            initial_turns,
            initial_question,
            StreamScope::AskAi,
            false,
        );
        (sess, state.resolved_dark_mode())
    })
    .await
    .map_err(|e| format!("open_ask_ai_window_with_context join error: {e}"))?;

    present_formal_ask_ai_window(app, session, dark, true).await
}

pub async fn open_ask_ai_window(
    app: AppHandle,
    new_payload: Option<TextPayload>,
    _cursor: Option<(i32, i32)>,
) -> Result<(), String> {
    let is_new_session = new_payload.is_some();
    let app_bg = app.clone();
    let (session, dark) = tokio::task::spawn_blocking(move || {
        let state = app_bg.state::<AppState>();
        let sess = if let Some(p) = new_payload {
            state.start_contextual_ask_ai_session(
                Some(p),
                None,
                Vec::new(),
                None,
                StreamScope::AskAi,
                false,
            )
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
    })
    .await
    .map_err(|e| format!("open_ask_ai_window join error: {e}"))?;

    present_formal_ask_ai_window(app, session, dark, is_new_session).await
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
                #[cfg(target_os = "macos")]
                {
                    let (lx, ly) = clamp_window_near_cursor(cx, cy, 580, 560);
                    position_window_at_quartz_point(&w, lx, ly);
                }
                #[cfg(not(target_os = "macos"))]
                {
                    let scale = monitor_scale_at_point(cx, cy);
                    let pw = (580.0 * scale).round() as i32;
                    let ph = (560.0 * scale).round() as i32;
                    let (px, py) = clamp_window_near_cursor(cx, cy, pw, ph);
                    let _ = w.set_position(PhysicalPosition::new(px, py));
                }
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
        #[cfg(target_os = "macos")]
        {
            let (lx, ly) = clamp_window_near_cursor(cx, cy, 580, 560);
            position_window_at_quartz_point(&win, lx, ly);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let scale = monitor_scale_at_point(cx, cy);
            let pw = (580.0 * scale).round() as i32;
            let ph = (560.0 * scale).round() as i32;
            let (px, py) = clamp_window_near_cursor(cx, cy, pw, ph);
            let _ = win.set_position(PhysicalPosition::new(px, py));
        }
    } else {
        let _ = win.center();
    }
    *app.state::<AppState>().quick_ask_ai_opened_at.lock() = Some(Instant::now());
    let _ = win.show();
    let _ = win.set_focus();
    Ok(())
}

pub async fn open_quick_ask_ai_window_with_context(
    app: AppHandle,
    payload: Option<TextPayload>,
    image_data_url: Option<String>,
    initial_turns: Vec<AskAiTurn>,
    initial_question: Option<String>,
    cursor: Option<(i32, i32)>,
) -> Result<(), String> {
    let app_bg = app.clone();
    let (session, dark, pinned) = tokio::task::spawn_blocking(move || {
        let state = app_bg.state::<AppState>();
        let is_pinned = state.is_window_pinned("quick-ask-ai");
        let sess = state.start_contextual_ask_ai_session(
            payload,
            image_data_url,
            initial_turns,
            initial_question,
            StreamScope::QuickAskAi,
            is_pinned,
        );
        *state.quick_ask_ai_opened_at.lock() = Some(Instant::now());
        (sess, state.resolved_dark_mode(), is_pinned)
    })
    .await
    .map_err(|e| format!("open_quick_ask_ai_window_with_context join error: {e}"))?;
    present_quick_ask_ai_window(app, session, dark, pinned, cursor).await
}

/// Open or focus the compact frameless Quick AI floating window (`label: "quick-ask-ai"`)
/// triggered from selection or screenshot flows. Shows only the active session and offers a
/// titlebar button to promote the session into the formal AI session window.
pub async fn open_quick_ask_ai_window(
    app: AppHandle,
    payload: TextPayload,
    cursor: Option<(i32, i32)>,
) -> Result<(), String> {
    let app_bg = app.clone();
    let (session, dark, pinned) = tokio::task::spawn_blocking(move || {
        let state = app_bg.state::<AppState>();
        let is_pinned = state.is_window_pinned("quick-ask-ai");
        let sess = state.start_selection_ask_ai_session(payload, is_pinned);
        *state.quick_ask_ai_opened_at.lock() = Some(Instant::now());
        (sess, state.resolved_dark_mode(), is_pinned)
    })
    .await
    .map_err(|e| format!("open_quick_ask_ai_window join error: {e}"))?;
    present_quick_ask_ai_window(app, session, dark, pinned, cursor).await
}

/// Open or focus the compact frameless Quick AI floating window with an attached screenshot image.
pub async fn open_quick_ask_ai_window_with_image(
    app: AppHandle,
    image_data_url: String,
    cursor: Option<(i32, i32)>,
) -> Result<(), String> {
    let app_bg = app.clone();
    let (session, dark, pinned) = tokio::task::spawn_blocking(move || {
        let state = app_bg.state::<AppState>();
        let is_pinned = state.is_window_pinned("quick-ask-ai");
        let sess = state.start_image_ask_ai_session(image_data_url, "屏幕截图".into(), is_pinned);
        *state.quick_ask_ai_opened_at.lock() = Some(Instant::now());
        (sess, state.resolved_dark_mode(), is_pinned)
    })
    .await
    .map_err(|e| format!("open_quick_ask_ai_window_with_image join error: {e}"))?;
    present_quick_ask_ai_window(app, session, dark, pinned, cursor).await
}

/// Promote a Quick AI session into the formal AI session window and close the floating quick card.
pub async fn promote_quick_ask_to_formal_window(
    app: AppHandle,
    session_id: Option<String>,
) -> Result<(), String> {
    let app_bg = app.clone();
    let target_session = tokio::task::spawn_blocking(move || {
        let state = app_bg.state::<AppState>();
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
            state.get_session_by_id_or_active(None)
        }
    })
    .await
    .map_err(|e| format!("promote_quick_ask_to_formal_window join error: {e}"))?;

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
    #[cfg(any(windows, target_os = "macos"))]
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
        #[cfg(not(any(windows, target_os = "macos")))]
        bounds: meta.bounds,
        #[cfg(not(any(windows, target_os = "macos")))]
        cloaked: false,
        #[cfg(not(any(windows, target_os = "macos")))]
        revealed: false,
    });

    // Windows & macOS: display immediately with pure-Rust native overlay
    #[cfg(any(windows, target_os = "macos"))]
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

    #[cfg(not(any(windows, target_os = "macos")))]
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
