//! Query cleaning, strict UTF-8 RFC 3986 percent-encoding, reverse image search uploaders,
//! and default-browser launch helpers (PRD §2.B5).

use crate::models::{Result, SnaplexError};
use crate::storage::config::{ImageSearchEngine, ProxyConfig, ProxyMode};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

pub const DEFAULT_SEARCH_MAX_CHARS: usize = 400;
pub const DEFAULT_SEARCH_TEMPLATE: &str = "https://www.google.com/search?q={query}";
const MAX_EXTERNAL_URL_LEN: usize = 8192;
const MAX_IMAGE_SEARCH_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const BROWSER_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SearchQueryResult {
    pub cleaned: String,
    pub truncated: bool,
    pub original_len: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SearchUrlResult {
    pub url: String,
    pub query: SearchQueryResult,
}

/// Collapse linebreaks, tabs, and repeated whitespace into single spaces, then safely
/// truncate to `max_chars` Unicode scalar values.
pub fn clean_search_query(raw: &str, max_chars: usize) -> SearchQueryResult {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let original_len = collapsed.chars().count();
    let max_limit = if max_chars == 0 {
        DEFAULT_SEARCH_MAX_CHARS
    } else {
        max_chars
    };

    if original_len > max_limit {
        let cleaned: String = collapsed.chars().take(max_limit).collect();
        SearchQueryResult {
            cleaned: cleaned.trim_end().to_string(),
            truncated: true,
            original_len,
        }
    } else {
        SearchQueryResult {
            cleaned: collapsed,
            truncated: false,
            original_len,
        }
    }
}

/// Strict UTF-8 RFC 3986 percent-encoding (correctly encodes `# & + ? %` and multibyte UTF-8).
pub fn percent_encode_query(s: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(s.len() * 3);
    for &b in s.as_bytes() {
        let unreserved = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

pub fn build_search_url(raw: &str, template: &str, max_chars: usize) -> SearchUrlResult {
    let query = clean_search_query(raw, max_chars);
    let encoded = percent_encode_query(&query.cleaned);
    let tpl = if template.trim().is_empty() {
        DEFAULT_SEARCH_TEMPLATE
    } else {
        template.trim()
    };
    let url = if tpl.contains("{query}") {
        tpl.replace("{query}", &encoded)
    } else {
        format!("{tpl}{encoded}")
    };
    SearchUrlResult { url, query }
}

/// Validate an external URL before passing it to `ShellExecuteW` / OS default browser.
/// Rejects empty/oversized inputs, control characters, malformed URLs, and non-`http(s)`/`mailto` schemes.
pub fn validate_browser_url(raw: &str) -> std::result::Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_EXTERNAL_URL_LEN {
        return Err("无效的外部链接长度".into());
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err("外部链接包含非法控制字符".into());
    }
    let parsed = reqwest::Url::parse(trimmed).map_err(|_| "无效的外部链接格式".to_string())?;
    match parsed.scheme() {
        "http" | "https" => {
            if parsed.host_str().map(str::is_empty).unwrap_or(true) {
                return Err("无效的外部链接格式".into());
            }
            Ok(trimmed.to_string())
        }
        "mailto" => Ok(trimmed.to_string()),
        _ => Err("仅允许打开 http / https / mailto 外部链接".into()),
    }
}

#[cfg(windows)]
pub fn open_url_in_default_browser(url: &str) -> Result<()> {
    use windows::core::{w, PCWSTR};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let validated = validate_browser_url(url).map_err(SnaplexError::Platform)?;
    let url_wide: Vec<u16> = validated.encode_utf16().chain(std::iter::once(0)).collect();
    let res = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(url_wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecuteW returns an HINSTANCE > 32 on success.
    if (res.0 as isize) <= 32 {
        return Err(SnaplexError::Platform(format!(
            "ShellExecuteW failed with code {}",
            res.0 as isize
        )));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn open_url_in_default_browser(url: &str) -> Result<()> {
    let validated = validate_browser_url(url).map_err(SnaplexError::Platform)?;
    let status = std::process::Command::new("/usr/bin/open")
        .arg(&validated)
        .status()
        .map_err(|e| SnaplexError::Platform(format!("open url failed: {e}")))?;
    if !status.success() {
        return Err(SnaplexError::Platform(format!(
            "open returned non-zero status: {status}"
        )));
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn open_url_in_default_browser(url: &str) -> Result<()> {
    let _ = validate_browser_url(url).map_err(SnaplexError::Platform)?;
    Err(SnaplexError::Platform(
        "default browser launch is only implemented on Windows and macOS".into(),
    ))
}

/// Validate a custom reverse-image-search URL template and build the full search URL.
pub fn build_image_search_url(
    engine: ImageSearchEngine,
    custom_template: &str,
    image_url: &str,
) -> std::result::Result<String, String> {
    let img = image_url.trim();
    if !(img.starts_with("http://") || img.starts_with("https://")) {
        return Err("图片链接无效，必须以 http:// 或 https:// 开头".into());
    }
    let enc = percent_encode_query(img);
    let url = match engine {
        ImageSearchEngine::GoogleLens => {
            format!("https://lens.google.com/uploadbyurl?url={enc}")
        }
        ImageSearchEngine::Bing => {
            format!("https://www.bing.com/images/search?view=detailv2&iss=sbi&form=SBIIRP&q=imgurl:{enc}")
        }
        ImageSearchEngine::Baidu => {
            format!("https://graph.baidu.com/details?isfromtusoupc=1&tn=pc&carousel=0&promotion_name=pc_image_shituindex&extUiData%5BisLogoShow%5D=1&image={enc}")
        }
        ImageSearchEngine::Yandex => {
            format!("https://yandex.com/images/search?rpt=imageview&url={enc}")
        }
        ImageSearchEngine::Saucenao => {
            format!("https://saucenao.com/search.php?url={enc}")
        }
        ImageSearchEngine::Tineye => {
            format!("https://tineye.com/search?url={enc}")
        }
        ImageSearchEngine::Custom => {
            let tpl = custom_template.trim();
            if !(tpl.starts_with("http://") || tpl.starts_with("https://")) {
                return Err("自定义搜图模板无效，请填写以 http:// 或 https:// 开头的 URL".into());
            }
            if tpl.contains("{image_url}") {
                tpl.replace("{image_url}", &enc)
            } else {
                format!("{tpl}{enc}")
            }
        }
    };
    Ok(url)
}

fn build_image_search_client(
    proxy: &ProxyConfig,
    follow_redirects: bool,
) -> std::result::Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder()
        .user_agent(BROWSER_UA)
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(20));

    if !follow_redirects {
        builder = builder.redirect(reqwest::redirect::Policy::none());
    }

    match proxy.mode {
        ProxyMode::None => {
            builder = builder.no_proxy();
        }
        ProxyMode::System => {}
        ProxyMode::Custom => {
            let trimmed = proxy.url.trim();
            if trimmed.is_empty() {
                return Err("已选择自定义代理，但代理地址为空".into());
            }
            let p = reqwest::Proxy::all(trimmed)
                .map_err(|e| format!("自定义代理地址无效 ({trimmed}): {e}"))?;
            builder = builder.proxy(p);
        }
    }

    builder
        .build()
        .map_err(|e| format!("初始化搜图 HTTP 客户端失败: {e}"))
}

fn build_multipart_body(
    boundary: &str,
    fields: &[(&str, &str)],
    file: Option<(&str, &str, &str, &[u8])>,
) -> Vec<u8> {
    let extra = file.map(|(_, _, _, b)| b.len()).unwrap_or(0);
    let field_len: usize = fields.iter().map(|(k, v)| k.len() + v.len() + 64).sum();
    let mut body = Vec::with_capacity(extra + field_len + 256);
    for (name, val) in fields {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n{val}\r\n").as_bytes(),
        );
    }
    if let Some((file_field, filename, content_type, bytes)) = file {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            format!(
                "Content-Disposition: form-data; name=\"{file_field}\"; filename=\"{filename}\"\r\nContent-Type: {content_type}\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    body
}

fn resolve_location_url(base: &str, location: &str) -> String {
    let loc = location.trim();
    if loc.starts_with("http://") || loc.starts_with("https://") {
        return loc.to_string();
    }
    if let Ok(base_url) = reqwest::Url::parse(base) {
        if let Ok(joined) = base_url.join(loc) {
            return joined.to_string();
        }
    }
    loc.to_string()
}

fn parse_bing_sbi_location(location: &str) -> std::result::Result<(String, Option<String>), String> {
    let results_url = resolve_location_url("https://www.bing.com", location);
    if !(results_url.starts_with("http://") || results_url.starts_with("https://")) {
        return Err("Bing 视觉搜索未返回有效跳转地址".into());
    }
    let blob_url = reqwest::Url::parse(&results_url).ok().and_then(|parsed| {
        parsed
            .query_pairs()
            .find(|(k, _)| k == "vsimg")
            .map(|(_, v)| v.trim().to_string())
            .filter(|v| v.starts_with("http://") || v.starts_with("https://"))
    });
    Ok((results_url, blob_url))
}

fn parse_yandex_cbir_json(raw: &str) -> std::result::Result<(String, Option<String>), String> {
    let val: Value =
        serde_json::from_str(raw).map_err(|e| format!("解析 Yandex 搜图 JSON 失败: {e}"))?;
    let params = val
        .get("blocks")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|b| b.get("params"))
        .ok_or_else(|| "Yandex 搜图响应缺少 params 字段".to_string())?;

    let cbir_id = params
        .get("cbirId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let orig_url = params
        .get("originalImageUrl")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
        .map(str::to_string);

    let results_url = match (cbir_id, orig_url.as_deref()) {
        (Some(id), Some(url)) => format!(
            "https://yandex.com/images/search?rpt=imageview&cbir_id={}&url={}",
            percent_encode_query(id),
            percent_encode_query(url)
        ),
        (Some(id), None) => format!(
            "https://yandex.com/images/search?rpt=imageview&cbir_id={}",
            percent_encode_query(id)
        ),
        (None, Some(url)) => format!(
            "https://yandex.com/images/search?rpt=imageview&url={}",
            percent_encode_query(url)
        ),
        (None, None) => return Err("Yandex 搜图未返回 cbirId 或图片链接".into()),
    };

    Ok((results_url, orig_url))
}

async fn upload_bing_sbi_direct(
    png_bytes: &[u8],
    proxy: &ProxyConfig,
) -> std::result::Result<(String, Option<String>), String> {
    let client = build_image_search_client(proxy, false)?;
    let boundary = format!("----SnaplexBoundary{}", uuid::Uuid::new_v4().simple());
    let encoded_bin = BASE64.encode(png_bytes);
    let body = build_multipart_body(
        &boundary,
        &[("imgurl", ""), ("cbir", "sbi"), ("imageBin", &encoded_bin)],
        None,
    );
    let resp = client
        .post("https://www.bing.com/images/search?view=detailv2&iss=sbiupload&FORM=SBIHMP")
        .header(
            reqwest::header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .header(reqwest::header::REFERER, "https://www.bing.com/visualsearch")
        .body(body)
        .send()
        .await
        .map_err(|e| format!("Bing 视觉搜索上传失败: {e}"))?;

    if !resp.status().is_redirection() {
        return Err(format!("Bing 视觉搜索返回 HTTP {}", resp.status().as_u16()));
    }
    let loc = resp
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| "Bing 视觉搜索未返回 Location 跳转头".to_string())?;
    parse_bing_sbi_location(loc)
}

async fn upload_yandex_cbir_direct(
    png_bytes: &[u8],
    proxy: &ProxyConfig,
) -> std::result::Result<(String, Option<String>), String> {
    let client = build_image_search_client(proxy, true)?;
    let boundary = format!("----SnaplexBoundary{}", uuid::Uuid::new_v4().simple());
    let body = build_multipart_body(
        &boundary,
        &[],
        Some(("upfile", "screenshot.png", "image/png", png_bytes)),
    );
    let resp = client
        .post("https://yandex.com/images/search?rpt=imageview&format=json&request=%7B%22blocks%22%3A%5B%7B%22block%22%3A%22b-page_type_search-by-image__link%22%7D%5D%7D")
        .header(
            reqwest::header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .header(reqwest::header::ORIGIN, "https://yandex.com")
        .header(reqwest::header::REFERER, "https://yandex.com/images/")
        .body(body)
        .send()
        .await
        .map_err(|e| format!("Yandex 搜图上传失败: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("Yandex 搜图返回 HTTP {}", resp.status().as_u16()));
    }
    let mut raw_bytes = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(chunk_res) = stream.next().await {
        let chunk = chunk_res.map_err(|e| format!("读取 Yandex 搜图响应失败: {e}"))?;
        let remaining = MAX_IMAGE_SEARCH_RESPONSE_BYTES.saturating_sub(raw_bytes.len());
        if remaining == 0 {
            return Err("Yandex 搜图响应体过大".into());
        }
        if chunk.len() > remaining {
            return Err("Yandex 搜图响应体过大".into());
        }
        raw_bytes.extend_from_slice(&chunk);
    }
    let raw = String::from_utf8_lossy(&raw_bytes);
    parse_yandex_cbir_json(&raw)
}

/// Obtain a publicly reachable raw image CDN URL (`200 image/*`) via Bing visual search blob
/// hosting (primary) or Yandex CBIR image hosting (fallback). Avoids broken/HTML-wrapped temp hosts.
pub async fn upload_temp_image_for_search(
    png_bytes: &[u8],
    proxy: &ProxyConfig,
) -> std::result::Result<String, String> {
    let mut errors = Vec::new();

    match upload_bing_sbi_direct(png_bytes, proxy).await {
        Ok((_, Some(blob_url))) => return Ok(blob_url),
        Ok(_) => errors.push("Bing 未返回可用图片直链".to_string()),
        Err(e) => errors.push(e),
    }

    match upload_yandex_cbir_direct(png_bytes, proxy).await {
        Ok((_, Some(orig_url))) => return Ok(orig_url),
        Ok(_) => errors.push("Yandex 未返回可用图片直链".to_string()),
        Err(e) => errors.push(e),
    }

    Err(format!("图片上传失败：{}", errors.join("；")))
}

/// Upload a cropped PNG image and return the final browser reverse-image-search results URL.
pub async fn perform_reverse_image_search(
    png_bytes: &[u8],
    engine: ImageSearchEngine,
    custom_template: &str,
    proxy: &ProxyConfig,
) -> std::result::Result<String, String> {
    if engine == ImageSearchEngine::Custom {
        let tpl = custom_template.trim();
        if !(tpl.starts_with("http://") || tpl.starts_with("https://")) {
            return Err("自定义搜图引擎 URL 模板无效，请前往设置中心填写".into());
        }
    }

    match engine {
        ImageSearchEngine::Bing => {
            let (results_url, _) = upload_bing_sbi_direct(png_bytes, proxy).await?;
            Ok(results_url)
        }
        ImageSearchEngine::Yandex => {
            let (results_url, _) = upload_yandex_cbir_direct(png_bytes, proxy).await?;
            Ok(results_url)
        }
        ImageSearchEngine::GoogleLens
        | ImageSearchEngine::Baidu
        | ImageSearchEngine::Saucenao
        | ImageSearchEngine::Tineye
        | ImageSearchEngine::Custom => {
            // Google Lens requires the browser itself to hit `uploadbyurl` so it receives
            // Google's session cookie bound to `lsessionid`/`gsessionid`.
            let public_img_url = upload_temp_image_for_search(png_bytes, proxy).await?;
            build_image_search_url(engine, custom_template, &public_img_url)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_cleaning_encodes_reserved_chars_and_truncates_400() {
        let raw = "  C++ & Rust #1? 100% \n\t 中文测试  ";
        let built = build_search_url(raw, DEFAULT_SEARCH_TEMPLATE, DEFAULT_SEARCH_MAX_CHARS);
        assert!(!built.query.truncated);
        assert_eq!(built.query.cleaned, "C++ & Rust #1? 100% 中文测试");
        assert!(built.url.starts_with("https://www.google.com/search?q="));
        assert!(built.url.contains("C%2B%2B%20%26%20Rust%20%231%3F%20100%25"));
        assert!(built.url.contains("%E4%B8%AD%E6%96%87%E6%B5%8B%E8%AF%95"));

        let long = "a".repeat(450);
        let truncated = build_search_url(&long, DEFAULT_SEARCH_TEMPLATE, DEFAULT_SEARCH_MAX_CHARS);
        assert!(truncated.query.truncated);
        assert_eq!(truncated.query.original_len, 450);
        assert_eq!(truncated.query.cleaned.chars().count(), 400);
    }

    #[test]
    fn image_search_url_builder_supports_all_engines_and_custom_template() {
        let img = "https://example.com/a b.png?x=1&y=2";
        let lens = build_image_search_url(ImageSearchEngine::GoogleLens, "", img).unwrap();
        assert!(lens.starts_with("https://lens.google.com/uploadbyurl?url="));
        assert!(lens.contains("https%3A%2F%2Fexample.com%2Fa%20b.png%3Fx%3D1%26y%3D2"));

        let bing = build_image_search_url(ImageSearchEngine::Bing, "", img).unwrap();
        assert!(bing.starts_with("https://www.bing.com/images/search?"));
        assert!(bing.contains("imgurl:https%3A%2F%2Fexample.com"));

        let baidu = build_image_search_url(ImageSearchEngine::Baidu, "", img).unwrap();
        assert!(baidu.starts_with("https://graph.baidu.com/details?"));
        assert!(baidu.contains("image=https%3A%2F%2Fexample.com"));

        let yandex = build_image_search_url(ImageSearchEngine::Yandex, "", img).unwrap();
        assert!(yandex.starts_with("https://yandex.com/images/search?rpt=imageview&url="));

        let sn = build_image_search_url(ImageSearchEngine::Saucenao, "", img).unwrap();
        assert!(sn.starts_with("https://saucenao.com/search.php?url="));

        let tineye = build_image_search_url(ImageSearchEngine::Tineye, "", img).unwrap();
        assert!(tineye.starts_with("https://tineye.com/search?url="));

        let custom = build_image_search_url(
            ImageSearchEngine::Custom,
            "https://search.example/img?src={image_url}&lang=zh",
            img,
        )
        .unwrap();
        assert!(custom.starts_with("https://search.example/img?src=https%3A%2F%2Fexample.com"));
        assert!(custom.ends_with("&lang=zh"));

        assert!(build_image_search_url(ImageSearchEngine::Custom, "ftp://bad", img).is_err());
        assert!(build_image_search_url(ImageSearchEngine::GoogleLens, "", "not-a-url").is_err());
    }

    #[test]
    fn multipart_builder_supports_fields_and_optional_file() {
        let with_file = build_multipart_body(
            "TESTBOUNDARY",
            &[("reqtype", "fileupload")],
            Some(("encoded_image", "shot.png", "image/png", &[1, 2, 3, 4])),
        );
        let text = String::from_utf8_lossy(&with_file);
        assert!(text.contains("--TESTBOUNDARY\r\n"));
        assert!(text.contains("name=\"reqtype\"\r\n\r\nfileupload\r\n"));
        assert!(text.contains("name=\"encoded_image\"; filename=\"shot.png\""));
        assert!(text.contains("Content-Type: image/png"));
        assert!(text.ends_with("\r\n--TESTBOUNDARY--\r\n"));

        let fields_only =
            build_multipart_body("B2", &[("cbir", "sbi"), ("imageBin", "AAAA")], None);
        let text2 = String::from_utf8_lossy(&fields_only);
        assert!(text2.contains("name=\"cbir\"\r\n\r\nsbi\r\n"));
        assert!(text2.contains("name=\"imageBin\"\r\n\r\nAAAA\r\n"));
        assert!(!text2.contains("filename="));
    }

    #[test]
    fn parse_bing_sbi_location_extracts_results_and_vsimg_blob() {
        let loc = "/images/search?view=detailV2&insightsToken=bcid_ABC&FORM=SBIHMP&vsimg=https%3a%2f%2fwww.bing.com%2fimages%2fblob%3fbcid%3dABC123";
        let (results_url, blob) = parse_bing_sbi_location(loc).expect("parse bing");
        assert!(results_url.starts_with("https://www.bing.com/images/search?"));
        assert_eq!(
            blob.as_deref(),
            Some("https://www.bing.com/images/blob?bcid=ABC123")
        );
    }

    #[test]
    fn parse_yandex_cbir_json_extracts_results_and_orig_url() {
        let sample = r#"{
            "cnt":"pageview_candidate",
            "blocks":[{
                "name":{"block":"b-page_type_search-by-image__link","mods":{}},
                "params":{
                    "originalImageUrl":"https://avatars.mds.yandex.net/get-images-cbir/1234/xyz/orig",
                    "cbirId":"1234/xyz"
                }
            }]
        }"#;
        let (results_url, orig) = parse_yandex_cbir_json(sample).expect("parse yandex");
        assert_eq!(
            orig.as_deref(),
            Some("https://avatars.mds.yandex.net/get-images-cbir/1234/xyz/orig")
        );
        assert!(results_url.starts_with("https://yandex.com/images/search?rpt=imageview&cbir_id=1234%2Fxyz&url="));
    }

    #[test]
    fn validate_browser_url_blocks_unsafe_schemes_and_control_chars() {
        assert!(validate_browser_url("https://www.google.com/search?q=rust").is_ok());
        assert!(validate_browser_url("http://example.com/path").is_ok());
        assert!(validate_browser_url("mailto:test@example.com").is_ok());
        assert!(validate_browser_url("").is_err());
        assert!(validate_browser_url("file:///C:/Windows/System32/cmd.exe").is_err());
        assert!(validate_browser_url("javascript:alert(1)").is_err());
        assert!(validate_browser_url("ms-msdt:/id").is_err());
        assert!(validate_browser_url("https://example.com/\r\nbad").is_err());
        assert!(validate_browser_url("https://example.com/\0bad").is_err());
        assert!(validate_browser_url("https://").is_err());
        // Direct call to open_url_in_default_browser must reject unsafe schemes before ShellExecuteW
        assert!(open_url_in_default_browser("file:///C:/Windows/win.ini").is_err());
        assert!(open_url_in_default_browser("javascript:alert(1)").is_err());
    }
}
