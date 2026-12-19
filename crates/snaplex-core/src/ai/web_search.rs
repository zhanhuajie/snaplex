//! Automatic web search & URL fetch module for Ask AI:
//! - Uses DeepSeek's native `deepseek_web_search` / `deepseek_read_url` tools when chatting directly with `api.deepseek.com`
//! - Uses DeepSeek's standalone `/v1/tools/search` & `/v1/tools/fetch` APIs (reusing any configured DeepSeek key)
//! - Falls back gracefully to keyless Bing / DuckDuckGo Lite HTML search and direct HTTP text extraction

use crate::ai::gateway::build_http_client;
use crate::ai::search::percent_encode_query;
use crate::storage::config::ProxyConfig;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::net::IpAddr;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

pub const MAX_FETCH_CHARS: usize = 12_000;
const MAX_SEARCH_ITEMS: usize = 8;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WebSearchSource {
    pub title: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSearchResultItem {
    pub title: String,
    pub url: String,
    pub snippet: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebFetchResult {
    pub title: String,
    pub url: String,
    pub content: String,
}

#[derive(Debug, Clone)]
pub enum WebSearchBackend {
    DeepSeekApi { base_url: String, api_key: String },
    KeylessFallback,
}

pub fn is_deepseek_official_url(base_url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(base_url.trim()) else {
        return false;
    };
    parsed
        .host_str()
        .map(|h| h.eq_ignore_ascii_case("api.deepseek.com"))
        .unwrap_or(false)
}

fn deepseek_v1_root(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    let stripped = trimmed
        .strip_suffix("/chat/completions")
        .or_else(|| trimmed.strip_suffix("/models"))
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    if stripped.ends_with("/v1") {
        stripped.to_string()
    } else {
        format!("{stripped}/v1")
    }
}

pub fn deepseek_tools_search_url(base_url: &str) -> String {
    format!("{}/tools/search", deepseek_v1_root(base_url))
}

pub fn deepseek_tools_fetch_url(base_url: &str) -> String {
    format!("{}/tools/fetch", deepseek_v1_root(base_url))
}

pub fn deepseek_native_search_tools() -> Vec<Value> {
    vec![
        json!({
            "type": "deepseek_web_search",
            "name": "deepseek_web_search"
        }),
        json!({
            "type": "deepseek_read_url",
            "name": "deepseek_read_url"
        }),
    ]
}

pub fn openai_web_search_tools() -> Vec<Value> {
    vec![
        json!({
            "type": "function",
            "function": {
                "name": "web_search",
                "description": "Search the live web for current, real-time, or external factual information. Call only when the user's question needs up-to-date facts or web verification; do NOT call for translation, code explanation, text polishing, or evergreen knowledge.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": {
                            "type": "string",
                            "description": "Concise search query (supports site: and quoted phrases)."
                        },
                        "count": {
                            "type": "integer",
                            "minimum": 1,
                            "maximum": 8,
                            "description": "Number of results to return (default 6)."
                        }
                    },
                    "required": ["query"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "read_url",
                "description": "Fetch and read the clean main text of a specific HTTP/HTTPS webpage URL when search snippets are insufficient or the user provided a link.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "url": {
                            "type": "string",
                            "description": "Full http:// or https:// URL to read."
                        }
                    },
                    "required": ["url"]
                }
            }
        }),
    ]
}

fn is_disallowed_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
        }
    }
}

/// Validate that a URL is safe for server-side/client-side web fetching (no SSRF to local/private networks).
pub fn validate_http_url(raw: &str) -> std::result::Result<reqwest::Url, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 8192 {
        return Err("无效的 URL 长度".into());
    }
    let parsed = reqwest::Url::parse(trimmed).map_err(|e| format!("URL 解析失败: {e}"))?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => return Err(format!("不支持的协议: {other}")),
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("出于安全考虑，不允许包含账号密码的 URL".into());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "URL 缺少主机名".to_string())?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty() || host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") {
        return Err("出于安全考虑，不允许访问本地地址".into());
    }
    let ip_candidate = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = ip_candidate.parse::<IpAddr>() {
        if is_disallowed_ip(ip) {
            return Err("出于安全考虑，不允许访问内网或回环地址".into());
        }
    }
    Ok(parsed)
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut end = s.len();
    let mut count = 0;
    for (idx, _) in s.char_indices() {
        if count == max_chars {
            end = idx;
            break;
        }
        count += 1;
    }
    format!("{}...(已截断)", &s[..end])
}

