#ifndef SNAPLEX_MACOS_BRIDGE_H
#define SNAPLEX_MACOS_BRIDGE_H

#include <stdbool.h>
#include <stdint.h>
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

// ---- Memory helper ----
void snaplex_mac_free_buffer(void *ptr);

// ---- Permissions ----
bool snaplex_mac_is_accessibility_trusted(void);
bool snaplex_mac_request_accessibility(void);
bool snaplex_mac_is_screen_recording_granted(void);
bool snaplex_mac_request_screen_recording(void);

// ---- Displays & Cursor (Quartz top-left logical points) ----
typedef struct {
    uint32_t display_id;
    double x;
    double y;
    double width;
    double height;
    double work_x;
    double work_y;
    double work_width;
    double work_height;
    double scale_factor;
    bool is_primary;
    char name[128];
} SnaplexMacDisplay;

size_t snaplex_mac_enumerate_displays(SnaplexMacDisplay *out_displays, size_t max_count);
double snaplex_mac_monitor_scale_at_point(double x, double y);
bool snaplex_mac_work_area_at_point(
    double x,
    double y,
    double *out_x,
    double *out_y,
    double *out_w,
    double *out_h
);
void snaplex_mac_cursor_pos(double *out_x, double *out_y);

// ---- Screen Capture ----
// Returns 1 on success, 0 on error, -1 if macOS 13 fallback should be used by Rust.
int snaplex_mac_capture_display(
    uint32_t display_id,
    uint32_t target_w,
    uint32_t target_h,
    uint8_t *out_bgra,
    size_t out_len,
    char *err_buf,
    size_t err_len
);

// ---- Clipboard (NSPasteboard) ----
bool snaplex_mac_clipboard_write_text(const uint8_t *utf8_ptr, size_t len);
bool snaplex_mac_clipboard_read_text(uint8_t **out_ptr, size_t *out_len);
int64_t snaplex_mac_clipboard_change_count(void);
bool snaplex_mac_clipboard_write_image(
    const uint8_t *png_ptr,
    size_t png_len,
    uint32_t width,
    uint32_t height,
    double dpi_scale
);
bool snaplex_mac_clipboard_read_image(
    uint8_t **out_png_ptr,
    size_t *out_png_len,
    bool *out_has_tiff
);

typedef struct {
    size_t item_index;
    char *uti;
    uint8_t *bytes;
    size_t len;
} SnaplexMacClipEntry;

typedef struct {
    SnaplexMacClipEntry *entries;
    size_t count;
    size_t total_bytes;
    bool skipped_delayed_render;
} SnaplexMacClipSnapshot;

SnaplexMacClipSnapshot *snaplex_mac_clipboard_backup_whitelist(size_t max_bytes);
bool snaplex_mac_clipboard_restore_with_transient(const SnaplexMacClipSnapshot *snap);
void snaplex_mac_clipboard_free_snapshot(SnaplexMacClipSnapshot *snap);

// ---- Foreground App, AX Selection & Global Input ----
bool snaplex_mac_get_foreground_app(
    uint32_t *out_pid,
    char *out_name,
    size_t name_len,
    char *out_bundle_id,
    size_t bundle_len,
    char *out_title,
    size_t title_len
);
bool snaplex_mac_is_point_in_self_process(double x, double y);
bool snaplex_mac_is_fullscreen_dnd(void);
bool snaplex_mac_is_non_text_chrome_hit(double x, double y);

// status: 0=Empty, 1=Found, 2=PasswordBlocked, 3=Unavailable
void snaplex_mac_extract_ax_selection(
    double cursor_x,
    double cursor_y,
    bool has_cursor,
    int *out_status,
    uint8_t **out_text_ptr,
    size_t *out_text_len,
    uint8_t **out_para_ptr,
    size_t *out_para_len
);

uint64_t snaplex_mac_modifier_flags(void);
bool snaplex_mac_send_cmd_c(void);
uint64_t snaplex_mac_double_click_interval_ms(void);
bool snaplex_mac_is_key_down(uint16_t keycode);

// event_kind: 1=LeftDown, 2=LeftUp, 3=RightDown, 4=OtherDown, 5=Scroll
typedef void (*SnaplexMacEventCallback)(void *ctx, int event_kind, double x, double y);
typedef void (*SnaplexMacReadyCallback)(void *ctx, bool ok);

typedef struct SnaplexMacEventTapHandle SnaplexMacEventTapHandle;

SnaplexMacEventTapHandle *snaplex_mac_event_tap_handle_create(void);
void snaplex_mac_event_tap_handle_destroy(SnaplexMacEventTapHandle *handle);

