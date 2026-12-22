use crate::models::{OcrOutput, OcrTextBlock, Result, SnaplexError};
use crate::ocr::{is_cjk_char, merge_paragraphs};
use std::time::Instant;

/// Clean spurious spaces inserted between adjacent CJK characters by `Windows.Media.Ocr`
/// (e.g. "这 是 一 段 中文" -> "这是一段中文") while preserving spaces around Latin words.
pub fn clean_cjk_interchar_spaces(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    for (i, &ch) in chars.iter().enumerate() {
        if ch == ' ' {
            let prev_cjk = i > 0 && is_cjk_char(chars[i - 1]);
            let next_cjk = i + 1 < chars.len() && is_cjk_char(chars[i + 1]);
            if prev_cjk && next_cjk {
                continue;
            }
        }
        out.push(ch);
    }
    out.trim().to_string()
}

/// Zero-footprint fallback OCR using built-in `Windows.Media.Ocr` (PRD §2.A2).
/// Used only when local RapidOCR ONNX models are missing.
/// Preserves line breaks via `OcrResult.Lines()` and cleans spurious CJK inter-character spaces.
#[cfg(windows)]
pub fn recognize_bgra_windows_ocr(width: u32, height: u32, bgra: &[u8]) -> Result<OcrOutput> {
    use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::DataWriter;

    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| SnaplexError::Ocr("windows ocr image size overflow".into()))?;
    if width == 0 || height == 0 || bgra.len() < expected {
        return Err(SnaplexError::Ocr(
            "invalid dimensions or bgra buffer for Windows.Media.Ocr".into(),
        ));
    }

    let start = Instant::now();

    let engine = OcrEngine::TryCreateFromUserProfileLanguages().map_err(|e| {
        SnaplexError::Ocr(format!(
            "Windows.Media.Ocr TryCreateFromUserProfileLanguages failed: {e}"
        ))
    })?;

    let writer = DataWriter::new()
        .map_err(|e| SnaplexError::Ocr(format!("WinRT DataWriter::new failed: {e}")))?;
    writer
        .WriteBytes(&bgra[..expected])
        .map_err(|e| SnaplexError::Ocr(format!("DataWriter::WriteBytes failed: {e}")))?;
    let buffer = writer
        .DetachBuffer()
        .map_err(|e| SnaplexError::Ocr(format!("DataWriter::DetachBuffer failed: {e}")))?;

    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        width as i32,
        height as i32,
        BitmapAlphaMode::Ignore,
    )
    .map_err(|e| SnaplexError::Ocr(format!("SoftwareBitmap creation failed: {e}")))?;

    let ocr_result = engine
        .RecognizeAsync(&bitmap)
        .map_err(|e| SnaplexError::Ocr(format!("OcrEngine::RecognizeAsync failed: {e}")))?
        .get()
        .map_err(|e| SnaplexError::Ocr(format!("OcrEngine::RecognizeAsync wait failed: {e}")))?;

    let lines_vec = ocr_result
        .Lines()
        .map_err(|e| SnaplexError::Ocr(format!("OcrResult::Lines failed: {e}")))?;

    let mut lines = Vec::new();
    let mut blocks = Vec::new();
    let line_count = lines_vec.Size().unwrap_or(0);
    for i in 0..line_count {
        let Ok(line) = lines_vec.GetAt(i) else {
            continue;
        };
        let Ok(raw_hstr) = line.Text() else {
            continue;
        };
        let cleaned = clean_cjk_interchar_spaces(&raw_hstr.to_string());
        if cleaned.is_empty() {
            continue;
        }
        let mut left = i32::MAX;
        let mut top = i32::MAX;
        let mut right = i32::MIN;
        let mut bottom = i32::MIN;
        if let Ok(words) = line.Words() {
            let wc = words.Size().unwrap_or(0);
            for wi in 0..wc {
                if let Ok(w) = words.GetAt(wi) {
                    if let Ok(r) = w.BoundingRect() {
                        left = left.min(r.X as i32);
                        top = top.min(r.Y as i32);
                        right = right.max((r.X + r.Width) as i32);
                        bottom = bottom.max((r.Y + r.Height) as i32);
                    }
                }
            }
        }
        if left == i32::MAX {
            left = 0;
            top = 0;
            right = width as i32;
            bottom = height as i32;
        }
        blocks.push(OcrTextBlock {
            text: cleaned.clone(),
            score: 1.0,
            left,
            top,
            right,
            bottom,
        });
        lines.push(cleaned);
    }

    let raw_text = lines.join("\n");
    let merged_text = merge_paragraphs(&lines);

    Ok(OcrOutput {
        raw_text,
        merged_text,
        blocks,
        elapsed_ms: start.elapsed().as_millis() as u64,
        engine: "windows_media_ocr_fallback".into(),
    })
}

#[cfg(target_os = "macos")]
pub fn recognize_bgra_windows_ocr(width: u32, height: u32, bgra: &[u8]) -> Result<OcrOutput> {
    let start = Instant::now();
    let mut blocks = crate::macos::vision_ocr_bgra(width, height, bgra)?;
    let lines = crate::ocr::arrange_blocks_into_lines(&mut blocks);
    let raw_text = lines.join("\n");
    let merged_text = merge_paragraphs(&lines);
    Ok(OcrOutput {
        raw_text,
        merged_text,
        blocks,
        elapsed_ms: start.elapsed().as_millis() as u64,
        engine: "apple_vision_ocr".into(),
    })
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn recognize_bgra_windows_ocr(_width: u32, _height: u32, _bgra: &[u8]) -> Result<OcrOutput> {
    Err(SnaplexError::Ocr(
        "System fallback OCR is not available on this platform".into(),
    ))
}

/// OS-neutral alias for built-in system OCR (Windows.Media.Ocr on Windows, Apple Vision on macOS).
pub fn recognize_bgra_system_ocr(width: u32, height: u32, bgra: &[u8]) -> Result<OcrOutput> {
    recognize_bgra_windows_ocr(width, height, bgra)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_cjk_spaces_strips_cjk_gaps_but_preserves_latin_spaces() {
        assert_eq!(
            clean_cjk_interchar_spaces("这 是 一 款 Snaplex 轻 量 级 工具 。"),
            "这是一款 Snaplex 轻量级工具。"
        );
        assert_eq!(
            clean_cjk_interchar_spaces("Take it for granted."),
            "Take it for granted."
        );
    }
}
