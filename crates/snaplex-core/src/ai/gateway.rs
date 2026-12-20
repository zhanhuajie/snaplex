//! OpenAI-Compatible streaming Chat Completions gateway with proxy, VLM encoding,
//! cancellation support, and classified error handling (PRD §2.C1 & §3.2).

use crate::ai::catalog::ModelCapabilities;
use crate::ai::prompts::{ChatMessage, ToolCall, ToolCallFunction};
use crate::ai::web_search::WebSearchSource;
use crate::models::{Result, SnaplexError};
use crate::storage::config::{ProviderConfig, ProxyConfig, ProxyMode, ReasoningEffort};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use futures_util::StreamExt;
use image::codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder};
use image::imageops::FilterType;
use image::{ColorType, ImageEncoder, RgbImage};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AiErrorKind {
    Unauthorized401,
    Forbidden403,
    RateLimit429,
    ProxyFailed,
    Timeout,
    Network,
    InvalidResponse,
    MissingConfig,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize, thiserror::Error)]
#[error("{message}")]
#[serde(rename_all = "camelCase")]
pub struct AiError {
    pub kind: AiErrorKind,
    pub message: String,
    pub status_code: Option<u16>,
}

impl AiError {
    pub fn new(kind: AiErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            status_code: None,
        }
    }

    pub fn with_status(kind: AiErrorKind, status: u16, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            status_code: Some(status),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoParamScenario {
    Fast,
    Intensive,
    Chat,
    Vision,
}

pub fn is_reasoning_model(model: &str) -> bool {
    let raw = model.trim().to_ascii_lowercase();
    let base = raw.rsplit('/').next().unwrap_or(&raw);
    let is_o_series = ["o1", "o3", "o4"].iter().any(|prefix| {
        base == *prefix
            || base.starts_with(&format!("{prefix}-"))
            || base.starts_with(&format!("{prefix}."))
            || base.starts_with(&format!("{prefix}_"))
    });
    is_o_series
        || base.contains("reasoner")
        || base == "r1"
        || base.contains("-r1")
        || base.contains("_r1")
        || base.starts_with("qwq")
        || base.contains("thinking")
        || base.starts_with("deepseek-v4")
        || base == "deepseek-flash"
}

fn scenario_default_temperature(scenario: AutoParamScenario) -> f32 {
    match scenario {
        AutoParamScenario::Fast => 0.2,
        AutoParamScenario::Intensive => 0.3,
        AutoParamScenario::Chat => 0.6,
        AutoParamScenario::Vision => 0.2,
    }
}

/// Determine optimal `temperature` using catalog metadata when available, falling back to model ID heuristics.
pub fn resolve_temperature(
    model: &str,
    scenario: AutoParamScenario,
    caps: Option<&ModelCapabilities>,
) -> Option<f32> {
    match caps.and_then(|c| c.supports_temperature) {
        Some(false) => None,
        Some(true) => Some(scenario_default_temperature(scenario)),
        None => {
            if is_reasoning_model(model) {
                None
            } else {
                Some(scenario_default_temperature(scenario))
            }
        }
    }
}

/// Automatically determine optimal `(temperature, max_tokens)` for the given model and scenario.
/// Leaves `max_tokens` as `None` so providers use the model's native output ceiling instead of
/// prematurely starving reasoning tokens.
pub fn auto_model_params(model: &str, scenario: AutoParamScenario) -> (Option<f32>, Option<u32>) {
    (resolve_temperature(model, scenario, None), None)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReasoningRequestParam {
    Effort(String),
    ThinkingDisabled,
}

const CANONICAL_EFFORTS: &[&str] = &["none", "minimal", "low", "medium", "high", "xhigh", "max"];

fn effort_rank(val: &str) -> Option<usize> {
    CANONICAL_EFFORTS.iter().position(|&e| e == val)
}

fn clamp_effort_to_supported(target: &str, supported: &[String]) -> String {
    if supported.iter().any(|s| s.eq_ignore_ascii_case(target)) {
        return target.to_string();
    }
    let Some(target_rank) = effort_rank(target) else {
        return target.to_string();
    };
    let mut best: Option<(usize, usize, &str)> = None;
    for s in supported {
        let lower = s.to_ascii_lowercase();
        if let Some(r) = effort_rank(&lower) {
            let dist = target_rank.abs_diff(r);
            // Tie-break toward the lower rank to avoid overspending tokens.
            let candidate = (dist, r, s.as_str());
            if best.map(|b| candidate < b).unwrap_or(true) {
                best = Some(candidate);
            }
        }
    }
    best.map(|(_, _, s)| s.to_ascii_lowercase())
        .unwrap_or_else(|| target.to_string())
}

/// Map a user-selected `ReasoningEffort` to the request parameter supported by the target model.
pub fn resolve_reasoning_param(
    effort: ReasoningEffort,
    caps: Option<&ModelCapabilities>,
) -> Option<ReasoningRequestParam> {
    if effort == ReasoningEffort::Auto {
        return None;
    }
    if caps.and_then(|c| c.reasoning) == Some(false) {
        return None;
    }

    let supported = caps
        .map(|c| c.reasoning_efforts.as_slice())
        .unwrap_or(&[]);

    if effort == ReasoningEffort::Off {
        if supported.iter().any(|s| s.eq_ignore_ascii_case("none")) {
            return Some(ReasoningRequestParam::Effort("none".into()));
        }
        if caps.map(|c| c.reasoning_toggle).unwrap_or(false) {
            return Some(ReasoningRequestParam::ThinkingDisabled);
        }
        if !supported.is_empty() {
            let lowest = supported
                .iter()
                .filter_map(|s| {
                    let lower = s.to_ascii_lowercase();
                    effort_rank(&lower).map(|r| (r, lower))
                })
                .min_by_key(|(r, _)| *r)
                .map(|(_, lower)| lower)
                .unwrap_or_else(|| supported[0].to_ascii_lowercase());
            return Some(ReasoningRequestParam::Effort(lowest));
        }
        return Some(ReasoningRequestParam::Effort("none".into()));
    }

    let target = match effort {
        ReasoningEffort::Minimal => "minimal",
        ReasoningEffort::Low => "low",
        ReasoningEffort::Medium => "medium",
        ReasoningEffort::High => "high",
        ReasoningEffort::XHigh => "xhigh",
        ReasoningEffort::Max => "max",
        ReasoningEffort::Auto | ReasoningEffort::Off => unreachable!(),
    };

    let mapped = if !supported.is_empty() {
        clamp_effort_to_supported(target, supported)
    } else {
        target.to_string()
    };
    Some(ReasoningRequestParam::Effort(mapped))
}

#[derive(Debug, Clone)]
pub struct AiEndpointConfig {
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
    pub reasoning_param: Option<ReasoningRequestParam>,
    pub tools: Option<Vec<Value>>,
    pub tool_choice: Option<Value>,
    pub proxy: ProxyConfig,
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionTestResult {
    pub ok: bool,
    pub latency_ms: u64,
    pub reply_preview: String,
    pub vision_tested: bool,
    pub vision_ok: Option<bool>,
    pub vision_note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RemoteModelInfo {
    pub id: String,
    pub owned_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<ModelCapabilities>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchModelsResult {
    pub models: Vec<RemoteModelInfo>,
    pub latency_ms: u64,
    pub endpoint: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HttpClientCacheKey {
    mode: ProxyMode,
    proxy_url: String,
    timeout_ms: Option<u64>,
    follow_redirects: bool,
}

const HTTP_CLIENT_CACHE_CAPACITY: usize = 12;
const SYSTEM_PROXY_CLIENT_TTL: Duration = Duration::from_secs(60);

fn http_client_cache() -> &'static Mutex<Vec<(HttpClientCacheKey, Instant, reqwest::Client)>> {
    static CACHE: OnceLock<Mutex<Vec<(HttpClientCacheKey, Instant, reqwest::Client)>>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

pub fn build_http_client_with_redirects(
    proxy: &ProxyConfig,
    timeout: Option<Duration>,
    follow_redirects: bool,
) -> std::result::Result<reqwest::Client, AiError> {
    let trimmed_url = match proxy.mode {
        ProxyMode::Custom => proxy.url.trim().to_string(),
        ProxyMode::System => crate::storage::system_proxy_signature(),
        ProxyMode::None => String::new(),
    };
    if proxy.mode == ProxyMode::Custom && trimmed_url.is_empty() {
        return Err(AiError::new(
            AiErrorKind::ProxyFailed,
            "已选择自定义代理，但代理地址为空",
        ));
    }

    let key = HttpClientCacheKey {
        mode: proxy.mode,
        proxy_url: trimmed_url.clone(),
        timeout_ms: timeout.map(|d| d.as_millis() as u64),
        follow_redirects,
    };

    {
        let mut cache = http_client_cache().lock();
        if let Some(pos) = cache.iter().position(|(k, _, _)| *k == key) {
            let expired =
                proxy.mode == ProxyMode::System && cache[pos].1.elapsed() >= SYSTEM_PROXY_CLIENT_TTL;
            if !expired {
                let entry = cache.remove(pos);
                let client = entry.2.clone();
                cache.push(entry);
                return Ok(client);
            }
            cache.remove(pos);
        }
    }

    let mut builder = reqwest::Client::builder()
        .user_agent(concat!("Snaplex/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .pool_idle_timeout(Duration::from_secs(90));
    if let Some(t) = timeout {
        builder = builder.timeout(t);
    }
    if !follow_redirects {
        builder = builder.redirect(reqwest::redirect::Policy::none());
    }

    match proxy.mode {
        ProxyMode::None => {
            builder = builder.no_proxy();
        }
        ProxyMode::System => {
            // reqwest reads system/env proxies by default
        }
        ProxyMode::Custom => {
            let p = reqwest::Proxy::all(&trimmed_url).map_err(|e| {
                AiError::new(
                    AiErrorKind::ProxyFailed,
                    format!("自定义代理地址无效 ({trimmed_url}): {e}"),
                )
            })?;
            builder = builder.proxy(p);
        }
    }

    let client = builder.build().map_err(|e| {
        AiError::new(
            AiErrorKind::Network,
            format!("初始化 HTTP 客户端失败: {e}"),
        )
    })?;

    let mut cache = http_client_cache().lock();
    if let Some(pos) = cache.iter().position(|(k, _, _)| *k == key) {
        cache.remove(pos);
    }
    if cache.len() >= HTTP_CLIENT_CACHE_CAPACITY {
        cache.remove(0);
    }
    cache.push((key, Instant::now(), client.clone()));
    Ok(client)
}

pub fn build_http_client(
    proxy: &ProxyConfig,
    timeout: Option<Duration>,
) -> std::result::Result<reqwest::Client, AiError> {
    build_http_client_with_redirects(proxy, timeout, true)
}

/// Convert cropped BGRA pixels to an opaque PNG byte buffer,
/// scaling down proportionally if either dimension exceeds `max_edge` (e.g. 2048px).
pub fn encode_bgra_to_png_bytes(
    width: u32,
    height: u32,
    bgra: &[u8],
    max_edge: u32,
) -> Result<Vec<u8>> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| SnaplexError::Ai("image dimensions overflow".into()))?;
    if bgra.len() < expected || width == 0 || height == 0 {
        return Err(SnaplexError::Ai("invalid BGRA crop dimensions".into()));
    }

    let mut rgb = Vec::with_capacity((width as usize) * (height as usize) * 3);
    for px in bgra[..expected].chunks_exact(4) {
        rgb.push(px[2]);
        rgb.push(px[1]);
        rgb.push(px[0]);
    }

    let mut img = RgbImage::from_raw(width, height, rgb)
        .ok_or_else(|| SnaplexError::Ai("failed to construct RGB image".into()))?;

    let longest = width.max(height);
    if max_edge > 0 && longest > max_edge {
        let scale = max_edge as f64 / longest as f64;
        let new_w = ((width as f64) * scale).round().max(1.0) as u32;
        let new_h = ((height as f64) * scale).round().max(1.0) as u32;
        img = image::imageops::resize(&img, new_w, new_h, FilterType::Triangle);
    }

    let mut png_bytes = Vec::new();
    let encoder = PngEncoder::new_with_quality(
        &mut png_bytes,
        CompressionType::Fast,
        PngFilterType::Sub,
    );
    encoder
        .write_image(img.as_raw(), img.width(), img.height(), ColorType::Rgb8.into())
        .map_err(|e| SnaplexError::Ai(format!("encode VLM png: {e}")))?;

    Ok(png_bytes)
}

/// Convert cropped BGRA pixels to an opaque PNG `data:image/png;base64,...` URL,
/// scaling down proportionally if either dimension exceeds `max_edge` (default 2048px).
pub fn encode_bgra_for_vlm(
    width: u32,
    height: u32,
    bgra: &[u8],
    max_edge: u32,
) -> Result<String> {
    let png_bytes = encode_bgra_to_png_bytes(width, height, bgra, max_edge)?;
    Ok(format!("data:image/png;base64,{}", BASE64.encode(png_bytes)))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SseParsedEvent {
    Delta(String),
    ReasoningDelta(String),
    ToolCallDelta {
        index: usize,
        id: Option<String>,
        call_type: Option<String>,
        name: Option<String>,
        arguments: Option<String>,
    },
    Citation(WebSearchSource),
    ServerToolHint(String),
    FinishReason(String),
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamChunk<'a> {
    Content(&'a str),
    Reasoning(&'a str),
    ServerToolStatus(&'a str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamCompletionResult {
    pub content: String,
    pub reasoning: String,
    pub finish_reason: Option<String>,
    pub tool_calls: Vec<ToolCall>,
    pub citations: Vec<WebSearchSource>,
}

/// Incremental byte-buffered OpenAI SSE parser that safely handles UTF-8 sequences
/// split across arbitrary network packet boundaries.
#[derive(Default)]
pub struct SseLineParser {
    buf: Vec<u8>,
    finished: bool,
}

const MAX_SSE_LINE_BUFFER_BYTES: usize = 4 * 1024 * 1024; // 4 MiB hard cap per buffered SSE line

impl SseLineParser {
    pub fn push_bytes(&mut self, chunk: &[u8]) -> std::result::Result<Vec<SseParsedEvent>, AiError> {
        if self.finished {
            return Ok(Vec::new());
        }
        if self.buf.len().saturating_add(chunk.len()) > MAX_SSE_LINE_BUFFER_BYTES {
            return Err(AiError::new(
                AiErrorKind::InvalidResponse,
                "上游 SSE 单行响应体积超出安全上限",
            ));
        }
        self.buf.extend_from_slice(chunk);
        let mut events = Vec::new();
        let mut consumed = 0usize;

        while let Some(rel_pos) = self.buf[consumed..].iter().position(|&b| b == b'\n') {
            let mut end = consumed + rel_pos;
            let next_start = end + 1;
            if end > consumed && self.buf[end - 1] == b'\r' {
                end -= 1;
            }
            let line_bytes = &self.buf[consumed..end];
            consumed = next_start;
            if line_bytes.is_empty() {
                continue;
            }
            let line = String::from_utf8_lossy(line_bytes);
            let parsed = parse_sse_data_line(line.trim())?;
            let mut hit_done = false;
            for ev in parsed {
                if ev == SseParsedEvent::Done {
                    hit_done = true;
                }
                events.push(ev);
            }
            if hit_done {
                self.finished = true;
                break;
            }
        }
        if consumed > 0 {
            self.buf.drain(..consumed);
        }
        Ok(events)
    }

    pub fn finish(&mut self) -> std::result::Result<Vec<SseParsedEvent>, AiError> {
        if self.finished || self.buf.is_empty() {
            return Ok(Vec::new());
        }
        let line_bytes = std::mem::take(&mut self.buf);
        let line = String::from_utf8_lossy(&line_bytes);
        parse_sse_data_line(line.trim())
    }
}

fn extract_upstream_error(val: &Value, default_msg: &str) -> Option<AiError> {
    let err_val = val.get("error")?;
    match err_val {
        Value::Null | Value::Bool(false) => None,
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(AiError::new(AiErrorKind::InvalidResponse, trimmed.to_string()))
            }
        }
        Value::Object(map) => {
            if map.is_empty() {
                return None;
            }
            let msg = map
                .get("message")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    map.get("error")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or(default_msg);
            Some(AiError::new(AiErrorKind::InvalidResponse, msg.to_string()))
        }
        _ => Some(AiError::new(
            AiErrorKind::InvalidResponse,
            default_msg.to_string(),
        )),
    }
}

fn parse_sse_data_line(trimmed: &str) -> std::result::Result<Vec<SseParsedEvent>, AiError> {
    if trimmed.is_empty() || trimmed.starts_with(':') {
        return Ok(Vec::new());
    }
    let Some(rest) = trimmed.strip_prefix("data:") else {
        return Ok(Vec::new());
    };
    let payload = rest.trim();
    if payload.is_empty() {
        return Ok(Vec::new());
    }
    if payload == "[DONE]" {
        return Ok(vec![SseParsedEvent::Done]);
    }

    let val: Value = serde_json::from_str(payload).map_err(|e| {
        AiError::new(
            AiErrorKind::InvalidResponse,
            format!("解析 SSE JSON 块失败: {e}"),
        )
    })?;

    if let Some(err) = extract_upstream_error(&val, "上游返回流式错误") {
        return Err(err);
    }

    Ok(extract_choice_events(&val))
}

fn extract_choice_events(val: &Value) -> Vec<SseParsedEvent> {
    let Some(choice) = val.get("choices").and_then(|c| c.get(0)) else {
        return Vec::new();
    };
    let mut events = Vec::new();

    let reasoning = choice
        .get("delta")
        .and_then(|d| {
            d.get("reasoning_content")
                .or_else(|| d.get("reasoning"))
                .and_then(Value::as_str)
        })
        .or_else(|| {
            choice.get("message").and_then(|m| {
                m.get("reasoning_content")
                    .or_else(|| m.get("reasoning"))
                    .and_then(Value::as_str)
            })
        })
        .unwrap_or("");
    if !reasoning.is_empty() {
        events.push(SseParsedEvent::ReasoningDelta(reasoning.to_string()));
    }

    let content = choice
        .get("delta")
        .and_then(|d| d.get("content"))
        .and_then(Value::as_str)
        .or_else(|| {
            choice
                .get("message")
                .and_then(|m| m.get("content"))
                .and_then(Value::as_str)
        })
        .unwrap_or("");
    if !content.is_empty() {
        events.push(SseParsedEvent::Delta(content.to_string()));
    }

    if let Some(tcs) = choice
        .get("delta")
        .and_then(|d| d.get("tool_calls"))
        .and_then(Value::as_array)
        .or_else(|| {
            choice
                .get("message")
                .and_then(|m| m.get("tool_calls"))
                .and_then(Value::as_array)
        })
    {
        for (pos, tc) in tcs.iter().enumerate() {
            let index = tc
                .get("index")
                .and_then(Value::as_u64)
                .map(|n| n as usize)
                .unwrap_or(pos);
            let id = tc
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let call_type = tc
                .get("type")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let func = tc.get("function");
            let name = func
                .and_then(|f| f.get("name"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let arguments = func
                .and_then(|f| f.get("arguments"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if id.is_some() || call_type.is_some() || name.is_some() || arguments.is_some() {
                events.push(SseParsedEvent::ToolCallDelta {
                    index,
                    id,
                    call_type,
                    name,
                    arguments,
                });
            }
        }
    }

    if let Some(anns) = choice
        .get("delta")
        .and_then(|d| d.get("annotations"))
        .and_then(Value::as_array)
        .or_else(|| {
            choice
                .get("message")
                .and_then(|m| m.get("annotations"))
                .and_then(Value::as_array)
        })
    {
        for ann in anns {
            let cite_obj = ann.get("url_citation").unwrap_or(ann);
            if let Some(url) = cite_obj
                .get("url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let title = cite_obj
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(url)
                    .to_string();
                let snippet = cite_obj
                    .get("snippet")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                events.push(SseParsedEvent::Citation(WebSearchSource {
                    title,
                    url: url.to_string(),
                    snippet,
                }));
            }
        }
    }

    if let Some(stcs) = choice
        .get("delta")
        .and_then(|d| d.get("server_tool_calls"))
        .and_then(Value::as_array)
    {
        for stc in stcs {
            let name = stc.get("name").and_then(Value::as_str).unwrap_or("");
            let query = stc
                .get("input")
                .and_then(|i| i.get("query").or_else(|| i.get("url")))
                .and_then(Value::as_str)
                .or_else(|| {
                    stc.get("arguments")
                        .and_then(|a| a.get("query").or_else(|| a.get("url")))
                        .and_then(Value::as_str)
                })
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let Some(q) = query {
                let label = if name.contains("read_url") || name.contains("fetch") {
                    format!("正在阅读网页：{q}")
                } else {
                    format!("正在联网搜索：{q}")
                };
                events.push(SseParsedEvent::ServerToolHint(label));
            } else if name.contains("web_search") {
                events.push(SseParsedEvent::ServerToolHint("正在联网搜索...".into()));
            } else if name.contains("read_url") || name.contains("fetch") {
                events.push(SseParsedEvent::ServerToolHint("正在阅读网页...".into()));
            }
        }
    }

    if let Some(reason) = choice
        .get("finish_reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        events.push(SseParsedEvent::FinishReason(reason.to_string()));
    }

    events
}

#[derive(Default)]
struct ToolCallAccumulator {
    items: std::collections::BTreeMap<usize, (String, String, String, String)>,
}

impl ToolCallAccumulator {
    fn apply(
        &mut self,
        index: usize,
        id: Option<String>,
        call_type: Option<String>,
        name: Option<String>,
        arguments: Option<String>,
    ) {
        let entry = self
            .items
            .entry(index)
            .or_insert_with(|| (String::new(), "function".to_string(), String::new(), String::new()));
        if let Some(v) = id {
            entry.0 = v;
        }
        if let Some(v) = call_type {
            entry.1 = v;
        }
        if let Some(v) = name {
            entry.2.push_str(&v);
        }
        if let Some(v) = arguments {
            entry.3.push_str(&v);
        }
    }

    fn finish(self) -> Vec<ToolCall> {
        self.items
            .into_iter()
            .filter_map(|(idx, (id, call_type, name, arguments))| {
                let name = name.trim().to_string();
                if name.is_empty() {
                    return None;
                }
                let final_id = if id.trim().is_empty() {
                    format!("call_{idx}_{}", uuid::Uuid::new_v4().simple())
                } else {
                    id
                };
                Some(ToolCall {
                    id: final_id,
                    call_type: if call_type.trim().is_empty() {
                        "function".into()
                    } else {
                        call_type
                    },
                    function: ToolCallFunction { name, arguments },
                })
            })
            .collect()
    }
}

fn push_unique_citation(list: &mut Vec<WebSearchSource>, src: WebSearchSource) {
    let key = src.url.trim().to_ascii_lowercase();
    if key.is_empty() {
        return;
    }
    if list.iter().any(|existing| existing.url.trim().eq_ignore_ascii_case(&key)) {
        return;
    }
    list.push(src);
}

fn extract_completion_from_json(val: &Value) -> StreamCompletionResult {
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut finish_reason = None;
    let mut tc_acc = ToolCallAccumulator::default();
    let mut citations = Vec::new();
    for ev in extract_choice_events(val) {
        match ev {
            SseParsedEvent::Delta(s) => content.push_str(&s),
            SseParsedEvent::ReasoningDelta(s) => reasoning.push_str(&s),
            SseParsedEvent::ToolCallDelta {
                index,
                id,
                call_type,
                name,
                arguments,
            } => tc_acc.apply(index, id, call_type, name, arguments),
            SseParsedEvent::Citation(src) => push_unique_citation(&mut citations, src),
            SseParsedEvent::ServerToolHint(_) => {}
            SseParsedEvent::FinishReason(r) => finish_reason = Some(r),
            SseParsedEvent::Done => {}
        }
    }
    StreamCompletionResult {
        content,
        reasoning,
        finish_reason,
        tool_calls: tc_acc.finish(),
        citations,
    }
}

fn classify_reqwest_error(err: reqwest::Error, proxy: &ProxyConfig) -> AiError {
    if err.is_timeout() {
        return AiError::new(AiErrorKind::Timeout, format!("请求超时: {err}"));
    }
    let msg = err.to_string();
    if proxy.mode == ProxyMode::Custom
        || msg.to_ascii_lowercase().contains("proxy")
        || msg.to_ascii_lowercase().contains("socks")
    {
        return AiError::new(AiErrorKind::ProxyFailed, format!("代理连接失败: {msg}"));
    }
    AiError::new(AiErrorKind::Network, format!("网络连接失败: {msg}"))
}

fn classify_http_error(status: u16, body: &str) -> AiError {
    let snippet: String = body.trim().chars().take(280).collect();
    let parsed_msg = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            v.get("error")
                .and_then(|e| e.get("message").and_then(Value::as_str).or_else(|| e.as_str()))
                .or_else(|| v.get("message").and_then(Value::as_str))
                .or_else(|| v.get("detail").and_then(Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
        })
        .unwrap_or_else(|| snippet.clone());

    match status {
        401 => AiError::with_status(
            AiErrorKind::Unauthorized401,
            401,
            format!("认证失败 (401)：API Key 无效或已过期。{parsed_msg}"),
        ),
        403 => AiError::with_status(
            AiErrorKind::Forbidden403,
            403,
            format!("访问被拒绝 (403)：无权访问该模型或受地区限制。{parsed_msg}"),
        ),
        429 => AiError::with_status(
            AiErrorKind::RateLimit429,
            429,
            format!("请求过于频繁或额度不足 (429)。{parsed_msg}"),
        ),
        _ => AiError::with_status(
            AiErrorKind::InvalidResponse,
            status,
            format!("上游服务返回 HTTP {status}：{parsed_msg}"),
        ),
    }
}

pub fn chat_completions_url(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.ends_with("/chat/completions") {
        trimmed.to_string()
    } else {
        format!("{trimmed}/chat/completions")
    }
}

pub fn models_url(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    let stripped = trimmed
        .strip_suffix("/chat/completions")
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    if stripped.ends_with("/models") {
        stripped.to_string()
    } else {
        format!("{stripped}/models")
    }
}

fn ollama_tags_fallback_url(base_url: &str) -> Option<String> {
    let trimmed = base_url.trim().trim_end_matches('/');
    let stripped = trimmed
        .strip_suffix("/chat/completions")
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    let stripped = stripped
        .strip_suffix("/models")
        .unwrap_or(stripped)
        .trim_end_matches('/');
    let base = stripped
        .strip_suffix("/v1")
        .unwrap_or(stripped)
        .trim_end_matches('/');
    let parsed = reqwest::Url::parse(base).ok()?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return None;
    }
    let candidate = format!("{base}/api/tags");
    if candidate == models_url(base_url) {
        None
    } else {
        Some(candidate)
    }
}

pub fn parse_models_response(
    raw: &str,
    strip_google_models_prefix: bool,
) -> std::result::Result<Vec<RemoteModelInfo>, AiError> {
    let val: Value = serde_json::from_str(raw).map_err(|e| {
        AiError::new(
            AiErrorKind::InvalidResponse,
            format!("解析模型列表 JSON 失败: {e}"),
        )
    })?;

    if let Some(err) = extract_upstream_error(&val, "上游返回错误") {
        return Err(err);
    }

    let items = if let Some(arr) = val.get("data").and_then(|v| v.as_array()) {
        arr
    } else if let Some(arr) = val.get("models").and_then(|v| v.as_array()) {
        arr
    } else if let Some(arr) = val.as_array() {
        arr
    } else {
        return Err(AiError::new(
            AiErrorKind::InvalidResponse,
            "无法识别上游返回的模型列表格式",
        ));
    };

    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for item in items {
        let (raw_id, owned_by, capabilities) = if let Some(s) = item.as_str() {
            (s, None, None)
        } else if let Some(obj) = item.as_object() {
            let id_str = obj
                .get("id")
                .and_then(|v| v.as_str())
                .or_else(|| obj.get("name").and_then(|v| v.as_str()))
                .unwrap_or("");
            let owner = obj
                .get("owned_by")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string());
            let caps = extract_provider_model_capabilities(obj);
            (id_str, owner, caps)
        } else {
            continue;
        };

        let mut id = raw_id.trim();
        if strip_google_models_prefix {
            if let Some(rest) = id.strip_prefix("models/") {
                id = rest.trim();
            }
        }
        if id.is_empty() {
            continue;
        }
        if seen.insert(id.to_string()) {
            out.push(RemoteModelInfo {
                id: id.to_string(),
                owned_by,
                capabilities,
            });
        }
    }

    out.sort_by(|a, b| {
        a.id.to_ascii_lowercase()
            .cmp(&b.id.to_ascii_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(out)
}

/// Detect whether `url` targets OpenCode's hosted Go / Zen endpoints (`opencode.ai` or subdomains),
/// which require `x-opencode-session` and a non-generic `User-Agent`.
pub fn is_opencode_url(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url.trim()) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let lower = host.to_ascii_lowercase();
    lower == "opencode.ai" || lower.ends_with(".opencode.ai")
}

fn attach_provider_headers(
    mut req: reqwest::RequestBuilder,
    url: &str,
    session_id: Option<&str>,
) -> reqwest::RequestBuilder {
    if is_opencode_url(url) {
        let sid = session_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("snaplex-{}", uuid::Uuid::new_v4()));
        req = req.header("x-opencode-session", sid);
    }
    req
}

fn extract_provider_model_capabilities(
    obj: &serde_json::Map<String, Value>,
) -> Option<ModelCapabilities> {
    let context_window = obj
        .get("context_length")
        .or_else(|| obj.get("context_window"))
        .or_else(|| obj.get("inputTokenLimit"))
        .or_else(|| obj.get("limit").and_then(|l| l.get("context")))
        .and_then(Value::as_u64)
        .filter(|&v| v > 0);

    let max_output_tokens = obj
        .get("top_provider")
        .and_then(|tp| tp.get("max_completion_tokens"))
        .or_else(|| obj.get("max_completion_tokens"))
        .or_else(|| obj.get("max_output_tokens"))
        .or_else(|| obj.get("outputTokenLimit"))
        .or_else(|| obj.get("limit").and_then(|l| l.get("output")))
        .and_then(Value::as_u64)
        .filter(|&v| v > 0);

    let reasoning = obj
        .get("supported_parameters")
        .and_then(Value::as_array)
        .and_then(|arr| {
            let has_reasoning = arr.iter().filter_map(Value::as_str).any(|s| {
                s.eq_ignore_ascii_case("reasoning") || s.eq_ignore_ascii_case("include_reasoning")
            });
            has_reasoning.then_some(true)
        })
        .or_else(|| obj.get("reasoning").and_then(Value::as_bool));

    let supports_vision = obj
        .get("architecture")
        .and_then(|a| a.get("input_modalities"))
        .or_else(|| obj.get("modalities").and_then(|m| m.get("input")))
        .and_then(Value::as_array)
        .and_then(|arr| {
            let has_image = arr
                .iter()
                .filter_map(Value::as_str)
                .any(|s| s.eq_ignore_ascii_case("image"));
            has_image.then_some(true)
        });

    let caps = ModelCapabilities {
        context_window,
        max_output_tokens,
        reasoning,
        reasoning_efforts: Vec::new(),
        reasoning_toggle: false,
        supports_temperature: None,
        supports_vision,
        source: Some("provider_api".into()),
    };

    (!caps.is_empty()).then_some(caps)
}

const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;
const MAX_NON_STREAM_JSON_BYTES: usize = 8 * 1024 * 1024;

pub(crate) async fn read_body_capped(
    resp: reqwest::Response,
    cancel_token: &CancellationToken,
    timeout: Duration,
    max_bytes: usize,
    fail_on_truncation: bool,
    proxy: Option<&ProxyConfig>,
) -> std::result::Result<String, AiError> {
    let mut out = Vec::new();
    let mut stream = resp.bytes_stream();
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let remaining_time = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining_time.is_zero() {
            if fail_on_truncation {
                return Err(AiError::new(
                    AiErrorKind::Timeout,
                    "读取非流式响应超时",
                ));
            }
            break;
        }
        let next = tokio::select! {
            biased;
            _ = cancel_token.cancelled() => {
                return Err(AiError::new(AiErrorKind::Cancelled, "已停止生成"));
            }
            item = tokio::time::timeout(remaining_time, stream.next()) => {
                match item {
                    Ok(opt) => opt,
                    Err(_) => {
                        if fail_on_truncation {
                            return Err(AiError::new(
                                AiErrorKind::Timeout,
                                "读取非流式响应超时",
                            ));
                        }
                        break;
                    }
                }
            }
        };
        let Some(chunk_res) = next else {
            break;
        };
        let chunk = match chunk_res {
            Ok(c) => c,
            Err(e) => {
                if let Some(p) = proxy {
                    return Err(classify_reqwest_error(e, p));
                }
                break;
            }
        };
        if chunk.is_empty() {
            continue;
        }
        let remaining_bytes = max_bytes.saturating_sub(out.len());
        if remaining_bytes == 0 || chunk.len() > remaining_bytes {
            if fail_on_truncation {
                return Err(AiError::new(
                    AiErrorKind::InvalidResponse,
                    "上游响应体体积超出安全上限",
                ));
            }
            if remaining_bytes > 0 {
                out.extend_from_slice(&chunk[..remaining_bytes]);
            }
            break;
        }
        out.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

async fn read_error_body_capped(
    resp: reqwest::Response,
    cancel_token: &CancellationToken,
    timeout: Duration,
) -> std::result::Result<String, AiError> {
    read_body_capped(
        resp,
        cancel_token,
        timeout,
        MAX_ERROR_BODY_BYTES,
        false,
        None,
    )
    .await
}

/// Stream an OpenAI-Compatible Chat Completion request with instant `CancellationToken` support,
/// reasoning delta streaming, finish_reason tracking, and per-chunk idle timeouts.
pub async fn stream_chat_completion<F>(
    cfg: &AiEndpointConfig,
    messages: &[ChatMessage],
    cancel_token: CancellationToken,
    mut on_chunk: F,
) -> std::result::Result<StreamCompletionResult, AiError>
where
    F: FnMut(StreamChunk<'_>) + Send,
{
    if cfg.base_url.trim().is_empty() || cfg.model.trim().is_empty() {
        return Err(AiError::new(
            AiErrorKind::MissingConfig,
            "未配置有效的供应商 Base URL 或模型 ID",
        ));
    }

    // No total request timeout for streaming; enforce separate header & per-chunk idle timeouts.
    let client = build_http_client(&cfg.proxy, None)?;
    let url = chat_completions_url(&cfg.base_url);
    let mut body = json!({
        "model": cfg.model,
        "messages": messages,
        "stream": true,
    });
    if let Some(max_tok) = cfg.max_tokens.filter(|&n| n > 0) {
        body["max_tokens"] = json!(max_tok);
    }
    if let Some(t) = cfg.temperature {
        body["temperature"] = json!(t);
    }
    if let Some(ref rp) = cfg.reasoning_param {
        match rp {
            ReasoningRequestParam::Effort(val) => {
                body["reasoning_effort"] = json!(val);
            }
            ReasoningRequestParam::ThinkingDisabled => {
                body["thinking"] = json!({ "type": "disabled" });
            }
        }
    }
    if let Some(ref tools) = cfg.tools {
        if !tools.is_empty() {
            body["tools"] = json!(tools);
            if let Some(ref tc) = cfg.tool_choice {
                body["tool_choice"] = tc.clone();
            }
        }
    }

    let mut req = client.post(&url).json(&body);
    if let Some(key) = cfg.api_key.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        req = req.bearer_auth(key);
    }
    req = attach_provider_headers(req, &url, cfg.session_id.as_deref());

    let resp = tokio::select! {
        biased;
        _ = cancel_token.cancelled() => {
            return Err(AiError::new(AiErrorKind::Cancelled, "已停止生成"));
        }
        res = tokio::time::timeout(Duration::from_secs(90), req.send()) => {
            match res {
                Ok(inner) => inner.map_err(|e| classify_reqwest_error(e, &cfg.proxy))?,
                Err(_) => {
                    return Err(AiError::new(
                        AiErrorKind::Timeout,
                        "等待上游响应头超时 (90s)",
                    ));
                }
            }
        }
    };

    let status = resp.status();
    if !status.is_success() {
        let code = status.as_u16();
        let err_body =
            read_error_body_capped(resp, &cancel_token, Duration::from_secs(15)).await?;
        return Err(classify_http_error(code, &err_body));
    }

    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

    // Graceful non-streaming JSON fallback if an OpenAI-compatible gateway ignores `stream: true`
    if content_type.contains("application/json") {
        let raw_json = read_body_capped(
            resp,
            &cancel_token,
            Duration::from_secs(60),
            MAX_NON_STREAM_JSON_BYTES,
            true,
            Some(&cfg.proxy),
        )
        .await?;
        let val: Value = serde_json::from_str(&raw_json).map_err(|e| {
            AiError::new(
                AiErrorKind::InvalidResponse,
                format!("解析非流式 JSON 响应失败: {e}"),
            )
        })?;
        if let Some(err) = extract_upstream_error(&val, "上游返回错误") {
            return Err(err);
        }
        let out = extract_completion_from_json(&val);
        if !out.reasoning.is_empty() {
            on_chunk(StreamChunk::Reasoning(&out.reasoning));
        }
        if !out.content.is_empty() {
            on_chunk(StreamChunk::Content(&out.content));
        }
        return Ok(out);
    }

    let mut parser = SseLineParser::default();
    let mut full_text = String::new();
    let mut full_reasoning = String::new();
    let mut finish_reason: Option<String> = None;
    let mut tc_acc = ToolCallAccumulator::default();
    let mut citations = Vec::new();
    let mut stream = resp.bytes_stream();

    loop {
        let next_item = tokio::select! {
            biased;
            _ = cancel_token.cancelled() => {
                return Err(AiError::new(AiErrorKind::Cancelled, "已停止生成"));
            }
            item = tokio::time::timeout(Duration::from_secs(60), stream.next()) => {
                match item {
                    Ok(opt) => opt,
                    Err(_) => {
                        return Err(AiError::new(
                            AiErrorKind::Timeout,
                            "流式响应长时间无数据 (60s)",
                        ));
                    }
                }
            }
        };

        let Some(chunk_res) = next_item else {
            for ev in parser.finish()? {
                match ev {
                    SseParsedEvent::Delta(delta) => {
                        on_chunk(StreamChunk::Content(&delta));
                        full_text.push_str(&delta);
                    }
                    SseParsedEvent::ReasoningDelta(delta) => {
                        on_chunk(StreamChunk::Reasoning(&delta));
                        full_reasoning.push_str(&delta);
                    }
                    SseParsedEvent::ToolCallDelta {
                        index,
                        id,
                        call_type,
                        name,
                        arguments,
                    } => tc_acc.apply(index, id, call_type, name, arguments),
                    SseParsedEvent::Citation(src) => push_unique_citation(&mut citations, src),
                    SseParsedEvent::ServerToolHint(hint) => {
                        on_chunk(StreamChunk::ServerToolStatus(&hint));
                    }
                    SseParsedEvent::FinishReason(reason) => {
                        finish_reason = Some(reason);
                    }
                    SseParsedEvent::Done => {}
                }
            }
            break;
        };

        let bytes = chunk_res.map_err(|e| classify_reqwest_error(e, &cfg.proxy))?;
        let events = parser.push_bytes(&bytes)?;
        let mut done = false;
        for ev in events {
            match ev {
                SseParsedEvent::Delta(delta) => {
                    on_chunk(StreamChunk::Content(&delta));
                    full_text.push_str(&delta);
                }
                SseParsedEvent::ReasoningDelta(delta) => {
                    on_chunk(StreamChunk::Reasoning(&delta));
                    full_reasoning.push_str(&delta);
                }
                SseParsedEvent::ToolCallDelta {
                    index,
                    id,
                    call_type,
                    name,
                    arguments,
                } => tc_acc.apply(index, id, call_type, name, arguments),
                SseParsedEvent::Citation(src) => push_unique_citation(&mut citations, src),
                SseParsedEvent::ServerToolHint(hint) => {
                    on_chunk(StreamChunk::ServerToolStatus(&hint));
                }
                SseParsedEvent::FinishReason(reason) => {
                    finish_reason = Some(reason);
                }
                SseParsedEvent::Done => {
                    done = true;
                }
            }
        }
        if done {
            break;
        }
    }

    Ok(StreamCompletionResult {
        content: full_text,
        reasoning: full_reasoning,
        finish_reason,
        tool_calls: tc_acc.finish(),
        citations,
    })
}

/// Test a provider's `/chat/completions` connectivity (and optionally multimodal vision input).
pub async fn test_provider_connection(
    provider: &ProviderConfig,
    api_key: Option<&str>,
    model: &str,
    proxy: &ProxyConfig,
    test_vision: bool,
) -> std::result::Result<ConnectionTestResult, AiError> {
    if provider.base_url.trim().is_empty() || model.trim().is_empty() {
        return Err(AiError::new(
            AiErrorKind::MissingConfig,
            "请填写有效的 Base URL 与模型 ID",
        ));
    }
    if provider.requires_api_key
        && api_key
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_none()
    {
        return Err(AiError::new(
            AiErrorKind::MissingConfig,
            "该供应商需要配置 API Key",
        ));
    }

    let client = build_http_client(proxy, Some(Duration::from_secs(20)))?;
    let url = chat_completions_url(&provider.base_url);
    let t0 = Instant::now();

    let mut text_body = json!({
        "model": model,
        "messages": [ChatMessage::user("Reply with exactly: OK")],
        "stream": false,
    });
    if !is_reasoning_model(model) {
        text_body["temperature"] = json!(0.0);
    }
    let test_session_id = format!("snaplex-test-{}", uuid::Uuid::new_v4());
    let mut req = client.post(&url).json(&text_body);
    if let Some(key) = api_key.map(str::trim).filter(|s| !s.is_empty()) {
        req = req.bearer_auth(key);
    }
    req = attach_provider_headers(req, &url, Some(&test_session_id));

    let resp = req
        .send()
        .await
        .map_err(|e| classify_reqwest_error(e, proxy))?;
    let no_cancel = CancellationToken::new();
    let status = resp.status();
    if !status.is_success() {
        let code = status.as_u16();
        let body = read_error_body_capped(resp, &no_cancel, Duration::from_secs(10))
            .await
            .unwrap_or_default();
        return Err(classify_http_error(code, &body));
    }

    let raw = read_body_capped(
        resp,
        &no_cancel,
        Duration::from_secs(15),
        MAX_NON_STREAM_JSON_BYTES,
        true,
        Some(proxy),
    )
    .await?;
    let val: Value = serde_json::from_str(&raw).map_err(|e| {
        AiError::new(
            AiErrorKind::InvalidResponse,
            format!("连接返回非标准 JSON: {e}"),
        )
    })?;
    if let Some(err) = extract_upstream_error(&val, "上游返回错误") {
        return Err(err);
    }
    let parsed = extract_completion_from_json(&val);
    let reply = if !parsed.content.trim().is_empty() {
        parsed.content.trim().to_string()
    } else if !parsed.reasoning.trim().is_empty() {
        format!("(仅返回思考过程，{} 字)", parsed.reasoning.chars().count())
    } else {
        "(空回复)".to_string()
    };
    let latency_ms = t0.elapsed().as_millis() as u64;

    let mut vision_tested = false;
    let mut vision_ok = None;
    let mut vision_note = None;

    if test_vision {
        vision_tested = true;
        // 2x2 solid white PNG data URL
        let tiny_bgra = [255u8; 16];
        let data_url = encode_bgra_for_vlm(2, 2, &tiny_bgra, 2048).map_err(|e| {
            AiError::new(AiErrorKind::InvalidResponse, e.to_string())
        })?;
        let v_body = json!({
            "model": model,
            "messages": [ChatMessage::user_with_image("Reply OK if you can see this image.", data_url)],
            "stream": false,
        });
        let mut v_req = client.post(&url).json(&v_body);
        if let Some(key) = api_key.map(str::trim).filter(|s| !s.is_empty()) {
            v_req = v_req.bearer_auth(key);
        }
        v_req = attach_provider_headers(v_req, &url, Some(&test_session_id));
        match v_req.send().await {
            Ok(vr) if vr.status().is_success() => {
                let no_cancel = CancellationToken::new();
                let v_raw = read_body_capped(
                    vr,
                    &no_cancel,
                    Duration::from_secs(15),
                    256 * 1024,
                    false,
                    None,
                )
                .await
                .unwrap_or_default();
                match serde_json::from_str::<Value>(&v_raw) {
                    Ok(v_val) => {
                        if let Some(err) = extract_upstream_error(&v_val, "视觉测试返回错误") {
                            vision_ok = Some(false);
                            vision_note = Some(format!("视觉测试失败: {}", err.message));
                        } else if v_val
                            .get("choices")
                            .and_then(Value::as_array)
                            .map(|arr| !arr.is_empty())
                            .unwrap_or(false)
                        {
                            vision_ok = Some(true);
                            vision_note = Some("多模态图像输入支持正常".into());
                        } else {
                            vision_ok = Some(false);
                            vision_note = Some("视觉测试返回响应缺少有效 choices 字段".into());
                        }
                    }
                    Err(e) => {
                        vision_ok = Some(false);
                        vision_note = Some(format!("视觉测试返回非标准 JSON: {e}"));
                    }
                }
            }
            Ok(vr) => {
                let code = vr.status().as_u16();
                let body = read_error_body_capped(vr, &no_cancel, Duration::from_secs(10))
                    .await
                    .unwrap_or_default();
                let snippet: String = body.chars().take(120).collect();
                vision_ok = Some(false);
                vision_note = Some(format!("视觉测试返回 HTTP {code}: {snippet}"));
            }
            Err(e) => {
                vision_ok = Some(false);
                vision_note = Some(format!("视觉测试请求失败: {e}"));
            }
        }
    }

    Ok(ConnectionTestResult {
        ok: true,
        latency_ms,
        reply_preview: reply.trim().chars().take(64).collect(),
        vision_tested,
        vision_ok,
        vision_note,
    })
}

/// Fetch available model IDs from an OpenAI-compatible `GET /models` endpoint,
/// falling back to Ollama's native `GET /api/tags` when a keyless server returns 404/405.
pub async fn fetch_provider_models(
    provider: &ProviderConfig,
    api_key: Option<&str>,
    proxy: &ProxyConfig,
) -> std::result::Result<FetchModelsResult, AiError> {
    let trimmed_base = provider.base_url.trim();
    if trimmed_base.is_empty() {
        return Err(AiError::new(
            AiErrorKind::MissingConfig,
            "请先填写有效的 Base URL",
        ));
    }
    let clean_key = api_key.map(str::trim).filter(|s| !s.is_empty());
    if provider.requires_api_key && clean_key.is_none() {
        return Err(AiError::new(
            AiErrorKind::MissingConfig,
            "该供应商需要配置 API Key",
        ));
    }

    let client = build_http_client(proxy, Some(Duration::from_secs(20)))?;
    let mut endpoint = models_url(trimmed_base);
    let is_google = trimmed_base
        .to_ascii_lowercase()
        .contains("generativelanguage.googleapis.com");
    let t0 = Instant::now();

    let mut req = client.get(&endpoint);
    if let Some(key) = clean_key {
        req = req.bearer_auth(key);
    }
    req = attach_provider_headers(req, &endpoint, None);

    let mut resp = req
        .send()
        .await
        .map_err(|e| classify_reqwest_error(e, proxy))?;
    let mut status = resp.status();

    if (status.as_u16() == 404 || status.as_u16() == 405) && !provider.requires_api_key {
        if let Some(fallback_url) = ollama_tags_fallback_url(trimmed_base) {
            let mut fb_req = client.get(&fallback_url);
            if let Some(key) = clean_key {
                fb_req = fb_req.bearer_auth(key);
            }
            fb_req = attach_provider_headers(fb_req, &fallback_url, None);
            if let Ok(fb_resp) = fb_req.send().await {
                if fb_resp.status().is_success() {
                    endpoint = fallback_url;
                    status = fb_resp.status();
                    resp = fb_resp;
                }
            }
        }
    }

    let no_cancel = CancellationToken::new();
    if !status.is_success() {
        let code = status.as_u16();
        let body = read_error_body_capped(resp, &no_cancel, Duration::from_secs(10))
            .await
            .unwrap_or_default();
        return Err(classify_http_error(code, &body));
    }

    let raw = read_body_capped(
        resp,
        &no_cancel,
        Duration::from_secs(15),
        MAX_NON_STREAM_JSON_BYTES,
        true,
        Some(proxy),
    )
    .await?;
    let models = parse_models_response(&raw, is_google)?;
    let latency_ms = t0.elapsed().as_millis() as u64;

    Ok(FetchModelsResult {
        models,
        latency_ms,
        endpoint,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn sse_parser_handles_split_chunks_and_utf8_boundaries() {
        let mut parser = SseLineParser::default();
        let line1 = "data: {\"choices\":[{\"delta\":{\"content\":\"你好，\"}}]}\n\n";
        let line2 = "data: {\"choices\":[{\"delta\":{\"content\":\"Snaplex!\"}}]}\n\ndata: [DONE]\n\n";
        let mut combined = Vec::new();
        combined.extend_from_slice(line1.as_bytes());
        combined.extend_from_slice(line2.as_bytes());

        // Split right in the middle of a multi-byte UTF-8 sequence ("你" is 3 bytes)
        let split_pos = line1.find('你').unwrap() + 1;
        let ev1 = parser.push_bytes(&combined[..split_pos]).unwrap();
        assert!(ev1.is_empty());

        let ev2 = parser.push_bytes(&combined[split_pos..]).unwrap();
        assert_eq!(
            ev2,
            vec![
                SseParsedEvent::Delta("你好，".into()),
                SseParsedEvent::Delta("Snaplex!".into()),
                SseParsedEvent::Done,
            ]
        );
    }

    #[tokio::test]
    async fn mock_http_stream_cancel_and_401_classification() {
        // 1. Streaming success server
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = sock.read(&mut buf).await;
            let body = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"Hello \"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"World\"}}]}\n\n",
                "data: [DONE]\n\n"
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        });

        let cfg = AiEndpointConfig {
            base_url: format!("http://{addr}/v1"),
            api_key: Some("test-key".into()),
            model: "test-model".into(),
            temperature: Some(0.2),
            max_tokens: None,
            reasoning_param: None,
            tools: None,
            tool_choice: None,
            proxy: ProxyConfig {
                mode: ProxyMode::None,
                url: String::new(),
            },
            session_id: None,
        };
        let mut chunks = Vec::new();
        let full = stream_chat_completion(
            &cfg,
            &[ChatMessage::user("hi")],
            CancellationToken::new(),
            |ch| {
                if let StreamChunk::Content(d) = ch {
                    chunks.push(d.to_string());
                }
            },
        )
        .await
        .expect("stream success");
        assert_eq!(full.content, "Hello World");
        assert_eq!(chunks, vec!["Hello ", "World"]);
        let _ = server.await;

        // 2. Mid-stream CancellationToken abort
        let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr2 = listener2.local_addr().unwrap();
        let _server2 = tokio::spawn(async move {
            let (mut sock, _) = listener2.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = sock.read(&mut buf).await;
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n";
            let _ = sock.write_all(head.as_bytes()).await;
            let chunk1 = "data: {\"choices\":[{\"delta\":{\"content\":\"First\"}}]}\n\n";
            let frame1 = format!("{:x}\r\n{}\r\n", chunk1.len(), chunk1);
            let _ = sock.write_all(frame1.as_bytes()).await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        });

        let cancel = CancellationToken::new();
        let cancel_trigger = cancel.clone();
        let mut cfg2 = cfg.clone();
        cfg2.base_url = format!("http://{addr2}/v1");
        let err = stream_chat_completion(&cfg2, &[ChatMessage::user("hi")], cancel, move |_| {
            cancel_trigger.cancel();
        })
        .await
        .expect_err("must cancel");
        assert_eq!(err.kind, AiErrorKind::Cancelled);

        // 3. HTTP 401 classification
        let listener3 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr3 = listener3.local_addr().unwrap();
        let server3 = tokio::spawn(async move {
            let (mut sock, _) = listener3.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = sock.read(&mut buf).await;
            let body = "{\"error\":{\"message\":\"invalid_api_key\"}}";
            let resp = format!(
                "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        });

        let mut cfg3 = cfg;
        cfg3.base_url = format!("http://{addr3}/v1");
        let err401 = stream_chat_completion(
            &cfg3,
            &[ChatMessage::user("hi")],
            CancellationToken::new(),
            |_| {},
        )
        .await
        .expect_err("must return 401");
        assert_eq!(err401.kind, AiErrorKind::Unauthorized401);
        assert_eq!(err401.status_code, Some(401));
        let _ = server3.await;

        // 4. HTTP 429 classification
        let listener4 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr4 = listener4.local_addr().unwrap();
        let server4 = tokio::spawn(async move {
            let (mut sock, _) = listener4.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = sock.read(&mut buf).await;
            let body = "{\"error\":{\"message\":\"rate limit exceeded\"}}";
            let resp = format!(
                "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        });
        cfg3.base_url = format!("http://{addr4}/v1");
        let err429 = stream_chat_completion(
            &cfg3,
            &[ChatMessage::user("hi")],
            CancellationToken::new(),
            |_| {},
        )
        .await
        .expect_err("must return 429");
        assert_eq!(err429.kind, AiErrorKind::RateLimit429);
        assert_eq!(err429.status_code, Some(429));
        let _ = server4.await;
    }

    #[tokio::test]
    async fn opencode_url_detection_and_user_agent_header() {
        assert!(is_opencode_url("https://opencode.ai/zen/go/v1/chat/completions"));
        assert!(is_opencode_url("https://API.OpenCode.ai/v1/chat/completions"));
        assert!(!is_opencode_url("https://api.deepseek.com/v1/chat/completions"));
        assert!(!is_opencode_url("https://notopencode.ai/v1"));
        assert!(!is_opencode_url("http://127.0.0.1:11434/v1"));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            let req_text = String::from_utf8_lossy(&buf[..n]).to_string();
            let body = "data: {\"choices\":[{\"delta\":{\"content\":\"OK\"}}]}\n\ndata: [DONE]\n\n";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            req_text
        });

        let cfg = AiEndpointConfig {
            base_url: format!("http://{addr}/v1"),
            api_key: None,
            model: "test".into(),
            temperature: Some(0.0),
            max_tokens: None,
            reasoning_param: None,
            tools: None,
            tool_choice: None,
            proxy: ProxyConfig {
                mode: ProxyMode::None,
                url: String::new(),
            },
            session_id: Some("snaplex-test-session".into()),
        };
        let out = stream_chat_completion(
            &cfg,
            &[ChatMessage::user("hi")],
            CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!(out.content, "OK");

        let captured = server.await.unwrap().to_ascii_lowercase();
        assert!(
            captured.contains("user-agent: snaplex/"),
            "expected Snaplex User-Agent header, got:\n{captured}"
        );

        // Verify attach_provider_headers injects x-opencode-session only for opencode.ai hosts
        let client = build_http_client(&cfg.proxy, Some(Duration::from_secs(5))).unwrap();
        let req_oc = attach_provider_headers(
            client.post("https://opencode.ai/zen/go/v1/chat/completions"),
            "https://opencode.ai/zen/go/v1/chat/completions",
            Some("sess-123"),
        )
        .build()
        .unwrap();
        assert_eq!(
            req_oc
                .headers()
                .get("x-opencode-session")
                .and_then(|v| v.to_str().ok()),
            Some("sess-123")
        );

        let req_other = attach_provider_headers(
            client.post("https://api.deepseek.com/v1/chat/completions"),
            "https://api.deepseek.com/v1/chat/completions",
            Some("sess-123"),
        )
        .build()
        .unwrap();
        assert!(req_other.headers().get("x-opencode-session").is_none());
    }

    #[test]
    fn models_url_normalizes_standard_and_completions_urls() {
        assert_eq!(
            models_url("https://api.openai.com/v1"),
            "https://api.openai.com/v1/models"
        );
        assert_eq!(
            models_url("https://api.openai.com/v1/"),
            "https://api.openai.com/v1/models"
        );
        assert_eq!(
            models_url("https://api.openai.com/v1/chat/completions"),
            "https://api.openai.com/v1/models"
        );
        assert_eq!(
            models_url("https://api.openai.com/v1/models/"),
            "https://api.openai.com/v1/models"
        );
        assert_eq!(
            ollama_tags_fallback_url("http://127.0.0.1:11434/v1"),
            Some("http://127.0.0.1:11434/api/tags".into())
        );
        assert_eq!(
            ollama_tags_fallback_url("http://127.0.0.1:11434/v1/chat/completions"),
            Some("http://127.0.0.1:11434/api/tags".into())
        );
    }

    #[test]
    fn parse_models_response_supports_openai_ollama_gemini_and_dedup() {
        let openai_raw = r#"{"data":[{"id":"gpt-4o","owned_by":"openai"},{"id":"b-model","owned_by":"  "},{"id":"gpt-4o","owned_by":"dup"},{"id":"Alpha","owned_by":"acme"}]}"#;
        let parsed = parse_models_response(openai_raw, false).unwrap();
        assert_eq!(
            parsed,
            vec![
                RemoteModelInfo {
                    id: "Alpha".into(),
                    owned_by: Some("acme".into()),
                    capabilities: None,
                },
                RemoteModelInfo {
                    id: "b-model".into(),
                    owned_by: None,
                    capabilities: None,
                },
                RemoteModelInfo {
                    id: "gpt-4o".into(),
                    owned_by: Some("openai".into()),
                    capabilities: None,
                },
            ]
        );

        let ollama_raw = r#"{"models":[{"name":"qwen2.5:7b"},{"name":"llama3.2-vision:latest"},{"name":""}]}"#;
        let ollama = parse_models_response(ollama_raw, false).unwrap();
        assert_eq!(
            ollama.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["llama3.2-vision:latest", "qwen2.5:7b"]
        );

        let gemini_raw = r#"{"data":[{"id":"models/gemini-2.5-pro"},{"id":"models/gemini-2.5-flash"}]}"#;
        let gemini = parse_models_response(gemini_raw, true).unwrap();
        assert_eq!(
            gemini.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["gemini-2.5-flash", "gemini-2.5-pro"]
        );

        let bare_array = r#"["z-model", {"id": "a-model"}, {"name": "m-model"}]"#;
        let bare = parse_models_response(bare_array, false).unwrap();
        assert_eq!(
            bare.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["a-model", "m-model", "z-model"]
        );

        let err = parse_models_response(r#"{"unexpected":true}"#, false).unwrap_err();
        assert_eq!(err.kind, AiErrorKind::InvalidResponse);
    }

    #[tokio::test]
    async fn fetch_provider_models_mock_http_and_ollama_fallback() {
        let proxy = ProxyConfig {
            mode: ProxyMode::None,
            url: String::new(),
        };

        // 1. OpenAI-compatible GET /v1/models with Bearer auth
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let body = r#"{"data":[{"id":"gpt-4o","owned_by":"openai"},{"id":"gpt-4.1-mini","owned_by":"openai"}]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            req
        });
        let provider = ProviderConfig {
            id: "openai".into(),
            name: "OpenAI".into(),
            base_url: format!("http://{addr}/v1"),
            models: vec![],
            requires_api_key: true,
            supports_vision: true,
            enabled: true,
            is_builtin: true,
            key_ref: "openai".into(),
        };
        let res = fetch_provider_models(&provider, Some("sk-secret-123"), &proxy)
            .await
            .expect("fetch models ok");
        let captured = server.await.unwrap();
        assert!(captured.starts_with("GET /v1/models "));
        assert!(captured
            .to_ascii_lowercase()
            .contains("authorization: bearer sk-secret-123"));
        assert_eq!(res.models.len(), 2);
        assert_eq!(res.models[0].id, "gpt-4.1-mini");
        assert_eq!(res.endpoint, format!("http://{addr}/v1/models"));

        // 2. HTTP 401 classification
        let listener401 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr401 = listener401.local_addr().unwrap();
        let server401 = tokio::spawn(async move {
            let (mut sock, _) = listener401.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = sock.read(&mut buf).await;
            let body = r#"{"error":{"message":"invalid key"}}"#;
            let resp = format!(
                "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        });
        let mut p401 = provider.clone();
        p401.base_url = format!("http://{addr401}/v1");
        let err = fetch_provider_models(&p401, Some("bad-key"), &proxy)
            .await
            .expect_err("must return 401");
        assert_eq!(err.kind, AiErrorKind::Unauthorized401);
        let _ = server401.await;

        // 3. Keyless Ollama 404 -> /api/tags fallback
        let listener_fb = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_fb = listener_fb.local_addr().unwrap();
        let server_fb = tokio::spawn(async move {
            let mut seen_paths = Vec::new();
            for _ in 0..2 {
                let (mut sock, _) = listener_fb.accept().await.unwrap();
                let mut buf = [0u8; 2048];
                let n = sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let first_line = req.lines().next().unwrap_or("").to_string();
                seen_paths.push(first_line.clone());
                let resp = if first_line.starts_with("GET /v1/models ") {
                    let body = "not found";
                    format!(
                        "HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else {
                    let body = r#"{"models":[{"name":"qwen2.5:7b"}]}"#;
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                };
                let _ = sock.write_all(resp.as_bytes()).await;
            }
            seen_paths
        });
        let ollama = ProviderConfig {
            id: "ollama".into(),
            name: "Ollama".into(),
            base_url: format!("http://{addr_fb}/v1"),
            models: vec![],
            requires_api_key: false,
            supports_vision: true,
            enabled: true,
            is_builtin: true,
            key_ref: "ollama".into(),
        };
        let fb_res = fetch_provider_models(&ollama, None, &proxy)
            .await
            .expect("ollama fallback ok");
        let seen = server_fb.await.unwrap();
        assert!(seen[0].starts_with("GET /v1/models "));
        assert!(seen[1].starts_with("GET /api/tags "));
        assert_eq!(fb_res.endpoint, format!("http://{addr_fb}/api/tags"));
        assert_eq!(fb_res.models.len(), 1);
        assert_eq!(fb_res.models[0].id, "qwen2.5:7b");
    }

    #[test]
    fn auto_model_params_handles_standard_and_reasoning_models() {
        for standard in ["deepseek-chat", "gpt-4.1-mini", "gpt-4o", "gemini-2.5-flash"] {
            assert!(!is_reasoning_model(standard), "{standard} should be standard");
        }
        assert_eq!(
            auto_model_params("deepseek-chat", AutoParamScenario::Fast),
            (Some(0.2), None)
        );
        assert_eq!(
            auto_model_params("deepseek-chat", AutoParamScenario::Intensive),
            (Some(0.3), None)
        );
        assert_eq!(
            auto_model_params("gpt-4.1-mini", AutoParamScenario::Chat),
            (Some(0.6), None)
        );
        assert_eq!(
            auto_model_params("gpt-4o", AutoParamScenario::Vision),
            (Some(0.2), None)
        );

        for reasoning in [
            "o4-mini",
            "openai/o3-mini",
            "o1",
            "o1-preview",
            "deepseek-reasoner",
            "deepseek-r1",
            "deepseek_r1",
            "deepseek-v4.1-flash",
            "deepseek-flash",
            "qwq-32b",
            "claude-3.7-sonnet-thinking",
        ] {
            assert!(is_reasoning_model(reasoning), "{reasoning} should be reasoning");
            assert_eq!(
                auto_model_params(reasoning, AutoParamScenario::Fast),
                (None, None)
            );
            assert_eq!(
                auto_model_params(reasoning, AutoParamScenario::Chat),
                (None, None)
            );
        }
    }

    #[test]
    fn sse_parser_extracts_reasoning_content_and_finish_reason() {
        let mut parser = SseLineParser::default();
        let raw = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"思考\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning\":\"中\",\"content\":\"答\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        let bytes = raw.as_bytes();
        // Split right inside multi-byte UTF-8 character "思"
        let split_pos = raw.find('思').unwrap() + 1;
        let mut events = parser.push_bytes(&bytes[..split_pos]).unwrap();
        events.extend(parser.push_bytes(&bytes[split_pos..]).unwrap());
        assert_eq!(
            events,
            vec![
                SseParsedEvent::ReasoningDelta("思考".into()),
                SseParsedEvent::ReasoningDelta("中".into()),
                SseParsedEvent::Delta("答".into()),
                SseParsedEvent::FinishReason("length".into()),
                SseParsedEvent::Done,
            ]
        );
    }

    #[test]
    fn resolve_reasoning_param_clamps_and_handles_toggle() {
        let go_caps = ModelCapabilities {
            reasoning: Some(true),
            reasoning_efforts: vec!["low".into(), "high".into(), "max".into()],
            reasoning_toggle: false,
            ..Default::default()
        };
        assert_eq!(resolve_reasoning_param(ReasoningEffort::Auto, Some(&go_caps)), None);
        assert_eq!(
            resolve_reasoning_param(ReasoningEffort::Off, Some(&go_caps)),
            Some(ReasoningRequestParam::Effort("low".into()))
        );
        assert_eq!(
            resolve_reasoning_param(ReasoningEffort::Medium, Some(&go_caps)),
            Some(ReasoningRequestParam::Effort("low".into()))
        );
        assert_eq!(
            resolve_reasoning_param(ReasoningEffort::XHigh, Some(&go_caps)),
            Some(ReasoningRequestParam::Effort("high".into()))
        );

        let toggle_caps = ModelCapabilities {
            reasoning: Some(true),
            reasoning_efforts: vec!["low".into(), "high".into(), "max".into()],
            reasoning_toggle: true,
            ..Default::default()
        };
        assert_eq!(
            resolve_reasoning_param(ReasoningEffort::Off, Some(&toggle_caps)),
            Some(ReasoningRequestParam::ThinkingDisabled)
        );

        let non_reasoning = ModelCapabilities {
            reasoning: Some(false),
            ..Default::default()
        };
        assert_eq!(
            resolve_reasoning_param(ReasoningEffort::High, Some(&non_reasoning)),
            None
        );
    }

    #[test]
    fn parse_models_response_extracts_openrouter_capabilities() {
        let raw = r#"{
            "data": [{
                "id": "deepseek/deepseek-v4.1-flash",
                "context_length": 1000000,
                "top_provider": {"max_completion_tokens": 384000},
                "supported_parameters": ["temperature", "reasoning"],
                "architecture": {"input_modalities": ["text", "image"]}
            }]
        }"#;
        let parsed = parse_models_response(raw, false).unwrap();
        let caps = parsed[0].capabilities.as_ref().expect("caps extracted");
        assert_eq!(caps.context_window, Some(1_000_000));
        assert_eq!(caps.max_output_tokens, Some(384_000));
        assert_eq!(caps.reasoning, Some(true));
        assert_eq!(caps.supports_vision, Some(true));
        assert_eq!(caps.source.as_deref(), Some("provider_api"));
    }

    #[tokio::test]
    async fn stream_request_body_omits_max_tokens_and_sends_reasoning_params() {
        let proxy = ProxyConfig {
            mode: ProxyMode::None,
            url: String::new(),
        };

        async fn capture_body(cfg: AiEndpointConfig) -> String {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap();
                let req_text = String::from_utf8_lossy(&buf[..n]).to_string();
                let sse = concat!(
                    "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"plan\"}}]}\n\n",
                    "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\n",
                    "data: [DONE]\n\n"
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                let _ = sock.write_all(resp.as_bytes()).await;
                req_text
            });

            let mut c = cfg;
            c.base_url = format!("http://{addr}/v1");
            let mut got_reasoning = String::new();
            let mut got_content = String::new();
            let out = stream_chat_completion(
                &c,
                &[ChatMessage::user("hi")],
                CancellationToken::new(),
                |ch| match ch {
                    StreamChunk::Content(s) => got_content.push_str(s),
                    StreamChunk::Reasoning(s) => got_reasoning.push_str(s),
                    StreamChunk::ServerToolStatus(_) => {}
                },
            )
            .await
            .unwrap();
            assert_eq!(out.reasoning, "plan");
            assert_eq!(out.content, "done");
            assert_eq!(out.finish_reason.as_deref(), Some("stop"));
            assert_eq!(got_reasoning, "plan");
            assert_eq!(got_content, "done");

            let full_req = server.await.unwrap();
            full_req.split("\r\n\r\n").nth(1).unwrap_or("").to_string()
        }

        let body_effort = capture_body(AiEndpointConfig {
            base_url: String::new(),
            api_key: None,
            model: "deepseek-v4.1-flash".into(),
            temperature: Some(0.3),
            max_tokens: None,
            reasoning_param: Some(ReasoningRequestParam::Effort("low".into())),
            tools: None,
            tool_choice: None,
            proxy: proxy.clone(),
            session_id: None,
        })
        .await;
        let v1: Value = serde_json::from_str(&body_effort).unwrap();
        assert!(v1.get("max_tokens").is_none(), "max_tokens must be omitted");
        assert_eq!(v1.get("reasoning_effort").and_then(Value::as_str), Some("low"));

        let body_disabled = capture_body(AiEndpointConfig {
            base_url: String::new(),
            api_key: None,
            model: "deepseek-v4.1-flash".into(),
            temperature: Some(0.3),
            max_tokens: None,
            reasoning_param: Some(ReasoningRequestParam::ThinkingDisabled),
            tools: None,
            tool_choice: None,
            proxy,
            session_id: None,
        })
        .await;
        let v2: Value = serde_json::from_str(&body_disabled).unwrap();
        assert!(v2.get("max_tokens").is_none());
        assert_eq!(
            v2.get("thinking").and_then(|t| t.get("type")).and_then(Value::as_str),
            Some("disabled")
        );
    }

    #[tokio::test]
    async fn sse_assembles_incremental_tool_calls_and_citations() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            let req_text = String::from_utf8_lossy(&buf[..n]).to_string();
            let sse = concat!(
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_abc\",\"type\":\"function\",\"function\":{\"name\":\"web_search\",\"arguments\":\"{\\\"query\\\":\\\"ru\"}}]}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"st 2026\\\"}\"}}]}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"annotations\":[{\"type\":\"url_citation\",\"url_citation\":{\"url\":\"https://rust-lang.org\",\"title\":\"Rust\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
                "data: [DONE]\n\n"
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                sse.len(),
                sse
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            req_text
        });

        let cfg = AiEndpointConfig {
            base_url: format!("http://{addr}/v1"),
            api_key: None,
            model: "deepseek-v4.1-flash".into(),
            temperature: Some(0.5),
            max_tokens: None,
            reasoning_param: None,
            tools: Some(crate::ai::web_search::openai_web_search_tools()),
            tool_choice: None,
            proxy: ProxyConfig {
                mode: ProxyMode::None,
                url: String::new(),
            },
            session_id: None,
        };
        let out = stream_chat_completion(
            &cfg,
            &[ChatMessage::user("search rust 2026")],
            CancellationToken::new(),
            |_| {},
        )
        .await
        .expect("stream ok");
        let full_req = server.await.unwrap();
        let req_body = full_req.split("\r\n\r\n").nth(1).unwrap_or("");
        assert!(req_body.contains("\"tools\""), "request body must include tools");
        assert_eq!(out.finish_reason.as_deref(), Some("tool_calls"));
        assert_eq!(out.tool_calls.len(), 1);
        assert_eq!(out.tool_calls[0].id, "call_abc");
        assert_eq!(out.tool_calls[0].function.name, "web_search");
        assert_eq!(out.tool_calls[0].function.arguments, "{\"query\":\"rust 2026\"}");
        assert_eq!(out.citations.len(), 1);
        assert_eq!(out.citations[0].url, "https://rust-lang.org");
        assert_eq!(out.citations[0].title, "Rust");
    }

    #[tokio::test]
    async fn non_streaming_json_error_body_with_200_surfaces_error() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = sock.read(&mut buf).await;
            let body = r#"{"error":{"message":"upstream quota exhausted"}}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        });

        let cfg = AiEndpointConfig {
            base_url: format!("http://{addr}/v1"),
            api_key: None,
            model: "test-model".into(),
            temperature: None,
            max_tokens: None,
            reasoning_param: None,
            tools: None,
            tool_choice: None,
            proxy: ProxyConfig {
                mode: ProxyMode::None,
                url: String::new(),
            },
            session_id: None,
        };
        let err = stream_chat_completion(
            &cfg,
            &[ChatMessage::user("hi")],
            CancellationToken::new(),
            |_| {},
        )
        .await
        .expect_err("must surface JSON error");
        assert_eq!(err.kind, AiErrorKind::InvalidResponse);
        assert!(err.message.contains("upstream quota exhausted"));
        let _ = server.await;
    }

    #[tokio::test]
    async fn non_streaming_json_null_error_field_succeeds_and_string_error_surfaces() {
        // Case 1: {"error": null, "choices": [...]} must succeed (not fail with bogus error)
        let listener1 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr1 = listener1.local_addr().unwrap();
        let s1 = tokio::spawn(async move {
            let (mut sock, _) = listener1.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = sock.read(&mut buf).await;
            let body = r#"{"error":null,"choices":[{"message":{"content":"ok response"},"finish_reason":"stop"}]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        });

        let cfg1 = AiEndpointConfig {
            base_url: format!("http://{addr1}/v1"),
            api_key: None,
            model: "test-model".into(),
            temperature: None,
            max_tokens: None,
            reasoning_param: None,
            tools: None,
            tool_choice: None,
            proxy: ProxyConfig {
                mode: ProxyMode::None,
                url: String::new(),
            },
            session_id: None,
        };
        let out = stream_chat_completion(
            &cfg1,
            &[ChatMessage::user("hi")],
            CancellationToken::new(),
            |_| {},
        )
        .await
        .expect("error:null must not fail valid completion");
        assert_eq!(out.content, "ok response");
        let _ = s1.await;

        // Case 2: {"error": "string error message"} must surface message
        let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr2 = listener2.local_addr().unwrap();
        let s2 = tokio::spawn(async move {
            let (mut sock, _) = listener2.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = sock.read(&mut buf).await;
            let body = r#"{"error":"rate limit hit"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        });

        let mut cfg2 = cfg1;
        cfg2.base_url = format!("http://{addr2}/v1");
        let err = stream_chat_completion(
            &cfg2,
            &[ChatMessage::user("hi")],
            CancellationToken::new(),
            |_| {},
        )
        .await
        .expect_err("string error must fail");
        assert_eq!(err.kind, AiErrorKind::InvalidResponse);
        assert!(err.message.contains("rate limit hit"));
        let _ = s2.await;

        // Case 3: SSE line with "error": null must succeed
        let mut parser = SseLineParser::default();
        let evs = parser
            .push_bytes(
                b"data: {\"error\":null,\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n",
            )
            .expect("SSE error:null must not fail");
        assert_eq!(evs, vec![SseParsedEvent::Delta("hi".into())]);
    }

    #[tokio::test]
    async fn stream_error_body_respects_cancel_and_test_connection_rejects_200_error_json() {
        // 1. Stalled HTTP 502 error body must abort promptly on cancel_token
        let listener_err = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_err = listener_err.local_addr().unwrap();
        let server_err = tokio::spawn(async move {
            let (mut sock, _) = listener_err.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = sock.read(&mut buf).await;
            let _ = sock
                .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Type: text/plain\r\nContent-Length: 4096\r\n\r\npartial")
                .await;
            tokio::time::sleep(Duration::from_secs(10)).await;
        });

        let cancel = CancellationToken::new();
        let cancel_bg = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(80)).await;
            cancel_bg.cancel();
        });

        let cfg = AiEndpointConfig {
            base_url: format!("http://{addr_err}/v1"),
            api_key: None,
            model: "test-model".into(),
            temperature: None,
            max_tokens: None,
            reasoning_param: None,
            tools: None,
            tool_choice: None,
            proxy: ProxyConfig {
                mode: ProxyMode::None,
                url: String::new(),
            },
            session_id: None,
        };
        let t0 = Instant::now();
        let err = stream_chat_completion(&cfg, &[ChatMessage::user("hi")], cancel, |_| {})
            .await
            .expect_err("stalled 502 body must cancel");
        assert_eq!(err.kind, AiErrorKind::Cancelled);
        assert!(t0.elapsed() < Duration::from_secs(2));
        server_err.abort();

        // 2. test_provider_connection must reject HTTP 200 with {"error": ...}
        let listener_conn = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_conn = listener_conn.local_addr().unwrap();
        let server_conn = tokio::spawn(async move {
            let (mut sock, _) = listener_conn.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = sock.read(&mut buf).await;
            let body = r#"{"error":{"message":"invalid token"}}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        });

        let provider = ProviderConfig {
            id: "mock".into(),
            name: "Mock".into(),
            base_url: format!("http://{addr_conn}/v1"),
            models: vec!["m".into()],
            requires_api_key: false,
            supports_vision: false,
            enabled: true,
            is_builtin: false,
            key_ref: "mock".into(),
        };
        let conn_err = test_provider_connection(
            &provider,
            None,
            "m",
            &ProxyConfig {
                mode: ProxyMode::None,
                url: String::new(),
            },
            false,
        )
        .await
        .expect_err("HTTP 200 error payload must fail connection test");
        assert_eq!(conn_err.kind, AiErrorKind::InvalidResponse);
        assert!(conn_err.message.contains("invalid token"));
        let _ = server_conn.await;

        // 3. Vision probe returning HTTP 200 HTML (non-JSON) must report vision_ok = Some(false)
        let listener_vis = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_vis = listener_vis.local_addr().unwrap();
        let server_vis = tokio::spawn(async move {
            for idx in 0..2 {
                let (mut sock, _) = listener_vis.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let (ct, body) = if idx == 0 {
                    (
                        "application/json",
                        r#"{"choices":[{"message":{"content":"OK"},"finish_reason":"stop"}]}"#,
                    )
                } else {
                    ("text/html", "<html><body>502 Bad Gateway</body></html>")
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        let mut p_vis = provider.clone();
        p_vis.base_url = format!("http://{addr_vis}/v1");
        let vis_res = test_provider_connection(
            &p_vis,
            None,
            "m",
            &ProxyConfig {
                mode: ProxyMode::None,
                url: String::new(),
            },
            true,
        )
        .await
        .expect("text probe ok, vision probe reports failure");
        assert!(vis_res.ok);
        assert!(vis_res.vision_tested);
        assert_eq!(
            vis_res.vision_ok,
            Some(false),
            "non-JSON HTTP 200 vision response must NOT report vision_ok=true"
        );
        let _ = server_vis.await;

        // 4. parse_models_response surfaces HTTP 200 upstream error JSON
        let m_err = parse_models_response(r#"{"error":{"message":"model list forbidden"}}"#, false)
            .expect_err("models 200 error JSON must fail");
        assert!(m_err.message.contains("model list forbidden"));

        // 5. SseLineParser rejects oversized unterminated line without unbounded growth
        let mut big_parser = SseLineParser::default();
        let big_chunk = vec![b'a'; MAX_SSE_LINE_BUFFER_BYTES + 1];
        let sse_err = big_parser
            .push_bytes(&big_chunk)
            .expect_err("oversized SSE buffer must fail");
        assert_eq!(sse_err.kind, AiErrorKind::InvalidResponse);

        // 6. classify_http_error extracts string error / message / detail shapes cleanly
        let err_str = classify_http_error(400, r#"{"error":"bad request string"}"#);
        assert!(err_str.message.contains("bad request string"));
        assert!(!err_str.message.contains("{\"error\""));
        let err_detail = classify_http_error(422, r#"{"detail":"invalid field"}"#);
        assert!(err_detail.message.contains("invalid field"));
        assert!(!err_detail.message.contains("{\"detail\""));
        let err_msg = classify_http_error(500, r#"{"message":"gateway overloaded"}"#);
        assert!(err_msg.message.contains("gateway overloaded"));
        assert!(!err_msg.message.contains("{\"message\""));

        // 7. encode_bgra_to_png_bytes preserves RGB channels and downscales accurately
        let mut bgra_sample = vec![0u8; 4 * 2 * 4];
        bgra_sample[0..4].copy_from_slice(&[11, 22, 33, 0]); // B=11, G=22, R=33
        let png = encode_bgra_to_png_bytes(4, 2, &bgra_sample, 2048).expect("encode rgb png");
        let decoded = image::load_from_memory(&png).expect("decode rgb png");
        assert_eq!(decoded.width(), 4);
        assert_eq!(decoded.height(), 2);
        assert_eq!(decoded.to_rgb8().get_pixel(0, 0).0, [33, 22, 11]);

        // 8. Pre-cancelled stream_chat_completion returns Cancelled immediately before HTTP I/O
        let pre_cancel = CancellationToken::new();
        pre_cancel.cancel();
        let pre_cfg = AiEndpointConfig {
            base_url: "http://127.0.0.1:1/v1".into(),
            api_key: None,
            model: "m".into(),
            proxy: ProxyConfig {
                mode: ProxyMode::None,
                url: String::new(),
            },
            max_tokens: None,
            temperature: None,
            reasoning_param: None,
            tools: None,
            tool_choice: None,
            session_id: None,
        };
        let pre_err = stream_chat_completion(
            &pre_cfg,
            &[ChatMessage::user("hi")],
            pre_cancel,
            |_| {},
        )
        .await
        .expect_err("pre-cancelled stream must fail immediately");
        assert_eq!(pre_err.kind, AiErrorKind::Cancelled);

        // 9. read_body_capped accepts exact max_bytes and rejects max_bytes + 1
        let listener_cap = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_cap = listener_cap.local_addr().unwrap();
        let server_cap = tokio::spawn(async move {
            for body in ["12345", "123456"] {
                let (mut sock, _) = listener_cap.accept().await.unwrap();
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        let http = build_http_client(
            &ProxyConfig {
                mode: ProxyMode::None,
                url: String::new(),
            },
            Some(Duration::from_secs(5)),
        )
        .unwrap();
        let no_cancel = CancellationToken::new();
        let r_exact = http.get(format!("http://{addr_cap}/exact")).send().await.unwrap();
        let ok_body = read_body_capped(r_exact, &no_cancel, Duration::from_secs(5), 5, true, None)
            .await
            .expect("exact max_bytes body should succeed");
        assert_eq!(ok_body, "12345");
        let r_over = http.get(format!("http://{addr_cap}/over")).send().await.unwrap();
        let over_err = read_body_capped(r_over, &no_cancel, Duration::from_secs(5), 5, true, None)
            .await
            .expect_err("body exceeding max_bytes must fail");
        assert_eq!(over_err.kind, AiErrorKind::InvalidResponse);
        let _ = server_cap.await;
    }
}
