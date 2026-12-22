#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiaExtraction {
    Found {
        text: String,
        surrounding_sentence: Option<String>,
    },
    PasswordFieldBlocked,
    Empty,
    Unavailable(String),
}

/// Extract the sentence enclosing `needle` within `paragraph`.
/// Windows UIA `TextUnit` only provides `Word`/`Line`/`Paragraph`/`Document` (no `TextUnit_Sentence`),
/// so we expand via `TextUnit_Paragraph` (fallback `TextUnit_Line`) and slice to sentence boundaries.
pub fn extract_enclosing_sentence(paragraph: &str, needle: &str) -> Option<String> {
    let para = paragraph.trim();
    let target = needle.trim();
    if para.is_empty() || target.is_empty() {
        return None;
    }

    let match_pos = para.find(target)?;
    let match_end = match_pos + target.len();

    // Scan backward from match_pos to find sentence start
    let mut start = 0usize;
    let before = &para[..match_pos];
    for (idx, ch) in before.char_indices() {
        let next_idx = idx + ch.len_utf8();
        if matches!(ch, '\n' | '\r' | '。' | '！' | '？') {
            start = next_idx;
        } else if matches!(ch, '.' | '!' | '?') {
            let after_ch = before[next_idx..].chars().next();
            if after_ch.map(|c| c.is_whitespace()).unwrap_or(true) {
                start = next_idx;
            }
        }
    }

    // Scan forward from match_end to find sentence end (inclusive of terminating punctuation).
    // If `target` itself already ends with sentence-terminating punctuation (and for ASCII
    // `.`/`!`/`?` is followed by whitespace or end-of-paragraph), stop immediately at `match_end`
    // so we don't swallow the next sentence!
    let mut end = para.len();
    let after = &para[match_end..];
    let target_last = target.chars().last();
    let after_first = after.chars().next();
    let target_already_terminates = match target_last {
        Some('。' | '！' | '？') => true,
        Some('.' | '!' | '?') => after_first.map(|c| c.is_whitespace()).unwrap_or(true),
        _ => false,
    };

    if target_already_terminates {
        end = match_end;
    } else {
        for (rel_idx, ch) in after.char_indices() {
            let next_rel = rel_idx + ch.len_utf8();
            if matches!(ch, '\n' | '\r') {
                end = match_end + rel_idx;
                break;
            } else if matches!(ch, '。' | '！' | '？') {
                end = match_end + next_rel;
                break;
            } else if matches!(ch, '.' | '!' | '?') {
                let next_c = after[next_rel..].chars().next();
                if next_c.map(|c| c.is_whitespace()).unwrap_or(true) {
                    end = match_end + next_rel;
                    break;
                }
            }
        }
    }

    let sentence = para[start..end].trim();
    if sentence.is_empty() {
        None
    } else {
        Some(sentence.to_string())
    }
}

#[cfg(windows)]
struct ComGuard {
    should_uninit: bool,
}

#[cfg(windows)]
impl ComGuard {
    unsafe fn init_mta() -> Self {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        // S_OK (0) or S_FALSE (1) both increment the thread COM init count and require CoUninitialize.
        // RPC_E_CHANGED_MODE (error) does NOT increment the count and must NOT be uninitialized.
        Self {
            should_uninit: hr.is_ok(),
        }
    }
}

#[cfg(windows)]
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    }
}

