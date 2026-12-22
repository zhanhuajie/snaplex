pub mod windows_ocr;
pub mod worker;

#[cfg(feature = "ocr-rapidocr")]
use crate::models::OcrOutput;
use crate::models::{OcrTextBlock, ProcessMemoryStats, Result, SnaplexError};
#[cfg(feature = "ocr-rapidocr")]
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
#[cfg(feature = "ocr-rapidocr")]
use std::time::{Duration, Instant};

/// Configuration pointing to local RapidOCR (PP-OCRv4/PP-OCRv5) ONNX models.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RapidOcrModelConfig {
    pub det_model_path: PathBuf,
    pub cls_model_path: PathBuf,
    pub rec_model_path: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dict_path: Option<PathBuf>,
    pub num_threads: usize,
    pub un_clip_ratio: f32,
    pub idle_unload_secs: u64,
}

impl RapidOcrModelConfig {
    /// Discover PP-OCRv5 mobile models under a directory (defaulting to `./models/ppocrv5`).
    pub fn from_dir(dir: impl AsRef<Path>) -> Self {
        let base = dir.as_ref();
        let dict_candidate = base.join("ppocrv5_dict.txt");
        Self {
            det_model_path: base.join("ch_PP-OCRv5_det_mobile.onnx"),
            cls_model_path: base.join("ch_ppocr_mobile_v2.0_cls_mobile.onnx"),
            rec_model_path: base.join("ch_PP-OCRv5_rec_mobile.onnx"),
            dict_path: dict_candidate.exists().then_some(dict_candidate),
            num_threads: 4,
            un_clip_ratio: 1.6,
            idle_unload_secs: 60,
        }
    }

    pub fn validate_files(&self) -> Result<()> {
        for (label, p) in [
            ("det", &self.det_model_path),
            ("cls", &self.cls_model_path),
            ("rec", &self.rec_model_path),
        ] {
            if !p.exists() {
                return Err(SnaplexError::NotFound(format!(
                    "RapidOCR {label} model missing: {}",
                    p.display()
                )));
            }
        }
        Ok(())
    }
}

/// Query current process WorkingSetSize & PrivateUsage (Windows).
#[cfg(windows)]
pub fn current_process_memory_stats() -> ProcessMemoryStats {
    use std::mem::size_of;
    use windows::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows::Win32::System::Threading::GetCurrentProcess;

    let mut pmc = PROCESS_MEMORY_COUNTERS_EX {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    unsafe {
        let _ = K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX as *mut _,
            pmc.cb,
        );
    }
    ProcessMemoryStats {
        working_set_bytes: pmc.WorkingSetSize as u64,
        private_usage_bytes: pmc.PrivateUsage as u64,
    }
}

