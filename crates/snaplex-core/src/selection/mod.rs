pub mod clipboard_fallback;
pub mod filter;
pub mod uia;

use crate::models::{Result, SelectionEvent, SelectionMethod, SnaplexError, SourceType, TextPayload};
use filter::{FilterDecision, SelectionBlacklist};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Single selection extraction timeout budget (PRD §2.B0: <= 150ms).
pub const SELECTION_BUDGET_MS: u64 = 150;

#[derive(Debug, Clone, Copy)]
pub struct MouseTrigger {
    pub x: i32,
    pub y: i32,
    pub down_x: i32,
    pub down_y: i32,
    pub kind: TriggerKind,
    pub dispatched_at: Instant,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectionTrace {
    pub exe_name: String,
    pub trigger: String,
    pub outcome: String,
    pub detail: String,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerKind {
    Drag,
    DoubleClick,
    TripleClick,
    ManualHotkey,
}

#[derive(Debug, Clone, Copy)]
pub struct MouseDismissEvent {
    pub x: i32,
    pub y: i32,
    pub is_scroll: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct HookMetrics {
    pub last_callback_us: u64,
    pub max_callback_us: u64,
    pub triggers_dispatched: u64,
}

#[cfg(windows)]
fn is_point_in_self_process(x: i32, y: i32) -> bool {
    use windows::Win32::Foundation::{HWND, POINT};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetAncestor, GetWindowThreadProcessId, WindowFromPoint, GA_ROOT, GA_ROOTOWNER,
    };

    let self_pid = std::process::id();
    let belongs_to_self = |h: HWND| -> bool {
        if h.0.is_null() {
            return false;
        }
        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(h, Some(&mut pid));
        }
        pid != 0 && pid == self_pid
    };

    unsafe {
        let hwnd = WindowFromPoint(POINT { x, y });
        if hwnd.0.is_null() {
            return false;
        }
        // Check child HWND directly AND top-level root/owner ancestors so WebView2 child HWNDs
        // (owned by msedgewebview2.exe inside our own pinned result-card/ask-ai windows) are caught!
        belongs_to_self(hwnd)
            || belongs_to_self(GetAncestor(hwnd, GA_ROOT))
            || belongs_to_self(GetAncestor(hwnd, GA_ROOTOWNER))
    }
}

#[cfg(windows)]
fn is_ctrl_alt_or_win_held() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN,
    };
    unsafe {
        [VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN]
            .iter()
            .any(|vk| (GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000) != 0)
    }
}

/// Extract selection from the currently focused foreground window using the two-stage pipeline:
/// 1. Blacklist + Fullscreen DND + self-window point check + optional chrome hit-test
/// 2. Windows UIA (`IUIAutomationTextPattern` + `ExpandToEnclosingUnit(Paragraph)` -> sentence + `IsPassword` skip)
/// 3. Safe `Ctrl+C` fallback (never on terminals/blacklisted apps) within <= 150ms budget
#[cfg(windows)]
pub fn extract_current_selection(
    blacklist: &SelectionBlacklist,
    trigger: MouseTrigger,
    allow_ctrl_c_fallback: bool,
) -> Option<SelectionEvent> {
    extract_current_selection_with_trace(blacklist, trigger, allow_ctrl_c_fallback).0
}

#[cfg(target_os = "macos")]
pub fn extract_current_selection(
    blacklist: &SelectionBlacklist,
    trigger: MouseTrigger,
    allow_ctrl_c_fallback: bool,
) -> Option<SelectionEvent> {
    extract_current_selection_with_trace(blacklist, trigger, allow_ctrl_c_fallback).0
}

#[cfg(target_os = "macos")]
fn is_mac_modifier_held() -> bool {
    // CGEventFlagMaskControl (1<<18), Alternate/Option (1<<19), Command (1<<20)
    const CTRL: u64 = 1 << 18;
    const ALT: u64 = 1 << 19;
    const CMD: u64 = 1 << 20;
    (crate::macos::modifier_flags() & (CTRL | ALT | CMD)) != 0
}

