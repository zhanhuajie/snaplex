//! Local model capability catalog backed by `models.dev/api.json` with atomic disk caching
//! and built-in offline fallbacks for common LLM families.

use crate::ai::gateway::{build_http_client, AiError, AiErrorKind};
use crate::storage::config::ProxyConfig;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const MODELS_DEV_API_URL: &str = "https://models.dev/api.json";
pub const CATALOG_TTL_SECS: i64 = 86_400; // 24 hours

const PRIMARY_PROVIDER_KEYS: &[&str] = &[
    "opencode-go",
    "opencode",
    "deepseek",
    "openai",
    "google",
    "openrouter",
    "anthropic",
    "xai",
    "groq",
    "togetherai",
    "fireworks-ai",
    "mistral",
    "moonshotai",
    "zhipuai",
    "minimax",
    "alibaba",
    "siliconflow",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ModelCapabilities {
    pub context_window: Option<u64>,
    pub max_output_tokens: Option<u64>,
    pub reasoning: Option<bool>,
    pub reasoning_efforts: Vec<String>,
    pub reasoning_toggle: bool,
    pub supports_temperature: Option<bool>,
    pub supports_vision: Option<bool>,
    pub source: Option<String>,
}

impl ModelCapabilities {
    pub fn is_empty(&self) -> bool {
        self.context_window.is_none()
            && self.max_output_tokens.is_none()
            && self.reasoning.is_none()
            && self.reasoning_efforts.is_empty()
            && !self.reasoning_toggle
            && self.supports_temperature.is_none()
            && self.supports_vision.is_none()
    }
}

/// Merge explicit capabilities returned by a provider's own `/models` endpoint with
/// catalog metadata. Explicit provider fields take precedence; missing fields fall back to catalog.
pub fn merge_capabilities(
    provider_caps: Option<ModelCapabilities>,
    catalog_caps: Option<ModelCapabilities>,
) -> Option<ModelCapabilities> {
    match (provider_caps, catalog_caps) {
        (None, None) => None,
        (Some(p), None) => (!p.is_empty()).then_some(p),
        (None, Some(c)) => (!c.is_empty()).then_some(c),
        (Some(p), Some(c)) => {
            let reasoning_efforts = if !p.reasoning_efforts.is_empty() {
                p.reasoning_efforts
            } else {
                c.reasoning_efforts
            };
            let source = p.source.or(c.source);
            let merged = ModelCapabilities {
                context_window: p.context_window.or(c.context_window),
                max_output_tokens: p.max_output_tokens.or(c.max_output_tokens),
                reasoning: p.reasoning.or(c.reasoning),
                reasoning_efforts,
                reasoning_toggle: p.reasoning_toggle || c.reasoning_toggle,
                supports_temperature: p.supports_temperature.or(c.supports_temperature),
                supports_vision: p.supports_vision.or(c.supports_vision),
                source,
            };
            (!merged.is_empty()).then_some(merged)
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ModelsDevCache {
    pub fetched_at: i64,
    pub providers: HashMap<String, HashMap<String, ModelCapabilities>>,
    pub by_model_id: HashMap<String, ModelCapabilities>,
}

fn unix_now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn is_primary_provider(key: &str) -> bool {
    PRIMARY_PROVIDER_KEYS.contains(&key)
}

fn parse_single_model_caps(obj: &serde_json::Map<String, Value>) -> Option<ModelCapabilities> {
    let limit = obj.get("limit").and_then(Value::as_object);
    let context_window = limit
        .and_then(|l| l.get("context"))
        .and_then(Value::as_u64)
        .filter(|&v| v > 0);
    let max_output_tokens = limit
        .and_then(|l| l.get("output"))
        .and_then(Value::as_u64)
        .filter(|&v| v > 0);
    let reasoning = obj.get("reasoning").and_then(Value::as_bool);
    let supports_temperature = obj.get("temperature").and_then(Value::as_bool);

    let mut reasoning_toggle = false;
    let mut reasoning_efforts = Vec::new();
    if let Some(opts) = obj.get("reasoning_options").and_then(Value::as_array) {
        for opt in opts {
            let Some(opt_obj) = opt.as_object() else {
                continue;
            };
            match opt_obj.get("type").and_then(Value::as_str) {
                Some("toggle") => {
                    reasoning_toggle = true;
                }
                Some("effort") => {
                    if let Some(vals) = opt_obj.get("values").and_then(Value::as_array) {
                        for v in vals {
                            if let Some(s) = v.as_str() {
                                let lower = s.trim().to_ascii_lowercase();
                                if !lower.is_empty() && !reasoning_efforts.contains(&lower) {
                                    reasoning_efforts.push(lower);
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let supports_vision = obj
        .get("modalities")
        .and_then(Value::as_object)
        .and_then(|m| m.get("input"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .any(|s| s.eq_ignore_ascii_case("image"))
        })
        .and_then(|has_img| has_img.then_some(true));

    let caps = ModelCapabilities {
        context_window,
        max_output_tokens,
        reasoning,
        reasoning_efforts,
        reasoning_toggle,
        supports_temperature,
        supports_vision,
        source: Some("models_dev".into()),
    };

    (!caps.is_empty()).then_some(caps)
}

fn should_replace_global_entry(
    existing: &ModelCapabilities,
    existing_from_primary: bool,
    candidate: &ModelCapabilities,
    candidate_from_primary: bool,
) -> bool {
    if candidate_from_primary && !existing_from_primary {
        return true;
    }
    if existing_from_primary && !candidate_from_primary {
        return false;
    }
    if !candidate.reasoning_efforts.is_empty() && existing.reasoning_efforts.is_empty() {
        return true;
    }
    if candidate.reasoning_efforts.is_empty() && !existing.reasoning_efforts.is_empty() {
        return false;
    }
    let existing_score = usize::from(existing.context_window.is_some())
        + usize::from(existing.max_output_tokens.is_some())
        + usize::from(existing.reasoning.is_some())
        + usize::from(existing.reasoning_toggle)
        + usize::from(existing.supports_temperature.is_some())
        + usize::from(existing.supports_vision.is_some());
    let candidate_score = usize::from(candidate.context_window.is_some())
        + usize::from(candidate.max_output_tokens.is_some())
        + usize::from(candidate.reasoning.is_some())
        + usize::from(candidate.reasoning_toggle)
        + usize::from(candidate.supports_temperature.is_some())
        + usize::from(candidate.supports_vision.is_some());
    candidate_score > existing_score
}

/// Parse the raw JSON body from `https://models.dev/api.json` into a compact local index.
pub fn parse_models_dev_json(raw: &str) -> std::result::Result<ModelsDevCache, AiError> {
    let root: Value = serde_json::from_str(raw).map_err(|e| {
        AiError::new(
            AiErrorKind::InvalidResponse,
            format!("解析 models.dev JSON 失败: {e}"),
        )
    })?;
    let Some(root_obj) = root.as_object() else {
        return Err(AiError::new(
            AiErrorKind::InvalidResponse,
            "models.dev 返回格式异常（预期为 JSON 对象）",
        ));
    };

    let mut providers: HashMap<String, HashMap<String, ModelCapabilities>> = HashMap::new();
    let mut by_model_id: HashMap<String, (bool, ModelCapabilities)> = HashMap::new();

    for (prov_id, prov_val) in root_obj {
        let Some(models_obj) = prov_val.get("models").and_then(Value::as_object) else {
            continue;
        };
        let prov_key = prov_id.trim().to_ascii_lowercase();
        let primary = is_primary_provider(&prov_key);
        let mut prov_models: HashMap<String, ModelCapabilities> = HashMap::new();

        for (model_id, model_val) in models_obj {
            let Some(model_obj) = model_val.as_object() else {
                continue;
            };
            let Some(caps) = parse_single_model_caps(model_obj) else {
                continue;
            };
            let model_key = model_id.trim().to_ascii_lowercase();
            if model_key.is_empty() {
                continue;
            }
            if primary {
                prov_models.insert(model_key.clone(), caps.clone());
            }

            let mut global_keys = vec![model_key.as_str()];
            if let Some(suffix) = model_key.rsplit('/').next() {
                if suffix != model_key && !suffix.is_empty() {
                    global_keys.push(suffix);
                }
            }
            for gk in global_keys {
                match by_model_id.get(gk) {
                    Some((existing_primary, existing_caps)) => {
                        if should_replace_global_entry(existing_caps, *existing_primary, &caps, primary) {
                            by_model_id.insert(gk.to_string(), (primary, caps.clone()));
                        }
                    }
                    None => {
                        by_model_id.insert(gk.to_string(), (primary, caps.clone()));
                    }
                }
            }
        }

        if primary && !prov_models.is_empty() {
            providers.insert(prov_key, prov_models);
        }
    }

    Ok(ModelsDevCache {
        fetched_at: unix_now_secs(),
        providers,
        by_model_id: by_model_id.into_iter().map(|(k, (_, v))| (k, v)).collect(),
    })
}

/// Fetch and parse `https://models.dev/api.json` without holding any application locks.
pub async fn refresh_models_dev_catalog(
    proxy: &ProxyConfig,
) -> std::result::Result<ModelsDevCache, AiError> {
    let client = build_http_client(proxy, Some(Duration::from_secs(15)))?;
    let resp = client
        .get(MODELS_DEV_API_URL)
        .send()
        .await
        .map_err(|e| AiError::new(AiErrorKind::Network, format!("拉取 models.dev 失败: {e}")))?;

    let status = resp.status();
    if !status.is_success() {
        return Err(AiError::with_status(
            AiErrorKind::InvalidResponse,
            status.as_u16(),
            format!("models.dev 返回 HTTP {}", status.as_u16()),
        ));
    }

    let raw = resp
        .text()
        .await
        .map_err(|e| AiError::new(AiErrorKind::Network, format!("读取 models.dev 响应失败: {e}")))?;
    parse_models_dev_json(&raw)
}

pub fn infer_provider_keys(provider_id: &str, base_url: &str) -> Vec<&'static str> {
    let pid = provider_id.trim().to_ascii_lowercase();
    let url = base_url.trim().to_ascii_lowercase();

    if (url.contains("opencode.ai") && url.contains("/go")) || pid.starts_with("opencode-go") {
        return vec!["opencode-go", "opencode"];
    }
    if url.contains("opencode.ai") || pid.starts_with("opencode") {
        return vec!["opencode", "opencode-go"];
    }
    if url.contains("api.deepseek.com") || pid.starts_with("deepseek") {
        return vec!["deepseek"];
    }
    if url.contains("api.openai.com") || pid.starts_with("openai") {
        return vec!["openai"];
    }
    if url.contains("generativelanguage.googleapis.com") || pid.starts_with("gemini") {
        return vec!["google"];
    }
    if url.contains("openrouter.ai") || pid.starts_with("openrouter") {
        return vec!["openrouter"];
    }
    if url.contains("api.anthropic.com") || pid.starts_with("anthropic") {
        return vec!["anthropic"];
    }
    if url.contains("api.x.ai") || pid.starts_with("xai") {
        return vec!["xai"];
    }
    if url.contains("api.groq.com") || pid.starts_with("groq") {
        return vec!["groq"];
    }
    if url.contains("api.mistral.ai") || pid.starts_with("mistral") {
        return vec!["mistral"];
    }
    if url.contains("api.moonshot") || pid.starts_with("moonshot") {
        return vec!["moonshotai"];
    }
    if url.contains("open.bigmodel.cn") || pid.starts_with("zhipu") {
        return vec!["zhipuai"];
    }
    if url.contains("siliconflow") || pid.starts_with("siliconflow") {
        return vec!["siliconflow"];
    }
    Vec::new()
}

/// Built-in offline fallback capability table used when the local `models.dev` cache is empty
/// or does not contain the model.
pub fn builtin_model_capabilities(
    provider_id: &str,
    base_url: &str,
    model_id: &str,
) -> Option<ModelCapabilities> {
    let raw = model_id.trim().to_ascii_lowercase();
    if raw.is_empty() {
        return None;
    }
    let base = raw.rsplit('/').next().unwrap_or(&raw);
    let pid = provider_id.trim().to_ascii_lowercase();
    let url = base_url.trim().to_ascii_lowercase();
    let is_opencode_go = (url.contains("opencode.ai") && url.contains("/go")) || pid.starts_with("opencode-go");

    if base.starts_with("deepseek-v4.1-flash")
        || base.starts_with("deepseek-v4-flash")
        || base == "deepseek-flash"
    {
        return Some(ModelCapabilities {
            context_window: Some(1_000_000),
            max_output_tokens: Some(384_000),
            reasoning: Some(true),
            reasoning_efforts: vec!["low".into(), "high".into(), "max".into()],
            reasoning_toggle: !is_opencode_go,
            supports_temperature: Some(true),
            supports_vision: Some(true),
            source: Some("builtin".into()),
        });
    }

    if base.starts_with("deepseek-v4-pro") || base == "deepseek-v4" {
        return Some(ModelCapabilities {
            context_window: Some(1_048_576),
            max_output_tokens: Some(393_216),
            reasoning: Some(true),
            reasoning_efforts: vec!["low".into(), "high".into(), "max".into()],
            reasoning_toggle: true,
            supports_temperature: Some(true),
            supports_vision: None,
            source: Some("builtin".into()),
        });
    }

    if base == "deepseek-reasoner" || base.starts_with("deepseek-r1") || base.contains("-r1") || base.contains("_r1") || base == "r1" {
        return Some(ModelCapabilities {
            context_window: Some(128_000),
            max_output_tokens: Some(64_000),
            reasoning: Some(true),
            reasoning_efforts: Vec::new(),
            reasoning_toggle: false,
            supports_temperature: Some(false),
            supports_vision: None,
            source: Some("builtin".into()),
        });
    }

    if base == "deepseek-chat" {
        return Some(ModelCapabilities {
            context_window: Some(128_000),
            max_output_tokens: Some(8_192),
            reasoning: Some(false),
            reasoning_efforts: Vec::new(),
            reasoning_toggle: false,
            supports_temperature: Some(true),
            supports_vision: None,
            source: Some("builtin".into()),
        });
    }

    let is_o_series = ["o1", "o3", "o4"].iter().any(|prefix| {
        base == *prefix
            || base.starts_with(&format!("{prefix}-"))
            || base.starts_with(&format!("{prefix}."))
            || base.starts_with(&format!("{prefix}_"))
    });
    if is_o_series {
        return Some(ModelCapabilities {
            context_window: None,
            max_output_tokens: None,
            reasoning: Some(true),
            reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
            reasoning_toggle: false,
            supports_temperature: Some(false),
            supports_vision: None,
            source: Some("builtin".into()),
        });
    }

    if base.starts_with("gpt-4o") || base.starts_with("gpt-4.1") {
        return Some(ModelCapabilities {
            context_window: None,
            max_output_tokens: None,
            reasoning: Some(false),
            reasoning_efforts: Vec::new(),
            reasoning_toggle: false,
            supports_temperature: Some(true),
            supports_vision: Some(true),
            source: Some("builtin".into()),
        });
    }

    if base.starts_with("gemini-2.5-") || base.starts_with("gemini-3") || base.starts_with("gemini-4") {
        return Some(ModelCapabilities {
            context_window: None,
            max_output_tokens: None,
            reasoning: Some(true),
            reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
            reasoning_toggle: false,
            supports_temperature: Some(true),
            supports_vision: Some(true),
            source: Some("builtin".into()),
        });
    }

    if base.starts_with("qwq") || base.contains("thinking") {
        return Some(ModelCapabilities {
            context_window: None,
            max_output_tokens: None,
            reasoning: Some(true),
            reasoning_efforts: Vec::new(),
            reasoning_toggle: false,
            supports_temperature: Some(false),
            supports_vision: None,
            source: Some("builtin".into()),
        });
    }

    None
}

pub struct ModelCatalog {
    cache_path: PathBuf,
    cache: ModelsDevCache,
}

impl ModelCatalog {
    /// Load cached `models_catalog.json` if present and valid; never performs network I/O.
    pub fn open(path: impl Into<PathBuf>) -> Self {
        let cache_path = path.into();
        let cache = std::fs::read_to_string(&cache_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<ModelsDevCache>(&raw).ok())
            .unwrap_or_default();
        Self { cache_path, cache }
    }

    pub fn cache_path(&self) -> &Path {
        &self.cache_path
    }

    pub fn is_stale(&self) -> bool {
        if self.cache.fetched_at <= 0 || self.cache.by_model_id.is_empty() {
            return true;
        }
        unix_now_secs().saturating_sub(self.cache.fetched_at) > CATALOG_TTL_SECS
    }

    pub fn save_cache(&mut self, next: ModelsDevCache) -> std::result::Result<(), String> {
        if let Some(parent) = self.cache_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建缓存目录失败: {e}"))?;
        }
        let tmp_path = self.cache_path.with_extension("json.tmp");
        let json =
            serde_json::to_string(&next).map_err(|e| format!("序列化模型元数据缓存失败: {e}"))?;
        std::fs::write(&tmp_path, json).map_err(|e| format!("写入模型元数据缓存失败: {e}"))?;
        if self.cache_path.exists() {
            let _ = std::fs::remove_file(&self.cache_path);
        }
        std::fs::rename(&tmp_path, &self.cache_path)
            .map_err(|e| format!("替换模型元数据缓存失败: {e}"))?;
        self.cache = next;
        Ok(())
    }

    pub fn lookup(
        &self,
        provider_id: &str,
        base_url: &str,
        model_id: &str,
    ) -> Option<ModelCapabilities> {
        let model_key = model_id.trim().to_ascii_lowercase();
        if model_key.is_empty() {
            return None;
        }

        // 1. Exact provider + model match in cached models.dev data
        for prov_key in infer_provider_keys(provider_id, base_url) {
            if let Some(models) = self.cache.providers.get(prov_key) {
                if let Some(caps) = models.get(&model_key) {
                    return Some(caps.clone());
                }
            }
        }

        // 2. Global model ID index (full ID first, then suffix after '/')
        if let Some(caps) = self.cache.by_model_id.get(&model_key) {
            return Some(caps.clone());
        }
        if let Some(suffix) = model_key.rsplit('/').next() {
            if suffix != model_key && !suffix.is_empty() {
                if let Some(caps) = self.cache.by_model_id.get(suffix) {
                    return Some(caps.clone());
                }
            }
        }

        // 3. Built-in offline fallback table
        builtin_model_capabilities(provider_id, base_url, model_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_models_dev_json_and_lookup_provider_and_global() {
        let raw = r#"{
            "opencode-go": {
                "models": {
                    "deepseek-v4.1-flash": {
                        "reasoning": true,
                        "reasoning_options": [
                            {"type": "effort", "values": ["low", "high", "max"]}
                        ],
                        "temperature": true,
                        "modalities": {"input": ["text", "image"], "output": ["text"]},
                        "limit": {"context": 1000000, "output": 384000}
                    }
                }
            },
            "opencode": {
                "models": {
                    "deepseek-v4.1-flash": {
                        "reasoning": true,
                        "reasoning_options": [
                            {"type": "toggle"},
                            {"type": "effort", "values": ["low", "high", "max"]}
                        ],
                        "temperature": true,
                        "modalities": {"input": ["text", "image"], "output": ["text"]},
                        "limit": {"context": 1000000, "output": 384000}
                    }
                }
            },
            "custom-third-party": {
                "models": {
                    "acme/cool-model": {
                        "reasoning": false,
                        "temperature": true,
                        "limit": {"context": 64000, "output": 8192}
                    }
                }
            }
        }"#;

        let parsed = parse_models_dev_json(raw).expect("parse ok");
        assert!(parsed.providers.contains_key("opencode-go"));
        assert!(!parsed.providers.contains_key("custom-third-party"));
        assert!(parsed.by_model_id.contains_key("cool-model"));

        let dir = std::env::temp_dir().join(format!("snaplex_cat_test_{}", uuid::Uuid::new_v4()));
        let path = dir.join("models_catalog.json");
        let mut catalog = ModelCatalog::open(&path);
        assert!(catalog.is_stale());
        catalog.save_cache(parsed).expect("save ok");
        assert!(!catalog.is_stale());

        // Provider-specific opencode-go omits toggle
        let go_caps = catalog
            .lookup("opencode-go", "https://opencode.ai/zen/go/v1", "deepseek-v4.1-flash")
            .expect("opencode-go lookup");
        assert_eq!(go_caps.context_window, Some(1_000_000));
        assert_eq!(go_caps.max_output_tokens, Some(384_000));
        assert_eq!(go_caps.reasoning, Some(true));
        assert_eq!(go_caps.reasoning_efforts, vec!["low", "high", "max"]);
        assert!(!go_caps.reasoning_toggle);
        assert_eq!(go_caps.supports_temperature, Some(true));
        assert_eq!(go_caps.supports_vision, Some(true));
        assert_eq!(go_caps.source.as_deref(), Some("models_dev"));

        // opencode (non-go) includes toggle
        let zen_caps = catalog
            .lookup("opencode", "https://opencode.ai/zen/v1", "deepseek-v4.1-flash")
            .expect("opencode lookup");
        assert!(zen_caps.reasoning_toggle);

        // Global fallback by suffix
        let cool = catalog
            .lookup("my-gateway", "https://gw.example.com/v1", "provider/cool-model")
            .expect("global fallback");
        assert_eq!(cool.context_window, Some(64_000));
        assert_eq!(cool.reasoning, Some(false));

        // Reload from disk
        let reloaded = ModelCatalog::open(&path);
        assert!(!reloaded.is_stale());
        assert!(reloaded
            .lookup("opencode-go", "https://opencode.ai/zen/go/v1", "deepseek-v4.1-flash")
            .is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn offline_builtin_fallback_and_merge_capabilities() {
        let dir = std::env::temp_dir().join(format!("snaplex_cat_fb_{}", uuid::Uuid::new_v4()));
        let catalog = ModelCatalog::open(dir.join("missing.json"));
        let caps = catalog
            .lookup("opencode-go", "https://opencode.ai/zen/go/v1", "deepseek-v4.1-flash")
            .expect("builtin fallback");
        assert_eq!(caps.context_window, Some(1_000_000));
        assert_eq!(caps.max_output_tokens, Some(384_000));
        assert_eq!(caps.reasoning, Some(true));
        assert!(!caps.reasoning_toggle);
        assert_eq!(caps.reasoning_efforts, vec!["low", "high", "max"]);
        assert_eq!(caps.source.as_deref(), Some("builtin"));

        let provider_caps = ModelCapabilities {
            context_window: Some(2_000_000),
            max_output_tokens: None,
            reasoning: None,
            reasoning_efforts: Vec::new(),
            reasoning_toggle: false,
            supports_temperature: None,
            supports_vision: None,
            source: Some("provider_api".into()),
        };
        let merged = merge_capabilities(Some(provider_caps), Some(caps)).expect("merged");
        assert_eq!(merged.context_window, Some(2_000_000));
        assert_eq!(merged.max_output_tokens, Some(384_000));
        assert_eq!(merged.reasoning, Some(true));
        assert_eq!(merged.reasoning_efforts, vec!["low", "high", "max"]);
        assert_eq!(merged.source.as_deref(), Some("provider_api"));
    }
}