pub async fn search_via_deepseek(
    base_url: &str,
    api_key: &str,
    proxy: &ProxyConfig,
    cancel_token: CancellationToken,
    query: &str,
    ori_question: Option<&str>,
    count: usize,
) -> std::result::Result<Vec<WebSearchResultItem>, String> {
    let q = query.trim();
    if q.is_empty() {
        return Err("搜索关键词为空".into());
    }
    let client = build_http_client(proxy, Some(Duration::from_secs(20))).map_err(|e| e.message)?;
    let endpoint = deepseek_tools_search_url(base_url);
    let mut body = json!({
        "query": q,
        "count": count.clamp(1, 10),
        "need_content": false,
    });
    if let Some(ori) = ori_question.map(str::trim).filter(|s| !s.is_empty()) {
        body["ori_question"] = json!(truncate_chars(ori, 2000));
    }

    let req = client.post(&endpoint).bearer_auth(api_key.trim()).json(&body);
    let resp = tokio::select! {
        _ = cancel_token.cancelled() => return Err("cancelled".into()),
        res = req.send() => res.map_err(|e| format!("DeepSeek 搜索请求失败: {e}"))?,
    };
    if !resp.status().is_success() {
        let code = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        let snippet: String = text.trim().chars().take(200).collect();
        return Err(format!("DeepSeek 搜索返回 HTTP {code}: {snippet}"));
    }
    let raw = tokio::select! {
        _ = cancel_token.cancelled() => return Err("cancelled".into()),
        res = resp.text() => res.map_err(|e| format!("读取搜索响应失败: {e}"))?,
    };
    let val: Value = serde_json::from_str(&raw).map_err(|e| format!("解析搜索 JSON 失败: {e}"))?;
    let mut items = Vec::new();
    if let Some(arr) = val.get("results").and_then(Value::as_array) {
        for r in arr.iter().take(MAX_SEARCH_ITEMS) {
            let url = r
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if url.is_empty() {
                continue;
            }
            let title = r
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or(&url)
                .trim()
                .to_string();
            let snippet = r
                .get("snippet")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let summary = r
                .get("summary")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    r.get("content")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or(&snippet)
                .to_string();
            items.push(WebSearchResultItem {
                title,
                url,
                snippet,
                summary: truncate_chars(&summary, 1500),
            });
        }
    }
    Ok(items)
}

pub async fn fetch_via_deepseek(
    base_url: &str,
    api_key: &str,
    proxy: &ProxyConfig,
    cancel_token: CancellationToken,
    url: &str,
) -> std::result::Result<WebFetchResult, String> {
    let validated = validate_http_url(url)?;
    let client = build_http_client(proxy, Some(Duration::from_secs(20))).map_err(|e| e.message)?;
    let endpoint = deepseek_tools_fetch_url(base_url);
    let body = json!({ "url": validated.as_str() });

    let req = client.post(&endpoint).bearer_auth(api_key.trim()).json(&body);
    let resp = tokio::select! {
        _ = cancel_token.cancelled() => return Err("cancelled".into()),
        res = req.send() => res.map_err(|e| format!("DeepSeek 抓页请求失败: {e}"))?,
    };
    if !resp.status().is_success() {
        let code = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        let snippet: String = text.trim().chars().take(200).collect();
        return Err(format!("DeepSeek 抓页返回 HTTP {code}: {snippet}"));
    }
    let raw = tokio::select! {
        _ = cancel_token.cancelled() => return Err("cancelled".into()),
        res = resp.text() => res.map_err(|e| format!("读取抓页响应失败: {e}"))?,
    };
    let val: Value = serde_json::from_str(&raw).map_err(|e| format!("解析抓页 JSON 失败: {e}"))?;
    let title = val
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let content = val
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    Ok(WebFetchResult {
        title,
        url: validated.to_string(),
        content: truncate_chars(&content, MAX_FETCH_CHARS),
    })
}

