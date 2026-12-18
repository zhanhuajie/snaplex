//! Application configuration persisted to `config.json` (zero plaintext API keys).

use crate::ai::builtin_provider_presets;
use crate::models::{Result, SnaplexError};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProviderConfig {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub models: Vec<String>,
    pub requires_api_key: bool,
    pub supports_vision: bool,
    pub enabled: bool,
    pub is_builtin: bool,
    pub key_ref: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ModelBinding {
    pub provider_id: String,
    pub model: String,
    pub temperature: f32,
    pub max_tokens: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FeatureBindings {
    pub translate: ModelBinding,
    pub intensive: ModelBinding,
    pub ask_ai: ModelBinding,
    pub vlm: ModelBinding,
}

impl Default for FeatureBindings {
    fn default() -> Self {
        Self {
            translate: ModelBinding {
                provider_id: "deepseek".into(),
                model: "deepseek-chat".into(),
                temperature: 0.2,
                max_tokens: 2048,
            },
            intensive: ModelBinding {
                provider_id: "deepseek".into(),
                model: "deepseek-chat".into(),
                temperature: 0.3,
                max_tokens: 4096,
            },
            ask_ai: ModelBinding {
                provider_id: "deepseek".into(),
                model: "deepseek-chat".into(),
                temperature: 0.5,
                max_tokens: 4096,
            },
            vlm: ModelBinding {
                provider_id: "openai".into(),
                model: "gpt-4o".into(),
                temperature: 0.2,
                max_tokens: 2048,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    #[default]
    System,
    Custom,
    None,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProxyConfig {
    pub mode: ProxyMode,
    pub url: String,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            mode: ProxyMode::System,
            url: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HotkeyConfig {
    pub screenshot: String,
    pub silent_ocr: String,
    pub screenshot_translate: String,
    pub manual_selection: String,
    pub restore_ask_ai: String,
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            screenshot: "Ctrl+Alt+A".into(),
            silent_ocr: "Ctrl+Alt+O".into(),
            screenshot_translate: "Ctrl+Alt+T".into(),
            manual_selection: "Ctrl+Alt+S".into(),
            restore_ask_ai: "Ctrl+Alt+I".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SelectionConfig {
    pub auto_popup_action_bar: bool,
    pub use_native_action_bar: bool,
    pub merge_pdf_linebreaks: bool,
    pub custom_blacklist: Vec<String>,
}

impl Default for SelectionConfig {
    fn default() -> Self {
        Self {
            auto_popup_action_bar: true,
            use_native_action_bar: true,
            merge_pdf_linebreaks: false,
            custom_blacklist: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum OcrEngineMode {
    #[default]
    RapidOcr,
    Vlm,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ScreenshotTranslateEngine {
    #[default]
    OcrLlm,
    VlmDirect,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ScreenshotConfig {
    pub ocr_engine: OcrEngineMode,
    pub merge_ocr_paragraphs: bool,
    pub ocr_idle_unload_secs: u64,
    pub translate_engine: ScreenshotTranslateEngine,
    pub target_language: String,
}

impl Default for ScreenshotConfig {
    fn default() -> Self {
        Self {
            ocr_engine: OcrEngineMode::RapidOcr,
            merge_ocr_paragraphs: true,
            ocr_idle_unload_secs: 60,
            translate_engine: ScreenshotTranslateEngine::OcrLlm,
            target_language: "zh-CN".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GeneralConfig {
    pub theme: String,
    pub launch_at_startup: bool,
    pub show_toast: bool,
    pub search_url_template: String,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            theme: "system".into(),
            launch_at_startup: false,
            show_toast: true,
            search_url_template: "https://www.google.com/search?q={query}".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct QuickPrompt {
    pub id: String,
    pub label: String,
    pub prompt: String,
}

pub fn default_quick_prompts() -> Vec<QuickPrompt> {
    vec![
        QuickPrompt {
            id: "explain-concept".into(),
            label: "解释概念".into(),
            prompt: "请用清晰准确的方式解释上述选中内容的核心概念、背景与关键要点。".into(),
        },
        QuickPrompt {
            id: "plain-language".into(),
            label: "用通俗的话讲".into(),
            prompt: "请用通俗易懂的语言（必要时举一个直观例子）向初学者解释上述内容。".into(),
        },
        QuickPrompt {
            id: "summarize".into(),
            label: "总结要点".into(),
            prompt: "请提炼并分条总结上述内容的核心要点，控制在 3-5 条以内。".into(),
        },
        QuickPrompt {
            id: "explain-code".into(),
            label: "解释这段代码".into(),
            prompt: "请逐部分解释这段代码的功能、关键逻辑、边界条件及潜在注意事项。".into(),
        },
        QuickPrompt {
            id: "polish-en".into(),
            label: "英文润色".into(),
            prompt: "请将上述文本润色为更地道、自然、专业的英文表达，并简要说明改动原因。".into(),
        },
    ]
}

fn default_providers_from_presets() -> Vec<ProviderConfig> {
    builtin_provider_presets()
        .into_iter()
        .map(|p| ProviderConfig {
            key_ref: p.id.clone(),
            id: p.id,
            name: p.name,
            base_url: p.base_url,
            models: p.sample_models,
            requires_api_key: p.requires_api_key,
            supports_vision: p.supports_vision,
            enabled: true,
            is_builtin: true,
        })
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AppConfig {
    pub version: u32,
    pub providers: Vec<ProviderConfig>,
    pub bindings: FeatureBindings,
    pub proxy: ProxyConfig,
    pub hotkeys: HotkeyConfig,
    pub selection: SelectionConfig,
    pub screenshot: ScreenshotConfig,
    pub general: GeneralConfig,
    pub quick_prompts: Vec<QuickPrompt>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            version: 1,
            providers: default_providers_from_presets(),
            bindings: FeatureBindings::default(),
            proxy: ProxyConfig::default(),
            hotkeys: HotkeyConfig::default(),
            selection: SelectionConfig::default(),
            screenshot: ScreenshotConfig::default(),
            general: GeneralConfig::default(),
            quick_prompts: default_quick_prompts(),
        }
    }
}

impl AppConfig {
    /// Merge any missing built-in presets or default quick prompts after upgrading schemas.
    pub fn ensure_defaults(&mut self) {
        for preset_provider in default_providers_from_presets() {
            if !self.providers.iter().any(|p| p.id == preset_provider.id) {
                self.providers.push(preset_provider);
            }
        }
        if self.quick_prompts.is_empty() {
            self.quick_prompts = default_quick_prompts();
        }
        if self.general.search_url_template.trim().is_empty() {
            self.general.search_url_template = "https://www.google.com/search?q={query}".into();
        }
        if self.screenshot.target_language.trim().is_empty() {
            self.screenshot.target_language = "zh-CN".into();
        }
        if self.screenshot.ocr_idle_unload_secs == 0 {
            self.screenshot.ocr_idle_unload_secs = 60;
        }
    }

    pub fn provider(&self, provider_id: &str) -> Option<&ProviderConfig> {
        self.providers.iter().find(|p| p.id == provider_id)
    }
}

pub struct ConfigStore {
    path: PathBuf,
}

impl ConfigStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load_or_default(&self) -> Result<AppConfig> {
        if !self.path.exists() {
            let cfg = AppConfig::default();
            return Ok(cfg);
        }
        let raw = std::fs::read_to_string(&self.path)?;
        if raw.trim().is_empty() {
            return Ok(AppConfig::default());
        }
        let mut cfg: AppConfig = serde_json::from_str(&raw).map_err(|e| {
            SnaplexError::Storage(format!("parse config {}: {e}", self.path.display()))
        })?;
        cfg.ensure_defaults();
        Ok(cfg)
    }

    pub fn save(&self, cfg: &AppConfig) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp_path = self.path.with_extension("json.tmp");
        let json = serde_json::to_string_pretty(cfg)
            .map_err(|e| SnaplexError::Storage(format!("serialize config: {e}")))?;
        std::fs::write(&tmp_path, json)?;
        if self.path.exists() {
            let _ = std::fs::remove_file(&self.path);
        }
        std::fs::rename(&tmp_path, &self.path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_store_roundtrip_contains_no_api_key_fields() {
        let dir = std::env::temp_dir().join(format!("snaplex_cfg_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.json");
        let store = ConfigStore::new(&cfg_path);

        let mut cfg = store.load_or_default().expect("default config");
        assert!(cfg.providers.iter().any(|p| p.id == "opencode-go"));
        assert!(cfg.providers.iter().any(|p| p.id == "deepseek"));
        assert_eq!(cfg.hotkeys.screenshot, "Ctrl+Alt+A");

        cfg.selection.custom_blacklist.push("notepad++.exe".into());
        cfg.proxy = ProxyConfig {
            mode: ProxyMode::Custom,
            url: "socks5://127.0.0.1:7890".into(),
        };
        store.save(&cfg).expect("save config");

        let disk_raw = std::fs::read_to_string(&cfg_path).unwrap();
        assert!(!disk_raw.contains("apiKey"));
        assert!(!disk_raw.contains("api_key"));

        let loaded = store.load_or_default().expect("reload config");
        assert_eq!(loaded, cfg);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