#[cfg(target_os = "macos")]
pub fn current_process_memory_stats() -> ProcessMemoryStats {
    let (rss, footprint) = crate::macos::process_memory_stats();
    ProcessMemoryStats {
        working_set_bytes: rss,
        private_usage_bytes: footprint,
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn current_process_memory_stats() -> ProcessMemoryStats {
    ProcessMemoryStats {
        working_set_bytes: 0,
        private_usage_bytes: 0,
    }
}

/// Hint the OS to trim pages from the current process working set after unloading ONNX sessions.
#[cfg(windows)]
pub fn trim_process_working_set() {
    use windows::Win32::System::ProcessStatus::K32EmptyWorkingSet;
    use windows::Win32::System::Threading::GetCurrentProcess;
    unsafe {
        let _ = K32EmptyWorkingSet(GetCurrentProcess());
    }
}

#[cfg(not(windows))]
pub fn trim_process_working_set() {}

/// Lazy-loading in-process RapidOCR manager with idle auto-unload.
#[cfg(feature = "ocr-rapidocr")]
pub struct RapidOcrManager {
    config: RapidOcrModelConfig,
    inner: Mutex<OcrSlot>,
}

#[cfg(feature = "ocr-rapidocr")]
struct OcrSlot {
    engine: Option<paddle_ocr_rs::ocr_lite::OcrLite>,
    last_used: Option<Instant>,
}

#[cfg(feature = "ocr-rapidocr")]
impl RapidOcrManager {
    pub fn new(config: RapidOcrModelConfig) -> Self {
        Self {
            config,
            inner: Mutex::new(OcrSlot {
                engine: None,
                last_used: None,
            }),
        }
    }

    pub fn is_loaded(&self) -> bool {
        self.inner.lock().engine.is_some()
    }

    pub fn unload(&self) -> bool {
        let mut slot = self.inner.lock();
        let was_loaded = slot.engine.take().is_some();
        slot.last_used = None;
        drop(slot);
        if was_loaded {
            trim_process_working_set();
        }
        was_loaded
    }

    /// Unload the ONNX sessions if idle longer than `idle_unload_secs`.
    pub fn unload_if_idle(&self) -> bool {
        let timeout = Duration::from_secs(self.config.idle_unload_secs);
        let should_unload = {
            let slot = self.inner.lock();
            match (slot.engine.is_some(), slot.last_used) {
                (true, Some(t)) => t.elapsed() >= timeout,
                _ => false,
            }
        };
        if should_unload {
            self.unload()
        } else {
            false
        }
    }

    fn init_engine_locked(config: &RapidOcrModelConfig, slot: &mut OcrSlot) -> Result<()> {
        if slot.engine.is_some() {
            return Ok(());
        }
        let mut lite = paddle_ocr_rs::ocr_lite::OcrLite::new();
        let det = config.det_model_path.to_string_lossy();
        let cls = config.cls_model_path.to_string_lossy();
        let rec = config.rec_model_path.to_string_lossy();
        let init_res = if let Some(dict) = &config.dict_path {
            lite.init_models_with_dict(
                &det,
                &cls,
                &rec,
                &dict.to_string_lossy(),
                config.num_threads,
            )
        } else {
            lite.init_models(&det, &cls, &rec, config.num_threads)
        };
        init_res.map_err(|e| SnaplexError::Ocr(format!("RapidOCR init failed: {e}")))?;
        slot.engine = Some(lite);
        slot.last_used = Some(Instant::now());
        Ok(())
    }

    pub fn ensure_loaded(&self) -> Result<()> {
        self.config.validate_files()?;
        let mut slot = self.inner.lock();
        Self::init_engine_locked(&self.config, &mut slot)
    }

    pub fn recognize_rgb(&self, img: &image::RgbImage) -> Result<OcrOutput> {
        self.config.validate_files()?;
        let start = Instant::now();
        let mut slot = self.inner.lock();
        Self::init_engine_locked(&self.config, &mut slot)?;

        let engine = slot.engine.as_mut().unwrap();
        let max_side_len = img.width().max(img.height()).clamp(1024, 2560);
        let res = engine
            .detect(
                img,
                50,
                max_side_len,
                0.5,
                0.3,
                self.config.un_clip_ratio,
                false,
                false,
            )
            .map_err(|e| SnaplexError::Ocr(format!("RapidOCR detect failed: {e}")))?;
        slot.last_used = Some(Instant::now());

        let mut blocks: Vec<OcrTextBlock> = res
            .text_blocks
            .into_iter()
            .filter(|b| !b.text.trim().is_empty())
            .map(|b| {
                let left = b.box_points.iter().map(|p| p.x as i32).min().unwrap_or(0);
                let top = b.box_points.iter().map(|p| p.y as i32).min().unwrap_or(0);
                let right = b.box_points.iter().map(|p| p.x as i32).max().unwrap_or(0);
                let bottom = b.box_points.iter().map(|p| p.y as i32).max().unwrap_or(0);
                OcrTextBlock {
                    text: b.text,
                    score: b.text_score,
                    left,
                    top,
                    right,
                    bottom,
                }
            })
            .collect();

        let lines = arrange_blocks_into_lines(&mut blocks);
        let raw_text = lines.join("\n");
        let merged_text = merge_paragraphs(&lines);

        Ok(OcrOutput {
            raw_text,
            merged_text,
            blocks,
            elapsed_ms: start.elapsed().as_millis() as u64,
            engine: "rapidocr_ppocrv5".into(),
        })
    }

    pub fn recognize_bgra(&self, width: u32, height: u32, bgra: &[u8]) -> Result<OcrOutput> {
        let rgb = bgra_to_rgb_image(width, height, bgra)?;
        self.recognize_rgb(&rgb)
    }

    pub fn recognize_file(&self, path: impl AsRef<Path>) -> Result<OcrOutput> {
        let dyn_img = image::open(path.as_ref())
            .map_err(|e| SnaplexError::Ocr(format!("open image failed: {e}")))?;
        self.recognize_rgb(&dyn_img.to_rgb8())
    }
}

pub fn bgra_to_rgb_image(width: u32, height: u32, bgra: &[u8]) -> Result<image::RgbImage> {
    if width == 0 || height == 0 {
        return Err(SnaplexError::Ocr("empty image dimensions".into()));
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| SnaplexError::Ocr("image size overflow".into()))?;
    if bgra.len() < expected {
        return Err(SnaplexError::Ocr("bgra buffer too small".into()));
    }
    let mut rgb = Vec::with_capacity((width as usize) * (height as usize) * 3);
    for px in bgra[..expected].chunks_exact(4) {
        rgb.push(px[2]);
        rgb.push(px[1]);
        rgb.push(px[0]);
    }
    image::RgbImage::from_raw(width, height, rgb)
        .ok_or_else(|| SnaplexError::Ocr("failed to build RgbImage".into()))
}

pub(crate) fn is_cjk_char(c: char) -> bool {
    matches!(
        c as u32,
        0x4E00..=0x9FFF
            | 0x3400..=0x4DBF
            | 0x3000..=0x303F
            | 0xFF00..=0xFFEF
            | 0x3040..=0x30FF
            | 0xAC00..=0xD7AF
    )
}

/// Group OCR blocks into visual lines (reading order top-to-bottom, left-to-right),
/// inserting spaces between horizontally adjacent non-CJK blocks on the same line.
pub fn arrange_blocks_into_lines(blocks: &mut [OcrTextBlock]) -> Vec<String> {
    if blocks.is_empty() {
        return Vec::new();
    }
    blocks.sort_by_key(|b| (b.top, b.left));

    let mut groups: Vec<Vec<&OcrTextBlock>> = Vec::new();
    for block in blocks.iter() {
        let b_h = (block.bottom - block.top).max(1);
        let placed = groups.iter_mut().find(|line| {
            let rep = line[0];
            let r_h = (rep.bottom - rep.top).max(1);
            let overlap = (block.bottom.min(rep.bottom) - block.top.max(rep.top)).max(0);
            overlap as f32 >= 0.45 * (b_h.min(r_h) as f32)
        });
        if let Some(line) = placed {
            line.push(block);
        } else {
            groups.push(vec![block]);
        }
    }

    groups.sort_by_key(|line| line.iter().map(|b| b.top).min().unwrap_or(0));

    let mut result = Vec::with_capacity(groups.len());
    for mut line in groups {
        line.sort_by_key(|b| b.left);
        let mut s = String::new();
        for (i, b) in line.iter().enumerate() {
            let chunk = b.text.trim();
            if chunk.is_empty() {
                continue;
            }
            if i > 0 && !s.is_empty() {
                let prev_last = s.chars().last();
                let next_first = chunk.chars().next();
                let both_cjk = prev_last.map(is_cjk_char).unwrap_or(false)
                    && next_first.map(is_cjk_char).unwrap_or(false);
                if !both_cjk && !s.ends_with(' ') {
                    s.push(' ');
                }
            }
            s.push_str(chunk);
        }
        if !s.is_empty() {
            result.push(s);
        }
    }
    result
}

fn is_list_item_start(line: &str) -> bool {
    let t = line.trim_start();
    if t.starts_with("- ")
        || t.starts_with("* ")
        || t.starts_with("• ")
        || t.starts_with("· ")
        || t.starts_with("— ")
    {
        return true;
    }
    let bytes = t.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() && bytes[idx].is_ascii_digit() {
        idx += 1;
    }
    idx > 0 && idx < bytes.len() && (bytes[idx] == b'.' || bytes[idx] == b')')
}

/// Smart paragraph merge (PRD §2.A2):
/// - Preserves blank lines and bullet/numbered lists
/// - Joins English/Latin soft line-wraps with a single space
/// - Joins CJK soft line-wraps directly without extra spaces
pub fn merge_paragraphs(lines: &[String]) -> String {
    let mut out = String::new();
    for raw_line in lines {
        let line = raw_line.trim();
        if line.is_empty() {
            if !out.ends_with("\n\n") && !out.is_empty() {
                out.push_str("\n\n");
            }
            continue;
        }
        if out.is_empty() {
            out.push_str(line);
            continue;
        }
        if out.ends_with("\n\n") {
            out.push_str(line);
            continue;
        }
        if is_list_item_start(line) {
            out.push('\n');
            out.push_str(line);
            continue;
        }

        let prev_char = out.chars().last();
        let next_char = line.chars().next();

        // Keep explicit paragraph breaks after strong sentence-ending punctuation if previous line looks short/complete?
        // Actually for soft-wrapped English paragraphs, sentences often wrap mid-sentence or right after a period;
        // join with space for Latin and direct concatenation for CJK.
        if prev_char == Some('-')
            && out
                .chars()
                .rev()
                .nth(1)
                .map(|c| c.is_ascii_lowercase())
                .unwrap_or(false)
            && next_char.map(|c| c.is_ascii_lowercase()).unwrap_or(false)
        {
            out.pop();
            out.push_str(line);
        } else if prev_char.map(is_cjk_char).unwrap_or(false)
            && next_char.map(is_cjk_char).unwrap_or(false)
        {
            out.push_str(line);
        } else {
            out.push(' ');
            out.push_str(line);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_paragraphs_handles_english_cjk_and_lists() {
        let lines = vec![
            "Take it for".to_string(),
            "granted that APIs work.".to_string(),
            "- First item".to_string(),
            "- Second item".to_string(),
            "".to_string(),
            "这是一段被硬换行的".to_string(),
            "中文自然段落。".to_string(),
        ];
        let merged = merge_paragraphs(&lines);
        assert_eq!(
            merged,
            "Take it for granted that APIs work.\n- First item\n- Second item\n\n这是一段被硬换行的中文自然段落。"
        );
    }

    #[test]
    fn arrange_blocks_inserts_space_for_same_line_english() {
        let mut blocks = vec![
            OcrTextBlock {
                text: "granted.".into(),
                score: 0.99,
                left: 120,
                top: 10,
                right: 200,
                bottom: 34,
            },
            OcrTextBlock {
                text: "Take it for".into(),
                score: 0.99,
                left: 10,
                top: 11,
                right: 110,
                bottom: 35,
            },
        ];
        let lines = arrange_blocks_into_lines(&mut blocks);
        assert_eq!(lines, vec!["Take it for granted."]);
    }
}