fn decode_html_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp..];
        if let Some(semi) = after.find(';').filter(|&i| i <= 10) {
            let ent = &after[1..semi];
            let replaced = match ent {
                "amp" => Some("&".to_string()),
                "lt" => Some("<".to_string()),
                "gt" => Some(">".to_string()),
                "quot" => Some("\"".to_string()),
                "apos" | "#39" | "#x27" => Some("'".to_string()),
                "nbsp" => Some(" ".to_string()),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => u32::from_str_radix(&ent[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
                    .map(|c| c.to_string()),
                _ if ent.starts_with('#') => ent[1..]
                    .parse::<u32>()
                    .ok()
                    .and_then(char::from_u32)
                    .map(|c| c.to_string()),
                _ => None,
            };
            if let Some(r) = replaced {
                out.push_str(&r);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = &after[1..];
    }
    out.push_str(rest);
    out
}

fn strip_tag_block(html: &str, tag_name: &str) -> String {
    let open_needle = format!("<{tag_name}");
    let close_needle = format!("</{tag_name}>");
    let mut out = String::with_capacity(html.len());
    let lower = html.to_ascii_lowercase();
    let mut idx = 0;

    while idx < html.len() {
        let Some(rel_start) = lower[idx..].find(&open_needle) else {
            out.push_str(&html[idx..]);
            break;
        };
        let start = idx + rel_start;
        // Make sure it's actually this tag name (next char is whitespace, '>', or '/')
        let after_name = start + open_needle.len();
        let boundary_ok = lower
            .as_bytes()
            .get(after_name)
            .map(|&b| b == b'>' || b == b'/' || b.is_ascii_whitespace())
            .unwrap_or(false);
        if !boundary_ok {
            out.push_str(&html[idx..after_name]);
            idx = after_name;
            continue;
        }
        out.push_str(&html[idx..start]);
        if let Some(rel_close) = lower[after_name..].find(&close_needle) {
            idx = after_name + rel_close + close_needle.len();
        } else {
            break;
        }
    }
    out
}

pub fn html_to_clean_text(html: &str) -> String {
    let mut s = strip_tag_block(html, "script");
    s = strip_tag_block(&s, "style");
    s = strip_tag_block(&s, "noscript");
    s = strip_tag_block(&s, "svg");

    let mut plain = String::with_capacity(s.len() / 2);
    let mut in_tag = false;
    let mut tag_buf = String::new();
    for ch in s.chars() {
        if in_tag {
            if ch == '>' {
                let t = tag_buf.trim().to_ascii_lowercase();
                if t.starts_with("br")
                    || t.starts_with("/p")
                    || t.starts_with("/div")
                    || t.starts_with("/li")
                    || t.starts_with("/h")
                    || t.starts_with("/tr")
                {
                    plain.push('\n');
                } else {
                    plain.push(' ');
                }
                tag_buf.clear();
                in_tag = false;
            } else if tag_buf.len() < 32 {
                tag_buf.push(ch);
            }
        } else if ch == '<' {
            in_tag = true;
            tag_buf.clear();
        } else {
            plain.push(ch);
        }
    }

    let decoded = decode_html_entities(&plain);
    let mut lines = Vec::new();
    for raw_line in decoded.lines() {
        let collapsed = raw_line.split_whitespace().collect::<Vec<_>>().join(" ");
        if !collapsed.is_empty() {
            lines.push(collapsed);
        }
    }
    lines.join("\n")
}

fn extract_html_title(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let Some(start) = lower.find("<title") else {
        return String::new();
    };
    let Some(gt_rel) = lower[start..].find('>') else {
        return String::new();
    };
    let body_start = start + gt_rel + 1;
    let Some(end_rel) = lower[body_start..].find("</title>") else {
        return String::new();
    };
    let raw = &html[body_start..body_start + end_rel];
    decode_html_entities(&html_to_clean_text(raw))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn extract_attr(tag: &str, attr: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let needle = format!("{attr}=");
    let pos = lower.find(&needle)?;
    let rest = &tag[pos + needle.len()..];
    let bytes = rest.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    if bytes[0] == b'"' || bytes[0] == b'\'' {
        let quote = bytes[0] as char;
        let inner = &rest[1..];
        let end = inner.find(quote)?;
        Some(decode_html_entities(&inner[..end]))
    } else {
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '>')
            .unwrap_or(rest.len());
        Some(decode_html_entities(&rest[..end]))
    }
}

pub fn parse_bing_search_html(html: &str, count: usize) -> Vec<WebSearchResultItem> {
    let mut items = Vec::new();
    let mut rest = html;
    let limit = count.clamp(1, MAX_SEARCH_ITEMS);

    while items.len() < limit {
        let Some(pos) = rest.find("class=\"b_algo\"") else {
            break;
        };
        let block_start = pos;
        let after = &rest[block_start + 14..];
        let block_end = after.find("class=\"b_algo\"").unwrap_or(after.len());
        let block = &after[..block_end];
        rest = &after[block_end..];

        let Some(h2_pos) = block.find("<h2") else {
            continue;
        };
        let h2_slice = &block[h2_pos..];
        let Some(a_pos) = h2_slice.find("<a ") else {
            continue;
        };
        let a_slice = &h2_slice[a_pos..];
        let Some(a_gt) = a_slice.find('>') else {
            continue;
        };
        let a_tag = &a_slice[..a_gt + 1];
        let Some(href) = extract_attr(a_tag, "href") else {
            continue;
        };
        let url = href.trim().to_string();
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            continue;
        }
        let a_inner_start = a_gt + 1;
        let Some(a_end) = a_slice[a_inner_start..].find("</a>") else {
            continue;
        };
        let title = html_to_clean_text(&a_slice[a_inner_start..a_inner_start + a_end])
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if title.is_empty() {
            continue;
        }

        let snippet = if let Some(p_pos) = block.find("<p") {
            let p_slice = &block[p_pos..];
            if let (Some(p_gt), Some(p_end)) = (p_slice.find('>'), p_slice.find("</p>")) {
                if p_end > p_gt {
                    html_to_clean_text(&p_slice[p_gt + 1..p_end])
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                } else {
                    String::new()
                }
            } else {
                String::new()
            }
        } else {
            String::new()
        };

        items.push(WebSearchResultItem {
            title,
            url,
            summary: snippet.clone(),
            snippet,
        });
    }
    items
}

pub fn parse_ddg_lite_html(html: &str, count: usize) -> Vec<WebSearchResultItem> {
    let mut items = Vec::new();
    let mut rest = html;
    let limit = count.clamp(1, MAX_SEARCH_ITEMS);

    while items.len() < limit {
        let Some(link_class_pos) = rest.find("result-link") else {
            break;
        };
        let search_back = rest[..link_class_pos].rfind("<a ").unwrap_or(link_class_pos);
        let a_slice = &rest[search_back..];
        let Some(a_gt) = a_slice.find('>') else {
            rest = &rest[link_class_pos + 11..];
            continue;
        };
        let a_tag = &a_slice[..a_gt + 1];
        let a_inner_start = a_gt + 1;
        let Some(a_end) = a_slice[a_inner_start..].find("</a>") else {
            rest = &rest[link_class_pos + 11..];
            continue;
        };
        let after_a = &a_slice[a_inner_start + a_end + 4..];
        rest = after_a;

        let Some(href) = extract_attr(a_tag, "href") else {
            continue;
        };
        let url = href.trim().to_string();
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            continue;
        }
        let title = html_to_clean_text(&a_slice[a_inner_start..a_inner_start + a_end])
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if title.is_empty() {
            continue;
        }

        let next_link = after_a.find("result-link").unwrap_or(after_a.len());
        let window = &after_a[..next_link];
        let snippet = if let Some(sn_pos) = window.find("result-snippet") {
            let sn_slice = &window[sn_pos..];
            if let (Some(gt), Some(td_end)) = (sn_slice.find('>'), sn_slice.find("</td>")) {
                if td_end > gt {
                    html_to_clean_text(&sn_slice[gt + 1..td_end])
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                } else {
                    String::new()
                }
            } else {
                String::new()
            }
        } else {
            String::new()
        };

        items.push(WebSearchResultItem {
            title,
            url,
            summary: snippet.clone(),
            snippet,
        });
    }
    items
}

