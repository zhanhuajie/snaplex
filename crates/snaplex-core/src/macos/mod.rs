//! Safe Rust wrappers over the native macOS Objective-C bridge (`bridge.m`, `ui.m`, `overlay.m`).

use crate::models::{Result, SnaplexError};
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};
use std::ptr;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RawMacDisplay {
    pub display_id: u32,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub work_x: f64,
    pub work_y: f64,
    pub work_width: f64,
    pub work_height: f64,
    pub scale_factor: f64,
    pub is_primary: bool,
    pub name: [c_char; 128],
}

impl Default for RawMacDisplay {
    fn default() -> Self {
        Self {
            display_id: 0,
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
            work_x: 0.0,
            work_y: 0.0,
            work_width: 0.0,
            work_height: 0.0,
            scale_factor: 1.0,
            is_primary: false,
            name: [0; 128],
        }
    }
}

#[derive(Debug, Clone)]
pub struct MacDisplay {
    pub display_id: u32,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub work_x: f64,
    pub work_y: f64,
    pub work_width: f64,
    pub work_height: f64,
    pub scale_factor: f64,
    pub is_primary: bool,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct MacForegroundApp {
    pub pid: u32,
    pub name: String,
    pub bundle_id: String,
    pub window_title: String,
}

pub enum MacAxStatus {
    Found {
        text: String,
        surrounding: Option<String>,
    },
    PasswordBlocked,
    Empty,
    Unavailable,
}

#[derive(Debug, Clone, Default)]
pub struct MacProxyInfo {
    pub enabled: bool,
    pub server: Option<String>,
    pub bypass: Option<String>,
    pub pac_url: Option<String>,
}

pub type EventTapCallback = extern "C" fn(ctx: *mut c_void, event_kind: c_int, x: f64, y: f64);
pub type EventTapReadyCallback = extern "C" fn(ctx: *mut c_void, ok: bool);
pub type ActionBarCallback = extern "C" fn(ctx: *mut c_void, action_idx: c_int);
pub type OverlayCallback = extern "C" fn(
    ctx: *mut c_void,
    frame_id: *const c_char,
    action: c_int,
    rect_x: i32,
    rect_y: i32,
    rect_w: u32,
    rect_h: u32,
);

pub type HotkeyCaptureCallback = extern "C" fn(ctx: *mut c_void, shortcut: *const c_char);

extern "C" {
    pub fn snaplex_mac_free_buffer(ptr: *mut c_void);

    pub fn snaplex_mac_is_accessibility_trusted() -> bool;
    pub fn snaplex_mac_request_accessibility() -> bool;
    pub fn snaplex_mac_is_screen_recording_granted() -> bool;
    pub fn snaplex_mac_request_screen_recording() -> bool;

    pub fn snaplex_mac_enumerate_displays(out_displays: *mut RawMacDisplay, max_count: usize) -> usize;
    pub fn snaplex_mac_monitor_scale_at_point(x: f64, y: f64) -> f64;
    pub fn snaplex_mac_work_area_at_point(
        x: f64,
        y: f64,
        out_x: *mut f64,
        out_y: *mut f64,
        out_w: *mut f64,
        out_h: *mut f64,
    ) -> bool;
    pub fn snaplex_mac_cursor_pos(out_x: *mut f64, out_y: *mut f64);

    pub fn snaplex_mac_capture_display(
        display_id: u32,
        target_w: u32,
        target_h: u32,
        out_bgra: *mut u8,
        out_len: usize,
        err_buf: *mut c_char,
        err_len: usize,
    ) -> c_int;

    pub fn snaplex_mac_clipboard_write_text(utf8_ptr: *const u8, len: usize) -> bool;
    pub fn snaplex_mac_clipboard_read_text(out_ptr: *mut *mut u8, out_len: *mut usize) -> bool;
    pub fn snaplex_mac_clipboard_change_count() -> i64;
    pub fn snaplex_mac_clipboard_write_image(
        png_ptr: *const u8,
        png_len: usize,
        width: u32,
        height: u32,
        dpi_scale: f64,
    ) -> bool;
    pub fn snaplex_mac_clipboard_read_image(
        out_png_ptr: *mut *mut u8,
        out_png_len: *mut usize,
        out_has_tiff: *mut bool,
    ) -> bool;

    pub fn snaplex_mac_clipboard_backup_whitelist(max_bytes: usize) -> *mut c_void;
    pub fn snaplex_mac_clipboard_restore_with_transient(snap: *const c_void) -> bool;
    pub fn snaplex_mac_clipboard_free_snapshot(snap: *mut c_void);

    pub fn snaplex_mac_get_foreground_app(
        out_pid: *mut u32,
        out_name: *mut c_char,
        name_len: usize,
        out_bundle_id: *mut c_char,
        bundle_len: usize,
        out_title: *mut c_char,
        title_len: usize,
    ) -> bool;
    pub fn snaplex_mac_is_point_in_self_process(x: f64, y: f64) -> bool;
    pub fn snaplex_mac_is_fullscreen_dnd() -> bool;
    pub fn snaplex_mac_is_non_text_chrome_hit(x: f64, y: f64) -> bool;

    pub fn snaplex_mac_extract_ax_selection(
        cursor_x: f64,
        cursor_y: f64,
        has_cursor: bool,
        out_status: *mut c_int,
        out_text_ptr: *mut *mut u8,
        out_text_len: *mut usize,
        out_para_ptr: *mut *mut u8,
        out_para_len: *mut usize,
    );

    pub fn snaplex_mac_modifier_flags() -> u64;
    pub fn snaplex_mac_send_cmd_c() -> bool;
    pub fn snaplex_mac_double_click_interval_ms() -> u64;
    pub fn snaplex_mac_is_key_down(keycode: u16) -> bool;

    pub fn snaplex_mac_event_tap_handle_create() -> *mut c_void;
    pub fn snaplex_mac_event_tap_handle_destroy(handle: *mut c_void);
    pub fn snaplex_mac_event_tap_run(
        handle: *mut c_void,
        cb: EventTapCallback,
        ctx: *mut c_void,
        ready_cb: EventTapReadyCallback,
    );
    pub fn snaplex_mac_event_tap_stop(handle: *mut c_void);

    pub fn snaplex_mac_vision_ocr_bgra(
        width: u32,
        height: u32,
        bgra_ptr: *const u8,
        bgra_len: usize,
        out_json_ptr: *mut *mut u8,
        out_json_len: *mut usize,
        err_buf: *mut c_char,
        err_len: usize,
    ) -> bool;

    pub fn snaplex_mac_keychain_get_or_create_master_key(
        service: *const c_char,
        account: *const c_char,
        out_key: *mut u8,
    ) -> i32;
    pub fn snaplex_mac_aes256_ctr_hmac_encrypt(
        key: *const u8,
        plain: *const u8,
        plain_len: usize,
        out_ptr: *mut *mut u8,
        out_len: *mut usize,
    ) -> bool;
    pub fn snaplex_mac_aes256_ctr_hmac_decrypt(
        key: *const u8,
        cipher: *const u8,
        cipher_len: usize,
        out_ptr: *mut *mut u8,
        out_len: *mut usize,
    ) -> bool;
    pub fn snaplex_mac_system_prefers_dark() -> bool;
    pub fn snaplex_mac_read_system_proxy(
        out_enabled: *mut bool,
        out_server: *mut c_char,
        server_len: usize,
        out_override: *mut c_char,
        override_len: usize,
        out_pac: *mut c_char,
        pac_len: usize,
    ) -> bool;
    pub fn snaplex_mac_process_memory_stats(out_rss: *mut u64, out_footprint: *mut u64) -> bool;
    pub fn snaplex_mac_random_bytes(buf: *mut u8, len: usize) -> bool;
    pub fn snaplex_mac_app_has_modal_or_panel_focus() -> bool;
    pub fn snaplex_mac_position_nswindow_top_left(ns_window: *mut c_void, qx: f64, qy: f64);
    pub fn snaplex_mac_activate_app();
    pub fn snaplex_mac_start_hotkey_capture(cb: HotkeyCaptureCallback, ctx: *mut c_void);
    pub fn snaplex_mac_stop_hotkey_capture();

    pub fn snaplex_mac_action_bar_create(cb: ActionBarCallback, ctx: *mut c_void) -> *mut c_void;
    pub fn snaplex_mac_action_bar_destroy(handle: *mut c_void);
    pub fn snaplex_mac_action_bar_set_dark(handle: *mut c_void, dark: bool);
    pub fn snaplex_mac_action_bar_show(handle: *mut c_void, x: f64, y: f64, keyboard_nav: bool);
    pub fn snaplex_mac_action_bar_hide(handle: *mut c_void);
    pub fn snaplex_mac_action_bar_is_visible(handle: *mut c_void) -> bool;
    pub fn snaplex_mac_action_bar_contains_point(handle: *mut c_void, x: f64, y: f64) -> bool;
    pub fn snaplex_mac_action_bar_get_rect(
        handle: *mut c_void,
        out_x: *mut f64,
        out_y: *mut f64,
        out_w: *mut f64,
        out_h: *mut f64,
    ) -> bool;

    pub fn snaplex_mac_toast_create() -> *mut c_void;
    pub fn snaplex_mac_toast_destroy(handle: *mut c_void);
    pub fn snaplex_mac_toast_set_dark(handle: *mut c_void, dark: bool);
    pub fn snaplex_mac_toast_show(handle: *mut c_void, utf8_msg: *const c_char, kind: c_int);
    pub fn snaplex_mac_toast_hide(handle: *mut c_void);
    pub fn snaplex_mac_toast_is_visible(handle: *mut c_void) -> bool;

    pub fn snaplex_mac_overlay_create(cb: OverlayCallback, ctx: *mut c_void) -> *mut c_void;
    pub fn snaplex_mac_overlay_destroy(handle: *mut c_void);
    pub fn snaplex_mac_overlay_set_dark(handle: *mut c_void, dark: bool);
    pub fn snaplex_mac_overlay_is_visible(handle: *mut c_void) -> bool;
    pub fn snaplex_mac_overlay_hide(handle: *mut c_void);
    pub fn snaplex_mac_overlay_show(
        handle: *mut c_void,
        frame_id: *const c_char,
        mode: c_int,
        bgra: *const u8,
        frame_w: u32,
        frame_h: u32,
        bounds_x: i32,
        bounds_y: i32,
        max_scale: f64,
    );
}

fn c_buf_to_string(buf: &[c_char]) -> String {
    unsafe {
        CStr::from_ptr(buf.as_ptr())
            .to_string_lossy()
            .into_owned()
    }
}

unsafe fn take_owned_bytes(ptr: *mut u8, len: usize) -> Vec<u8> {
    if ptr.is_null() {
        return Vec::new();
    }
    let vec = std::slice::from_raw_parts(ptr, len).to_vec();
    snaplex_mac_free_buffer(ptr as *mut c_void);
    vec
}

pub fn is_accessibility_trusted() -> bool {
    unsafe { snaplex_mac_is_accessibility_trusted() }
}

pub fn request_accessibility_permission() -> bool {
    unsafe { snaplex_mac_request_accessibility() }
}

pub fn is_screen_recording_granted() -> bool {
    unsafe { snaplex_mac_is_screen_recording_granted() }
}

pub fn request_screen_recording_permission() -> bool {
    unsafe { snaplex_mac_request_screen_recording() }
}

pub fn open_privacy_settings(kind: &str) -> Result<()> {
    let url = match kind {
        "accessibility" => {
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
        }
        "screen_recording" | "screen" => {
            "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
        }
        _ => "x-apple.systempreferences:com.apple.preference.security",
    };
    let status = std::process::Command::new("/usr/bin/open")
        .arg(url)
        .status()
        .map_err(|e| SnaplexError::Platform(format!("打开系统设置失败: {e}")))?;
    if !status.success() {
        return Err(SnaplexError::Platform(format!(
            "open 返回非零状态: {status}"
        )));
    }
    Ok(())
}

pub fn enumerate_displays_raw() -> Vec<MacDisplay> {
    let mut raw = [RawMacDisplay::default(); 16];
    let count = unsafe { snaplex_mac_enumerate_displays(raw.as_mut_ptr(), raw.len()) };
    raw[..count]
        .iter()
        .map(|d| MacDisplay {
            display_id: d.display_id,
            x: d.x,
            y: d.y,
            width: d.width,
            height: d.height,
            work_x: d.work_x,
            work_y: d.work_y,
            work_width: d.work_width,
            work_height: d.work_height,
            scale_factor: d.scale_factor,
            is_primary: d.is_primary,
            name: c_buf_to_string(&d.name),
        })
        .collect()
}

pub fn monitor_scale_at_point(x: i32, y: i32) -> f64 {
    unsafe { snaplex_mac_monitor_scale_at_point(x as f64, y as f64) }
}

pub fn work_area_at_point(x: i32, y: i32) -> Option<(i32, i32, i32, i32)> {
    let (mut wx, mut wy, mut ww, mut wh) = (0.0, 0.0, 0.0, 0.0);
    let ok = unsafe {
        snaplex_mac_work_area_at_point(x as f64, y as f64, &mut wx, &mut wy, &mut ww, &mut wh)
    };
    if ok {
        Some((
            wx.round() as i32,
            wy.round() as i32,
            ww.round().max(320.0) as i32,
            wh.round().max(240.0) as i32,
        ))
    } else {
        None
    }
}

pub fn cursor_pos() -> (i32, i32) {
    let (mut x, mut y) = (0.0, 0.0);
    unsafe { snaplex_mac_cursor_pos(&mut x, &mut y) };
    (x.round() as i32, y.round() as i32)
}

pub fn capture_display_bgra(
    display_id: u32,
    display_rect_logical: (f64, f64, f64, f64),
    target_w: u32,
    target_h: u32,
) -> Result<(Vec<u8>, &'static str)> {
    let expected = (target_w as usize)
        .checked_mul(target_h as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| SnaplexError::Capture("capture dimensions overflow".into()))?;
    let mut bgra = vec![0u8; expected];
    let mut err_buf = [0 as c_char; 512];
    let rc = unsafe {
        snaplex_mac_capture_display(
            display_id,
            target_w,
            target_h,
            bgra.as_mut_ptr(),
            bgra.len(),
            err_buf.as_mut_ptr(),
            err_buf.len(),
        )
    };
    if rc == 1 {
        return Ok((bgra, "screencapturekit"));
    }
    if rc == -1 {
        let buf = capture_display_screencapture_cli(display_rect_logical, target_w, target_h)?;
        return Ok((buf, "screencapture_cli"));
    }
    let msg = c_buf_to_string(&err_buf);
    Err(SnaplexError::Capture(if msg.is_empty() {
        "ScreenCaptureKit 截图失败".into()
    } else {
        msg
    }))
}

fn capture_display_screencapture_cli(
    display_rect_logical: (f64, f64, f64, f64),
    target_w: u32,
    target_h: u32,
) -> Result<Vec<u8>> {
    let tmp = std::env::temp_dir().join(format!(
        "snaplex_cap_{}_{}.png",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    let (rx, ry, rw, rh) = display_rect_logical;
    let rect_arg = format!(
        "{},{},{},{}",
        rx.round() as i32,
        ry.round() as i32,
        rw.round().max(1.0) as u32,
        rh.round().max(1.0) as u32
    );
    let status = std::process::Command::new("/usr/sbin/screencapture")
        .args(["-x", "-R", &rect_arg, "-t", "png"])
        .arg(&tmp)
        .status()
        .map_err(|e| SnaplexError::Capture(format!("screencapture failed: {e}")))?;
    if !status.success() {
        let _ = std::fs::remove_file(&tmp);
        return Err(SnaplexError::Capture(format!(
            "screencapture exited with {status}"
        )));
    }
    let img_res = image::open(&tmp);
    let _ = std::fs::remove_file(&tmp);
    let mut img = img_res.map_err(|e| SnaplexError::Capture(format!("decode png: {e}")))?;
    if img.width() != target_w || img.height() != target_h {
        img = img.resize_exact(target_w, target_h, image::imageops::FilterType::Triangle);
    }
    let rgba = img.to_rgba8();
    let mut bgra = Vec::with_capacity((target_w as usize) * (target_h as usize) * 4);
    for px in rgba.pixels() {
        bgra.push(px[2]);
        bgra.push(px[1]);
        bgra.push(px[0]);
        bgra.push(255);
    }
    Ok(bgra)
}

pub fn clipboard_write_text(text: &str) -> Result<()> {
    let ok = unsafe { snaplex_mac_clipboard_write_text(text.as_ptr(), text.len()) };
    if ok {
        Ok(())
    } else {
        Err(SnaplexError::Clipboard(
            "NSPasteboard write text failed".into(),
        ))
    }
}

pub fn clipboard_read_text() -> Option<String> {
    let mut ptr: *mut u8 = ptr::null_mut();
    let mut len: usize = 0;
    let ok = unsafe { snaplex_mac_clipboard_read_text(&mut ptr, &mut len) };
    if !ok {
        return None;
    }
    if ptr.is_null() || len == 0 {
        return Some(String::new());
    }
    let bytes = unsafe { take_owned_bytes(ptr, len) };
    String::from_utf8(bytes).ok()
}

pub fn clipboard_change_count() -> i64 {
    unsafe { snaplex_mac_clipboard_change_count() }
}

pub fn clipboard_write_image(png: &[u8], width: u32, height: u32, dpi_scale: f32) -> Result<()> {
    let ok = unsafe {
        snaplex_mac_clipboard_write_image(
            png.as_ptr(),
            png.len(),
            width,
            height,
            dpi_scale as f64,
        )
    };
    if ok {
        Ok(())
    } else {
        Err(SnaplexError::Clipboard(
            "NSPasteboard write image failed".into(),
        ))
    }
}

pub fn clipboard_read_image() -> (Option<Vec<u8>>, bool) {
    let mut ptr: *mut u8 = ptr::null_mut();
    let mut len: usize = 0;
    let mut has_tiff = false;
    let ok = unsafe { snaplex_mac_clipboard_read_image(&mut ptr, &mut len, &mut has_tiff) };
    let png = if ok && !ptr.is_null() && len > 0 {
        Some(unsafe { take_owned_bytes(ptr, len) })
    } else {
        if !ptr.is_null() {
            unsafe { snaplex_mac_free_buffer(ptr as *mut c_void) };
        }
        None
    };
    (png, has_tiff)
}

pub fn get_foreground_app() -> Option<MacForegroundApp> {
    let mut pid: u32 = 0;
    let mut name = [0 as c_char; 256];
    let mut bundle_id = [0 as c_char; 256];
    let mut title = [0 as c_char; 512];
    let ok = unsafe {
        snaplex_mac_get_foreground_app(
            &mut pid,
            name.as_mut_ptr(),
            name.len(),
            bundle_id.as_mut_ptr(),
            bundle_id.len(),
            title.as_mut_ptr(),
            title.len(),
        )
    };
    if !ok {
        return None;
    }
    Some(MacForegroundApp {
        pid,
        name: c_buf_to_string(&name),
        bundle_id: c_buf_to_string(&bundle_id),
        window_title: c_buf_to_string(&title),
    })
}

pub fn is_point_in_self_process(x: i32, y: i32) -> bool {
    unsafe { snaplex_mac_is_point_in_self_process(x as f64, y as f64) }
}

pub fn is_fullscreen_dnd() -> bool {
    unsafe { snaplex_mac_is_fullscreen_dnd() }
}

pub fn is_non_text_chrome_hit(x: i32, y: i32) -> bool {
    unsafe { snaplex_mac_is_non_text_chrome_hit(x as f64, y as f64) }
}

pub fn extract_ax_selection(cursor_pt: Option<(i32, i32)>) -> MacAxStatus {
    let (cx, cy, has_cursor) = match cursor_pt {
        Some((x, y)) => (x as f64, y as f64, true),
        None => (0.0, 0.0, false),
    };
    let mut status: c_int = 0;
    let mut text_ptr: *mut u8 = ptr::null_mut();
    let mut text_len: usize = 0;
    let mut para_ptr: *mut u8 = ptr::null_mut();
    let mut para_len: usize = 0;
    unsafe {
        snaplex_mac_extract_ax_selection(
            cx,
            cy,
            has_cursor,
            &mut status,
            &mut text_ptr,
            &mut text_len,
            &mut para_ptr,
            &mut para_len,
        );
    }
    let text_bytes = unsafe { take_owned_bytes(text_ptr, text_len) };
    let para_bytes = unsafe { take_owned_bytes(para_ptr, para_len) };

    match status {
        1 => {
            let text = String::from_utf8_lossy(&text_bytes).into_owned();
            let surrounding = if !para_bytes.is_empty() {
                Some(String::from_utf8_lossy(&para_bytes).into_owned())
            } else {
                None
            };
            MacAxStatus::Found { text, surrounding }
        }
        2 => MacAxStatus::PasswordBlocked,
        3 => MacAxStatus::Unavailable,
        _ => MacAxStatus::Empty,
    }
}

pub fn modifier_flags() -> u64 {
    unsafe { snaplex_mac_modifier_flags() }
}

pub fn send_cmd_c() -> bool {
    unsafe { snaplex_mac_send_cmd_c() }
}

pub fn double_click_interval_ms() -> u64 {
    unsafe { snaplex_mac_double_click_interval_ms() }
}

pub fn vision_ocr_bgra(width: u32, height: u32, bgra: &[u8]) -> Result<Vec<crate::models::OcrTextBlock>> {
    let mut json_ptr: *mut u8 = ptr::null_mut();
    let mut json_len: usize = 0;
    let mut err_buf = [0 as c_char; 512];
    let ok = unsafe {
        snaplex_mac_vision_ocr_bgra(
            width,
            height,
            bgra.as_ptr(),
            bgra.len(),
            &mut json_ptr,
            &mut json_len,
            err_buf.as_mut_ptr(),
            err_buf.len(),
        )
    };
    if !ok {
        let msg = c_buf_to_string(&err_buf);
        return Err(SnaplexError::Ocr(if msg.is_empty() {
            "Apple Vision OCR 失败".into()
        } else {
            msg
        }));
    }
    let bytes = unsafe { take_owned_bytes(json_ptr, json_len) };
    let blocks: Vec<crate::models::OcrTextBlock> = serde_json::from_slice(&bytes)
        .map_err(|e| SnaplexError::Ocr(format!("解析 Vision OCR JSON 失败: {e}")))?;
    Ok(blocks)
}

pub fn keychain_get_or_create_master_key(service: &str, account: &str) -> std::result::Result<[u8; 32], i32> {
    let svc = CString::new(service).map_err(|_| -50)?;
    let acc = CString::new(account).map_err(|_| -50)?;
    let mut key = [0u8; 32];
    let st = unsafe {
        snaplex_mac_keychain_get_or_create_master_key(svc.as_ptr(), acc.as_ptr(), key.as_mut_ptr())
    };
    if st == 0 {
        Ok(key)
    } else {
        Err(st)
    }
}

pub fn aes256_ctr_hmac_encrypt(key: &[u8; 32], plaintext: &[u8]) -> Result<Vec<u8>> {
    let mut out_ptr: *mut u8 = ptr::null_mut();
    let mut out_len: usize = 0;
    let ok = unsafe {
        snaplex_mac_aes256_ctr_hmac_encrypt(
            key.as_ptr(),
            plaintext.as_ptr(),
            plaintext.len(),
            &mut out_ptr,
            &mut out_len,
        )
    };
    if !ok {
        return Err(SnaplexError::Storage("macOS encryption failed".into()));
    }
    Ok(unsafe { take_owned_bytes(out_ptr, out_len) })
}

pub fn aes256_ctr_hmac_decrypt(key: &[u8; 32], ciphertext: &[u8]) -> Result<Vec<u8>> {
    let mut out_ptr: *mut u8 = ptr::null_mut();
    let mut out_len: usize = 0;
    let ok = unsafe {
        snaplex_mac_aes256_ctr_hmac_decrypt(
            key.as_ptr(),
            ciphertext.as_ptr(),
            ciphertext.len(),
            &mut out_ptr,
            &mut out_len,
        )
    };
    if !ok {
        return Err(SnaplexError::Storage(
            "macOS decryption/authentication failed".into(),
        ));
    }
    Ok(unsafe { take_owned_bytes(out_ptr, out_len) })
}

pub fn system_prefers_dark() -> bool {
    unsafe { snaplex_mac_system_prefers_dark() }
}

pub fn read_system_proxy() -> MacProxyInfo {
    let mut enabled = false;
    let mut server = [0 as c_char; 512];
    let mut ov = [0 as c_char; 1024];
    let mut pac = [0 as c_char; 512];
    let ok = unsafe {
        snaplex_mac_read_system_proxy(
            &mut enabled,
            server.as_mut_ptr(),
            server.len(),
            ov.as_mut_ptr(),
            ov.len(),
            pac.as_mut_ptr(),
            pac.len(),
        )
    };
    if !ok {
        return MacProxyInfo::default();
    }
    let non_empty = |s: String| (!s.trim().is_empty()).then_some(s);
    MacProxyInfo {
        enabled,
        server: non_empty(c_buf_to_string(&server)),
        bypass: non_empty(c_buf_to_string(&ov)),
        pac_url: non_empty(c_buf_to_string(&pac)),
    }
}

pub fn process_memory_stats() -> (u64, u64) {
    let (mut rss, mut footprint) = (0u64, 0u64);
    unsafe {
        let _ = snaplex_mac_process_memory_stats(&mut rss, &mut footprint);
    }
    (rss, footprint)
}

pub fn random_bytes(buf: &mut [u8]) -> bool {
    if buf.is_empty() {
        return true;
    }
    unsafe { snaplex_mac_random_bytes(buf.as_mut_ptr(), buf.len()) }
}

pub fn app_has_modal_or_panel_focus() -> bool {
    unsafe { snaplex_mac_app_has_modal_or_panel_focus() }
}

pub fn position_nswindow_top_left(ns_window: *mut c_void, qx: f64, qy: f64) {
    unsafe { snaplex_mac_position_nswindow_top_left(ns_window, qx, qy) }
}

pub fn activate_app() {
    unsafe { snaplex_mac_activate_app() }
}

static HOTKEY_CAPTURE_CB: parking_lot::Mutex<
    Option<std::sync::Arc<dyn Fn(String) + Send + Sync>>,
> = parking_lot::Mutex::new(None);

extern "C" fn hotkey_capture_trampoline(_ctx: *mut c_void, shortcut: *const c_char) {
    if shortcut.is_null() {
        return;
    }
    let s = unsafe { CStr::from_ptr(shortcut) }
        .to_string_lossy()
        .into_owned();
    let cb = HOTKEY_CAPTURE_CB.lock().clone();
    if let Some(f) = cb {
        f(s);
    }
}

pub fn start_hotkey_capture<F: Fn(String) + Send + Sync + 'static>(on_record: F) {
    *HOTKEY_CAPTURE_CB.lock() = Some(std::sync::Arc::new(on_record));
    unsafe { snaplex_mac_start_hotkey_capture(hotkey_capture_trampoline, ptr::null_mut()) };
}

pub fn stop_hotkey_capture() {
    *HOTKEY_CAPTURE_CB.lock() = None;
    unsafe { snaplex_mac_stop_hotkey_capture() };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_displays_memory_theme_and_proxy_work() {
        let displays = crate::capture::enumerate_displays().expect("enumerate_displays");
        assert!(!displays.is_empty(), "expected at least one macOS display");
        assert!(displays[0].width > 0 && displays[0].height > 0);
        assert!(displays[0].scale_factor >= 1.0);

        let stats = crate::ocr::current_process_memory_stats();
        assert!(stats.working_set_bytes > 0, "Mach RSS should be non-zero");

        let _dark = crate::storage::system_prefers_dark_theme();
        let _proxy = crate::storage::system_proxy_signature();
        let _ax = is_accessibility_trusted();
        let _sr = is_screen_recording_granted();
    }

    #[test]
    fn macos_single_instance_flock_blocks_duplicate_until_dropped() {
        use crate::action_bar::SingleInstanceGuard;
        let name = format!("SnaplexMacTestLock_{}", uuid::Uuid::new_v4());
        let first = SingleInstanceGuard::try_acquire(&name);
        assert!(first.is_some(), "first flock must succeed");
        assert!(
            SingleInstanceGuard::try_acquire(&name).is_none(),
            "second flock while first is held must fail"
        );
        drop(first);
        assert!(
            SingleInstanceGuard::try_acquire(&name).is_some(),
            "flock after drop must succeed again"
        );
    }

    #[test]
    fn macos_vision_ocr_runs_cleanly_on_synthetic_image() {
        // 200x60 solid white BGRA image: should succeed without error (0 text blocks expected)
        let bgra = vec![255u8; 200 * 60 * 4];
        let out = crate::ocr::windows_ocr::recognize_bgra_system_ocr(200, 60, &bgra)
            .expect("Apple Vision OCR call should succeed");
        assert_eq!(out.engine, "apple_vision_ocr");
    }

    #[test]
    fn macos_clipboard_text_and_image_roundtrip() {
        let snap = unsafe { snaplex_mac_clipboard_backup_whitelist(10 * 1024 * 1024) };
        let sample = "Snaplex macOS 剪贴板测试 ✓";
        clipboard_write_text(sample).expect("write text");
        assert_eq!(clipboard_read_text().as_deref(), Some(sample));

        let bgra = vec![128u8; 4 * 3 * 4];
        crate::capture::clipboard::write_image_dual_format(4, 3, &bgra, 2.0)
            .expect("write PNG+TIFF");
        let rb = crate::capture::clipboard::read_clipboard_image_formats().expect("readback image");
        assert!(rb.has_png, "expected PNG on NSPasteboard");
        assert!(rb.has_dibv5, "expected TIFF on NSPasteboard");
        assert_eq!(rb.png_width, Some(4));
        assert_eq!(rb.png_height, Some(3));

        if !snap.is_null() {
            unsafe {
                let _ = snaplex_mac_clipboard_restore_with_transient(snap);
                snaplex_mac_clipboard_free_snapshot(snap);
            }
        }
    }

    #[test]
    fn macos_random_bytes_and_event_tap_drop_promptly() {
        let mut a = [0u8; 32];
        let mut b = [0u8; 32];
        assert!(random_bytes(&mut a), "random_bytes(a) must succeed");
        assert!(random_bytes(&mut b), "random_bytes(b) must succeed");
        assert_ne!(a, [0u8; 32]);
        assert_ne!(a, b);

        let start = std::time::Instant::now();
        let mon = crate::selection::SelectionMonitor::start(
            crate::selection::filter::SelectionBlacklist::default(),
            |_| {},
        )
        .expect("start SelectionMonitor");
        std::thread::sleep(std::time::Duration::from_millis(50));
        drop(mon);
        assert!(
            start.elapsed() < std::time::Duration::from_millis(1000),
            "SelectionMonitor drop must wake immediately without sleeping 2s"
        );
    }
}
