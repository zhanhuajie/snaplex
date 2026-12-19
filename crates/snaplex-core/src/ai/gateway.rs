//! OpenAI-Compatible streaming Chat Completions gateway with proxy, VLM encoding,
//! cancellation support, and classified error handling (PRD §2.C1 & §3.2).

use crate::ai::prompts::ChatMessage;
use crate::models::{Result, SnaplexError};
use crate::storage::config::{ProviderConfig, ProxyConfig, ProxyMode};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use futures_util::StreamExt;
use image::codecs::png::PngEncoder;
use image::imageops::FilterType;
use image::{ColorType, ImageEncoder, RgbaImage};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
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
}

/// Automatically determine optimal `(temperature, max_tokens)` for the given model and scenario.
/// Returns `temperature: None` for reasoning models so APIs that reject custom temperature succeed.
pub fn auto_model_params(model: &str, scenario: AutoParamScenario) -> (Option<f32>, u32) {
    if is_reasoning_model(model) {
        return (None, 8192);
    }
    match scenario {
        AutoParamScenario::Fast => (Some(0.2), 2048),
        AutoParamScenario::Intensive => (Some(0.3), 4096),
        AutoParamScenario::Chat => (Some(0.6), 4096),
        AutoParamScenario::Vision => (Some(0.2), 2048),
    }
}

