//! Query cleaning, strict UTF-8 RFC 3986 percent-encoding, and default-browser Google search (PRD §2.B5).

use crate::models::{Result, SnaplexError};
use serde::{Deserialize, Serialize};

pub const DEFAULT_SEARCH_MAX_CHARS: usize = 400;
pub const DEFAULT_SEARCH_TEMPLATE: &str = "https://www.google.com/search?q={query}";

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

#[cfg(windows)]
pub fn open_url_in_default_browser(url: &str) -> Result<()> {
    use windows::core::{w, PCWSTR};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let url_wide: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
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

#[cfg(not(windows))]
pub fn open_url_in_default_browser(url: &str) -> Result<()> {
    let _ = url;
    Err(SnaplexError::Platform(
        "default browser launch is only implemented on Windows".into(),
    ))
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
}
