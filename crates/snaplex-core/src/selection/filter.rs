use std::collections::HashSet;

#[derive(Debug, Clone)]
pub struct ForegroundWindowInfo {
    pub hwnd: isize,
    pub pid: u32,
    pub exe_name: String,
    pub window_class: String,
    pub window_title: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterDecision {
    AllowAll,
    /// UIA allowed (if desired), but Ctrl+C simulation strictly forbidden.
    BlockCtrlCOnly,
    /// Ignore selection entirely (self process, password manager, terminal, CAD, fullscreen).
    BlockAll(&'static str),
}

pub const DEFAULT_TERMINAL_PROCESSES: &[&str] = &[
    "windowsterminal.exe",
    "wt.exe",
    "powershell.exe",
    "pwsh.exe",
    "cmd.exe",
    "mintty.exe",
    "conemu.exe",
    "conemu64.exe",
    "alacritty.exe",
    "wezterm-gui.exe",
    "hyper.exe",
    "putty.exe",
    "mobaxterm.exe",
    "tabby.exe",
    "bash.exe",
    "wsl.exe",
    "git-bash.exe",
    "openconsole.exe",
    "terminal",
    "iterm2",
    "warp",
    "kitty",
    "alacritty",
    "wezterm-gui",
    "ghostty",
    "hyper",
    "tabby",
    "rio",
    "com.apple.terminal",
    "com.googlecode.iterm2",
    "dev.warp.warp-stable",
    "net.kovidgoyal.kitty",
    "com.mitchellh.ghostty",
    "org.alacritty",
    "com.github.wez.wezterm",
    "co.zeit.hyper",
    "org.tabby",
    "com.raphaelamorim.rio",
];

pub const DEFAULT_PASSWORD_MANAGERS: &[&str] = &[
    "1password.exe",
    "bitwarden.exe",
    "keepass.exe",
    "keepassxc.exe",
    "lastpass.exe",
    "enpass.exe",
    "dashlane.exe",
    "roboform.exe",
    "1password",
    "bitwarden",
    "keepassxc",
    "enpass",
    "dashlane",
    "lastpass",
    "passwords",
    "com.apple.passwords",
    "com.1password.1password",
    "com.agilebits.onepassword7",
    "com.bitwarden.desktop",
    "org.keepassxc.keepassxc",
    "in.sinew.enpass-desktop",
    "com.dashlane.dashlane",
    "com.lastpass.lastpass",
    "com.apple.keychainaccess",
];

pub const DEFAULT_REMOTE_AND_CAD: &[&str] = &[
    "mstsc.exe",
    "anydesk.exe",
    "teamviewer.exe",
    "parsec.exe",
    "sunloginclient.exe",
    "todesk.exe",
    "acad.exe",
    "revit.exe",
    "photoshop.exe",
    "illustrator.exe",
    "blender.exe",
    "cinema 4d.exe",
    "maya.exe",
    "microsoft remote desktop",
    "windows app",
    "anydesk",
    "teamviewer",
    "parsec",
    "todesk",
    "sunloginclient",
    "adobe photoshop",
    "adobe illustrator",
    "blender",
    "maya",
    "cinema 4d",
    "com.microsoft.rdc.macos",
    "com.microsoft.rdc.osx.beta",
    "com.philandro.anydesk",
    "com.teamviewer.teamviewer",
    "tv.parsec.www",
    "com.todesk.mac",
    "com.oray.sunlogin.macclient",
    "com.adobe.photoshop",
    "com.adobe.illustrator",
    "org.blenderfoundation.blender",
    "com.autodesk.maya",
    "net.maxon.cinema4d",
];

pub const DELAYED_RENDER_SKIP_OWNERS: &[&str] = &[
    "excel.exe",
    "photoshop.exe",
    "illustrator.exe",
    "afterfx.exe",
    "premiere pro.exe",
];

const NON_TEXT_DESKTOP_CLASSES: &[&str] = &[
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "NotifyIconOverflowWindow",
    "TopLevelWindowForOverflowXamlIsland",
    "com.apple.dock",
    "com.apple.controlcenter",
    "com.apple.notificationcenterui",
    "com.apple.spotlight",
    "com.apple.loginwindow",
    "com.apple.windowmanager",
];

#[derive(Debug, Clone)]
pub struct SelectionBlacklist {
    blocked_processes: HashSet<String>,
    terminal_processes: HashSet<String>,
    self_pid: u32,
}

impl Default for SelectionBlacklist {
    fn default() -> Self {
        let mut blocked = HashSet::new();
        let mut terminals = HashSet::new();
        for p in DEFAULT_TERMINAL_PROCESSES {
            blocked.insert((*p).to_string());
            terminals.insert((*p).to_string());
        }
        for p in DEFAULT_PASSWORD_MANAGERS {
            blocked.insert((*p).to_string());
        }
        for p in DEFAULT_REMOTE_AND_CAD {
            blocked.insert((*p).to_string());
        }
        Self {
            blocked_processes: blocked,
            terminal_processes: terminals,
            self_pid: std::process::id(),
        }
    }
}

impl SelectionBlacklist {
    pub fn with_custom(custom: &[String]) -> Self {
        let mut bl = Self::default();
        for item in custom {
            let trimmed = item.trim();
            if !trimmed.is_empty() {
                bl.add_process(trimmed);
            }
        }
        bl
    }

    pub fn builtin_protected_list() -> Vec<&'static str> {
        let mut list = Vec::new();
        list.extend_from_slice(DEFAULT_TERMINAL_PROCESSES);
        list.extend_from_slice(DEFAULT_PASSWORD_MANAGERS);
        list.extend_from_slice(DEFAULT_REMOTE_AND_CAD);
        list
    }

    pub fn add_process(&mut self, exe_name: &str) {
        self.blocked_processes.insert(exe_name.to_lowercase());
    }

    pub fn remove_process(&mut self, exe_name: &str) {
        self.blocked_processes.remove(&exe_name.to_lowercase());
    }

    pub fn is_terminal(&self, exe_name: &str) -> bool {
        self.terminal_processes.contains(&exe_name.to_lowercase())
    }

    pub fn evaluate(&self, info: &ForegroundWindowInfo) -> FilterDecision {
        if info.pid == self.self_pid {
            return FilterDecision::BlockAll("self_process");
        }
        let lower = info.exe_name.to_lowercase();
        let class_lower = info.window_class.to_lowercase();
        if self.terminal_processes.contains(&lower)
            || self.terminal_processes.contains(&class_lower)
        {
            return FilterDecision::BlockAll("terminal_process");
        }
        if self.blocked_processes.contains(&lower)
            || self.blocked_processes.contains(&class_lower)
        {
            return FilterDecision::BlockAll("blacklisted_process");
        }
        if NON_TEXT_DESKTOP_CLASSES
            .iter()
            .any(|cls| info.window_class.eq_ignore_ascii_case(cls))
        {
            return FilterDecision::BlockAll("desktop_or_taskbar");
        }
        FilterDecision::AllowAll
    }
}

#[cfg(windows)]
pub fn get_foreground_window_info() -> Option<ForegroundWindowInfo> {
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        get_window_info(hwnd)
    }
}

