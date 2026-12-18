use serde::{Deserialize, Serialize};

/// Built-in BYOK AI provider presets locked in PRD §2.C1.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderPreset {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub sample_models: Vec<String>,
    pub requires_api_key: bool,
    pub supports_vision: bool,
}

pub fn builtin_provider_presets() -> Vec<ProviderPreset> {
    vec![
        ProviderPreset {
            id: "deepseek".into(),
            name: "DeepSeek".into(),
            base_url: "https://api.deepseek.com/v1".into(),
            sample_models: vec!["deepseek-chat".into(), "deepseek-reasoner".into()],
            requires_api_key: true,
            supports_vision: false,
        },
        ProviderPreset {
            id: "opencode-go".into(),
            name: "OpenCode Go / Zen".into(),
            base_url: "https://opencode.ai/zen/go/v1".into(),
            sample_models: vec!["kimi-k3".into(), "glm-5.3".into(), "deepseek-v4".into()],
            requires_api_key: true,
            supports_vision: true,
        },
        ProviderPreset {
            id: "openai".into(),
            name: "OpenAI".into(),
            base_url: "https://api.openai.com/v1".into(),
            sample_models: vec![
                "gpt-4.1-mini".into(),
                "gpt-4o".into(),
                "o4-mini".into(),
            ],
            requires_api_key: true,
            supports_vision: true,
        },
        ProviderPreset {
            id: "gemini".into(),
            name: "Google Gemini (OpenAI 兼容)".into(),
            base_url: "https://generativelanguage.googleapis.com/v1beta/openai".into(),
            sample_models: vec!["gemini-2.5-flash".into(), "gemini-2.5-pro".into()],
            requires_api_key: true,
            supports_vision: true,
        },
        ProviderPreset {
            id: "openrouter".into(),
            name: "OpenRouter".into(),
            base_url: "https://openrouter.ai/api/v1".into(),
            sample_models: vec!["openai/gpt-4.1-mini".into(), "google/gemini-2.5-flash".into()],
            requires_api_key: true,
            supports_vision: true,
        },
        ProviderPreset {
            id: "ollama".into(),
            name: "Ollama (本地)".into(),
            base_url: "http://127.0.0.1:11434/v1".into(),
            sample_models: vec!["qwen2.5".into(), "llama3.2-vision".into()],
            requires_api_key: false,
            supports_vision: true,
        },
    ]
}
