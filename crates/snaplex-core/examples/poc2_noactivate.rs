//! Phase 0 PoC 2: `WS_EX_NOACTIVATE` Floating Action Bar Focus-Preservation Verification
//! Verifies that showing and clicking the Native Win32 floating action bar:
//! 1. NEVER changes `GetForegroundWindow()` away from the foreground target window
//! 2. NEVER sends `WM_ACTIVATE(WA_INACTIVE)` or `WM_KILLFOCUS` to the target app/edit control
//! 3. Preserves the target `EDIT` control's active text selection (`EM_GETSEL`)
//! 4. Returns `MA_NOACTIVATE` on `WM_MOUSEACTIVATE` and accurately triggers the clicked `ActionBarAction`

#[cfg(windows)]
fn main() {
    use snaplex_core::action_bar::NativeActionBar;
    use snaplex_core::capture::ensure_per_monitor_v2_dpi_awareness;
    use snaplex_core::models::ActionBarAction;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{mpsc, Arc};
    use std::time::{Duration, Instant};
    use windows::core::w;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetForegroundWindow,
        GetWindowThreadProcessId, PeekMessageW, RegisterClassW, SendMessageW, SetForegroundWindow,
        ShowWindow, TranslateMessage, ES_AUTOHSCROLL, MA_NOACTIVATE, MSG, PM_REMOVE, SW_SHOW,
        WA_INACTIVE, WM_ACTIVATE, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE,
        WNDCLASSW, WS_CHILD, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    };

    const EM_SETSEL: u32 = 0x00B1;
    const EM_GETSEL: u32 = 0x00B0;

    static DEACTIVATE_COUNT: AtomicUsize = AtomicUsize::new(0);
    static KILLFOCUS_COUNT: AtomicUsize = AtomicUsize::new(0);

    ensure_per_monitor_v2_dpi_awareness();
    println!("=== Phase 0 PoC 2: WS_EX_NOACTIVATE Native Action Bar ===");

    let (action_tx, action_rx) = mpsc::channel::<ActionBarAction>();
    let bar = NativeActionBar::spawn(move |act| {
        let _ = action_tx.send(act);
    })
    .expect("spawn native action bar");

    let bar_hwnd_raw = bar.hwnd_raw();
    println!("[INFO] NativeActionBar HWND = 0x{:X}", bar_hwnd_raw);

    let (result_tx, result_rx) = mpsc::channel();
    let bar = Arc::new(bar);
    let bar_ref = bar.clone();

    let host_thread = std::thread::spawn(move || unsafe {
        unsafe extern "system" fn target_proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            if msg == WM_ACTIVATE && (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                DEACTIVATE_COUNT.fetch_add(1, Ordering::SeqCst);
            } else if msg == WM_KILLFOCUS {
                KILLFOCUS_COUNT.fetch_add(1, Ordering::SeqCst);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        let prev_fg = GetForegroundWindow();
        let prev_tid = GetWindowThreadProcessId(prev_fg, None);
        let cur_tid = GetCurrentThreadId();

        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = w!("SnaplexPoc2Target");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(target_proc),
            hInstance: hinst.into(),
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let target = CreateWindowExW(
            Default::default(),
            cls,
            w!("Snaplex PoC 2 Focus Target"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            200,
            200,
            600,
            200,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .expect("create target window");

        let edit = CreateWindowExW(
            Default::default(),
            w!("EDIT"),
            w!("Take it for granted that focus never leaves this editor."),
            WS_CHILD
                | WS_VISIBLE
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            16,
            16,
            540,
            40,
            Some(target),
            None,
            Some(hinst.into()),
            None,
        )
        .expect("create edit");

        let _ = ShowWindow(target, SW_SHOW);
        let attached = prev_tid != 0
            && prev_tid != cur_tid
            && AttachThreadInput(cur_tid, prev_tid, true).as_bool();
        let _ = SetForegroundWindow(target);
        let _ = SetFocus(Some(edit));
        if attached {
            let _ = AttachThreadInput(cur_tid, prev_tid, false);
        }
        SendMessageW(edit, EM_SETSEL, Some(WPARAM(12)), Some(LPARAM(19))); // "granted"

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

        let fg_before = GetForegroundWindow();
        DEACTIVATE_COUNT.store(0, Ordering::SeqCst);
        KILLFOCUS_COUNT.store(0, Ordering::SeqCst);

        // 1. Show action bar near target
        bar_ref.show_at(450, 260);
        pump(120);

        let fg_after_show = GetForegroundWindow();
        let rect = bar_ref.window_rect().expect("bar window rect");
        let bar_w = rect.2 - rect.0;
        let bar_h = rect.3 - rect.1;
        assert!(bar_ref.is_visible(), "bar should report visible after show_at");
        assert!(
            bar_ref.contains_point(rect.0 + bar_w / 2, rect.1 + bar_h / 2),
            "center point should be inside bar bounds"
        );
        assert!(
            !bar_ref.contains_point(rect.0 - 50, rect.1 - 50),
            "far outside point should not be inside bar bounds"
        );
        // Verify dismiss_if_outside hides on outside click and keeps visible on inside click
        assert!(
            !bar_ref.dismiss_if_outside(rect.0 + 10, rect.1 + 10, false),
            "click inside bar must NOT dismiss"
        );
        assert!(
            bar_ref.dismiss_if_outside(rect.0 - 50, rect.1 - 50, false),
            "click outside bar MUST dismiss"
        );
        pump(40);
        assert!(!bar_ref.is_visible(), "bar should be hidden after outside dismiss");

        // Re-show bar for mouse click verification
        bar_ref.show_at(450, 260);
        pump(100);
        assert!(bar_ref.is_visible(), "bar should be visible again");
        println!(
            "[INFO] Bar shown at ({},{}) size {}x{}",
            rect.0, rect.1, bar_w, bar_h
        );

        let bar_hwnd = HWND(bar_hwnd_raw as *mut _);
        // 2. Verify WM_MOUSEACTIVATE returns MA_NOACTIVATE
        let ma = SendMessageW(bar_hwnd, WM_MOUSEACTIVATE, Some(WPARAM(0)), Some(LPARAM(0)));

        // 3. Click button index 2 ("精翻" / Intensive) at its client center
        let click_x = (bar_w * 5) / 10;
        let click_y = bar_h / 2;
        let click_lp = LPARAM(((click_y as isize) << 16) | (click_x as isize & 0xFFFF));
        SendMessageW(bar_hwnd, WM_LBUTTONDOWN, Some(WPARAM(1)), Some(click_lp));
        SendMessageW(bar_hwnd, WM_LBUTTONUP, Some(WPARAM(0)), Some(click_lp));
        pump(120);

        let fg_after_click = GetForegroundWindow();
        let mut sel_start = 0u32;
        let mut sel_end = 0u32;
        SendMessageW(
            edit,
            EM_GETSEL,
            Some(WPARAM(&mut sel_start as *mut u32 as usize)),
            Some(LPARAM(&mut sel_end as *mut u32 as isize)),
        );

        let deact = DEACTIVATE_COUNT.load(Ordering::SeqCst);
        let kf = KILLFOCUS_COUNT.load(Ordering::SeqCst);
        let _ = DestroyWindow(target);
        if !prev_fg.0.is_null() {
            let _ = SetForegroundWindow(prev_fg);
        }

        let _ = result_tx.send((
            target.0 as isize,
            fg_before.0 as isize,
            fg_after_show.0 as isize,
            fg_after_click.0 as isize,
            ma.0,
            (sel_start, sel_end),
            deact,
            kf,
        ));
    });

    let (target_hwnd, fg_before, fg_after_show, fg_after_click, ma, sel, deact, kf) = result_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("poc2 timeout");
    let _ = host_thread.join();

    let clicked_action = action_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("expected ActionBarAction callback");

    println!(
        "[INFO] target=0x{target_hwnd:X}, fg_before=0x{fg_before:X}, fg_after_show=0x{fg_after_show:X}, fg_after_click=0x{fg_after_click:X}"
    );
    println!(
        "[INFO] WM_MOUSEACTIVATE={ma} (expected {}), sel={sel:?}, deactivates={deact}, killfocus={kf}, action={clicked_action:?}",
        MA_NOACTIVATE
    );

    assert_eq!(
        fg_after_show, fg_before,
        "showing bar MUST NOT steal foreground"
    );
    assert_eq!(
        fg_after_click, fg_before,
        "clicking bar MUST NOT steal foreground"
    );
    assert_ne!(
        fg_after_show, bar_hwnd_raw,
        "action bar MUST NEVER become foreground"
    );
    assert_ne!(
        fg_after_click, bar_hwnd_raw,
        "action bar MUST NEVER become foreground on click"
    );
    assert_eq!(ma, MA_NOACTIVATE as isize, "bar MUST return MA_NOACTIVATE");
    assert_eq!(sel, (12, 19), "target EDIT text selection MUST remain intact");
    assert_eq!(
        deact, 0,
        "target window MUST NOT receive WM_ACTIVATE(WA_INACTIVE)"
    );
    assert_eq!(kf, 0, "target window MUST NOT receive WM_KILLFOCUS");
    assert_eq!(clicked_action, ActionBarAction::Intensive);

    println!(
        "[PASS] NativeActionBar preserved foreground focus & selection with 0 deactivation events!"
    );
    println!("=== PoC 2 PASSED ===");
}

#[cfg(not(windows))]
fn main() {
    eprintln!("PoC 2 requires Windows");
}
