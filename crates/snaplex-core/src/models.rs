use serde::{Deserialize, Serialize};

/// Unified text payload decoupled from input source (PRD §1.2).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TextPayload {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surrounding_sentence: Option<String>,
    pub source_app: String,
    pub source_type: SourceType,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SourceType {
    Selection,
    ScreenshotOcr,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SelectionMethod {
    Uia,
    ClipboardFallback,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectionEvent {
    pub payload: TextPayload,
    pub method: SelectionMethod,
    pub cursor_x: i32,
    pub cursor_y: i32,
    pub elapsed_ms: u64,
    pub clipboard_kept: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ActionBarAction {
    Copy,
    Translate,
    Intensive,
    AskAi,
    Search,
}

impl ActionBarAction {
    pub const ALL: [ActionBarAction; 5] = [
        ActionBarAction::Copy,
        ActionBarAction::Translate,
        ActionBarAction::Intensive,
        ActionBarAction::AskAi,
        ActionBarAction::Search,
    ];

    pub fn label_zh(self) -> &'static str {
        match self {
            ActionBarAction::Copy => "复制",
            ActionBarAction::Translate => "翻译",
            ActionBarAction::Intensive => "精翻",
            ActionBarAction::AskAi => "问AI",
            ActionBarAction::Search => "搜索",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplayInfo {
    pub id: String,
    pub device_name: String,
    pub adapter_name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub work_x: i32,
    pub work_y: i32,
    pub work_width: u32,
    pub work_height: u32,
    pub dpi_x: u32,
    pub dpi_y: u32,
    pub scale_factor: f32,
    pub is_primary: bool,
    pub is_virtual: bool,
    pub virtual_reason: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VirtualDesktopBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PhysicalRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameMetadata {
    pub id: String,
    pub bounds: VirtualDesktopBounds,
    pub width: u32,
    pub height: u32,
    pub primary_scale: f32,
    pub capture_backend: String,
    pub capture_ms: u64,
    pub byte_len: usize,
    pub displays: Vec<DisplayInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrTextBlock {
    pub text: String,
    pub score: f32,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrOutput {
    pub raw_text: String,
    pub merged_text: String,
    pub blocks: Vec<OcrTextBlock>,
    pub elapsed_ms: u64,
    pub engine: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessMemoryStats {
    pub working_set_bytes: u64,
    pub private_usage_bytes: u64,
}

impl ProcessMemoryStats {
    pub fn working_set_mb(&self) -> f64 {
        self.working_set_bytes as f64 / (1024.0 * 1024.0)
    }

    pub fn private_usage_mb(&self) -> f64 {
        self.private_usage_bytes as f64 / (1024.0 * 1024.0)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SnaplexError {
    #[error("platform operation failed: {0}")]
    Platform(String),
    #[error("capture failed: {0}")]
    Capture(String),
    #[error("clipboard error: {0}")]
    Clipboard(String),
    #[error("selection error: {0}")]
    Selection(String),
    #[error("ocr error: {0}")]
    Ocr(String),
    #[error("ai error: {0}")]
    Ai(String),
    #[error("storage error: {0}")]
    Storage(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("not found: {0}")]
    NotFound(String),
}

pub type Result<T> = std::result::Result<T, SnaplexError>;