pub async fn search_keyless_fallback(
    proxy: &ProxyConfig,
    cancel_token: CancellationToken,
    query: &str,
    count: usize,
) -> std::result::Result<Vec<WebSearchResultItem>, String> {
    let q = query.trim();
    if q.is_empty() {
        return Err("搜索关键词为空".into());
    }
    let client = build_http_client(proxy, Some(Duration::from_secs(12))).map_err(|e| e.message)?;
    let encoded = percent_encode_query(q);

    // 1. Bing HTML
    let bing_url = format!("https://www.bing.com/search?q={encoded}&count={}", count.clamp(1, 10));
    let bing_req = client
        .get(&bing_url)
        .header("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8")
        .header(
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
        );
    let bing_res = tokio::select! {
        _ = cancel_token.cancelled() => return Err("cancelled".into()),
        res = bing_req.send() => res,
    };
    if let Ok(resp) = bing_res {
        if resp.status().is_success() {
            if let Ok(html) = resp.text().await {
                let parsed = parse_bing_search_html(&html, count);
                if !parsed.is_empty() {
                    return Ok(parsed);
                }
            }
        }
    }

    // 2. DuckDuckGo Lite fallback
    let ddg_url = format!("https://lite.duckduckgo.com/lite/?q={encoded}");
    let ddg_req = client
        .get(&ddg_url)
        .header("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8")
        .header(
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
        );
    let ddg_res = tokio::select! {
        _ = cancel_token.cancelled() => return Err("cancelled".into()),
        res = ddg_req.send() => res.map_err(|e| format!("备用搜索请求失败: {e}"))?,
    };
    if !ddg_res.status().is_success() {
        return Err(format!("备用搜索返回 HTTP {}", ddg_res.status().as_u16()));
    }
    let html = ddg_res
        .text()
        .await
        .map_err(|e| format!("读取备用搜索响应失败: {e}"))?;
    Ok(parse_ddg_lite_html(&html, count))
}

