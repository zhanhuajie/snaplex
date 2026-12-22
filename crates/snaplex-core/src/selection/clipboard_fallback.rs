use crate::models::{Result, SnaplexError};
use std::time::{Duration, Instant};

/// Maximum total size (10 MB) for safe clipboard whitelist backup (PRD §2.B0).
pub const MAX_CLIPBOARD_BACKUP_BYTES: usize = 10 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct SavedClipboardEntry {
    pub format: u32,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, Default)]
pub struct ClipboardSnapshot {
    pub entries: Vec<SavedClipboardEntry>,
    pub skipped_delayed_render: bool,
    pub total_bytes: usize,
}

#[derive(Debug, Clone)]
pub struct SafeCtrlCResult {
    pub text: Option<String>,
    pub sequence_changed: bool,
    pub clipboard_restored: bool,
    pub elapsed_ms: u64,
}

#[cfg(windows)]
fn is_delayed_render_risk_owner() -> bool {
    use crate::selection::filter::{get_process_exe_name, DELAYED_RENDER_SKIP_OWNERS};
    use windows::Win32::System::DataExchange::GetClipboardOwner;
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

    unsafe {
        let Ok(owner) = GetClipboardOwner() else {
            return false;
        };
        if owner.0.is_null() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(owner, Some(&mut pid));
        if pid == 0 {
            return false;
        }
        if let Some(exe) = get_process_exe_name(pid) {
            let lower = exe.to_lowercase();
            return DELAYED_RENDER_SKIP_OWNERS.iter().any(|&p| p == lower);
        }
        false
    }
}

/// Backup ONLY safe whitelist formats (`CF_UNICODETEXT`, `CF_DIB`, `CF_HDROP`, `HTML Format`),
/// capped at 10 MB total and skipping delayed-render-heavy clipboard owners (Excel/Photoshop).
#[cfg(windows)]
pub fn backup_clipboard_whitelist() -> Result<ClipboardSnapshot> {
    use crate::capture::clipboard::open_clipboard_with_retry;
    use windows::core::w;
    use windows::Win32::Foundation::{HGLOBAL, HWND};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, RegisterClipboardFormatW,
    };
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    use windows::Win32::System::Ole::{CF_DIB, CF_HDROP, CF_UNICODETEXT};

    if is_delayed_render_risk_owner() {
        return Ok(ClipboardSnapshot {
            entries: Vec::new(),
            skipped_delayed_render: true,
            total_bytes: 0,
        });
    }

    let html_fmt = unsafe { RegisterClipboardFormatW(w!("HTML Format")) };
    let mut whitelist = vec![
        CF_UNICODETEXT.0 as u32,
        CF_DIB.0 as u32,
        CF_HDROP.0 as u32,
    ];
    if html_fmt != 0 {
        whitelist.push(html_fmt);
    }

    let mut snap = ClipboardSnapshot::default();
    unsafe {
        open_clipboard_with_retry(HWND::default())?;
        for fmt in whitelist {
            if IsClipboardFormatAvailable(fmt).is_err() {
                continue;
            }
            let Ok(handle) = GetClipboardData(fmt) else {
                continue;
            };
            if handle.0.is_null() {
                snap.skipped_delayed_render = true;
                continue;
            }
            let hglobal = HGLOBAL(handle.0);
            let size = GlobalSize(hglobal);
            if size == 0 || snap.total_bytes.saturating_add(size) > MAX_CLIPBOARD_BACKUP_BYTES {
                continue;
            }
            let ptr = GlobalLock(hglobal) as *const u8;
            if !ptr.is_null() {
                let bytes = std::slice::from_raw_parts(ptr, size).to_vec();
                let _ = GlobalUnlock(hglobal);
                snap.total_bytes += bytes.len();
                snap.entries.push(SavedClipboardEntry { format: fmt, bytes });
            }
        }
        let _ = CloseClipboard();
    }
    Ok(snap)
}

/// Write `CanIncludeInClipboardHistory = 0` and `ExcludeClipboardContentFromMonitorProcessing = 0`
/// into an already-open clipboard so `Win+V` history and cloud sync ignore our transient writes.
#[cfg(windows)]
unsafe fn write_history_exclusion_markers_open_clipboard() {
    use std::ptr::copy_nonoverlapping;
    use windows::core::w;
    use windows::Win32::Foundation::{GlobalFree, HANDLE};
    use windows::Win32::System::DataExchange::{RegisterClipboardFormatW, SetClipboardData};
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

    for fmt_name in [
        w!("CanIncludeInClipboardHistory"),
        w!("CanUploadToCloudClipboard"),
        w!("ExcludeClipboardContentFromMonitorProcessing"),
    ] {
        let fmt = RegisterClipboardFormatW(fmt_name);
        if fmt == 0 {
            continue;
        }
        if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, 4) {
            let ptr = GlobalLock(hmem) as *mut u32;
            if !ptr.is_null() {
                let zero = 0u32;
                copy_nonoverlapping(&zero, ptr, 1);
                let _ = GlobalUnlock(hmem);
                if SetClipboardData(fmt, Some(HANDLE(hmem.0))).is_err() {
                    let _ = GlobalFree(Some(hmem));
                }
            } else {
                let _ = GlobalFree(Some(hmem));
            }
        }
    }
}