#[cfg(target_os = "macos")]
pub fn extract_current_selection_with_trace(
    blacklist: &SelectionBlacklist,
    trigger: MouseTrigger,
    allow_ctrl_c_fallback: bool,
) -> (Option<SelectionEvent>, SelectionTrace) {
    let start = Instant::now();
    let trigger_label = format!("{:?}", trigger.kind);

    let mk_trace = |exe: String, outcome: &str, detail: String| SelectionTrace {
        exe_name: exe,
        trigger: trigger_label.clone(),
        outcome: outcome.to_string(),
        detail,
        elapsed_ms: start.elapsed().as_millis() as u64,
    };

    if filter::is_fullscreen_dnd() {
        return (
            None,
            mk_trace(String::new(), "blocked_fullscreen", "全屏免打扰模式已激活".into()),
        );
    }

    if trigger.kind != TriggerKind::ManualHotkey && is_mac_modifier_held() {
        return (
            None,
            mk_trace(
                String::new(),
                "blocked_modifier",
                "按下修饰键（⌃/⌥/⌘）跳过自动取词".into(),
            ),
        );
    }

    if trigger.kind != TriggerKind::ManualHotkey
        && (crate::macos::is_point_in_self_process(trigger.x, trigger.y)
            || crate::macos::is_point_in_self_process(trigger.down_x, trigger.down_y))
    {
        return (
            None,
            mk_trace("Snaplex".into(), "blocked_self", "点击位于 Snaplex 自身窗口内".into()),
        );
    }

    let Some(fg) = filter::get_foreground_window_info() else {
        return (
            None,
            mk_trace(String::new(), "no_foreground", "无法获取当前前台应用".into()),
        );
    };
    let decision = blacklist.evaluate(&fg);
    if let FilterDecision::BlockAll(reason) = decision {
        return (
            None,
            mk_trace(fg.exe_name, "blocked_blacklist", format!("命中安全拦截: {reason}")),
        );
    }

    if trigger.kind == TriggerKind::Drag
        && filter::is_non_text_chrome_hit(fg.hwnd, trigger.down_x, trigger.down_y)
    {
        return (
            None,
            mk_trace(fg.exe_name, "blocked_chrome", "拖拽起点位于标题栏/边框/滚动条".into()),
        );
    }

    if trigger.kind != TriggerKind::ManualHotkey {
        thread::sleep(Duration::from_millis(18));
    }

    let t_ax = Instant::now();
    let cursor_pt = (trigger.kind != TriggerKind::ManualHotkey).then_some((trigger.x, trigger.y));
    let ax_res = uia::extract_via_uia_at(cursor_pt);
    let ax_ms = t_ax.elapsed().as_millis() as u64;
    match ax_res {
        uia::UiaExtraction::PasswordFieldBlocked => {
            return (
                None,
                mk_trace(fg.exe_name, "blocked_password", "密码输入框跳过取词".into()),
            );
        }
        uia::UiaExtraction::Found {
            text,
            surrounding_sentence,
        } => {
            let char_count = text.chars().count();
            let ev = SelectionEvent {
                payload: TextPayload {
                    text,
                    surrounding_sentence,
                    source_app: fg.exe_name.clone(),
                    source_type: SourceType::Selection,
                },
                method: SelectionMethod::Uia,
                cursor_x: trigger.x,
                cursor_y: trigger.y,
                elapsed_ms: start.elapsed().as_millis() as u64,
                clipboard_kept: false,
            };
            return (
                Some(ev),
                mk_trace(
                    fg.exe_name,
                    "found_ax",
                    format!("AX 取词 {char_count} 字 (AX {ax_ms}ms)"),
                ),
            );
        }
        uia::UiaExtraction::Empty | uia::UiaExtraction::Unavailable(_) => {}
    }

    let cmd_c_allowed = allow_ctrl_c_fallback
        && decision == FilterDecision::AllowAll
        && !blacklist.is_terminal(&fg.exe_name)
        && !blacklist.is_terminal(&fg.window_class);
    if !cmd_c_allowed {
        return (
            None,
            mk_trace(
                fg.exe_name,
                "ax_empty_no_cmdc",
                format!("AX 未取到文本 ({ax_ms}ms)，且禁止模拟 ⌘C"),
            ),
        );
    }

    let cmd_c_res = if trigger.kind == TriggerKind::ManualHotkey {
        clipboard_fallback::extract_via_safe_ctrl_c_with_mod_wait(
            Duration::from_millis(220),
            Duration::from_millis(320),
        )
    } else {
        clipboard_fallback::extract_via_safe_ctrl_c_with_mod_wait(
            Duration::from_millis(140),
            Duration::from_millis(45),
        )
    };
    match cmd_c_res {
        Ok(res) => {
            let Some(text) = res.text.filter(|s| !s.trim().is_empty()) else {
                return (
                    None,
                    mk_trace(
                        fg.exe_name,
                        "empty",
                        format!(
                            "AX 空({ax_ms}ms), Safe ⌘C {}ms (seq_changed={})",
                            res.elapsed_ms, res.sequence_changed
                        ),
                    ),
                );
            };
            let char_count = text.chars().count();
            let ev = SelectionEvent {
                payload: TextPayload {
                    text,
                    surrounding_sentence: None,
                    source_app: fg.exe_name.clone(),
                    source_type: SourceType::Selection,
                },
                method: SelectionMethod::ClipboardFallback,
                cursor_x: trigger.x,
                cursor_y: trigger.y,
                elapsed_ms: start.elapsed().as_millis() as u64,
                clipboard_kept: false,
            };
            (
                Some(ev),
                mk_trace(
                    fg.exe_name,
                    "found_cmd_c",
                    format!(
                        "Safe ⌘C 取词 {char_count} 字 (AX {ax_ms}ms + ⌘C {}ms)",
                        res.elapsed_ms
                    ),
                ),
            )
        }
        Err(e) => (
            None,
            mk_trace(
                fg.exe_name,
                "cmd_c_error",
                format!("AX 空({ax_ms}ms), Safe ⌘C 异常: {e}"),
            ),
        ),
    }
}

