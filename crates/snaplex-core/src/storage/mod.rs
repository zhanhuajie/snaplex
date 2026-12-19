//! Storage subsystem: Windows DPAPI credential vault, `config.json` store, and SQLite intensive cache.

pub mod cache;
pub mod config;
pub mod dpapi;

pub use cache::{compute_cache_key, normalize_cache_text, CacheStats, CachedIntensiveEntry, IntensiveCache};
pub use config::{
    default_quick_prompts, AppConfig, ConfigStore, FeatureBindings, GeneralConfig, HotkeyConfig,
    ImageSearchEngine, ModelBinding, OcrEngineMode, ProviderConfig, ProxyConfig, ProxyMode,
    QuickPrompt, ReasoningEffort, ScreenshotConfig, ScreenshotTranslateEngine, SelectionConfig,
};
pub use dpapi::SecretVault;

use crate::models::{Result, SnaplexError};
use std::path::{Path, PathBuf};

/// Resolve Snaplex's per-user application data directory (`%APPDATA%\Snaplex` on Windows).
pub fn default_data_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("Snaplex")
}

/// Resolve whether Windows apps currently prefer dark theme.
#[cfg(windows)]
pub fn system_prefers_dark_theme() -> bool {
    use windows::core::w;
    use windows::Win32::System::Registry::{
        RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD,
    };

    let mut value: u32 = 0;
    let mut size: u32 = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut u32 as *mut _),
            Some(&mut size),
        )
    };
    if status.is_ok() {
        value == 0
    } else {
        true
    }
}

#[cfg(not(windows))]
pub fn system_prefers_dark_theme() -> bool {
    true
}

/// Resolve `"dark"` / `"light"` / `"system"` into a concrete dark-mode boolean.
pub fn resolve_theme_is_dark(theme: &str) -> bool {
    match theme.trim().to_ascii_lowercase().as_str() {
        "light" => false,
        "dark" => true,
        _ => system_prefers_dark_theme(),
    }
}

/// Configure or remove Snaplex auto-start entry in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
#[cfg(windows)]
pub fn set_launch_at_startup(enabled: bool) -> Result<()> {
    use windows::core::w;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
    };

    let mut hkey = HKEY::default();
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            None,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        )
    };
    if status.is_err() {
        return Err(SnaplexError::Platform(format!(
            "无法打开启动项注册表键: {status:?}"
        )));
    }

    let result = if enabled {
        let exe = std::env::current_exe()
            .map_err(|e| SnaplexError::Platform(format!("无法获取可执行文件路径: {e}")))?;
        let cmd = format!("\"{}\"", exe.display());
        let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = unsafe {
            std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2)
        };
        let st = unsafe { RegSetValueExW(hkey, w!("Snaplex"), None, REG_SZ, Some(bytes)) };
        if st.is_err() {
            Err(SnaplexError::Platform(format!("写入开机自启失败: {st:?}")))
        } else {
            Ok(())
        }
    } else {
        let st = unsafe { RegDeleteValueW(hkey, w!("Snaplex")) };
        // ERROR_FILE_NOT_FOUND (2) is fine when disabling
        if st.is_err() && st.0 != 2 {
            Err(SnaplexError::Platform(format!("移除开机自启失败: {st:?}")))
        } else {
            Ok(())
        }
    };

    unsafe {
        let _ = RegCloseKey(hkey);
    }
    result
}

#[cfg(not(windows))]
pub fn set_launch_at_startup(_enabled: bool) -> Result<()> {
    Ok(())
}

/// Open a local folder or file in Windows Explorer / default handler.
#[cfg(windows)]
pub fn open_path_in_explorer(path: &Path) -> Result<()> {
    use windows::core::{w, PCWSTR};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let wide: Vec<u16> = path
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let res = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (res.0 as isize) <= 32 {
        return Err(SnaplexError::Platform(format!(
            "ShellExecuteW failed with code {}",
            res.0 as isize
        )));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn open_path_in_explorer(_path: &Path) -> Result<()> {
    Ok(())
}

/// Check whether the current Windows process is running with elevated (Administrator) privileges.
#[cfg(windows)]
pub fn is_process_elevated() -> bool {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut return_len: u32 = 0;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut TOKEN_ELEVATION as *mut std::ffi::c_void),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut return_len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

#[cfg(not(windows))]
pub fn is_process_elevated() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::is_process_elevated;

    #[test]
    fn is_process_elevated_does_not_panic() {
        let _ = is_process_elevated();
    }
}