/// Restore backed-up clipboard formats while marking Win+V exclusion flags.
#[cfg(windows)]
pub fn restore_clipboard_snapshot(snapshot: &ClipboardSnapshot) -> Result<()> {
    use crate::capture::clipboard::open_clipboard_with_retry;
    use std::ptr::copy_nonoverlapping;
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HWND};
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, SetClipboardData};
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

    if snapshot.entries.is_empty() && snapshot.skipped_delayed_render {
        return Ok(());
    }

    unsafe {
        open_clipboard_with_retry(HWND::default())?;
        let res = (|| -> Result<()> {
            EmptyClipboard()
                .map_err(|e| SnaplexError::Clipboard(format!("EmptyClipboard restore: {e}")))?;
            for entry in &snapshot.entries {
                if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, entry.bytes.len()) {
                    let ptr = GlobalLock(hmem) as *mut u8;
                    if !ptr.is_null() {
                        copy_nonoverlapping(entry.bytes.as_ptr(), ptr, entry.bytes.len());
                        let _ = GlobalUnlock(hmem);
                        if SetClipboardData(entry.format, Some(HANDLE(hmem.0))).is_err() {
                            let _ = GlobalFree(Some(hmem));
                        }
                    } else {
                        let _ = GlobalFree(Some(hmem));
                    }
                }
            }
            write_history_exclusion_markers_open_clipboard();
            Ok(())
        })();
        let _ = CloseClipboard();
        res
    }
}

/// Read `CF_UNICODETEXT` from clipboard safely.
#[cfg(windows)]
pub fn read_clipboard_unicode_text() -> Result<Option<String>> {
    use crate::capture::clipboard::open_clipboard_with_retry;
    use windows::Win32::Foundation::{HGLOBAL, HWND};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, IsClipboardFormatAvailable,
    };
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    use windows::Win32::System::Ole::CF_UNICODETEXT;

    unsafe {
        open_clipboard_with_retry(HWND::default())?;
        let res = (|| -> Result<Option<String>> {
            if IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32).is_err() {
                return Ok(None);
            }
            let Ok(handle) = GetClipboardData(CF_UNICODETEXT.0 as u32) else {
                return Ok(None);
            };
            let hglobal = HGLOBAL(handle.0);
            let byte_len = GlobalSize(hglobal);
            if byte_len < 2 {
                return Ok(None);
            }
            let ptr = GlobalLock(hglobal) as *const u16;
            if ptr.is_null() {
                return Ok(None);
            }
            let slice = std::slice::from_raw_parts(ptr, byte_len / 2);
            let nul_pos = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
            let text = String::from_utf16_lossy(&slice[..nul_pos]);
            let _ = GlobalUnlock(hglobal);
            Ok(Some(text))
        })();
        let _ = CloseClipboard();
        res
    }
}

/// Mark current clipboard (after clearing) with Win+V exclusion markers.
#[cfg(windows)]
pub fn clear_clipboard_with_exclusion() -> Result<()> {
    use crate::capture::clipboard::open_clipboard_with_retry;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard};

    unsafe {
        open_clipboard_with_retry(HWND::default())?;
        let _ = EmptyClipboard();
        write_history_exclusion_markers_open_clipboard();
        let _ = CloseClipboard();
    }
    Ok(())
}

/// Check whether `CanIncludeInClipboardHistory` is currently set to `0` on the clipboard.
#[cfg(windows)]
pub fn is_winv_history_excluded_currently() -> bool {
    use crate::capture::clipboard::open_clipboard_with_retry;
    use windows::core::w;
    use windows::Win32::Foundation::{HGLOBAL, HWND};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, RegisterClipboardFormatW,
    };
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};

    unsafe {
        let fmt = RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory"));
        if fmt == 0 {
            return false;
        }
        if open_clipboard_with_retry(HWND::default()).is_err() {
            return false;
        }
        let mut excluded = false;
        if IsClipboardFormatAvailable(fmt).is_ok() {
            if let Ok(handle) = GetClipboardData(fmt) {
                let hglobal = HGLOBAL(handle.0);
                if GlobalSize(hglobal) >= 4 {
                    let ptr = GlobalLock(hglobal) as *const u32;
                    if !ptr.is_null() {
                        excluded = *ptr == 0;
                        let _ = GlobalUnlock(hglobal);
                    }
                }
            }
        }
        let _ = CloseClipboard();
        excluded
    }
}