pub async fn fetch_keyless_fallback(
    proxy: &ProxyConfig,
    cancel_token: CancellationToken,
    url: &str,
) -> std::result::Result<WebFetchResult, String> {
    let validated = validate_http_url(url)?;
    let client = build_http_client(proxy, Some(Duration::from_secs(15))).map_err(|e| e.message)?;
    let req = client
        .get(validated.as_str())
        .header("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8")
        .header(
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
        );
    let resp = tokio::select! {
        _ = cancel_token.cancelled() => return Err("cancelled".into()),
        res = req.send() => res.map_err(|e| format!("抓取网页失败: {e}"))?,
    };
    if !resp.status().is_success() {
        return Err(format!("抓取网页返回 HTTP {}", resp.status().as_u16()));
    }
    let raw = tokio::select! {
        _ = cancel_token.cancelled() => return Err("cancelled".into()),
        res = resp.text() => res.map_err(|e| format!("读取网页内容失败: {e}"))?,
    };
    let title = extract_html_title(&raw);
    let content = html_to_clean_text(&raw);
    Ok(WebFetchResult {
        title,
        url: validated.to_string(),
        content: truncate_chars(&content, MAX_FETCH_CHARS),
    })
}

pub async fn execute_web_search(
    backend: &WebSearchBackend,
    proxy: &ProxyConfig,
    cancel_token: CancellationToken,
    query: &str,
    ori_question: Option<&str>,
    count: usize,
) -> std::result::Result<Vec<WebSearchResultItem>, String> {
    match backend {
        WebSearchBackend::DeepSeekApi { base_url, api_key } => {
            match search_via_deepseek(
                base_url,
                api_key,
                proxy,
                cancel_token.clone(),
                query,
                ori_question,
                count,
            )
            .await
            {
                Ok(items) => Ok(items),
                Err(err) if err == "cancelled" => Err(err),
                Err(err) => {
                    tracing::warn!(error = %err, "DeepSeek search failed; falling back to keyless search");
                    search_keyless_fallback(proxy, cancel_token, query, count).await
                }
            }
        }
        WebSearchBackend::KeylessFallback => {
            search_keyless_fallback(proxy, cancel_token, query, count).await
        }
    }
}