#[cfg(windows)]
pub fn extract_current_selection_with_trace(
    blacklist: &SelectionBlacklist,
    trigger: MouseTrigger,
    allow_ctrl_c_fallback: bool,
) -> (Option<SelectionEvent>, SelectionTrace) {
    let start = Instant::now();
    let trigger_label = format!("{:?}", trigger.kind);

    let mk_trace = |exe: String, outcome: &str, detail: String| SelectionTrace {
        exe_name: exe,
        trigger: trigger_label.clone(),
        outcome: outcome.to_string(),
        detail,
        elapsed_ms: start.elapsed().as_millis() as u64,
    };

    if filter::is_fullscreen_dnd() {
        tracing::debug!("selection skipped: fullscreen DND active");
        return (
            None,
            mk_trace(String::new(), "blocked_fullscreen", "全屏免打扰模式已激活".into()),
        );
    }

    // Skip automatic mouse selection when Ctrl/Alt/Win is held (e.g. Ctrl+Click links, Alt+Drag)
    // so we never misfire or break the user's held modifier keys via Safe Ctrl+C fallback.
    if trigger.kind != TriggerKind::ManualHotkey && is_ctrl_alt_or_win_held() {
        tracing::debug!("selection skipped: Ctrl/Alt/Win modifier held");
        return (
            None,
            mk_trace(String::new(), "blocked_modifier", "按下修饰键（Ctrl/Alt/Win）跳过自动取词".into()),
        );
    }

    // Because NativeActionBar uses WS_EX_NOACTIVATE and pinned WebView2 cards may not be foreground,
    // check WindowFromPoint (including root ancestors) at both mouse-up and mouse-down points!
    if trigger.kind != TriggerKind::ManualHotkey
        && (is_point_in_self_process(trigger.x, trigger.y)
            || is_point_in_self_process(trigger.down_x, trigger.down_y))
    {
        tracing::debug!("selection skipped: mouse trigger occurred over self process window");
        return (
            None,
            mk_trace("snaplex.exe".into(), "blocked_self", "点击位于 Snaplex 自身窗口内".into()),
        );
    }

    let Some(fg) = filter::get_foreground_window_info() else {
        return (
            None,
            mk_trace(String::new(), "no_foreground", "无法获取当前前台窗口".into()),
        );
    };
    let decision = blacklist.evaluate(&fg);
    match decision {
        FilterDecision::BlockAll(reason) => {
            tracing::debug!(exe = %fg.exe_name, reason, "selection blocked by filter");
            return (
                None,
                mk_trace(fg.exe_name, "blocked_blacklist", format!("命中安全拦截: {reason}")),
            );
        }
        FilterDecision::BlockCtrlCOnly | FilterDecision::AllowAll => {}
    }

    if trigger.kind == TriggerKind::Drag
        && filter::is_non_text_chrome_hit(fg.hwnd, trigger.down_x, trigger.down_y)
    {
        tracing::debug!(exe = %fg.exe_name, "drag started on non-text chrome");
        return (
            None,
            mk_trace(fg.exe_name, "blocked_chrome", "拖拽起点位于标题栏/边框/滚动条".into()),
        );
    }

    // Small settle delay after mouse-up so target app finalizes selection range.
    if trigger.kind != TriggerKind::ManualHotkey {
        thread::sleep(Duration::from_millis(18));
    }

    // Stage 1: Windows UI Automation (focused element + bounded ancestors + fast point fallback)
    let t_uia = Instant::now();
    let cursor_pt = (trigger.kind != TriggerKind::ManualHotkey).then_some((trigger.x, trigger.y));
    let uia_res = uia::extract_via_uia_at(cursor_pt);
    let uia_ms = t_uia.elapsed().as_millis() as u64;
    match uia_res {
        uia::UiaExtraction::PasswordFieldBlocked => {
            tracing::debug!(exe = %fg.exe_name, "selection skipped: password input");
            return (
                None,
                mk_trace(fg.exe_name, "blocked_password", "密码输入框跳过取词".into()),
            );
        }
        uia::UiaExtraction::Found {
            text,
            surrounding_sentence,
        } => {
            let elapsed = start.elapsed().as_millis() as u64;
            let char_count = text.chars().count();
            let ev = SelectionEvent {
                payload: TextPayload {
                    text,
                    surrounding_sentence,
                    source_app: fg.exe_name.clone(),
                    source_type: SourceType::Selection,
                },
                method: SelectionMethod::Uia,
                cursor_x: trigger.x,
                cursor_y: trigger.y,
                elapsed_ms: elapsed,
                clipboard_kept: false,
            };
            return (
                Some(ev),
                mk_trace(
                    fg.exe_name,
                    "found_uia",
                    format!("UIA 取词 {char_count} 字 (UIA {uia_ms}ms)"),
                ),
            );
        }
        uia::UiaExtraction::Empty | uia::UiaExtraction::Unavailable(_) => {}
    }

    // Stage 2: Safe Ctrl+C fallback (strictly forbidden for terminals and BlockCtrlCOnly apps!)
    let ctrl_c_allowed = allow_ctrl_c_fallback
        && decision == FilterDecision::AllowAll
        && !blacklist.is_terminal(&fg.exe_name);
    if !ctrl_c_allowed {
        return (
            None,
            mk_trace(
                fg.exe_name,
                "uia_empty_no_ctrlc",
                format!("UIA 未取到文本 ({uia_ms}ms)，且禁止模拟 Ctrl+C"),
            ),
        );
    }

    let cmd_c_res = if trigger.kind == TriggerKind::ManualHotkey {
        clipboard_fallback::extract_via_safe_ctrl_c_with_mod_wait(
            Duration::from_millis(220),
            Duration::from_millis(320),
        )
    } else {
        clipboard_fallback::extract_via_safe_ctrl_c_with_mod_wait(
            Duration::from_millis(140),
            Duration::from_millis(45),
        )
    };
    match cmd_c_res {
        Ok(res) => {
            let Some(text) = res.text.filter(|s| !s.trim().is_empty()) else {
                return (
                    None,
                    mk_trace(
                        fg.exe_name,
                        "empty",
                        format!(
                            "UIA 空({uia_ms}ms), Safe Ctrl+C {}ms (seq_changed={})",
                            res.elapsed_ms, res.sequence_changed
                        ),
                    ),
                );
            };
            let char_count = text.chars().count();
            let ev = SelectionEvent {
                payload: TextPayload {
                    text,
                    surrounding_sentence: None,
                    source_app: fg.exe_name.clone(),
                    source_type: SourceType::Selection,
                },
                method: SelectionMethod::ClipboardFallback,
                cursor_x: trigger.x,
                cursor_y: trigger.y,
                elapsed_ms: start.elapsed().as_millis() as u64,
                clipboard_kept: false,
            };
            (
                Some(ev),
                mk_trace(
                    fg.exe_name,
                    "found_ctrl_c",
                    format!(
                        "Safe Ctrl+C 取词 {char_count} 字 (UIA {uia_ms}ms + CtrlC {}ms)",
                        res.elapsed_ms
                    ),
                ),
            )
        }
        Err(e) => {
            tracing::debug!(error = %e, "safe Ctrl+C fallback failed");
            (
                None,
                mk_trace(
                    fg.exe_name,
                    "ctrl_c_error",
                    format!("UIA 空({uia_ms}ms), Safe Ctrl+C 异常: {e}"),
                ),
            )
        }
    }
}

#[cfg(windows)]
pub struct SelectionMonitor {
    running: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    blacklist: Arc<RwLock<SelectionBlacklist>>,
    hook_thread_id: Arc<std::sync::atomic::AtomicU32>,
    trigger_tx: Option<mpsc::SyncSender<MouseTrigger>>,
    hook_handle: Option<JoinHandle<()>>,
    worker_handle: Option<JoinHandle<()>>,
    dismiss_handle: Option<JoinHandle<()>>,
}

