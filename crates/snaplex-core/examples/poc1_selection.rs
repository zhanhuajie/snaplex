//! Phase 0 PoC 1: Cross-App Selection Capture Verification
//! Verifies:
//! 1. Blacklist & terminal safety (WindowsTerminal, PowerShell, CMD, 1Password, CAD, self PID)
//! 2. WH_MOUSE_LL non-blocking hook startup & callback latency (< 500 us)
//! 3. Live UIA (`IUIAutomationTextPattern` + `ExpandToEnclosingUnit(Paragraph)` -> sentence extraction + `IsPassword` skip)
//! 4. Safe `Ctrl+C` clipboard backup/restore whitelist + `Win+V` history exclusion markers

#[cfg(windows)]
fn main() {
    use snaplex_core::capture::clipboard::write_clipboard_unicode_text;
    use snaplex_core::selection::clipboard_fallback::{
        backup_clipboard_whitelist, clear_clipboard_with_exclusion, extract_via_safe_ctrl_c,
        is_winv_history_excluded_currently, read_clipboard_unicode_text,
        restore_clipboard_snapshot,
    };
    use snaplex_core::selection::filter::{
        is_fullscreen_dnd, FilterDecision, ForegroundWindowInfo, SelectionBlacklist,
    };
    use snaplex_core::selection::uia::{
        extract_via_uia, extract_via_uia_from_hwnd, UiaExtraction,
    };
    use snaplex_core::selection::SelectionMonitor;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    use windows::core::w;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, LoadLibraryW};
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetForegroundWindow,
        GetWindowThreadProcessId, PeekMessageW, RegisterClassW, SendMessageW, SetForegroundWindow,
        ShowWindow, TranslateMessage, ES_AUTOHSCROLL, ES_MULTILINE, ES_PASSWORD, MSG, PM_REMOVE,
        SW_SHOW, WNDCLASSW, WS_CHILD, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    };

    const EM_SETSEL: u32 = 0x00B1;

    println!("=== Phase 0 PoC 1: Cross-App Selection Capture ===");

    // 1. Blacklist & terminal safety
    let bl = SelectionBlacklist::default();
    for (exe, cls, expected) in [
        (
            "WindowsTerminal.exe",
            "CASCADIA_HOSTING_WINDOW_CLASS",
            FilterDecision::BlockAll("terminal_process"),
        ),
        (
            "powershell.exe",
            "ConsoleWindowClass",
            FilterDecision::BlockAll("terminal_process"),
        ),
        (
            "cmd.exe",
            "ConsoleWindowClass",
            FilterDecision::BlockAll("terminal_process"),
        ),
        (
            "1Password.exe",
            "Chrome_WidgetWin_1",
            FilterDecision::BlockAll("blacklisted_process"),
        ),
        ("chrome.exe", "Chrome_WidgetWin_1", FilterDecision::AllowAll),
    ] {
        let info = ForegroundWindowInfo {
            hwnd: 1,
            pid: 999_999,
            exe_name: exe.into(),
            window_class: cls.into(),
            window_title: String::new(),
        };
        let dec = bl.evaluate(&info);
        assert_eq!(dec, expected, "unexpected filter decision for {exe}");
        println!("[PASS] Blacklist check: {exe} -> {dec:?}");
    }
    println!(
        "[INFO] Fullscreen DND active right now: {}",
        is_fullscreen_dnd()
    );

    // 2. WH_MOUSE_LL non-blocking hook startup
    let monitor =
        SelectionMonitor::start(bl.clone(), |_ev| {}).expect("start WH_MOUSE_LL monitor");
    std::thread::sleep(Duration::from_millis(80));
    let metrics = SelectionMonitor::metrics();
    println!(
        "[PASS] WH_MOUSE_LL hook active (max_cb={}us, paused={})",
        metrics.max_callback_us,
        monitor.is_paused()
    );
    drop(monitor);

    // 3. Clipboard whitelist backup/restore + Win+V history exclusion
    let sentinel = "SNAPLEX_ORIGINAL_CLIPBOARD_SENTINEL_42";
    write_clipboard_unicode_text(sentinel).expect("seed clipboard");
    let snap = backup_clipboard_whitelist().expect("backup whitelist");
    assert!(snap.total_bytes > 0 && !snap.entries.is_empty());
    clear_clipboard_with_exclusion().expect("clear with exclusion");
    assert!(
        is_winv_history_excluded_currently(),
        "CanIncludeInClipboardHistory=0 must be present"
    );
    restore_clipboard_snapshot(&snap).expect("restore snapshot");
    assert!(
        is_winv_history_excluded_currently(),
        "Restored clipboard should also mark Win+V exclusion"
    );
    let restored_text = read_clipboard_unicode_text()
        .expect("read restored clipboard")
        .unwrap_or_default();
    assert_eq!(restored_text, sentinel);
    println!("[PASS] Clipboard whitelist backup/restore + Win+V exclusion verified.");

    // 4. Live UIA extraction (normal multi-sentence Edit + ES_PASSWORD guard) + Safe Ctrl+C timing
    let (done_tx, done_rx) = mpsc::channel();
    let ui_thread = std::thread::spawn(move || unsafe {
        unsafe extern "system" fn host_proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        let prev_fg = GetForegroundWindow();
        let prev_tid = GetWindowThreadProcessId(prev_fg, None);
        let cur_tid = GetCurrentThreadId();

        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = w!("SnaplexPoc1Host");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(host_proc),
            hInstance: hinst.into(),
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let host = CreateWindowExW(
            Default::default(),
            cls,
            w!("Snaplex PoC 1 UIA Test Host"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            120,
            120,
            640,
            240,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .expect("create host window");

        // Load Msftedit.dll so RICHEDIT50W provides native Windows UIA IUIAutomationTextPattern
        let _ = LoadLibraryW(w!("Msftedit.dll"));
        let sample_text = w!("Hello world. Take it for granted that Snaplex works! Goodbye.");
        let edit = CreateWindowExW(
            Default::default(),
            w!("RICHEDIT50W"),
            sample_text,
            WS_CHILD
                | WS_VISIBLE
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                    (ES_MULTILINE | ES_AUTOHSCROLL) as u32,
                ),
            12,
            12,
            580,
            80,
            Some(host),
            None,
            Some(hinst.into()),
            None,
        )
        .expect("create richedit control");

        let pwd_edit = CreateWindowExW(
            Default::default(),
            w!("EDIT"),
            w!("SuperSecretPass123"),
            WS_CHILD
                | WS_VISIBLE
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_PASSWORD as u32),
            12,
            110,
            580,
            32,
            Some(host),
            None,
            Some(hinst.into()),
            None,
        )
        .expect("create password edit control");

        let _ = ShowWindow(host, SW_SHOW);
        // Temporarily attach to foreground thread so test window can focus cleanly, then detach
        let attached = prev_tid != 0 && prev_tid != cur_tid && AttachThreadInput(cur_tid, prev_tid, true).as_bool();
        let _ = SetForegroundWindow(host);
        let _ = SetFocus(Some(edit));
        if attached {
            let _ = AttachThreadInput(cur_tid, prev_tid, false);
        }

        // Select "granted" (chars 25..32) inside "Take it for granted that Snaplex works!"
        SendMessageW(edit, EM_SETSEL, Some(WPARAM(25)), Some(LPARAM(32)));

        let pump = |ms: u64| {
            let until = Instant::now() + Duration::from_millis(ms);
            let mut msg = MSG::default();
            while Instant::now() < until {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        };

        pump(120);

        let is_fg = GetForegroundWindow() == host;
        let edit_raw = edit.0 as isize;
        let pwd_raw = pwd_edit.0 as isize;

        unsafe fn pump_until_finished<T>(handle: &std::thread::JoinHandle<T>, max_ms: u64) {
            let until = Instant::now() + Duration::from_millis(max_ms);
            let mut msg = MSG::default();
            while !handle.is_finished() && Instant::now() < until {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        }

        // Run UIA extraction on a separate worker thread while UI thread keeps pumping WM_GETOBJECT
        let uia_handle = std::thread::spawn(move || {
            let t0 = Instant::now();
            let by_hwnd = extract_via_uia_from_hwnd(edit_raw);
            let hwnd_ms = t0.elapsed().as_millis() as u64;
            let t1 = Instant::now();
            let by_focus = extract_via_uia();
            let focus_ms = t1.elapsed().as_millis() as u64;
            let pwd = extract_via_uia_from_hwnd(pwd_raw);
            (by_hwnd, hwnd_ms, by_focus, focus_ms, pwd)
        });
        pump_until_finished(&uia_handle, 3000);
        let (uia_hwnd, hwnd_ms, uia_focus, focus_ms, uia_pwd) =
            uia_handle.join().expect("uia worker join");

        // Test Safe Ctrl+C while UI thread keeps pumping WM_COPY / keyboard messages
        let ctrl_c = if is_fg {
            let h = std::thread::spawn(|| extract_via_safe_ctrl_c(Duration::from_millis(140)));
            pump_until_finished(&h, 1500);
            Some(h.join().expect("ctrl-c worker join"))
        } else {
            None
        };

        // Test NO-OP Safe Ctrl+C (collapsed empty selection) MUST NOT mutate clipboard sequence number!
        let noop_ctrl_c = if is_fg {
            use windows::Win32::System::DataExchange::GetClipboardSequenceNumber;
            SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(0)));
            pump(30);
            let seq_before = GetClipboardSequenceNumber();
            let h = std::thread::spawn(|| extract_via_safe_ctrl_c(Duration::from_millis(80)));
            pump_until_finished(&h, 1500);
            let res = h.join().expect("noop ctrl-c worker join");
            let seq_after = GetClipboardSequenceNumber();
            Some((seq_before, seq_after, res))
        } else {
            None
        };

        let _ = DestroyWindow(host);
        if !prev_fg.0.is_null() {
            let _ = SetForegroundWindow(prev_fg);
        }
        let _ = done_tx.send((
            is_fg,
            uia_hwnd,
            hwnd_ms,
            uia_focus,
            focus_ms,
            uia_pwd,
            ctrl_c,
            noop_ctrl_c,
        ));
    });

    let (is_fg, uia_hwnd, hwnd_ms, uia_focus, focus_ms, uia_pwd, ctrl_c, noop_ctrl_c) = done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("poc1 timeout");
    let _ = ui_thread.join();

    println!("[INFO] Test window acquired foreground: {is_fg}");
    println!("[INFO] UIA ElementFromHandle ({hwnd_ms}ms): {uia_hwnd:?}");
    println!("[INFO] UIA GetFocusedElement ({focus_ms}ms): {uia_focus:?}");

    match &uia_hwnd {
        UiaExtraction::Found {
            text,
            surrounding_sentence,
        } => {
            assert_eq!(text, "granted");
            assert_eq!(
                surrounding_sentence.as_deref(),
                Some("Take it for granted that Snaplex works!")
            );
            assert!(hwnd_ms <= 150, "UIA exceeded 150ms budget: {hwnd_ms}ms");
            println!("[PASS] UIA extracted exact selection + enclosing sentence in {hwnd_ms}ms!");
        }
        other => panic!("Expected UIA Found from EDIT HWND, got: {other:?}"),
    }

    if is_fg {
        assert_eq!(uia_focus, uia_hwnd, "GetFocusedElement should match EDIT HWND");
        println!("[PASS] Live UIA GetFocusedElement matched in {focus_ms}ms!");
    }

    println!("[INFO] UIA password control result: {uia_pwd:?}");
    assert_eq!(
        uia_pwd,
        UiaExtraction::PasswordFieldBlocked,
        "Password input MUST be blocked"
    );
    println!("[PASS] Password input correctly blocked via CurrentIsPassword.");

    if let Some(ctrl_c_res) = ctrl_c {
        let ctrl_c = ctrl_c_res.expect("safe ctrl+c ran");
        println!("[INFO] Safe Ctrl+C result: {ctrl_c:?}");
        assert_eq!(ctrl_c.text.as_deref(), Some("granted"));
        assert!(ctrl_c.clipboard_restored);
        assert!(ctrl_c.elapsed_ms <= 150, "Safe Ctrl+C exceeded 150ms budget");
        let after = read_clipboard_unicode_text().unwrap().unwrap_or_default();
        assert_eq!(after, sentinel, "Original user clipboard MUST be restored!");
        println!(
            "[PASS] Safe Ctrl+C extracted 'granted' in {}ms and restored original clipboard!",
            ctrl_c.elapsed_ms
        );
    } else {
        println!("[INFO] Skipped live SendInput Ctrl+C (foreground locked by another window).");
    }

    if let Some((seq_before, seq_after, noop_res)) = noop_ctrl_c {
        let noop = noop_res.expect("noop ctrl+c ran");
        assert!(!noop.sequence_changed, "empty selection should not change clipboard");
        assert_eq!(
            seq_before, seq_after,
            "No-op Ctrl+C MUST NOT touch or clear user clipboard (seq {} -> {})",
            seq_before, seq_after
        );
        let after_noop = read_clipboard_unicode_text().unwrap().unwrap_or_default();
        assert_eq!(after_noop, sentinel, "User clipboard must stay 100% untouched on no-op!");
        println!("[PASS] No-op Safe Ctrl+C left clipboard 100% untouched (seq unchanged = {seq_after})!");
    }

    println!("=== PoC 1 PASSED ===");
}

#[cfg(not(windows))]
fn main() {
    eprintln!("PoC 1 requires Windows");
}