pub async fn execute_read_url(
    backend: &WebSearchBackend,
    proxy: &ProxyConfig,
    cancel_token: CancellationToken,
    url: &str,
) -> std::result::Result<WebFetchResult, String> {
    match backend {
        WebSearchBackend::DeepSeekApi { base_url, api_key } => {
            match fetch_via_deepseek(base_url, api_key, proxy, cancel_token.clone(), url).await {
                Ok(res) => Ok(res),
                Err(err) if err == "cancelled" => Err(err),
                Err(err) => {
                    tracing::warn!(error = %err, "DeepSeek fetch failed; falling back to keyless HTTP fetch");
                    fetch_keyless_fallback(proxy, cancel_token, url).await
                }
            }
        }
        WebSearchBackend::KeylessFallback => {
            fetch_keyless_fallback(proxy, cancel_token, url).await
        }
    }
}

pub fn format_search_results_for_tool(query: &str, items: &[WebSearchResultItem]) -> String {
    if items.is_empty() {
        return format!("No web search results found for query: {query}");
    }
    let mut out = format!("Web search results for \"{query}\":\n\n");
    for (i, item) in items.iter().enumerate() {
        let body = if !item.summary.trim().is_empty() {
            item.summary.trim()
        } else {
            item.snippet.trim()
        };
        out.push_str(&format!(
            "[{}] {}\nURL: {}\n{}\n\n",
            i + 1,
            item.title,
            item.url,
            body
        ));
    }
    out.trim_end().to_string()
}