#[cfg(windows)]
unsafe fn extract_from_uia_element(
    element: &windows::Win32::UI::Accessibility::IUIAutomationElement,
) -> UiaExtraction {
    use windows::Win32::UI::Accessibility::{
        IUIAutomationTextPattern, IUIAutomationTextPattern2, TextUnit_Line, TextUnit_Paragraph,
        UIA_TextPattern2Id, UIA_TextPatternId,
    };

    // Security guard: never read from password inputs.
    if let Ok(is_pwd) = element.CurrentIsPassword() {
        if is_pwd.as_bool() {
            return UiaExtraction::PasswordFieldBlocked;
        }
    }

    let text_pattern: IUIAutomationTextPattern =
        match element.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) {
            Ok(pat) => pat,
            Err(_) => {
                // Some modern Chromium/RichEdit/UWP controls expose TextPattern2
                match element.GetCurrentPatternAs::<IUIAutomationTextPattern2>(UIA_TextPattern2Id) {
                    Ok(pat2) => pat2.into(),
                    Err(_) => return UiaExtraction::Empty,
                }
            }
        };

    let ranges = match text_pattern.GetSelection() {
        Ok(r) => r,
        Err(_) => return UiaExtraction::Empty,
    };

    let len = ranges.Length().unwrap_or(0);
    if len <= 0 {
        return UiaExtraction::Empty;
    }

    let mut parts = Vec::new();
    let mut sentence: Option<String> = None;

    for i in 0..len {
        let Ok(range) = ranges.GetElement(i) else {
            continue;
        };
        let Ok(bstr) = range.GetText(4096) else {
            continue;
        };
        let chunk = bstr.to_string();
        if !chunk.trim().is_empty() {
            if sentence.is_none() {
                if let Ok(cloned) = range.Clone() {
                    let expanded = cloned
                        .ExpandToEnclosingUnit(TextUnit_Paragraph)
                        .or_else(|_| cloned.ExpandToEnclosingUnit(TextUnit_Line));
                    if expanded.is_ok() {
                        if let Ok(para_bstr) = cloned.GetText(2048) {
                            let para = para_bstr.to_string();
                            sentence = extract_enclosing_sentence(&para, &chunk).or_else(|| {
                                let trimmed = para.trim();
                                (!trimmed.is_empty()).then(|| trimmed.to_string())
                            });
                        }
                    }
                }
            }
            parts.push(chunk);
        }
    }

    let joined = parts.join("\n");
    if joined.trim().is_empty() {
        UiaExtraction::Empty
    } else {
        UiaExtraction::Found {
            text: joined,
            surrounding_sentence: sentence,
        }
    }
}

/// Extract selected text via UIA from an element, walking up at most 2 ControlView
/// ancestors (bounded to avoid spending >100ms in deep Chromium/Electron accessibility trees).
#[cfg(windows)]
unsafe fn extract_with_ancestors(
    automation: &windows::Win32::UI::Accessibility::IUIAutomation,
    start: &windows::Win32::UI::Accessibility::IUIAutomationElement,
) -> UiaExtraction {
    match extract_from_uia_element(start) {
        UiaExtraction::Empty => {}
        other => return other,
    }

    let Ok(walker) = automation.ControlViewWalker() else {
        return UiaExtraction::Empty;
    };

    let mut current = start.clone();
    for _ in 0..2 {
        let Ok(parent) = walker.GetParentElement(&current) else {
            break;
        };
        match extract_from_uia_element(&parent) {
            UiaExtraction::Empty => current = parent,
            other => return other,
        }
    }
    UiaExtraction::Empty
}

#[cfg(windows)]
struct UiaThreadState {
    // Field drop order is declaration order in Rust: `automation` MUST be declared before `_com`
    // so `IUIAutomation::Release()` runs while the thread's COM apartment is still initialized.
    automation: windows::Win32::UI::Accessibility::IUIAutomation,
    _com: ComGuard,
}

#[cfg(windows)]
fn thread_local_uia() -> std::result::Result<windows::Win32::UI::Accessibility::IUIAutomation, String>
{
    use std::cell::RefCell;
    use windows::core::Interface;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation, IUIAutomation2};

    thread_local! {
        static UIA_STATE: RefCell<Option<UiaThreadState>> = const { RefCell::new(None) };
    }

    UIA_STATE.with(|cell| {
        if let Some(existing) = cell.borrow().as_ref() {
            return Ok(existing.automation.clone());
        }
        unsafe {
            let com = ComGuard::init_mta();
            let automation: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| format!("CoCreateInstance UIA: {e}"))?;
            if let Ok(uia2) = automation.cast::<IUIAutomation2>() {
                let _ = uia2.SetTransactionTimeout(50);
                let _ = uia2.SetConnectionTimeout(50);
            }
            let cloned = automation.clone();
            *cell.borrow_mut() = Some(UiaThreadState {
                automation,
                _com: com,
            });
            Ok(cloned)
        }
    })
}

/// Extract selected text + surrounding sentence via Windows UI Automation (`IUIAutomationTextPattern`).
/// Must be called from the dedicated Selection Worker thread (never inside `WH_MOUSE_LL`).
#[cfg(windows)]
pub fn extract_via_uia() -> UiaExtraction {
    extract_via_uia_at(None)
}