/// Wait briefly for physical Shift/Alt/Win modifier keys to be released so Ctrl+C
/// cannot accidentally become Ctrl+Shift+C (DevTools), Alt+Ctrl+C, or Win+Ctrl+C (Color Filters).
/// Returns `true` if safe to proceed, or `false` if a Win key is still physically held.
#[cfg(windows)]
fn wait_for_conflicting_modifiers(max_wait: Duration) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_RMENU, VK_RSHIFT, VK_RWIN,
        VK_SHIFT,
    };

    let keys = [
        VK_SHIFT.0 as i32,
        VK_LSHIFT.0 as i32,
        VK_RSHIFT.0 as i32,
        VK_MENU.0 as i32,
        VK_LMENU.0 as i32,
        VK_RMENU.0 as i32,
        VK_LWIN.0 as i32,
        VK_RWIN.0 as i32,
    ];

    let start = Instant::now();
    while start.elapsed() < max_wait {
        let any_down = unsafe { keys.iter().any(|&vk| (GetAsyncKeyState(vk) as u16 & 0x8000) != 0) };
        if !any_down {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    // Never send synthetic Win key-up (which triggers Start Menu) and never send Ctrl+C while Win is held.
    let win_still_down = unsafe {
        ((GetAsyncKeyState(VK_LWIN.0 as i32) as u16 & 0x8000) != 0)
            || ((GetAsyncKeyState(VK_RWIN.0 as i32) as u16 & 0x8000) != 0)
    };
    !win_still_down
}

#[cfg(windows)]
fn send_ctrl_c_input() {
    use std::mem::size_of;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
        VIRTUAL_KEY, VK_C, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_RMENU, VK_RSHIFT,
    };

    let key_input = |vk: VIRTUAL_KEY, key_up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                dwFlags: if key_up { KEYEVENTF_KEYUP } else { Default::default() },
                ..Default::default()
            },
        },
    };

    let mut down_inputs = Vec::with_capacity(6);
    // Release any still-down Shift/Alt keys before pressing Ctrl+C
    unsafe {
        for vk in [VK_LSHIFT, VK_RSHIFT, VK_LMENU, VK_RMENU] {
            if (GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000) != 0 {
                down_inputs.push(key_input(vk, true));
            }
        }
    }
    down_inputs.push(key_input(VK_LCONTROL, false));
    down_inputs.push(key_input(VK_C, false));

    let up_inputs = [key_input(VK_C, true), key_input(VK_LCONTROL, true)];

    unsafe {
        let _ = SendInput(&down_inputs, size_of::<INPUT>() as i32);
    }
    std::thread::sleep(Duration::from_millis(8));
    unsafe {
        let _ = SendInput(&up_inputs, size_of::<INPUT>() as i32);
    }
}

/// Safe `Ctrl+C` fallback (PRD §2.B0 & ARCHITECTURE §3.3):
/// 1. Wait/release conflicting physical modifiers (Shift/Alt/Win)
/// 2. Backup safe whitelist formats (<=10MB, skipping delayed-render owners)
/// 3. Record `GetClipboardSequenceNumber()` WITHOUT destructively emptying the clipboard
/// 4. Send `Ctrl+C` and poll sequence change within timeout budget
/// 5. Only if the target app actually wrote new data (`seq_changed`), read `CF_UNICODETEXT`
///    and restore original clipboard (with Win+V exclusion flags). If nothing was copied,
///    leave the user's clipboard 100% untouched.
#[cfg(windows)]
pub fn extract_via_safe_ctrl_c(timeout: Duration) -> Result<SafeCtrlCResult> {
    use windows::Win32::System::DataExchange::GetClipboardSequenceNumber;

    let start = Instant::now();
    if !wait_for_conflicting_modifiers(Duration::from_millis(40).min(timeout / 3)) {
        return Ok(SafeCtrlCResult {
            text: None,
            sequence_changed: false,
            clipboard_restored: false,
            elapsed_ms: start.elapsed().as_millis() as u64,
        });
    }

    let snapshot = backup_clipboard_whitelist()?;

    // Do NOT call EmptyClipboard() before Ctrl+C! If the user merely dragged a non-text area
    // and Ctrl+C produces nothing, keeping the clipboard untouched prevents destroying >10MB
    // images, Excel/Photoshop delayed-render data, or custom application formats.
    let seq_before = unsafe { GetClipboardSequenceNumber() };
    send_ctrl_c_input();

    // Measure the sequence polling budget AFTER backup + SendInput so backing up a large
    // clipboard format never starves the Ctrl+C response polling loop.
    let poll_start = Instant::now();
    let poll_timeout = timeout.max(Duration::from_millis(120));
    let mut seq_changed = false;
    while poll_start.elapsed() < poll_timeout {
        let seq_now = unsafe { GetClipboardSequenceNumber() };
        if seq_now != seq_before {
            seq_changed = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    if !seq_changed {
        return Ok(SafeCtrlCResult {
            text: None,
            sequence_changed: false,
            clipboard_restored: false,
            elapsed_ms: start.elapsed().as_millis() as u64,
        });
    }

    let extracted = read_clipboard_unicode_text()?
        .filter(|s| !s.trim().is_empty());

    let restored = restore_clipboard_snapshot(&snapshot).is_ok();
    Ok(SafeCtrlCResult {
        text: extracted,
        sequence_changed: true,
        clipboard_restored: restored,
        elapsed_ms: start.elapsed().as_millis() as u64,
    })
}

#[cfg(target_os = "macos")]
struct MacClipSnapshotGuard(*mut std::os::raw::c_void);

#[cfg(target_os = "macos")]
impl Drop for MacClipSnapshotGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { crate::macos::snaplex_mac_clipboard_free_snapshot(self.0) };
        }
    }
}