pub fn format_fetch_result_for_tool(res: &WebFetchResult) -> String {
    let title_line = if res.title.trim().is_empty() {
        String::new()
    } else {
        format!("Title: {}\n", res.title.trim())
    };
    format!(
        "{title_line}URL: {}\n\n{}",
        res.url,
        if res.content.trim().is_empty() {
            "(empty page content)"
        } else {
            res.content.trim()
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::config::ProxyMode;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn url_helpers_and_ssrf_validation() {
        assert!(is_deepseek_official_url("https://api.deepseek.com/v1"));
        assert!(is_deepseek_official_url("https://API.DEEPSEEK.COM"));
        assert!(!is_deepseek_official_url("https://opencode.ai/zen/go/v1"));
        assert_eq!(
            deepseek_tools_search_url("https://api.deepseek.com/v1"),
            "https://api.deepseek.com/v1/tools/search"
        );
        assert_eq!(
            deepseek_tools_search_url("https://api.deepseek.com"),
            "https://api.deepseek.com/v1/tools/search"
        );
        assert_eq!(
            deepseek_tools_fetch_url("https://api.deepseek.com/v1/chat/completions"),
            "https://api.deepseek.com/v1/tools/fetch"
        );

        assert!(validate_http_url("https://example.com/article").is_ok());
        assert!(validate_http_url("file:///C:/Windows/win.ini").is_err());
        assert!(validate_http_url("http://127.0.0.1:8080/secret").is_err());
        assert!(validate_http_url("http://localhost:3000").is_err());
        assert!(validate_http_url("http://192.168.1.1").is_err());
        assert!(validate_http_url("https://user:pass@example.com").is_err());
    }

    #[test]
    fn html_parsers_extract_bing_ddg_and_clean_text() {
        let bing_html = r#"
            <ol>
              <li class="b_algo">
                <h2><a href="https://example.com/a">Rust <b>News</b></a></h2>
                <div class="b_caption"><p>Latest Rust release &amp; notes.</p></div>
              </li>
              <li class="b_algo">
                <h2><a href="https://example.org/b">Second Result</a></h2>
                <p>Another snippet.</p>
              </li>
            </ol>
        "#;
        let bing = parse_bing_search_html(bing_html, 5);
        assert_eq!(bing.len(), 2);
        assert_eq!(bing[0].title, "Rust News");
        assert_eq!(bing[0].url, "https://example.com/a");
        assert_eq!(bing[0].snippet, "Latest Rust release & notes.");

        let ddg_html = r#"
            <tr>
              <td><a rel="nofollow" href="https://docs.rs/tokio" class="result-link">Tokio Docs</a></td>
            </tr>
            <tr>
              <td class="result-snippet">Async runtime for Rust &lt;3.</td>
            </tr>
        "#;
        let ddg = parse_ddg_lite_html(ddg_html, 5);
        assert_eq!(ddg.len(), 1);
        assert_eq!(ddg[0].title, "Tokio Docs");
        assert_eq!(ddg[0].url, "https://docs.rs/tokio");
        assert_eq!(ddg[0].snippet, "Async runtime for Rust <3.");

        let dirty = "<html><head><title>Hello &amp; World</title><script>var x=1;</script></head><body><h1>Hi</h1><p>Line 1</p><style>.a{}</style><p>Line 2</p></body></html>";
        assert_eq!(extract_html_title(dirty), "Hello & World");
        let clean = html_to_clean_text(dirty);
        assert!(clean.contains("Hi"));
        assert!(clean.contains("Line 1"));
        assert!(clean.contains("Line 2"));
        assert!(!clean.contains("var x=1"));
        assert!(!clean.contains(".a{}"));
    }

    #[tokio::test]
    async fn deepseek_search_and_fetch_mock_http() {
        let proxy = ProxyConfig {
            mode: ProxyMode::None,
            url: String::new(),
        };

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let body = r#"{
                "results": [{
                    "title": "DeepSeek Docs",
                    "url": "https://api-docs.deepseek.com/",
                    "snippet": "Short snippet",
                    "summary": "Detailed summary for LLM"
                }]
            }"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            req
        });

        let items = search_via_deepseek(
            &format!("http://{addr}/v1"),
            "sk-test-ds",
            &proxy,
            CancellationToken::new(),
            "deepseek api",
            Some("How to use deepseek search?"),
            5,
        )
        .await
        .expect("search ok");
        let req_text = server.await.unwrap();
        assert!(req_text.starts_with("POST /v1/tools/search "));
        assert!(req_text.to_ascii_lowercase().contains("authorization: bearer sk-test-ds"));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "DeepSeek Docs");
        assert_eq!(items[0].summary, "Detailed summary for LLM");

        let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr2 = listener2.local_addr().unwrap();
        let server2 = tokio::spawn(async move {
            let (mut sock, _) = listener2.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let body = r##"{"title":"My Page","content":"# Heading\nBody text"}"##;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            req
        });

        let fetched = fetch_via_deepseek(
            &format!("http://{addr2}/v1"),
            "sk-test-ds",
            &proxy,
            CancellationToken::new(),
            "https://example.com/page",
        )
        .await
        .expect("fetch ok");
        let req2 = server2.await.unwrap();
        assert!(req2.starts_with("POST /v1/tools/fetch "));
        assert_eq!(fetched.title, "My Page");
        assert!(fetched.content.contains("# Heading"));
    }
}
