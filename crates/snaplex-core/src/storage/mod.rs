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

/// Atomically write `content` to `path` via a unique sibling temp file and OS-atomic replacement,
/// never deleting an existing target file before the replacement succeeds.
pub fn atomic_write_file(path: &Path, content: &[u8]) -> Result<()> {
    use std::io::Write;

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp_name = format!(".{file_name}.{}.tmp", uuid::Uuid::new_v4().simple());
    let tmp_path = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(tmp_name),
        _ => PathBuf::from(tmp_name),
    };

    let write_res = (|| -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp_path)?;
        f.write_all(content)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e.into());
    }

    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{
            ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION,
        };
        use windows::Win32::Storage::FileSystem::{
            MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
        };

        let src_wide: Vec<u16> = tmp_path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let dst_wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let mut last_err = None;
        for attempt in 0..5 {
            let res = unsafe {
                MoveFileExW(
                    PCWSTR(src_wide.as_ptr()),
                    PCWSTR(dst_wide.as_ptr()),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                )
            };
            match res {
                Ok(()) => {
                    last_err = None;
                    break;
                }
                Err(e) => {
                    let win32_code = (e.code().0 as u32) & 0xFFFF;
                    let is_transient = win32_code == ERROR_SHARING_VIOLATION.0
                        || win32_code == ERROR_ACCESS_DENIED.0
                        || win32_code == ERROR_LOCK_VIOLATION.0;
                    last_err = Some(e);
                    if !is_transient || attempt == 4 {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(15 * (attempt as u64 + 1)));
                }
            }
        }
        if let Some(e) = last_err {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(SnaplexError::Storage(format!(
                "atomic replace {} failed: {e}",
                path.display()
            )));
        }
    }

    #[cfg(not(windows))]
    {
        if let Err(e) = std::fs::rename(&tmp_path, path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(e.into());
        }
    }

    Ok(())
}

/// Atomically write sensitive `content` to `path` with owner-only (`0600`) permissions from
/// temp-file creation on Unix so secrets are never world-readable (no post-rename chmod TOCTOU).
pub fn atomic_write_private_file(path: &Path, content: &[u8]) -> Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;

        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("secret");
        let tmp_name = format!(".{file_name}.{}.tmp", uuid::Uuid::new_v4().simple());
        let tmp_path = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.join(tmp_name),
            _ => PathBuf::from(tmp_name),
        };

        let write_res = (|| -> std::io::Result<()> {
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp_path)?;
            f.write_all(content)?;
            f.sync_all()?;
            Ok(())
        })();
        if let Err(e) = write_res {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(e.into());
        }
        if let Err(e) = std::fs::rename(&tmp_path, path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(e.into());
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        atomic_write_file(path, content)
    }
}

const ACTIVE_PROXY_ENV_KEYS: [&str; 6] = [
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
];

const NO_PROXY_ENV_KEYS: [&str; 2] = ["NO_PROXY", "no_proxy"];

#[derive(Debug, Default, PartialEq, Eq)]
struct WindowsProxySnapshot {
    proxy_enable: bool,
    proxy_server: Option<String>,
    proxy_override: Option<String>,
    auto_config_url: Option<String>,
}

#[cfg(windows)]
fn read_windows_proxy_snapshot() -> WindowsProxySnapshot {
    use windows::core::w;
    use windows::Win32::System::Registry::{
        RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
    };

    let mut proxy_enable: u32 = 0;
    let mut dword_size: u32 = std::mem::size_of::<u32>() as u32;
    let enable_ok = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings"),
            w!("ProxyEnable"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut proxy_enable as *mut u32 as *mut _),
            Some(&mut dword_size),
        )
        .is_ok()
    };

    let read_reg_sz = |name: windows::core::PCWSTR| -> Option<String> {
        let mut size: u32 = 0;
        let st = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings"),
                name,
                RRF_RT_REG_SZ,
                None,
                None,
                Some(&mut size),
            )
        };
        if st.is_err() || size < 2 {
            return None;
        }
        let mut buf = vec![0u16; (size as usize).div_ceil(2)];
        let mut read_size = (buf.len() * 2) as u32;
        let st2 = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings"),
                name,
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr() as *mut _),
                Some(&mut read_size),
            )
        };
        if st2.is_err() {
            return None;
        }
        let nul = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let s = String::from_utf16_lossy(&buf[..nul]).trim().to_string();
        (!s.is_empty()).then_some(s)
    };

    let enabled = enable_ok && proxy_enable != 0;
    WindowsProxySnapshot {
        proxy_enable: enabled,
        proxy_server: if enabled {
            read_reg_sz(w!("ProxyServer"))
        } else {
            None
        },
        proxy_override: if enabled {
            read_reg_sz(w!("ProxyOverride"))
        } else {
            None
        },
        auto_config_url: read_reg_sz(w!("AutoConfigURL")),
    }
}