#[cfg(target_os = "macos")]
pub fn read_clipboard_unicode_text() -> Result<Option<String>> {
    Ok(crate::macos::clipboard_read_text())
}

#[cfg(target_os = "macos")]
fn wait_for_mac_conflicting_modifiers(max_wait: Duration) -> bool {
    // CGEventFlagMaskShift (1<<17), Control (1<<18), Alternate/Option (1<<19), Command (1<<20)
    const SHIFT: u64 = 1 << 17;
    const CTRL: u64 = 1 << 18;
    const ALT: u64 = 1 << 19;
    const CMD: u64 = 1 << 20;
    const CONFLICT: u64 = SHIFT | CTRL | ALT | CMD;

    let start = Instant::now();
    while start.elapsed() < max_wait {
        if (crate::macos::modifier_flags() & CONFLICT) == 0 {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    (crate::macos::modifier_flags() & CONFLICT) == 0
}

#[cfg(target_os = "macos")]
pub fn extract_via_safe_ctrl_c(timeout: Duration) -> Result<SafeCtrlCResult> {
    extract_via_safe_ctrl_c_with_mod_wait(timeout, Duration::from_millis(45).min(timeout / 3))
}

#[cfg(target_os = "macos")]
pub fn extract_via_safe_ctrl_c_with_mod_wait(
    timeout: Duration,
    max_mod_wait: Duration,
) -> Result<SafeCtrlCResult> {
    let start = Instant::now();
    if !wait_for_mac_conflicting_modifiers(max_mod_wait) {
        return Ok(SafeCtrlCResult {
            text: None,
            sequence_changed: false,
            clipboard_restored: false,
            elapsed_ms: start.elapsed().as_millis() as u64,
        });
    }

    let snap_raw =
        unsafe { crate::macos::snaplex_mac_clipboard_backup_whitelist(MAX_CLIPBOARD_BACKUP_BYTES) };
    let _snap_guard = MacClipSnapshotGuard(snap_raw);

    let seq_before = crate::macos::clipboard_change_count();
    if !crate::macos::send_cmd_c() {
        return Ok(SafeCtrlCResult {
            text: None,
            sequence_changed: false,
            clipboard_restored: false,
            elapsed_ms: start.elapsed().as_millis() as u64,
        });
    }

    let poll_start = Instant::now();
    let poll_timeout = timeout.max(Duration::from_millis(120));
    let mut seq_changed = false;
    while poll_start.elapsed() < poll_timeout {
        if crate::macos::clipboard_change_count() != seq_before {
            seq_changed = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    if !seq_changed {
        return Ok(SafeCtrlCResult {
            text: None,
            sequence_changed: false,
            clipboard_restored: false,
            elapsed_ms: start.elapsed().as_millis() as u64,
        });
    }

    let extracted = crate::macos::clipboard_read_text().filter(|s| !s.trim().is_empty());
    let restored = if !snap_raw.is_null() {
        unsafe { crate::macos::snaplex_mac_clipboard_restore_with_transient(snap_raw) }
    } else {
        false
    };

    Ok(SafeCtrlCResult {
        text: extracted,
        sequence_changed: true,
        clipboard_restored: restored,
        elapsed_ms: start.elapsed().as_millis() as u64,
    })
}