// Blocks running CFRunLoop until stopped via snaplex_mac_event_tap_stop.
void snaplex_mac_event_tap_run(
    SnaplexMacEventTapHandle *handle,
    SnaplexMacEventCallback cb,
    void *ctx,
    SnaplexMacReadyCallback ready_cb
);
void snaplex_mac_event_tap_stop(SnaplexMacEventTapHandle *handle);

// ---- Apple Vision Native OCR ----
bool snaplex_mac_vision_ocr_bgra(
    uint32_t width,
    uint32_t height,
    const uint8_t *bgra_ptr,
    size_t bgra_len,
    uint8_t **out_json_ptr,
    size_t *out_json_len,
    char *err_buf,
    size_t err_len
);

// ---- Keychain, Crypto, Proxy, Theme, Memory ----
int32_t snaplex_mac_keychain_get_or_create_master_key(
    const char *service,
    const char *account,
    uint8_t out_key[32]
);
bool snaplex_mac_aes256_ctr_hmac_encrypt(
    const uint8_t key[32],
    const uint8_t *plain,
    size_t plain_len,
    uint8_t **out_ptr,
    size_t *out_len
);
bool snaplex_mac_aes256_ctr_hmac_decrypt(
    const uint8_t key[32],
    const uint8_t *cipher,
    size_t cipher_len,
    uint8_t **out_ptr,
    size_t *out_len
);
bool snaplex_mac_system_prefers_dark(void);
bool snaplex_mac_read_system_proxy(
    bool *out_enabled,
    char *out_server,
    size_t server_len,
    char *out_override,
    size_t override_len,
    char *out_pac,
    size_t pac_len
);
bool snaplex_mac_process_memory_stats(uint64_t *out_rss, uint64_t *out_footprint);
bool snaplex_mac_random_bytes(uint8_t *buf, size_t len);
bool snaplex_mac_app_has_modal_or_panel_focus(void);
void snaplex_mac_position_nswindow_top_left(void *ns_window, double qx, double qy);
void snaplex_mac_activate_app(void);
typedef void (*SnaplexMacHotkeyCaptureCallback)(void *ctx, const char *shortcut);
void snaplex_mac_start_hotkey_capture(SnaplexMacHotkeyCaptureCallback cb, void *ctx);
void snaplex_mac_stop_hotkey_capture(void);

// ---- Native Action Bar (NSPanel) ----
// action_idx: 0=Copy, 1=Translate, 2=Intensive, 3=AskAi, 4=Search
typedef void (*SnaplexMacActionBarCallback)(void *ctx, int action_idx);

void *snaplex_mac_action_bar_create(SnaplexMacActionBarCallback cb, void *ctx);
void snaplex_mac_action_bar_destroy(void *handle);
void snaplex_mac_action_bar_set_dark(void *handle, bool dark);
void snaplex_mac_action_bar_show(void *handle, double x, double y, bool keyboard_nav);
void snaplex_mac_action_bar_hide(void *handle);
bool snaplex_mac_action_bar_is_visible(void *handle);
bool snaplex_mac_action_bar_contains_point(void *handle, double x, double y);
bool snaplex_mac_action_bar_get_rect(
    void *handle,
    double *out_x,
    double *out_y,
    double *out_w,
    double *out_h
);

// ---- Native Toast (NSPanel) ----
// kind: 0=Info, 1=Success, 2=Warning, 3=Error
void *snaplex_mac_toast_create(void);
void snaplex_mac_toast_destroy(void *handle);
void snaplex_mac_toast_set_dark(void *handle, bool dark);
void snaplex_mac_toast_show(void *handle, const char *utf8_msg, int kind);
void snaplex_mac_toast_hide(void *handle);
bool snaplex_mac_toast_is_visible(void *handle);

// ---- Native Multi-Monitor Overlay (NSWindow per NSScreen) ----
// mode: 0=Normal, 1=SilentOcr, 2=Translate
// action: 0=Copy, 1=OcrCopy, 2=Translate, 3=AskAi, 4=ImageSearch, -1=Cancel
typedef void (*SnaplexMacOverlayCallback)(
    void *ctx,
    const char *frame_id,
    int action,
    int32_t rect_x,
    int32_t rect_y,
    uint32_t rect_w,
    uint32_t rect_h
);

void *snaplex_mac_overlay_create(SnaplexMacOverlayCallback cb, void *ctx);
void snaplex_mac_overlay_destroy(void *handle);
void snaplex_mac_overlay_set_dark(void *handle, bool dark);
bool snaplex_mac_overlay_is_visible(void *handle);
void snaplex_mac_overlay_hide(void *handle);
void snaplex_mac_overlay_show(
    void *handle,
    const char *frame_id,
    int mode,
    const uint8_t *bgra,
    uint32_t frame_w,
    uint32_t frame_h,
    int32_t bounds_x,
    int32_t bounds_y,
    double max_scale
);

#ifdef __cplusplus
}
#endif

#endif // SNAPLEX_MACOS_BRIDGE_H
