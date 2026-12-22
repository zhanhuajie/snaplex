pub mod catalog;
pub mod gateway;
pub mod prompts;
pub mod search;
pub mod web_search;

pub use catalog::{
    merge_capabilities, parse_models_dev_json, refresh_models_dev_catalog, ModelCapabilities,
    ModelCatalog, ModelsDevCache,
};
pub use gateway::{
    auto_model_params, build_http_client, chat_completions_url, encode_bgra_for_vlm,
    encode_bgra_to_png_bytes, fetch_provider_models, is_reasoning_model, models_url,
    parse_models_response, resolve_reasoning_param, resolve_temperature, stream_chat_completion,
    test_provider_connection, AiEndpointConfig, AiError, AiErrorKind, AutoParamScenario,
    ConnectionTestResult, FetchModelsResult, ReasoningRequestParam, RemoteModelInfo,
    SseLineParser, SseParsedEvent, StreamChunk, StreamCompletionResult,
};
pub use prompts::{
    build_ask_ai_messages, build_ask_ai_messages_with_attachments,
    build_ask_ai_messages_with_media, build_ask_ai_messages_with_search, build_intensive_messages,
    build_quick_translate_messages, build_session_title_messages, build_vlm_ocr_messages,
    build_vlm_translate_messages, build_vlm_translate_messages_with_auto, current_utc_date_ymd,
    detect_intensive_mode, is_primarily_chinese, normalize_target_language_code,
    resolve_intensive_mode, resolve_quick_translate_target_lang, sanitize_generated_title,
    AskAiTurn, ChatContent, ChatMessage,
    ContentPart, ImageUrlRef, IntensiveMode, ResolvedIntensiveMode, ToolCall, ToolCallFunction,
};
pub use web_search::{
    deepseek_native_search_tools, deepseek_tools_fetch_url, deepseek_tools_search_url,
    dsml_prefix_guard_len, execute_read_url, execute_web_search, find_dsml_start,
    format_fetch_result_for_tool, format_search_results_for_tool, is_deepseek_official_url,
    is_search_tracker_url, normalize_source_dedup_key, openai_web_search_tools,
    parse_dsml_tool_calls, strip_dsml_markup, unwrap_search_redirect_url, WebFetchResult,
    WebSearchBackend, WebSearchResultItem, WebSearchSource,
};
pub use search::{
    build_image_search_url, build_search_url, clean_search_query, open_url_in_default_browser,
    percent_encode_query, perform_reverse_image_search, upload_temp_image_for_search,
    validate_browser_url, SearchQueryResult, SearchUrlResult, DEFAULT_SEARCH_MAX_CHARS,
    DEFAULT_SEARCH_TEMPLATE,
};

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