#[cfg(target_os = "macos")]
fn read_windows_proxy_snapshot() -> WindowsProxySnapshot {
    let info = crate::macos::read_system_proxy();
    WindowsProxySnapshot {
        proxy_enable: info.enabled,
        proxy_server: info.server,
        proxy_override: info.bypass,
        auto_config_url: info.pac_url,
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn read_windows_proxy_snapshot() -> WindowsProxySnapshot {
    WindowsProxySnapshot::default()
}

fn evaluate_system_proxy<F>(get_env: F, win: &WindowsProxySnapshot) -> (String, bool)
where
    F: Fn(&str) -> Option<String>,
{
    let mut parts: Vec<String> = Vec::new();
    let mut has_active_proxy = false;

    for key in ACTIVE_PROXY_ENV_KEYS {
        if let Some(val) = get_env(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                has_active_proxy = true;
                parts.push(format!("{key}={trimmed}"));
            }
        }
    }

    for key in NO_PROXY_ENV_KEYS {
        if let Some(val) = get_env(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                parts.push(format!("{key}={trimmed}"));
            }
        }
    }

    if win.proxy_enable {
        has_active_proxy = true;
        if let Some(server) = win.proxy_server.as_deref().map(str::trim).filter(|s| !s.is_empty())
        {
            parts.push(format!("win_proxy={server}"));
        } else {
            parts.push("win_proxy=enabled".to_string());
        }
        if let Some(ov) = win
            .proxy_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            parts.push(format!("win_override={ov}"));
        }
    }

    if let Some(pac) = win
        .auto_config_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        has_active_proxy = true;
        parts.push(format!("win_pac={pac}"));
    }

    (parts.join(";"), has_active_proxy)
}

/// Snapshot current OS/environment proxy settings into a comparable string signature
/// (including `NO_PROXY`/`no_proxy` for HTTP client cache invalidation).
/// Returns an empty string when no system or environment proxy settings are present.
pub fn system_proxy_signature() -> String {
    let win = read_windows_proxy_snapshot();
    evaluate_system_proxy(|k| std::env::var(k).ok(), &win).0
}

/// Returns true only when an actual system or environment proxy is configured
/// (`HTTP_PROXY`/`HTTPS_PROXY`/`ALL_PROXY` or Windows `ProxyEnable != 0` / `AutoConfigURL`).
/// Deliberately ignores `NO_PROXY`/`no_proxy` alone so direct fetches keep `SafeDnsResolver`.
pub fn has_active_system_proxy() -> bool {
    let win = read_windows_proxy_snapshot();
    evaluate_system_proxy(|k| std::env::var(k).ok(), &win).1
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

#[cfg(target_os = "macos")]
pub fn system_prefers_dark_theme() -> bool {
    crate::macos::system_prefers_dark()
}

#[cfg(not(any(windows, target_os = "macos")))]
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
        match std::env::current_exe() {
            Ok(exe) => {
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
            }
            Err(e) => Err(SnaplexError::Platform(format!(
                "无法获取可执行文件路径: {e}"
            ))),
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

#[cfg(target_os = "macos")]
pub fn set_launch_at_startup(enabled: bool) -> Result<()> {
    let home = dirs::home_dir()
        .ok_or_else(|| SnaplexError::Platform("无法获取用户主目录".into()))?;
    let agents_dir = home.join("Library/LaunchAgents");
    let plist_path = agents_dir.join("com.snaplex.desktop.plist");

    if !enabled {
        if plist_path.exists() {
            std::fs::remove_file(&plist_path)
                .map_err(|e| SnaplexError::Platform(format!("移除开机自启 plist 失败: {e}")))?;
        }
        return Ok(());
    }

    let exe = std::env::current_exe()
        .map_err(|e| SnaplexError::Platform(format!("无法获取可执行文件路径: {e}")))?;
    let escape_xml = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\'', "&apos;")
    };
    let app_bundle = exe.ancestors().find(|p| {
        p.extension().and_then(|e| e.to_str()) == Some("app")
            && p.join("Contents/MacOS").is_dir()
    });
    let prog_args = if let Some(bundle) = app_bundle {
        let escaped_bundle = escape_xml(&bundle.to_string_lossy());
        format!(
            "        <string>/usr/bin/open</string>\n        <string>-a</string>\n        <string>{escaped_bundle}</string>"
        )
    } else {
        let escaped_exe = escape_xml(&exe.to_string_lossy());
        format!("        <string>{escaped_exe}</string>")
    };
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>com.snaplex.desktop</string>
    <key>ProgramArguments</key>
    <array>
{prog_args}
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <false/>
</dict>
</plist>
"#
    );
    atomic_write_file(&plist_path, plist.as_bytes())
}