#[derive(Debug, Clone)]
pub struct AiEndpointConfig {
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
    pub temperature: Option<f32>,
    pub max_tokens: u32,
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchModelsResult {
    pub models: Vec<RemoteModelInfo>,
    pub latency_ms: u64,
    pub endpoint: String,
}

pub fn build_http_client(
    proxy: &ProxyConfig,
    timeout: Duration,
) -> std::result::Result<reqwest::Client, AiError> {
    let mut builder = reqwest::Client::builder()
        .user_agent(concat!("Snaplex/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .timeout(timeout);

    match proxy.mode {
        ProxyMode::None => {
            builder = builder.no_proxy();
        }
        ProxyMode::System => {
            // reqwest reads system/env proxies by default
        }
        ProxyMode::Custom => {
            let trimmed = proxy.url.trim();
            if trimmed.is_empty() {
                return Err(AiError::new(
                    AiErrorKind::ProxyFailed,
                    "已选择自定义代理，但代理地址为空",
                ));
            }
            let p = reqwest::Proxy::all(trimmed).map_err(|e| {
                AiError::new(
                    AiErrorKind::ProxyFailed,
                    format!("自定义代理地址无效 ({trimmed}): {e}"),
                )
            })?;
            builder = builder.proxy(p);
        }
    }

    builder.build().map_err(|e| {
        AiError::new(
            AiErrorKind::Network,
            format!("初始化 HTTP 客户端失败: {e}"),
        )
    })
}

/// Convert cropped BGRA pixels to an opaque PNG `data:image/png;base64,...` URL,
/// scaling down proportionally if either dimension exceeds `max_edge` (default 2048px).
pub fn encode_bgra_for_vlm(
    width: u32,
    height: u32,
    bgra: &[u8],
    max_edge: u32,
) -> Result<String> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| SnaplexError::Ai("image dimensions overflow".into()))?;
    if bgra.len() < expected || width == 0 || height == 0 {
        return Err(SnaplexError::Ai("invalid BGRA crop dimensions".into()));
    }

    let mut rgba = Vec::with_capacity(expected);
    for px in bgra[..expected].chunks_exact(4) {
        rgba.push(px[2]);
        rgba.push(px[1]);
        rgba.push(px[0]);
        rgba.push(255);
    }

    let mut img = RgbaImage::from_raw(width, height, rgba)
        .ok_or_else(|| SnaplexError::Ai("failed to construct RGBA image".into()))?;

    let longest = width.max(height);
    if max_edge > 0 && longest > max_edge {
        let scale = max_edge as f64 / longest as f64;
        let new_w = ((width as f64) * scale).round().max(1.0) as u32;
        let new_h = ((height as f64) * scale).round().max(1.0) as u32;
        img = image::imageops::resize(&img, new_w, new_h, FilterType::Triangle);
    }

    let mut png_bytes = Vec::new();
    let encoder = PngEncoder::new(&mut png_bytes);
    encoder
        .write_image(img.as_raw(), img.width(), img.height(), ColorType::Rgba8.into())
        .map_err(|e| SnaplexError::Ai(format!("encode VLM png: {e}")))?;

    Ok(format!("data:image/png;base64,{}", BASE64.encode(png_bytes)))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SseParsedEvent {
    Delta(String),
    Done,
}

/// Incremental byte-buffered OpenAI SSE parser that safely handles UTF-8 sequences
/// split across arbitrary network packet boundaries.
#[derive(Default)]
pub struct SseLineParser {
    buf: Vec<u8>,
    finished: bool,
}

impl SseLineParser {
    pub fn push_bytes(&mut self, chunk: &[u8]) -> std::result::Result<Vec<SseParsedEvent>, AiError> {
        if self.finished {
            return Ok(Vec::new());
        }
        self.buf.extend_from_slice(chunk);
        let mut events = Vec::new();

        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let mut line_bytes: Vec<u8> = self.buf.drain(..=pos).collect();
            if line_bytes.ends_with(b"\n") {
                line_bytes.pop();
            }
            if line_bytes.ends_with(b"\r") {
                line_bytes.pop();
            }
            if line_bytes.is_empty() {
                continue;
            }
            let line = String::from_utf8_lossy(&line_bytes);
            if let Some(ev) = parse_sse_data_line(line.trim())? {
                let is_done = ev == SseParsedEvent::Done;
                events.push(ev);
                if is_done {
                    self.finished = true;
                    break;
                }
            }
        }
        Ok(events)
    }

    pub fn finish(&mut self) -> std::result::Result<Vec<SseParsedEvent>, AiError> {
        if self.finished || self.buf.is_empty() {
            return Ok(Vec::new());
        }
        let line_bytes = std::mem::take(&mut self.buf);
        let line = String::from_utf8_lossy(&line_bytes);
        if let Some(ev) = parse_sse_data_line(line.trim())? {
            return Ok(vec![ev]);
        }
        Ok(Vec::new())
    }
}

fn parse_sse_data_line(trimmed: &str) -> std::result::Result<Option<SseParsedEvent>, AiError> {
    if trimmed.is_empty() || trimmed.starts_with(':') {
        return Ok(None);
    }
    let Some(rest) = trimmed.strip_prefix("data:") else {
        return Ok(None);
    };
    let payload = rest.trim();
    if payload.is_empty() {
        return Ok(None);
    }
    if payload == "[DONE]" {
        return Ok(Some(SseParsedEvent::Done));
    }

    let val: Value = serde_json::from_str(payload).map_err(|e| {
        AiError::new(
            AiErrorKind::InvalidResponse,
            format!("解析 SSE JSON 块失败: {e}"),
        )
    })?;

    if let Some(err_obj) = val.get("error") {
        let msg = err_obj
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("上游返回流式错误");
        return Err(AiError::new(AiErrorKind::InvalidResponse, msg.to_string()));
    }

    let delta = extract_delta_text(&val);
    if delta.is_empty() {
        Ok(None)
    } else {
        Ok(Some(SseParsedEvent::Delta(delta)))
    }
}

fn extract_delta_text(val: &Value) -> String {
    let Some(choice) = val.get("choices").and_then(|c| c.get(0)) else {
        return String::new();
    };
    if let Some(s) = choice
        .get("delta")
        .and_then(|d| d.get("content"))
        .and_then(|c| c.as_str())
    {
        return s.to_string();
    }
    if let Some(s) = choice
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_str())
    {
        return s.to_string();
    }
    String::new()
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
                .and_then(|e| e.get("message"))
                .and_then(|m| m.as_str())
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
        let (raw_id, owned_by) = if let Some(s) = item.as_str() {
            (s, None)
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
            (id_str, owner)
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

/// Stream an OpenAI-Compatible Chat Completion request with instant `CancellationToken` support.
pub async fn stream_chat_completion<F>(
    cfg: &AiEndpointConfig,
    messages: &[ChatMessage],
    cancel_token: CancellationToken,
    mut on_delta: F,
) -> std::result::Result<String, AiError>
where
    F: FnMut(&str) + Send,
{
    if cfg.base_url.trim().is_empty() || cfg.model.trim().is_empty() {
        return Err(AiError::new(
            AiErrorKind::MissingConfig,
            "未配置有效的供应商 Base URL 或模型 ID",
        ));
    }

    let client = build_http_client(&cfg.proxy, Duration::from_secs(90))?;
    let url = chat_completions_url(&cfg.base_url);
    let mut body = json!({
        "model": cfg.model,
        "messages": messages,
        "max_tokens": cfg.max_tokens,
        "stream": true,
    });
    if let Some(t) = cfg.temperature {
        body["temperature"] = json!(t);
    }

    let mut req = client.post(&url).json(&body);
    if let Some(key) = cfg.api_key.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        req = req.bearer_auth(key);
    }
    req = attach_provider_headers(req, &url, cfg.session_id.as_deref());

    let resp = tokio::select! {
        _ = cancel_token.cancelled() => {
            return Err(AiError::new(AiErrorKind::Cancelled, "已停止生成"));
        }
        res = req.send() => {
            res.map_err(|e| classify_reqwest_error(e, &cfg.proxy))?
        }
    };

    let status = resp.status();
    if !status.is_success() {
        let code = status.as_u16();
        let err_body = resp.text().await.unwrap_or_default();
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
        let raw_json = tokio::select! {
            _ = cancel_token.cancelled() => {
                return Err(AiError::new(AiErrorKind::Cancelled, "已停止生成"));
            }
            res = resp.text() => {
                res.map_err(|e| classify_reqwest_error(e, &cfg.proxy))?
            }
        };
        let val: Value = serde_json::from_str(&raw_json).map_err(|e| {
            AiError::new(
                AiErrorKind::InvalidResponse,
                format!("解析非流式 JSON 响应失败: {e}"),
            )
        })?;
        let full = extract_delta_text(&val);
        if !full.is_empty() {
            on_delta(&full);
        }
        return Ok(full);
    }

    let mut parser = SseLineParser::default();
    let mut full_text = String::new();
    let mut stream = resp.bytes_stream();

    loop {
        let next_item = tokio::select! {
            _ = cancel_token.cancelled() => {
                return Err(AiError::new(AiErrorKind::Cancelled, "已停止生成"));
            }
            item = stream.next() => item,
        };

        let Some(chunk_res) = next_item else {
            for ev in parser.finish()? {
                if let SseParsedEvent::Delta(delta) = ev {
                    on_delta(&delta);
                    full_text.push_str(&delta);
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
                    on_delta(&delta);
                    full_text.push_str(&delta);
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

    Ok(full_text)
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

    let client = build_http_client(proxy, Duration::from_secs(20))?;
    let url = chat_completions_url(&provider.base_url);
    let t0 = Instant::now();

    let text_body = json!({
        "model": model,
        "messages": [ChatMessage::user("Reply with exactly: OK")],
        "temperature": 0.0,
        "max_tokens": 16,
        "stream": false,
    });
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
    let status = resp.status();
    if !status.is_success() {
        let code = status.as_u16();
        let body = resp.text().await.unwrap_or_default();
        return Err(classify_http_error(code, &body));
    }

    let raw = resp
        .text()
        .await
        .map_err(|e| classify_reqwest_error(e, proxy))?;
    let val: Value = serde_json::from_str(&raw).map_err(|e| {
        AiError::new(
            AiErrorKind::InvalidResponse,
            format!("连接返回非标准 JSON: {e}"),
        )
    })?;
    let reply = extract_delta_text(&val);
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
            "max_tokens": 16,
            "stream": false,
        });
        let mut v_req = client.post(&url).json(&v_body);
        if let Some(key) = api_key.map(str::trim).filter(|s| !s.is_empty()) {
            v_req = v_req.bearer_auth(key);
        }
        v_req = attach_provider_headers(v_req, &url, Some(&test_session_id));
        match v_req.send().await {
            Ok(vr) if vr.status().is_success() => {
                vision_ok = Some(true);
                vision_note = Some("多模态图像输入支持正常".into());
            }
            Ok(vr) => {
                let code = vr.status().as_u16();
                let body = vr.text().await.unwrap_or_default();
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

    let client = build_http_client(proxy, Duration::from_secs(20))?;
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

    if !status.is_success() {
        let code = status.as_u16();
        let body = resp.text().await.unwrap_or_default();
        return Err(classify_http_error(code, &body));
    }

    let raw = resp
        .text()
        .await
        .map_err(|e| classify_reqwest_error(e, proxy))?;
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
            max_tokens: 128,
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
            |d| chunks.push(d.to_string()),
        )
        .await
        .expect("stream success");
        assert_eq!(full, "Hello World");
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
            max_tokens: 16,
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
        assert_eq!(out, "OK");

        let captured = server.await.unwrap().to_ascii_lowercase();
        assert!(
            captured.contains("user-agent: snaplex/"),
            "expected Snaplex User-Agent header, got:\n{captured}"
        );

        // Verify attach_provider_headers injects x-opencode-session only for opencode.ai hosts
        let client = build_http_client(&cfg.proxy, Duration::from_secs(5)).unwrap();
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
                },
                RemoteModelInfo {
                    id: "b-model".into(),
                    owned_by: None,
                },
                RemoteModelInfo {
                    id: "gpt-4o".into(),
                    owned_by: Some("openai".into()),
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
            (Some(0.2), 2048)
        );
        assert_eq!(
            auto_model_params("deepseek-chat", AutoParamScenario::Intensive),
            (Some(0.3), 4096)
        );
        assert_eq!(
            auto_model_params("gpt-4.1-mini", AutoParamScenario::Chat),
            (Some(0.6), 4096)
        );
        assert_eq!(
            auto_model_params("gpt-4o", AutoParamScenario::Vision),
            (Some(0.2), 2048)
        );

        for reasoning in [
            "o4-mini",
            "openai/o3-mini",
            "o1",
            "o1-preview",
            "deepseek-reasoner",
            "deepseek-r1",
            "deepseek_r1",
            "qwq-32b",
            "claude-3.7-sonnet-thinking",
        ] {
            assert!(is_reasoning_model(reasoning), "{reasoning} should be reasoning");
            assert_eq!(
                auto_model_params(reasoning, AutoParamScenario::Fast),
                (None, 8192)
            );
            assert_eq!(
                auto_model_params(reasoning, AutoParamScenario::Chat),
                (None, 8192)
            );
        }
    }
}
