//! Storage subsystem: Windows DPAPI credential vault, `config.json` store, and SQLite intensive cache.

pub mod cache;
pub mod config;
pub mod dpapi;

pub use cache::{compute_cache_key, normalize_cache_text, CacheStats, CachedIntensiveEntry, IntensiveCache};
pub use config::{
    default_quick_prompts, AppConfig, ConfigStore, FeatureBindings, GeneralConfig, HotkeyConfig,
    ModelBinding, OcrEngineMode, ProviderConfig, ProxyConfig, ProxyMode, QuickPrompt,
    ScreenshotConfig, ScreenshotTranslateEngine, SelectionConfig,
};
pub use dpapi::SecretVault;

use std::path::PathBuf;

/// Resolve Snaplex's per-user application data directory (`%APPDATA%\Snaplex` on Windows).
pub fn default_data_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("Snaplex")
}
