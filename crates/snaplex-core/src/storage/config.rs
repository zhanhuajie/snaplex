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

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {
    #[default]
    Auto,
    Off,
    Minimal,
    Low,
    Medium,
    High,
    XHigh,
    Max,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ModelBinding {
    pub provider_id: String,
    pub model: String,
    pub temperature: f32,
    pub max_tokens: u32,
    pub reasoning_effort: ReasoningEffort,
}

impl Default for ModelBinding {
    fn default() -> Self {
        Self {
            provider_id: String::new(),
            model: String::new(),
            temperature: 0.2,
            max_tokens: 2048,
            reasoning_effort: ReasoningEffort::Auto,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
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
                provider_id: String::new(),
                model: String::new(),
                temperature: 0.2,
                max_tokens: 2048,
                reasoning_effort: ReasoningEffort::Auto,
            },
            intensive: ModelBinding {
                provider_id: String::new(),
                model: String::new(),
                temperature: 0.3,
                max_tokens: 4096,
                reasoning_effort: ReasoningEffort::Auto,
            },
            ask_ai: ModelBinding {
                provider_id: String::new(),
                model: String::new(),
                temperature: 0.6,
                max_tokens: 4096,
                reasoning_effort: ReasoningEffort::Auto,
            },
            vlm: ModelBinding {
                provider_id: String::new(),
                model: String::new(),
                temperature: 0.2,
                max_tokens: 2048,
                reasoning_effort: ReasoningEffort::Auto,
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
    #[serde(default)]
    pub silent_ocr: String,
    #[serde(default)]
    pub screenshot_translate: String,
    pub manual_selection: String,
    pub restore_ask_ai: String,
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            screenshot: "Ctrl+Alt+A".into(),
            silent_ocr: String::new(),
            screenshot_translate: String::new(),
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

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ImageSearchEngine {
    #[default]
    GoogleLens,
    Bing,
    Baidu,
    Yandex,
    Saucenao,
    Tineye,
    Custom,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ScreenshotConfig {
    pub ocr_engine: OcrEngineMode,
    pub merge_ocr_paragraphs: bool,
    pub ocr_idle_unload_secs: u64,
    pub translate_engine: ScreenshotTranslateEngine,
    pub target_language: String,
    #[serde(default)]
    pub image_search_engine: ImageSearchEngine,
    #[serde(default)]
    pub image_search_custom_url: String,
}

impl Default for ScreenshotConfig {
    fn default() -> Self {
        Self {
            ocr_engine: OcrEngineMode::RapidOcr,
            merge_ocr_paragraphs: true,
            ocr_idle_unload_secs: 60,
            translate_engine: ScreenshotTranslateEngine::OcrLlm,
            target_language: "zh-CN".into(),
            image_search_engine: ImageSearchEngine::GoogleLens,
            image_search_custom_url: String::new(),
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

#[cfg(test)]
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
            version: 2,
            providers: Vec::new(),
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
    /// Ensure required scalar defaults after upgrading schemas.
    /// Does NOT pre-populate unadded builtin providers.
    /// Note: `quick_prompts` is intentionally NOT refilled when empty so users can delete all presets.
    pub fn ensure_defaults(&mut self) {
        if self.general.search_url_template.trim().is_empty() {
            self.general.search_url_template = "https://www.google.com/search?q={query}".into();
        }
        if self.screenshot.target_language.trim().is_empty() {
            self.screenshot.target_language = "zh-CN".into();
        }
        if self.screenshot.ocr_idle_unload_secs == 0 {
            self.screenshot.ocr_idle_unload_secs = 60;
        } else {
            self.screenshot.ocr_idle_unload_secs = self.screenshot.ocr_idle_unload_secs.clamp(10, 600);
        }
    }

    /// Migrate legacy v1 configs that pre-populated all built-in presets:
    /// prune unconfigured built-in providers, clean up dangling bindings, sync `ask_ai`/`intensive`,
    /// and bump `version` to 2.
    pub fn migrate_v1_if_needed(&mut self, vault: &crate::storage::SecretVault) -> bool {
        if self.version >= 2 {
            return false;
        }

        let presets: std::collections::HashMap<String, crate::ai::ProviderPreset> =
            builtin_provider_presets()
                .into_iter()
                .map(|p| (p.id.clone(), p))
                .collect();

        let bound_ids: std::collections::HashSet<String> = [
            &self.bindings.translate.provider_id,
            &self.bindings.intensive.provider_id,
            &self.bindings.ask_ai.provider_id,
            &self.bindings.vlm.provider_id,
        ]
        .into_iter()
        .filter(|id| !id.trim().is_empty())
        .cloned()
        .collect();

        self.providers.retain(|p| {
            if !p.is_builtin {
                return true;
            }
            if vault.has_secret(&p.key_ref) {
                return true;
            }
            if !p.requires_api_key && bound_ids.contains(&p.id) {
                return true;
            }
            if let Some(preset) = presets.get(&p.id) {
                if p.base_url.trim() != preset.base_url || p.name.trim() != preset.name {
                    return true;
                }
            }
            false
        });

        let retained_ids: std::collections::HashSet<String> =
            self.providers.iter().map(|p| p.id.clone()).collect();
        let first_enabled = self
            .providers
            .iter()
            .find(|p| p.enabled)
            .map(|p| (p.id.clone(), p.models.first().cloned().unwrap_or_default()));
        let first_vision = self
            .providers
            .iter()
            .find(|p| p.enabled && p.supports_vision)
            .map(|p| (p.id.clone(), p.models.first().cloned().unwrap_or_default()));

        let clean_binding =
            |b: &mut ModelBinding, fallback: &Option<(String, String)>| {
                if !retained_ids.contains(&b.provider_id) {
                    if let Some((pid, model)) = fallback {
                        b.provider_id = pid.clone();
                        b.model = model.clone();
                    } else {
                        b.provider_id.clear();
                        b.model.clear();
                    }
                }
            };

        clean_binding(&mut self.bindings.translate, &first_enabled);
        clean_binding(&mut self.bindings.intensive, &first_enabled);
        clean_binding(&mut self.bindings.ask_ai, &first_enabled);
        clean_binding(&mut self.bindings.vlm, &first_vision);

        if self.bindings.ask_ai.provider_id.is_empty()
            && !self.bindings.intensive.provider_id.is_empty()
        {
            self.bindings.ask_ai = self.bindings.intensive.clone();
        } else {
            self.bindings.intensive = self.bindings.ask_ai.clone();
        }

        self.version = 2;
        true
    }

    pub fn provider(&self, provider_id: &str) -> Option<&ProviderConfig> {
        self.providers.iter().find(|p| p.id == provider_id)
    }

    /// Returns true if the user has added at least one enabled usable AI provider:
    /// either a keyless provider explicitly added by the user, or a key-requiring provider with a stored secret.
    pub fn has_any_usable_provider(&self, vault: &crate::storage::SecretVault) -> bool {
        self.providers
            .iter()
            .any(|p| p.enabled && (!p.requires_api_key || vault.has_secret(&p.key_ref)))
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
        let json = serde_json::to_string_pretty(cfg)
            .map_err(|e| SnaplexError::Storage(format!("serialize config: {e}")))?;
        crate::storage::atomic_write_file(&self.path, json.as_bytes())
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
        assert_eq!(cfg.version, 2);
        assert!(cfg.providers.is_empty());
        assert_eq!(cfg.hotkeys.screenshot, "Ctrl+Alt+A");

        cfg.providers.push(ProviderConfig {
            id: "deepseek".into(),
            name: "DeepSeek".into(),
            base_url: "https://api.deepseek.com/v1".into(),
            models: vec!["deepseek-chat".into()],
            requires_api_key: true,
            supports_vision: false,
            enabled: true,
            is_builtin: true,
            key_ref: "deepseek".into(),
        });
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

    #[test]
    fn empty_quick_prompts_are_preserved_across_save_and_reload() {
        let dir = std::env::temp_dir().join(format!("snaplex_qp_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.json");
        let store = ConfigStore::new(&cfg_path);

        let mut cfg = store.load_or_default().expect("default config");
        assert!(!cfg.quick_prompts.is_empty());
        cfg.quick_prompts.clear();
        cfg.ensure_defaults();
        assert!(cfg.quick_prompts.is_empty());

        store.save(&cfg).expect("save empty quick prompts");
        let loaded = store.load_or_default().expect("reload");
        assert!(loaded.quick_prompts.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn usable_provider_detection_distinguishes_fresh_and_configured_states() {
        let dir = std::env::temp_dir().join(format!("snaplex_up_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut vault = crate::storage::SecretVault::open(dir.join("secrets.json")).unwrap();
        let mut cfg = AppConfig::default();

        // Fresh empty v2 config -> not configured
        assert!(!cfg.has_any_usable_provider(&vault));

        // Adding keyless ollama -> usable
        cfg.providers.push(ProviderConfig {
            id: "ollama".into(),
            name: "Ollama (本地)".into(),
            base_url: "http://127.0.0.1:11434/v1".into(),
            models: vec!["qwen2.5".into()],
            requires_api_key: false,
            supports_vision: true,
            enabled: true,
            is_builtin: true,
            key_ref: "ollama".into(),
        });
        assert!(cfg.has_any_usable_provider(&vault));

        // Replace with keyed deepseek without secret -> not usable
        cfg.providers.clear();
        cfg.providers.push(ProviderConfig {
            id: "deepseek".into(),
            name: "DeepSeek".into(),
            base_url: "https://api.deepseek.com/v1".into(),
            models: vec!["deepseek-chat".into()],
            requires_api_key: true,
            supports_vision: false,
            enabled: true,
            is_builtin: true,
            key_ref: "deepseek".into(),
        });
        assert!(!cfg.has_any_usable_provider(&vault));
        vault.set_secret("deepseek", "sk-test-12345").unwrap();
        assert!(cfg.has_any_usable_provider(&vault));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn v1_config_migration_prunes_unconfigured_builtins_and_keeps_configured() {
        let dir = std::env::temp_dir().join(format!("snaplex_mig_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut vault = crate::storage::SecretVault::open(dir.join("secrets.json")).unwrap();
        vault.set_secret("opencode-go", "sk-opencode-test").unwrap();

        let mut cfg = AppConfig {
            version: 1,
            providers: default_providers_from_presets(),
            bindings: FeatureBindings {
                translate: ModelBinding {
                    provider_id: "deepseek".into(),
                    model: "deepseek-chat".into(),
                    temperature: 0.2,
                    max_tokens: 2048,
                    reasoning_effort: ReasoningEffort::Auto,
                },
                intensive: ModelBinding {
                    provider_id: "deepseek".into(),
                    model: "deepseek-chat".into(),
                    temperature: 0.3,
                    max_tokens: 4096,
                    reasoning_effort: ReasoningEffort::Auto,
                },
                ask_ai: ModelBinding {
                    provider_id: "deepseek".into(),
                    model: "deepseek-chat".into(),
                    temperature: 0.5,
                    max_tokens: 4096,
                    reasoning_effort: ReasoningEffort::Auto,
                },
                vlm: ModelBinding {
                    provider_id: "openai".into(),
                    model: "gpt-4o".into(),
                    temperature: 0.2,
                    max_tokens: 2048,
                    reasoning_effort: ReasoningEffort::Auto,
                },
            },
            ..AppConfig::default()
        };

        assert!(cfg.migrate_v1_if_needed(&vault));
        assert_eq!(cfg.version, 2);
        assert_eq!(cfg.providers.len(), 1);
        assert_eq!(cfg.providers[0].id, "opencode-go");
        assert_eq!(cfg.bindings.translate.provider_id, "opencode-go");
        assert_eq!(cfg.bindings.ask_ai.provider_id, "opencode-go");
        assert_eq!(cfg.bindings.intensive.provider_id, "opencode-go");
        assert_eq!(cfg.bindings.vlm.provider_id, "opencode-go");
        assert_eq!(cfg.bindings.translate.model, "kimi-k3");

        // Second call is a no-op
        assert!(!cfg.migrate_v1_if_needed(&vault));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_defaults_clamps_ocr_idle_unload_secs() {
        let mut cfg = AppConfig::default();
        cfg.screenshot.ocr_idle_unload_secs = 0;
        cfg.ensure_defaults();
        assert_eq!(cfg.screenshot.ocr_idle_unload_secs, 60);

        cfg.screenshot.ocr_idle_unload_secs = 3;
        cfg.ensure_defaults();
        assert_eq!(cfg.screenshot.ocr_idle_unload_secs, 10);

        cfg.screenshot.ocr_idle_unload_secs = 9999;
        cfg.ensure_defaults();
        assert_eq!(cfg.screenshot.ocr_idle_unload_secs, 600);
    }
}