#[cfg(not(any(windows, target_os = "macos")))]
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

#[cfg(target_os = "macos")]
pub fn open_path_in_explorer(path: &Path) -> Result<()> {
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| {
        if path.is_relative() {
            let s = path.to_string_lossy();
            if s.starts_with('-') {
                return PathBuf::from(format!("./{s}"));
            }
        }
        path.to_path_buf()
    });
    let status = std::process::Command::new("/usr/bin/open")
        .arg(&target)
        .status()
        .map_err(|e| SnaplexError::Platform(format!("打开 Finder 失败: {e}")))?;
    if !status.success() {
        return Err(SnaplexError::Platform(format!(
            "open 返回非零状态: {status}"
        )));
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos")))]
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
    use super::{
        atomic_write_file, evaluate_system_proxy, has_active_system_proxy, is_process_elevated,
        system_proxy_signature, WindowsProxySnapshot,
    };

    #[test]
    fn is_process_elevated_does_not_panic() {
        let _ = is_process_elevated();
        let _ = has_active_system_proxy();
        let _ = system_proxy_signature();
    }

    #[test]
    fn no_proxy_alone_affects_signature_but_not_active_proxy() {
        let no_win = WindowsProxySnapshot::default();

        // Empty env + no Windows proxy -> empty signature, inactive
        let (sig, active) = evaluate_system_proxy(|_| None, &no_win);
        assert!(sig.is_empty());
        assert!(!active);

        // NO_PROXY / no_proxy alone -> non-empty signature (cache invalidation), but NOT active!
        let (sig, active) = evaluate_system_proxy(
            |k| match k {
                "NO_PROXY" => Some("localhost,127.0.0.1".into()),
                "no_proxy" => Some("*.internal".into()),
                _ => None,
            },
            &no_win,
        );
        assert!(sig.contains("NO_PROXY=localhost,127.0.0.1"));
        assert!(sig.contains("no_proxy=*.internal"));
        assert!(
            !active,
            "NO_PROXY alone must NOT be treated as an active system proxy"
        );

        // Whitespace-only proxy env vars -> ignored
        let (sig, active) = evaluate_system_proxy(
            |k| match k {
                "HTTPS_PROXY" => Some("   ".into()),
                "NO_PROXY" => Some("localhost".into()),
                _ => None,
            },
            &no_win,
        );
        assert_eq!(sig, "NO_PROXY=localhost");
        assert!(!active);

        // Actual proxy env var -> active
        for key in [
            "HTTP_PROXY",
            "http_proxy",
            "HTTPS_PROXY",
            "https_proxy",
            "ALL_PROXY",
            "all_proxy",
        ] {
            let (sig, active) = evaluate_system_proxy(
                |k| (k == key).then(|| "http://127.0.0.1:7890".into()),
                &no_win,
            );
            assert!(sig.contains(key));
            assert!(active, "{key} must activate system proxy detection");
        }

        // Windows ProxyEnable=1 -> active
        let win_enabled = WindowsProxySnapshot {
            proxy_enable: true,
            proxy_server: Some("127.0.0.1:7890".into()),
            proxy_override: Some("<local>".into()),
            auto_config_url: None,
        };
        let (sig, active) = evaluate_system_proxy(|_| None, &win_enabled);
        assert!(sig.contains("win_proxy=127.0.0.1:7890"));
        assert!(sig.contains("win_override=<local>"));
        assert!(active);

        // Windows AutoConfigURL (PAC) without ProxyEnable -> active
        let win_pac = WindowsProxySnapshot {
            proxy_enable: false,
            proxy_server: None,
            proxy_override: None,
            auto_config_url: Some("http://proxy.corp/proxy.pac".into()),
        };
        let (sig, active) = evaluate_system_proxy(|_| None, &win_pac);
        assert!(sig.contains("win_pac=http://proxy.corp/proxy.pac"));
        assert!(active);
    }

    #[test]
    fn atomic_write_file_creates_and_replaces_cleanly() {
        let dir = std::env::temp_dir().join(format!("snaplex_atomic_{}", uuid::Uuid::new_v4()));
        let target = dir.join("nested").join("data.json");

        atomic_write_file(&target, b"{\"v\":1}").expect("initial write");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "{\"v\":1}");

        atomic_write_file(&target, b"{\"v\":2,\"ok\":true}").expect("replace write");
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "{\"v\":2,\"ok\":true}"
        );

        // No leftover temp files in directory
        let entries: Vec<_> = std::fs::read_dir(target.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert_eq!(entries.len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