#[cfg(windows)]
pub fn get_window_info(hwnd: windows::Win32::Foundation::HWND) -> Option<ForegroundWindowInfo> {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClassNameW, GetWindowTextW, GetWindowThreadProcessId,
    };

    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }

        let mut class_buf = [0u16; 256];
        let class_len = GetClassNameW(hwnd, &mut class_buf) as usize;
        let window_class = String::from_utf16_lossy(&class_buf[..class_len]);

        let mut title_buf = [0u16; 512];
        let title_len = GetWindowTextW(hwnd, &mut title_buf) as usize;
        let window_title = String::from_utf16_lossy(&title_buf[..title_len]);

        let exe_name = get_process_exe_name(pid).unwrap_or_else(|| format!("pid:{pid}"));

        Some(ForegroundWindowInfo {
            hwnd: hwnd.0 as isize,
            pid,
            exe_name,
            window_class,
            window_title,
        })
    }
}

#[cfg(windows)]
pub fn get_process_exe_name(pid: u32) -> Option<String> {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };

    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok || len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        std::path::Path::new(&full)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
    }
}

/// Detect fullscreen games, videos, or presentation mode via `SHQueryUserNotificationState`.
#[cfg(windows)]
pub fn is_fullscreen_dnd() -> bool {
    use windows::Win32::UI::Shell::{
        SHQueryUserNotificationState, QUNS_BUSY, QUNS_PRESENTATION_MODE,
        QUNS_RUNNING_D3D_FULL_SCREEN,
    };
    unsafe {
        match SHQueryUserNotificationState() {
            Ok(state) => {
                state == QUNS_BUSY
                    || state == QUNS_RUNNING_D3D_FULL_SCREEN
                    || state == QUNS_PRESENTATION_MODE
            }
            Err(_) => false,
        }
    }
}

#[cfg(target_os = "macos")]
pub fn get_foreground_window_info() -> Option<ForegroundWindowInfo> {
    let app = crate::macos::get_foreground_app()?;
    let exe_name = if !app.name.trim().is_empty() {
        app.name
    } else if !app.bundle_id.trim().is_empty() {
        app.bundle_id.clone()
    } else {
        format!("pid:{}", app.pid)
    };
    Some(ForegroundWindowInfo {
        hwnd: app.pid as isize,
        pid: app.pid,
        exe_name,
        window_class: app.bundle_id,
        window_title: app.window_title,
    })
}

