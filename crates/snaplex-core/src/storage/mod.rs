//! Storage subsystem scaffold (Windows DPAPI credential vault & SQLite intensive-translation cache).
//! Full persistence will be wired in MVP after Phase 0 PoCs pass.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettingsSummary {
    pub auto_popup_action_bar: bool,
    pub merge_ocr_paragraphs: bool,
    pub ocr_idle_unload_secs: u64,
    pub use_native_action_bar: bool,
}

impl Default for AppSettingsSummary {
    fn default() -> Self {
        Self {
            auto_popup_action_bar: true,
            merge_ocr_paragraphs: true,
            ocr_idle_unload_secs: 60,
            use_native_action_bar: true,
        }
    }
}