#[cfg(windows)]
mod hook_state {
    use super::{MouseDismissEvent, MouseTrigger};
    use parking_lot::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::mpsc::SyncSender;
    use std::time::Instant;

    pub struct GlobalHookState {
        pub tx: Option<SyncSender<MouseTrigger>>,
        pub dismiss_tx: Option<SyncSender<MouseDismissEvent>>,
        pub down_pos: Option<(i32, i32)>,
        pub last_up_pos: Option<(i32, i32)>,
        pub last_up_at: Option<Instant>,
        pub click_count: u8,
        pub dblclick_ms: u64,
    }

    pub static STATE: Mutex<GlobalHookState> = Mutex::new(GlobalHookState {
        tx: None,
        dismiss_tx: None,
        down_pos: None,
        last_up_pos: None,
        last_up_at: None,
        click_count: 0,
        dblclick_ms: 500,
    });

    pub static PAUSED: AtomicBool = AtomicBool::new(false);
    pub static LAST_CALLBACK_US: AtomicU64 = AtomicU64::new(0);
    pub static MAX_CALLBACK_US: AtomicU64 = AtomicU64::new(0);
    pub static TRIGGERS_DISPATCHED: AtomicU64 = AtomicU64::new(0);

    pub fn record_callback_us(us: u64) {
        LAST_CALLBACK_US.store(us, Ordering::Relaxed);
        let mut cur = MAX_CALLBACK_US.load(Ordering::Relaxed);
        while us > cur {
            match MAX_CALLBACK_US.compare_exchange_weak(
                cur,
                us,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
    }
}

#[cfg(windows)]
impl SelectionMonitor {
    pub fn start<F>(blacklist: SelectionBlacklist, on_selection: F) -> Result<Self>
    where
        F: Fn(SelectionEvent) + Send + Sync + 'static,
    {
        Self::start_with_dismiss(blacklist, on_selection, |_| {})
    }

    pub fn start_with_dismiss<F, D>(
        blacklist: SelectionBlacklist,
        on_selection: F,
        on_dismiss: D,
    ) -> Result<Self>
    where
        F: Fn(SelectionEvent) + Send + Sync + 'static,
        D: Fn(MouseDismissEvent) + Send + Sync + 'static,
    {
        Self::start_with_callbacks(blacklist, on_selection, on_dismiss, |_| {})
    }

    pub fn start_with_callbacks<F, D, T>(
        blacklist: SelectionBlacklist,
        on_selection: F,
        on_dismiss: D,
        on_trace: T,
    ) -> Result<Self>
    where
        F: Fn(SelectionEvent) + Send + Sync + 'static,
        D: Fn(MouseDismissEvent) + Send + Sync + 'static,
        T: Fn(SelectionTrace) + Send + Sync + 'static,
    {
        use std::sync::atomic::AtomicU32;
        use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
        use windows::Win32::System::Threading::GetCurrentThreadId;
        use windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;
        use windows::Win32::UI::WindowsAndMessaging::{
            CallNextHookEx, DispatchMessageW, GetMessageW, SetWindowsHookExW, TranslateMessage,
            UnhookWindowsHookEx, HHOOK, MSG, MSLLHOOKSTRUCT, WH_MOUSE_LL, WM_LBUTTONDOWN,
            WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MOUSEHWHEEL, WM_MOUSEWHEEL, WM_RBUTTONDOWN,
        };

        let running = Arc::new(AtomicBool::new(true));
        let paused = Arc::new(AtomicBool::new(false));
        let blacklist = Arc::new(RwLock::new(blacklist));
        let hook_thread_id = Arc::new(AtomicU32::new(0));
        let (trigger_tx, trigger_rx) = mpsc::sync_channel::<MouseTrigger>(16);
        let (dismiss_tx, dismiss_rx) = mpsc::sync_channel::<MouseDismissEvent>(32);

        {
            let mut st = hook_state::STATE.lock();
            st.tx = Some(trigger_tx.clone());
            st.dismiss_tx = Some(dismiss_tx);
            st.down_pos = None;
            st.last_up_pos = None;
            st.last_up_at = None;
            st.click_count = 0;
            st.dblclick_ms = unsafe { GetDoubleClickTime().max(250) as u64 };
        }
        hook_state::PAUSED.store(false, Ordering::SeqCst);

        // Lightweight dismiss dispatcher thread (off the WH_MOUSE_LL hook thread)
        let dismiss_running = running.clone();
        let dismiss_handle = thread::Builder::new()
            .name("snaplex-dismiss-worker".into())
            .spawn(move || {
                while dismiss_running.load(Ordering::Relaxed) {
                    let Ok(ev) = dismiss_rx.recv_timeout(Duration::from_millis(200)) else {
                        continue;
                    };
                    on_dismiss(ev);
                }
            })
            .map_err(|e| SnaplexError::Selection(format!("spawn dismiss thread: {e}")))?;

        // Worker thread: processes mouse triggers off the hook thread (<=150ms budget).
        let worker_running = running.clone();
        let worker_paused = paused.clone();
        let worker_bl = blacklist.clone();
        let worker_handle = thread::Builder::new()
            .name("snaplex-selection-worker".into())
            .spawn(move || {
                while worker_running.load(Ordering::Relaxed) {
                    let Ok(trigger) = trigger_rx.recv_timeout(Duration::from_millis(200)) else {
                        continue;
                    };
                    if worker_paused.load(Ordering::Acquire) {
                        continue;
                    }
                    // Drain stale triggers if any queued up so we only process the newest one.
                    let mut latest = trigger;
                    while let Ok(newer) = trigger_rx.try_recv() {
                        latest = newer;
                    }
                    let bl = worker_bl.read().clone();
                    let (ev_opt, trace) = extract_current_selection_with_trace(&bl, latest, true);
                    on_trace(trace);
                    if let Some(ev) = ev_opt {
                        on_selection(ev);
                    }
                }
            })
            .map_err(|e| SnaplexError::Selection(format!("spawn worker thread: {e}")))?;

        // Dedicated WH_MOUSE_LL thread with message pump.
        let hook_running = running.clone();
        let tid_store = hook_thread_id.clone();
        let (ready_tx, ready_rx) = mpsc::channel::<std::result::Result<(), String>>();

        let hook_handle = thread::Builder::new()
            .name("snaplex-mouse-hook".into())
            .spawn(move || {
                unsafe extern "system" fn ll_mouse_proc(
                    n_code: i32,
                    w_param: WPARAM,
                    l_param: LPARAM,
                ) -> LRESULT {
                    let cb_start = Instant::now();
                    if n_code >= 0 {
                        let msg = w_param.0 as u32;
                        let is_dismiss_click = matches!(
                            msg,
                            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN
                        );
                        let is_scroll = matches!(msg, WM_MOUSEWHEEL | WM_MOUSEHWHEEL);
                        let is_selection_msg = msg == WM_LBUTTONDOWN || msg == WM_LBUTTONUP;

                        if is_dismiss_click || is_scroll || is_selection_msg {
                            let info = &*(l_param.0 as *const MSLLHOOKSTRUCT);
                            let pt = (info.pt.x, info.pt.y);
                            if let Some(mut st) = hook_state::STATE.try_lock() {
                                if is_dismiss_click || is_scroll {
                                    if let Some(dtx) = st.dismiss_tx.as_ref() {
                                        let _ = dtx.try_send(MouseDismissEvent {
                                            x: pt.0,
                                            y: pt.1,
                                            is_scroll,
                                        });
                                    }
                                }

                                if !hook_state::PAUSED.load(Ordering::Relaxed) && is_selection_msg {
                                    if msg == WM_LBUTTONDOWN {
                                        st.down_pos = Some(pt);
                                    } else if msg == WM_LBUTTONUP {
                                        let now = Instant::now();
                                        let mut trigger_kind = None;
                                        let mut trigger_down = pt;

                                        if let Some((dx0, dy0)) = st.down_pos.take() {
                                            let dx = (pt.0 - dx0).abs();
                                            let dy = (pt.1 - dy0).abs();
                                            if dx > 4 || dy > 4 {
                                                trigger_kind = Some(TriggerKind::Drag);
                                                trigger_down = (dx0, dy0);
                                                st.click_count = 0;
                                            } else {
                                                let within_dbl = st
                                                    .last_up_at
                                                    .map(|t| {
                                                        now.duration_since(t).as_millis() as u64
                                                            <= st.dblclick_ms
                                                    })
                                                    .unwrap_or(false)
                                                    && st
                                                        .last_up_pos
                                                        .map(|(lx, ly)| {
                                                            (pt.0 - lx).abs() <= 6
                                                                && (pt.1 - ly).abs() <= 6
                                                        })
                                                        .unwrap_or(false);
                                                if within_dbl {
                                                    st.click_count =
                                                        st.click_count.saturating_add(1);
                                                } else {
                                                    st.click_count = 1;
                                                }
                                                if st.click_count == 2 {
                                                    trigger_kind = Some(TriggerKind::DoubleClick);
                                                } else if st.click_count >= 3 {
                                                    trigger_kind = Some(TriggerKind::TripleClick);
                                                    st.click_count = 0;
                                                }
                                            }
                                        }
                                        st.last_up_pos = Some(pt);
                                        st.last_up_at = Some(now);

                                        if let (Some(kind), Some(tx)) = (trigger_kind, st.tx.as_ref())
                                        {
                                            let _ = tx.try_send(MouseTrigger {
                                                x: pt.0,
                                                y: pt.1,
                                                down_x: trigger_down.0,
                                                down_y: trigger_down.1,
                                                kind,
                                                dispatched_at: now,
                                            });
                                            hook_state::TRIGGERS_DISPATCHED
                                                .fetch_add(1, Ordering::Relaxed);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    hook_state::record_callback_us(cb_start.elapsed().as_micros() as u64);
                    CallNextHookEx(Some(HHOOK::default()), n_code, w_param, l_param)
                }

                unsafe {
                    let tid = GetCurrentThreadId();
                    tid_store.store(tid, Ordering::SeqCst);
                    let hook = match SetWindowsHookExW(WH_MOUSE_LL, Some(ll_mouse_proc), None, 0) {
                        Ok(h) => h,
                        Err(e) => {
                            let _ = ready_tx.send(Err(format!("SetWindowsHookExW failed: {e}")));
                            return;
                        }
                    };
                    let _ = ready_tx.send(Ok(()));

                    let mut msg = MSG::default();
                    while hook_running.load(Ordering::Relaxed)
                        && GetMessageW(&mut msg, None, 0, 0).0 > 0
                    {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    let _ = UnhookWindowsHookEx(hook);
                }
            })
            .map_err(|e| SnaplexError::Selection(format!("spawn hook thread: {e}")))?;

        let monitor = Self {
            running,
            paused,
            blacklist,
            hook_thread_id,
            trigger_tx: Some(trigger_tx),
            hook_handle: Some(hook_handle),
            worker_handle: Some(worker_handle),
            dismiss_handle: Some(dismiss_handle),
        };

        match ready_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok(())) => Ok(monitor),
            Ok(Err(err)) => {
                drop(monitor);
                Err(SnaplexError::Selection(err))
            }
            Err(_) => {
                drop(monitor);
                Err(SnaplexError::Selection(
                    "mouse hook thread startup timed out".into(),
                ))
            }
        }
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::SeqCst);
        hook_state::PAUSED.store(paused, Ordering::SeqCst);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    pub fn blacklist(&self) -> Arc<RwLock<SelectionBlacklist>> {
        self.blacklist.clone()
    }

    pub fn update_blacklist(&self, blacklist: SelectionBlacklist) {
        *self.blacklist.write() = blacklist;
    }

    /// Extract current selection on demand (for global keyboard selection hotkey).
    pub fn capture_manual_once(&self, cursor_x: i32, cursor_y: i32) -> Option<SelectionEvent> {
        let bl = self.blacklist.read().clone();
        extract_current_selection(
            &bl,
            MouseTrigger {
                x: cursor_x,
                y: cursor_y,
                down_x: cursor_x,
                down_y: cursor_y,
                kind: TriggerKind::ManualHotkey,
                dispatched_at: Instant::now(),
            },
            true,
        )
    }

    /// Manually trigger selection capture (e.g. from global keyboard hotkey).
    pub fn trigger_manual(&self, cursor_x: i32, cursor_y: i32) {
        if let Some(tx) = self.trigger_tx.as_ref() {
            let _ = tx.try_send(MouseTrigger {
                x: cursor_x,
                y: cursor_y,
                down_x: cursor_x,
                down_y: cursor_y,
                kind: TriggerKind::ManualHotkey,
                dispatched_at: Instant::now(),
            });
        }
    }

    pub fn metrics() -> HookMetrics {
        HookMetrics {
            last_callback_us: hook_state::LAST_CALLBACK_US.load(Ordering::Relaxed),
            max_callback_us: hook_state::MAX_CALLBACK_US.load(Ordering::Relaxed),
            triggers_dispatched: hook_state::TRIGGERS_DISPATCHED.load(Ordering::Relaxed),
        }
    }
}

#[cfg(windows)]
impl Drop for SelectionMonitor {
    fn drop(&mut self) {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};

        self.running.store(false, Ordering::SeqCst);
        self.trigger_tx.take();
        {
            let mut st = hook_state::STATE.lock();
            st.tx = None;
            st.dismiss_tx = None;
        }
        let tid = self.hook_thread_id.load(Ordering::SeqCst);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(h) = self.hook_handle.take() {
            let _ = h.join();
        }
        if let Some(h) = self.worker_handle.take() {
            let _ = h.join();
        }
        if let Some(h) = self.dismiss_handle.take() {
            let _ = h.join();
        }
    }
}

/// Merge PDF/document hard linebreaks (PRD §2.B1):
/// - Preserves blank lines (paragraph breaks) and list/bullet items
/// - Rejoins hyphenated English word breaks (`algo-\nrithm` -> `algorithm`)
/// - Joins English/Latin wrapped lines with a single space and CJK lines directly
pub fn merge_pdf_hard_linebreaks(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= 1 {
        return text.trim().to_string();
    }
    let mut out = String::with_capacity(text.len());
    for raw_line in lines {
        let line = raw_line.trim();
        if line.is_empty() {
            if !out.ends_with("\n\n") && !out.is_empty() {
                out.push_str("\n\n");
            }
            continue;
        }
        let is_list = line.starts_with("- ")
            || line.starts_with("* ")
            || line.starts_with("• ")
            || line
                .split_once(". ")
                .map(|(num, _)| !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()))
                .unwrap_or(false);

        if out.is_empty() || out.ends_with("\n\n") {
            out.push_str(line);
            continue;
        }
        if is_list {
            out.push('\n');
            out.push_str(line);
            continue;
        }
        if out.ends_with('-')
            && out
                .chars()
                .rev()
                .nth(1)
                .map(|c| c.is_ascii_alphabetic())
                .unwrap_or(false)
            && line
                .chars()
                .next()
                .map(|c| c.is_ascii_alphabetic())
                .unwrap_or(false)
        {
            out.pop();
            out.push_str(line);
            continue;
        }
        let prev_cjk = out
            .chars()
            .next_back()
            .map(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
            .unwrap_or(false);
        let next_cjk = line
            .chars()
            .next()
            .map(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
            .unwrap_or(false);
        if !(prev_cjk && next_cjk) {
            out.push(' ');
        }
        out.push_str(line);
    }
    out.trim().to_string()
}

/// Read current physical cursor coordinates (used by manual selection hotkey).
#[cfg(windows)]
pub fn current_cursor_pos() -> (i32, i32) {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    (pt.x, pt.y)
}

#[cfg(target_os = "macos")]
struct MacHookCallbackCtx {
    tx: mpsc::SyncSender<MouseTrigger>,
    dismiss_tx: mpsc::SyncSender<MouseDismissEvent>,
    paused: Arc<AtomicBool>,
    state: parking_lot::Mutex<MacTapClickState>,
    ready_tx: parking_lot::Mutex<Option<mpsc::Sender<bool>>>,
}

#[cfg(target_os = "macos")]
struct MacTapClickState {
    down_pos: Option<(i32, i32)>,
    last_up_pos: Option<(i32, i32)>,
    last_up_at: Option<Instant>,
    click_count: u8,
    dblclick_ms: u64,
}

#[cfg(target_os = "macos")]
extern "C" fn mac_event_tap_ready(ctx: *mut std::os::raw::c_void, ok: bool) {
    if ctx.is_null() {
        return;
    }
    let st = unsafe { &*(ctx as *const MacHookCallbackCtx) };
    if let Some(tx) = st.ready_tx.lock().take() {
        let _ = tx.send(ok);
    }
}

#[cfg(target_os = "macos")]
extern "C" fn mac_event_tap_cb(
    ctx: *mut std::os::raw::c_void,
    event_kind: std::os::raw::c_int,
    x: f64,
    y: f64,
) {
    if ctx.is_null() {
        return;
    }
    let hook = unsafe { &*(ctx as *const MacHookCallbackCtx) };
    let pt = (x.round() as i32, y.round() as i32);
    // 1=LeftDown, 2=LeftUp, 3=RightDown, 4=OtherDown, 5=Scroll
    let is_dismiss_click = matches!(event_kind, 1 | 3 | 4);
    let is_scroll = event_kind == 5;
    if is_dismiss_click || is_scroll {
        let _ = hook.dismiss_tx.try_send(MouseDismissEvent {
            x: pt.0,
            y: pt.1,
            is_scroll,
        });
    }
    if hook.paused.load(Ordering::Relaxed) {
        return;
    }
    if event_kind != 1 && event_kind != 2 {
        return;
    }
    if let Some(mut st) = hook.state.try_lock() {
        if event_kind == 1 {
            st.down_pos = Some(pt);
        } else {
            let now = Instant::now();
            let mut trigger_kind = None;
            let mut trigger_down = pt;
            if let Some((dx0, dy0)) = st.down_pos.take() {
                let dx = (pt.0 - dx0).abs();
                let dy = (pt.1 - dy0).abs();
                if dx > 4 || dy > 4 {
                    trigger_kind = Some(TriggerKind::Drag);
                    trigger_down = (dx0, dy0);
                    st.click_count = 0;
                } else {
                    let within_dbl = st
                        .last_up_at
                        .map(|t| now.duration_since(t).as_millis() as u64 <= st.dblclick_ms)
                        .unwrap_or(false)
                        && st
                            .last_up_pos
                            .map(|(lx, ly)| (pt.0 - lx).abs() <= 6 && (pt.1 - ly).abs() <= 6)
                            .unwrap_or(false);
                    if within_dbl {
                        st.click_count = st.click_count.saturating_add(1);
                    } else {
                        st.click_count = 1;
                    }
                    if st.click_count == 2 {
                        trigger_kind = Some(TriggerKind::DoubleClick);
                    } else if st.click_count >= 3 {
                        trigger_kind = Some(TriggerKind::TripleClick);
                        st.click_count = 0;
                    }
                }
            }
            st.last_up_pos = Some(pt);
            st.last_up_at = Some(now);
            if let Some(kind) = trigger_kind {
                let _ = hook.tx.try_send(MouseTrigger {
                    x: pt.0,
                    y: pt.1,
                    down_x: trigger_down.0,
                    down_y: trigger_down.1,
                    kind,
                    dispatched_at: now,
                });
            }
        }
    }
}

#[cfg(target_os = "macos")]
struct MacEventTapHandleGuard(*mut std::os::raw::c_void);

#[cfg(target_os = "macos")]
unsafe impl Send for MacEventTapHandleGuard {}
#[cfg(target_os = "macos")]
unsafe impl Sync for MacEventTapHandleGuard {}

#[cfg(target_os = "macos")]
impl MacEventTapHandleGuard {
    fn new() -> Option<Self> {
        let p = unsafe { crate::macos::snaplex_mac_event_tap_handle_create() };
        (!p.is_null()).then_some(Self(p))
    }

    fn raw(&self) -> *mut std::os::raw::c_void {
        self.0
    }
}

#[cfg(target_os = "macos")]
impl Drop for MacEventTapHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { crate::macos::snaplex_mac_event_tap_handle_destroy(self.0) };
            self.0 = std::ptr::null_mut();
        }
    }
}

#[cfg(target_os = "macos")]
pub struct SelectionMonitor {
    running: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    blacklist: Arc<RwLock<SelectionBlacklist>>,
    stop_signal: Arc<(parking_lot::Mutex<bool>, parking_lot::Condvar)>,
    tap_handle: Arc<parking_lot::Mutex<Option<MacEventTapHandleGuard>>>,
    trigger_tx: Option<mpsc::SyncSender<MouseTrigger>>,
    hook_handle: Option<JoinHandle<()>>,
    worker_handle: Option<JoinHandle<()>>,
    dismiss_handle: Option<JoinHandle<()>>,
}

#[cfg(target_os = "macos")]
impl SelectionMonitor {
    pub fn start<F>(blacklist: SelectionBlacklist, on_selection: F) -> Result<Self>
    where
        F: Fn(SelectionEvent) + Send + Sync + 'static,
    {
        Self::start_with_dismiss(blacklist, on_selection, |_| {})
    }

    pub fn start_with_dismiss<F, D>(
        blacklist: SelectionBlacklist,
        on_selection: F,
        on_dismiss: D,
    ) -> Result<Self>
    where
        F: Fn(SelectionEvent) + Send + Sync + 'static,
        D: Fn(MouseDismissEvent) + Send + Sync + 'static,
    {
        Self::start_with_callbacks(blacklist, on_selection, on_dismiss, |_| {})
    }

    pub fn start_with_callbacks<F, D, T>(
        blacklist: SelectionBlacklist,
        on_selection: F,
        on_dismiss: D,
        on_trace: T,
    ) -> Result<Self>
    where
        F: Fn(SelectionEvent) + Send + Sync + 'static,
        D: Fn(MouseDismissEvent) + Send + Sync + 'static,
        T: Fn(SelectionTrace) + Send + Sync + 'static,
    {
        let running = Arc::new(AtomicBool::new(true));
        let paused = Arc::new(AtomicBool::new(false));
        let blacklist = Arc::new(RwLock::new(blacklist));
        let stop_signal = Arc::new((parking_lot::Mutex::new(false), parking_lot::Condvar::new()));
        let tap_handle = Arc::new(parking_lot::Mutex::new(None));
        let (trigger_tx, trigger_rx) = mpsc::sync_channel::<MouseTrigger>(16);
        let (dismiss_tx, dismiss_rx) = mpsc::sync_channel::<MouseDismissEvent>(32);

        let dismiss_running = running.clone();
        let dismiss_handle = thread::Builder::new()
            .name("snaplex-dismiss-worker".into())
            .spawn(move || {
                while dismiss_running.load(Ordering::Relaxed) {
                    let Ok(ev) = dismiss_rx.recv_timeout(Duration::from_millis(200)) else {
                        continue;
                    };
                    on_dismiss(ev);
                }
            })
            .map_err(|e| SnaplexError::Selection(format!("spawn dismiss thread: {e}")))?;

        let worker_running = running.clone();
        let worker_paused = paused.clone();
        let worker_bl = blacklist.clone();
        let worker_handle = thread::Builder::new()
            .name("snaplex-selection-worker".into())
            .spawn(move || {
                while worker_running.load(Ordering::Relaxed) {
                    let Ok(trigger) = trigger_rx.recv_timeout(Duration::from_millis(200)) else {
                        continue;
                    };
                    if worker_paused.load(Ordering::Acquire) {
                        continue;
                    }
                    let mut latest = trigger;
                    while let Ok(newer) = trigger_rx.try_recv() {
                        latest = newer;
                    }
                    let bl = worker_bl.read().clone();
                    let (ev_opt, trace) = extract_current_selection_with_trace(&bl, latest, true);
                    on_trace(trace);
                    if let Some(ev) = ev_opt {
                        on_selection(ev);
                    }
                }
            })
            .map_err(|e| SnaplexError::Selection(format!("spawn worker thread: {e}")))?;

        let hook_running = running.clone();
        let hook_paused = paused.clone();
        let hook_tx = trigger_tx.clone();
        let hook_dismiss = dismiss_tx;
        let hook_stop = stop_signal.clone();
        let hook_tap = tap_handle.clone();
        let dbl_ms = crate::macos::double_click_interval_ms();

        let hook_handle = thread::Builder::new()
            .name("snaplex-mac-event-tap".into())
            .spawn(move || {
                let wait_stop = |dur: Duration| {
                    let (lock, cvar) = &*hook_stop;
                    let mut stopped = lock.lock();
                    if !*stopped {
                        let _ = cvar.wait_for(&mut stopped, dur);
                    }
                };
                let mut warned_tap_failure = false;

                while hook_running.load(Ordering::Relaxed) {
                    if !crate::macos::is_accessibility_trusted() {
                        wait_stop(Duration::from_secs(2));
                        continue;
                    }
                    let Some(guard) = MacEventTapHandleGuard::new() else {
                        if !warned_tap_failure {
                            warned_tap_failure = true;
                            tracing::warn!("failed to allocate macOS CGEventTap handle");
                        }
                        wait_stop(Duration::from_secs(2));
                        continue;
                    };
                    let raw_handle = guard.raw();
                    {
                        let (lock, _) = &*hook_stop;
                        if *lock.lock() || !hook_running.load(Ordering::Relaxed) {
                            break;
                        }
                        *hook_tap.lock() = Some(guard);
                    }

                    let (ready_tx, ready_rx) = mpsc::channel();
                    let ctx = Box::new(MacHookCallbackCtx {
                        tx: hook_tx.clone(),
                        dismiss_tx: hook_dismiss.clone(),
                        paused: hook_paused.clone(),
                        state: parking_lot::Mutex::new(MacTapClickState {
                            down_pos: None,
                            last_up_pos: None,
                            last_up_at: None,
                            click_count: 0,
                            dblclick_ms: dbl_ms,
                        }),
                        ready_tx: parking_lot::Mutex::new(Some(ready_tx)),
                    });
                    let ctx_ptr = Box::into_raw(ctx);
                    unsafe {
                        crate::macos::snaplex_mac_event_tap_run(
                            raw_handle,
                            mac_event_tap_cb,
                            ctx_ptr as *mut std::os::raw::c_void,
                            mac_event_tap_ready,
                        );
                        drop(Box::from_raw(ctx_ptr));
                    }
                    *hook_tap.lock() = None;

                    match ready_rx.try_recv() {
                        Ok(true) => {
                            warned_tap_failure = false;
                        }
                        Ok(false) => {
                            if !warned_tap_failure && hook_running.load(Ordering::Relaxed) {
                                warned_tap_failure = true;
                                tracing::warn!(
                                    "macOS CGEventTapCreate failed; check Accessibility/Input Monitoring permissions"
                                );
                            }
                        }
                        Err(_) => {}
                    }
                    if hook_running.load(Ordering::Relaxed) {
                        wait_stop(Duration::from_secs(2));
                    }
                }
            })
            .map_err(|e| SnaplexError::Selection(format!("spawn macOS event tap thread: {e}")))?;

        Ok(Self {
            running,
            paused,
            blacklist,
            stop_signal,
            tap_handle,
            trigger_tx: Some(trigger_tx),
            hook_handle: Some(hook_handle),
            worker_handle: Some(worker_handle),
            dismiss_handle: Some(dismiss_handle),
        })
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::SeqCst);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    pub fn blacklist(&self) -> Arc<RwLock<SelectionBlacklist>> {
        self.blacklist.clone()
    }

    pub fn update_blacklist(&self, blacklist: SelectionBlacklist) {
        *self.blacklist.write() = blacklist;
    }

    pub fn capture_manual_once(&self, cursor_x: i32, cursor_y: i32) -> Option<SelectionEvent> {
        let bl = self.blacklist.read().clone();
        extract_current_selection(
            &bl,
            MouseTrigger {
                x: cursor_x,
                y: cursor_y,
                down_x: cursor_x,
                down_y: cursor_y,
                kind: TriggerKind::ManualHotkey,
                dispatched_at: Instant::now(),
            },
            true,
        )
    }

    pub fn trigger_manual(&self, cursor_x: i32, cursor_y: i32) {
        if let Some(tx) = self.trigger_tx.as_ref() {
            let _ = tx.try_send(MouseTrigger {
                x: cursor_x,
                y: cursor_y,
                down_x: cursor_x,
                down_y: cursor_y,
                kind: TriggerKind::ManualHotkey,
                dispatched_at: Instant::now(),
            });
        }
    }

    pub fn metrics() -> HookMetrics {
        HookMetrics {
            last_callback_us: 0,
            max_callback_us: 0,
            triggers_dispatched: 0,
        }
    }
}

#[cfg(target_os = "macos")]
impl Drop for SelectionMonitor {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        self.trigger_tx.take();
        {
            let (lock, cvar) = &*self.stop_signal;
            *lock.lock() = true;
            cvar.notify_all();
        }
        {
            let guard = self.tap_handle.lock();
            if let Some(h) = guard.as_ref() {
                unsafe {
                    crate::macos::snaplex_mac_event_tap_stop(h.raw());
                }
            }
        }
        if let Some(h) = self.hook_handle.take() {
            let _ = h.join();
        }
        if let Some(h) = self.worker_handle.take() {
            let _ = h.join();
        }
        if let Some(h) = self.dismiss_handle.take() {
            let _ = h.join();
        }
    }
}

#[cfg(target_os = "macos")]
pub fn current_cursor_pos() -> (i32, i32) {
    crate::macos::cursor_pos()
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn current_cursor_pos() -> (i32, i32) {
    (0, 0)
}