#[cfg(target_os = "macos")]
pub fn is_fullscreen_dnd() -> bool {
    crate::macos::is_fullscreen_dnd()
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn is_fullscreen_dnd() -> bool {
    false
}

#[cfg(target_os = "macos")]
pub fn is_non_text_chrome_hit(_hwnd_raw: isize, x: i32, y: i32) -> bool {
    crate::macos::is_non_text_chrome_hit(x, y)
}

/// Check if a screen coordinate lies on non-text window chrome (titlebar, resize borders, scrollbars).
#[cfg(windows)]
pub fn is_non_text_chrome_hit(hwnd_raw: isize, x: i32, y: i32) -> bool {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        SendMessageTimeoutW, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLOSE, HTHSCROLL,
        HTLEFT, HTMAXBUTTON, HTMENU, HTMINBUTTON, HTRIGHT, HTSYSMENU, HTTOP, HTTOPLEFT,
        HTTOPRIGHT, HTVSCROLL, SMTO_ABORTIFHUNG, WM_NCHITTEST,
    };

    if hwnd_raw == 0 {
        return false;
    }
    let hwnd = HWND(hwnd_raw as *mut _);
    let lparam = LPARAM((((y as i16) as u16 as isize) << 16) | ((x as i16) as u16 as isize));
    let mut hit: usize = 0;
    unsafe {
        let res = SendMessageTimeoutW(
            hwnd,
            WM_NCHITTEST,
            WPARAM(0),
            lparam,
            SMTO_ABORTIFHUNG,
            25,
            Some(&mut hit),
        );
        if res.0 == 0 {
            return false;
        }
    }
    let code = hit as u32;
    matches!(
        code,
        HTCAPTION
            | HTSYSMENU
            | HTMENU
            | HTHSCROLL
            | HTVSCROLL
            | HTMINBUTTON
            | HTMAXBUTTON
            | HTCLOSE
            | HTLEFT
            | HTRIGHT
            | HTTOP
            | HTTOPLEFT
            | HTTOPRIGHT
            | HTBOTTOM
            | HTBOTTOMLEFT
            | HTBOTTOMRIGHT
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_info(pid: u32, exe: &str, cls: &str) -> ForegroundWindowInfo {
        ForegroundWindowInfo {
            hwnd: 1,
            pid,
            exe_name: exe.to_string(),
            window_class: cls.to_string(),
            window_title: String::new(),
        }
    }

    #[test]
    fn blacklist_blocks_terminals_passwords_cad_and_self() {
        let bl = SelectionBlacklist::default();
        assert_eq!(
            bl.evaluate(&fake_info(std::process::id(), "snaplex.exe", "Window")),
            FilterDecision::BlockAll("self_process")
        );
        assert_eq!(
            bl.evaluate(&fake_info(999999, "WindowsTerminal.exe", "CASCADIA_HOSTING_WINDOW_CLASS")),
            FilterDecision::BlockAll("terminal_process")
        );
        assert_eq!(
            bl.evaluate(&fake_info(999999, "powershell.exe", "ConsoleWindowClass")),
            FilterDecision::BlockAll("terminal_process")
        );
        assert_eq!(
            bl.evaluate(&fake_info(999999, "cmd.exe", "ConsoleWindowClass")),
            FilterDecision::BlockAll("terminal_process")
        );
        assert_eq!(
            bl.evaluate(&fake_info(999999, "1Password.exe", "Chrome_WidgetWin_1")),
            FilterDecision::BlockAll("blacklisted_process")
        );
        assert_eq!(
            bl.evaluate(&fake_info(999999, "acad.exe", "AfxFrame")),
            FilterDecision::BlockAll("blacklisted_process")
        );
        assert_eq!(
            bl.evaluate(&fake_info(999999, "explorer.exe", "Progman")),
            FilterDecision::BlockAll("desktop_or_taskbar")
        );
        assert_eq!(
            bl.evaluate(&fake_info(999999, "chrome.exe", "Chrome_WidgetWin_1")),
            FilterDecision::AllowAll
        );
        assert_eq!(
            bl.evaluate(&fake_info(999999, "Code.exe", "Chrome_WidgetWin_1")),
            FilterDecision::AllowAll
        );
    }

    #[test]
    fn macos_bundle_ids_block_even_with_localized_names() {
        let bl = SelectionBlacklist::default();
        assert_eq!(
            bl.evaluate(&fake_info(999999, "终端", "com.apple.terminal")),
            FilterDecision::BlockAll("terminal_process")
        );
        assert_eq!(
            bl.evaluate(&fake_info(999999, "密码", "com.apple.passwords")),
            FilterDecision::BlockAll("blacklisted_process")
        );
        assert_eq!(
            bl.evaluate(&fake_info(999999, "Bitwarden", "com.bitwarden.desktop")),
            FilterDecision::BlockAll("blacklisted_process")
        );
        assert_eq!(
            bl.evaluate(&fake_info(999999, "Windows App", "com.microsoft.rdc.macos")),
            FilterDecision::BlockAll("blacklisted_process")
        );
    }
}