/// Extract selected text via UIA from the focused element (walking up ancestors for Chromium/PDF
/// containers), falling back to `ElementFromPoint` when a cursor position is provided and time permits.
#[cfg(windows)]
pub fn extract_via_uia_at(cursor_pt: Option<(i32, i32)>) -> UiaExtraction {
    use std::time::Instant;
    use windows::Win32::Foundation::POINT;

    let t0 = Instant::now();
    unsafe {
        let automation = match thread_local_uia() {
            Ok(a) => a,
            Err(e) => return UiaExtraction::Unavailable(e),
        };

        if let Ok(focused) = automation.GetFocusedElement() {
            match extract_with_ancestors(&automation, &focused) {
                UiaExtraction::Empty => {}
                other => return other,
            }
        }

        // Only probe ElementFromPoint if GetFocusedElement was fast (< 45ms),
        // preserving budget for Safe Ctrl+C fallback in Chromium/Electron apps.
        if t0.elapsed().as_millis() < 45 {
            if let Some((x, y)) = cursor_pt {
                if let Ok(at_pt) = automation.ElementFromPoint(POINT { x, y }) {
                    return extract_with_ancestors(&automation, &at_pt);
                }
            }
        }

        UiaExtraction::Empty
    }
}

/// Extract selected text + surrounding sentence from a specific HWND via UI Automation.
#[cfg(windows)]
pub fn extract_via_uia_from_hwnd(hwnd_raw: isize) -> UiaExtraction {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};

    if hwnd_raw == 0 {
        return UiaExtraction::Empty;
    }

    unsafe {
        let _com = ComGuard::init_mta();

        let automation: IUIAutomation =
            match CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) {
                Ok(a) => a,
                Err(e) => return UiaExtraction::Unavailable(format!("CoCreateInstance UIA: {e}")),
            };

        let element = match automation.ElementFromHandle(HWND(hwnd_raw as *mut _)) {
            Ok(el) => el,
            Err(e) => return UiaExtraction::Unavailable(format!("ElementFromHandle: {e}")),
        };

        extract_from_uia_element(&element)
    }
}

#[cfg(target_os = "macos")]
pub fn extract_via_uia() -> UiaExtraction {
    extract_via_uia_at(None)
}

#[cfg(target_os = "macos")]
pub fn extract_via_uia_at(cursor_pt: Option<(i32, i32)>) -> UiaExtraction {
    match crate::macos::extract_ax_selection(cursor_pt) {
        crate::macos::MacAxStatus::Found { text, surrounding } => {
            let surrounding_sentence = surrounding.and_then(|para| {
                extract_enclosing_sentence(&para, &text).or_else(|| {
                    let trimmed = para.trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_string())
                })
            });
            UiaExtraction::Found {
                text,
                surrounding_sentence,
            }
        }
        crate::macos::MacAxStatus::PasswordBlocked => UiaExtraction::PasswordFieldBlocked,
        crate::macos::MacAxStatus::Empty => UiaExtraction::Empty,
        crate::macos::MacAxStatus::Unavailable => {
            UiaExtraction::Unavailable("macOS Accessibility permission not granted".into())
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn extract_via_uia() -> UiaExtraction {
    UiaExtraction::Unavailable("unsupported platform".into())
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn extract_via_uia_at(_cursor_pt: Option<(i32, i32)>) -> UiaExtraction {
    UiaExtraction::Unavailable("unsupported platform".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentence_extractor_isolates_enclosing_sentence() {
        let para = "Hello world. Take it for granted that Snaplex works! Goodbye.";
        assert_eq!(
            extract_enclosing_sentence(para, "granted").as_deref(),
            Some("Take it for granted that Snaplex works!")
        );
        let zh = "第一句话。第二句包含关键词测试！第三句。";
        assert_eq!(
            extract_enclosing_sentence(zh, "关键词").as_deref(),
            Some("第二句包含关键词测试！")
        );
    }

    #[test]
    fn sentence_extractor_does_not_swallow_next_sentence_when_selection_ends_with_terminator() {
        let para = "First sentence. Second sentence.";
        assert_eq!(
            extract_enclosing_sentence(para, "First sentence.").as_deref(),
            Some("First sentence.")
        );
        assert_eq!(
            extract_enclosing_sentence("第一句。第二句。", "第一句。").as_deref(),
            Some("第一句。")
        );
        assert_eq!(
            extract_enclosing_sentence("Hello world! Next line?", "world!").as_deref(),
            Some("Hello world!")
        );
    }

    #[cfg(windows)]
    #[test]
    fn thread_local_uia_reuses_and_exits_worker_thread_cleanly() {
        let handle = std::thread::spawn(|| {
            let r1 = extract_via_uia_at(None);
            let r2 = extract_via_uia_at(None);
            assert!(!matches!(r1, UiaExtraction::Unavailable(_)), "first UIA init failed: {r1:?}");
            assert!(!matches!(r2, UiaExtraction::Unavailable(_)), "reused UIA call failed: {r2:?}");
        });
        handle
            .join()
            .expect("worker thread with thread-local IUIAutomation must exit cleanly without COM crash");
    }
}
