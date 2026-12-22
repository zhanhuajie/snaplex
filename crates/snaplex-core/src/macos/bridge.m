#import "bridge.h"

#import <AppKit/AppKit.h>
#import <ApplicationServices/ApplicationServices.h>
#import <CommonCrypto/CommonCryptor.h>
#import <CommonCrypto/CommonHMAC.h>
#import <CoreGraphics/CoreGraphics.h>
#import <CoreVideo/CoreVideo.h>
#import <Foundation/Foundation.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <Security/Security.h>
#import <SystemConfiguration/SystemConfiguration.h>
#import <Vision/Vision.h>
#import <mach/mach.h>
#import <os/lock.h>
#import <stdlib.h>
#import <string.h>
#import <unistd.h>

static void copy_cstr(char *dst, size_t dst_len, NSString *src) {
    if (!dst || dst_len == 0) return;
    dst[0] = '\0';
    if (!src) return;
    const char *utf8 = [src UTF8String];
    if (!utf8) return;
    strlcpy(dst, utf8, dst_len);
}

static uint8_t *dup_utf8_bytes(NSString *str, size_t *out_len) {
    if (!str) {
        if (out_len) *out_len = 0;
        return NULL;
    }
    NSData *data = [str dataUsingEncoding:NSUTF8StringEncoding];
    if (!data || data.length == 0) {
        if (out_len) *out_len = 0;
        return NULL;
    }
    uint8_t *buf = (uint8_t *)malloc(data.length);
    if (!buf) {
        if (out_len) *out_len = 0;
        return NULL;
    }
    memcpy(buf, data.bytes, data.length);
    if (out_len) *out_len = data.length;
    return buf;
}

static uint8_t *dup_data_bytes(NSData *data, size_t *out_len) {
    if (!data || data.length == 0) {
        if (out_len) *out_len = 0;
        return NULL;
    }
    uint8_t *buf = (uint8_t *)malloc(data.length);
    if (!buf) {
        if (out_len) *out_len = 0;
        return NULL;
    }
    memcpy(buf, data.bytes, data.length);
    if (out_len) *out_len = data.length;
    return buf;
}

static CGFloat primary_screen_height(void) {
    NSScreen *first = NSScreen.screens.firstObject;
    if (first) {
        return first.frame.size.height;
    }
    return CGDisplayBounds(CGMainDisplayID()).size.height;
}

static NSRect appkit_to_quartz(NSRect r, CGFloat prim_h) {
    return NSMakeRect(r.origin.x, prim_h - (r.origin.y + r.size.height), r.size.width, r.size.height);
}

void snaplex_mac_free_buffer(void *ptr) {
    free(ptr);
}

// ---- Permissions ----
bool snaplex_mac_is_accessibility_trusted(void) {
    return AXIsProcessTrusted();
}

bool snaplex_mac_request_accessibility(void) {
    NSDictionary *opts = @{ (__bridge id)kAXTrustedCheckOptionPrompt: @YES };
    return AXIsProcessTrustedWithOptions((__bridge CFDictionaryRef)opts);
}

bool snaplex_mac_is_screen_recording_granted(void) {
    return CGPreflightScreenCaptureAccess();
}

bool snaplex_mac_request_screen_recording(void) {
    return CGRequestScreenCaptureAccess();
}

static BOOL appkit_main_loop_running(void) {
    return NSApp != nil && NSApp.isRunning;
}

static void run_on_main_sync_if_running(dispatch_block_t block) {
    if ([NSThread isMainThread]) {
        block();
    } else if (appkit_main_loop_running()) {
        dispatch_sync(dispatch_get_main_queue(), block);
    } else {
        block();
    }
}

static double cg_display_scale_factor(CGDirectDisplayID did, CGRect bounds) {
    double scale = 1.0;
    CGDisplayModeRef mode = CGDisplayCopyDisplayMode(did);
    if (mode) {
        size_t pw = CGDisplayModeGetPixelWidth(mode);
        if (bounds.size.width > 1.0 && pw > 0) {
            scale = (double)pw / (double)bounds.size.width;
        }
        CGDisplayModeRelease(mode);
    }
    if (!(scale > 0.1) || !isfinite(scale)) {
        scale = 1.0;
    }
    return scale;
}

// ---- Displays & Cursor ----
size_t snaplex_mac_enumerate_displays(SnaplexMacDisplay *out_displays, size_t max_count) {
    if (!out_displays || max_count == 0) return 0;

    if ([NSThread isMainThread] || appkit_main_loop_running()) {
        __block size_t count = 0;
        run_on_main_sync_if_running(^{
            @autoreleasepool {
                NSArray<NSScreen *> *screens = [NSScreen screens];
                if (!screens || screens.count == 0) {
                    count = 0;
                    return;
                }
                CGFloat prim_h = screens.firstObject.frame.size.height;
                CGDirectDisplayID main_id = CGMainDisplayID();

                for (NSScreen *screen in screens) {
                    if (count >= max_count) break;
                    NSDictionary *desc = screen.deviceDescription;
                    NSNumber *screenNum = desc[@"NSScreenNumber"];
                    if (!screenNum) continue;
                    CGDirectDisplayID did = (CGDirectDisplayID)screenNum.unsignedIntValue;

                    NSRect qf = appkit_to_quartz(screen.frame, prim_h);
                    NSRect qw = appkit_to_quartz(screen.visibleFrame, prim_h);
                    double scale = screen.backingScaleFactor > 0.1 ? (double)screen.backingScaleFactor : 1.0;

                    SnaplexMacDisplay *d = &out_displays[count++];
                    d->display_id = did;
                    d->x = qf.origin.x;
                    d->y = qf.origin.y;
                    d->width = qf.size.width;
                    d->height = qf.size.height;
                    d->work_x = qw.origin.x;
                    d->work_y = qw.origin.y;
                    d->work_width = qw.size.width;
                    d->work_height = qw.size.height;
                    d->scale_factor = scale;
                    d->is_primary = (did == main_id);

                    NSString *name = nil;
                    if (@available(macOS 10.15, *)) {
                        name = screen.localizedName;
                    }
                    if (!name || name.length == 0) {
                        name = [NSString stringWithFormat:@"Display %u", did];
                    }
                    copy_cstr(d->name, sizeof(d->name), name);
                }
            }
        });
        return count;
    }

    // Thread-safe CoreGraphics fallback when no AppKit main runloop is active (e.g. headless cargo test).
    uint32_t cap = (uint32_t)(max_count > 32 ? 32 : max_count);
    CGDirectDisplayID ids[32];
    uint32_t active_count = 0;
    if (CGGetActiveDisplayList(cap, ids, &active_count) != kCGErrorSuccess) {
        return 0;
    }
    CGDirectDisplayID main_id = CGMainDisplayID();
    for (uint32_t i = 0; i < active_count; i++) {
        CGDirectDisplayID did = ids[i];
        CGRect bounds = CGDisplayBounds(did);
        double scale = cg_display_scale_factor(did, bounds);

        SnaplexMacDisplay *d = &out_displays[i];
        d->display_id = did;
        d->x = bounds.origin.x;
        d->y = bounds.origin.y;
        d->width = bounds.size.width;
        d->height = bounds.size.height;
        d->work_x = bounds.origin.x;
        d->work_y = bounds.origin.y;
        d->work_width = bounds.size.width;
        d->work_height = bounds.size.height;
        d->scale_factor = scale;
        d->is_primary = (did == main_id);
        snprintf(d->name, sizeof(d->name), "Display %u", did);
    }
    return (size_t)active_count;
}

static NSScreen *screen_containing_quartz_point(double x, double y) {
    NSArray<NSScreen *> *screens = [NSScreen screens];
    if (!screens || screens.count == 0) return nil;
    CGFloat prim_h = screens.firstObject.frame.size.height;
    NSPoint pt = NSMakePoint(x, y);
    for (NSScreen *screen in screens) {
        NSRect qf = appkit_to_quartz(screen.frame, prim_h);
        if (NSPointInRect(pt, qf)) {
            return screen;
        }
    }
    return screens.firstObject;
}

static CGDirectDisplayID cg_display_containing_point(double x, double y, CGRect *out_bounds) {
    CGDirectDisplayID ids[32];
    uint32_t count = 0;
    CGPoint pt = CGPointMake(x, y);
    if (CGGetActiveDisplayList(32, ids, &count) == kCGErrorSuccess && count > 0) {
        for (uint32_t i = 0; i < count; i++) {
            CGRect b = CGDisplayBounds(ids[i]);
            if (CGRectContainsPoint(b, pt)) {
                if (out_bounds) *out_bounds = b;
                return ids[i];
            }
        }
        if (out_bounds) *out_bounds = CGDisplayBounds(ids[0]);
        return ids[0];
    }
    CGDirectDisplayID main_id = CGMainDisplayID();
    if (out_bounds) *out_bounds = CGDisplayBounds(main_id);
    return main_id;
}

double snaplex_mac_monitor_scale_at_point(double x, double y) {
    if ([NSThread isMainThread] || appkit_main_loop_running()) {
        __block double result = 1.0;
        run_on_main_sync_if_running(^{
            @autoreleasepool {
                NSScreen *screen = screen_containing_quartz_point(x, y);
                if (screen && screen.backingScaleFactor > 0.1) {
                    result = (double)screen.backingScaleFactor;
                }
            }
        });
        return result;
    }
    CGRect bounds = CGRectZero;
    CGDirectDisplayID did = cg_display_containing_point(x, y, &bounds);
    return cg_display_scale_factor(did, bounds);
}

bool snaplex_mac_work_area_at_point(
    double x,
    double y,
    double *out_x,
    double *out_y,
    double *out_w,
    double *out_h
) {
    if ([NSThread isMainThread] || appkit_main_loop_running()) {
        __block bool found = false;
        __block NSRect qw = NSZeroRect;
        run_on_main_sync_if_running(^{
            @autoreleasepool {
                NSScreen *screen = screen_containing_quartz_point(x, y);
                if (!screen) return;
                CGFloat prim_h = primary_screen_height();
                qw = appkit_to_quartz(screen.visibleFrame, prim_h);
                found = true;
            }
        });
        if (!found) return false;
        if (out_x) *out_x = qw.origin.x;
        if (out_y) *out_y = qw.origin.y;
        if (out_w) *out_w = qw.size.width;
        if (out_h) *out_h = qw.size.height;
        return true;
    }
    CGRect bounds = CGRectZero;
    (void)cg_display_containing_point(x, y, &bounds);
    if (bounds.size.width <= 0 || bounds.size.height <= 0) return false;
    if (out_x) *out_x = bounds.origin.x;
    if (out_y) *out_y = bounds.origin.y;
    if (out_w) *out_w = bounds.size.width;
    if (out_h) *out_h = bounds.size.height;
    return true;
}

void snaplex_mac_cursor_pos(double *out_x, double *out_y) {
    CGEventRef ev = CGEventCreate(NULL);
    if (ev) {
        CGPoint pt = CGEventGetLocation(ev);
        CFRelease(ev);
        if (out_x) *out_x = pt.x;
        if (out_y) *out_y = pt.y;
    } else {
        if (out_x) *out_x = 0.0;
        if (out_y) *out_y = 0.0;
    }
}

// ---- Screen Capture ----
static bool render_cgimage_to_bgra(
    CGImageRef image,
    uint32_t target_w,
    uint32_t target_h,
    uint8_t *out_bgra,
    size_t out_len
) {
    size_t expected = (size_t)target_w * (size_t)target_h * 4;
    if (!image || !out_bgra || out_len < expected || target_w == 0 || target_h == 0) {
        return false;
    }
    CGColorSpaceRef cs = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    if (!cs) cs = CGColorSpaceCreateDeviceRGB();
    CGBitmapInfo info = (CGBitmapInfo)kCGBitmapByteOrder32Little | (CGBitmapInfo)kCGImageAlphaPremultipliedFirst;
    CGContextRef ctx = CGBitmapContextCreate(
        out_bgra,
        target_w,
        target_h,
        8,
        (size_t)target_w * 4,
        cs,
        info
    );
    CGColorSpaceRelease(cs);
    if (!ctx) return false;

    CGContextSetInterpolationQuality(ctx, kCGInterpolationHigh);
    CGContextDrawImage(ctx, CGRectMake(0, 0, target_w, target_h), image);
    CGContextRelease(ctx);

    // Force opaque alpha channel
    for (size_t i = 3; i < expected; i += 4) {
        out_bgra[i] = 255;
    }
    return true;
}

@interface SnaplexCaptureResultBox : NSObject {
@public
    os_unfair_lock lock;
    BOOL timedOut;
    CGImageRef captured;
    NSString *capErr;
}
@end

@implementation SnaplexCaptureResultBox
- (instancetype)init {
    self = [super init];
    if (self) {
        lock = OS_UNFAIR_LOCK_INIT;
    }
    return self;
}
- (void)dealloc {
    if (captured) {
        CGImageRelease(captured);
        captured = NULL;
    }
}
@end

int snaplex_mac_capture_display(
    uint32_t display_id,
    uint32_t target_w,
    uint32_t target_h,
    uint8_t *out_bgra,
    size_t out_len,
    char *err_buf,
    size_t err_len
) {
    @autoreleasepool {
        if ([NSThread isMainThread]) {
            copy_cstr(err_buf, err_len, @"不能在主线程同步调用截图");
            return 0;
        }
        if (!CGPreflightScreenCaptureAccess()) {
            CGRequestScreenCaptureAccess();
            copy_cstr(err_buf, err_len, @"未授予屏幕录制权限，请在「系统设置 → 隐私与安全性 → 屏幕录制」中允许 Snaplex 后重试");
            return 0;
        }
        size_t expected = (size_t)target_w * (size_t)target_h * 4;
        if (!out_bgra || out_len < expected || target_w == 0 || target_h == 0) {
            copy_cstr(err_buf, err_len, @"截图缓冲区无效");
            return 0;
        }

        if (@available(macOS 14.0, *)) {
            dispatch_semaphore_t sem = dispatch_semaphore_create(0);
            SnaplexCaptureResultBox *box = [[SnaplexCaptureResultBox alloc] init];

            [SCShareableContent getShareableContentExcludingDesktopWindows:NO
                                                       onScreenWindowsOnly:YES
                                                         completionHandler:^(SCShareableContent *content, NSError *error) {
                if (error || !content) {
                    os_unfair_lock_lock(&box->lock);
                    if (!box->timedOut) {
                        box->capErr = error ? error.localizedDescription : @"SCShareableContent 返回为空";
                    }
                    os_unfair_lock_unlock(&box->lock);
                    dispatch_semaphore_signal(sem);
                    return;
                }
                SCDisplay *target = nil;
                for (SCDisplay *d in content.displays) {
                    if (d.displayID == display_id) {
                        target = d;
                        break;
                    }
                }
                if (!target) {
                    os_unfair_lock_lock(&box->lock);
                    if (!box->timedOut) {
                        box->capErr = [NSString stringWithFormat:@"未找到显示器 ID %u", display_id];
                    }
                    os_unfair_lock_unlock(&box->lock);
                    dispatch_semaphore_signal(sem);
                    return;
                }

                os_unfair_lock_lock(&box->lock);
                BOOL alreadyTimedOut = box->timedOut;
                os_unfair_lock_unlock(&box->lock);
                if (alreadyTimedOut) {
                    dispatch_semaphore_signal(sem);
                    return;
                }

                pid_t self_pid = getpid();
                NSMutableArray<SCRunningApplication *> *excluded_apps = [NSMutableArray array];
                for (SCRunningApplication *app in content.applications) {
                    if (app.processID == self_pid) {
                        [excluded_apps addObject:app];
                    }
                }

                SCContentFilter *filter = [[SCContentFilter alloc] initWithDisplay:target
                                                              excludingApplications:excluded_apps
                                                                   exceptingWindows:@[]];
                SCStreamConfiguration *cfg = [[SCStreamConfiguration alloc] init];
                cfg.width = target_w;
                cfg.height = target_h;
                cfg.pixelFormat = kCVPixelFormatType_32BGRA;
                cfg.showsCursor = NO;
                cfg.capturesAudio = NO;
                if (@available(macOS 14.2, *)) {
                    cfg.includeChildWindows = YES;
                }

                [SCScreenshotManager captureImageWithFilter:filter
                                              configuration:cfg
                                          completionHandler:^(CGImageRef image, NSError *s_err) {
                    os_unfair_lock_lock(&box->lock);
                    if (!box->timedOut) {
                        if (image) {
                            box->captured = CGImageRetain(image);
                        } else {
                            box->capErr = s_err ? s_err.localizedDescription : @"SCScreenshotManager 返回空图像";
                        }
                    }
                    os_unfair_lock_unlock(&box->lock);
                    dispatch_semaphore_signal(sem);
                }];
            }];

            dispatch_time_t deadline = dispatch_time(DISPATCH_TIME_NOW, (int64_t)(4 * NSEC_PER_SEC));
            long waited = dispatch_semaphore_wait(sem, deadline);
            if (waited != 0) {
                os_unfair_lock_lock(&box->lock);
                box->timedOut = YES;
                CGImageRef late = box->captured;
                box->captured = NULL;
                os_unfair_lock_unlock(&box->lock);
                if (late) CGImageRelease(late);
                copy_cstr(err_buf, err_len, @"ScreenCaptureKit 截图超时");
                return 0;
            }
            os_unfair_lock_lock(&box->lock);
            CGImageRef img = box->captured;
            box->captured = NULL;
            NSString *err = box->capErr;
            os_unfair_lock_unlock(&box->lock);
            if (!img) {
                copy_cstr(err_buf, err_len, err ?: @"ScreenCaptureKit 截图失败");
                return 0;
            }
            bool ok = render_cgimage_to_bgra(img, target_w, target_h, out_bgra, out_len);
            CGImageRelease(img);
            if (!ok) {
                copy_cstr(err_buf, err_len, @"转换截图像素格式失败");
                return 0;
            }
            return 1;
        }
        return -1;
    }
}

// ---- Clipboard (NSPasteboard) ----
bool snaplex_mac_clipboard_write_text(const uint8_t *utf8_ptr, size_t len) {
    @autoreleasepool {
        NSPasteboard *pb = [NSPasteboard generalPasteboard];
        [pb clearContents];
        NSString *str = @"";
        if (utf8_ptr && len > 0) {
            str = [[NSString alloc] initWithBytes:utf8_ptr length:len encoding:NSUTF8StringEncoding];
            if (!str) return false;
        }
        return [pb setString:str forType:NSPasteboardTypeString];
    }
}

bool snaplex_mac_clipboard_read_text(uint8_t **out_ptr, size_t *out_len) {
    @autoreleasepool {
        if (out_ptr) *out_ptr = NULL;
        if (out_len) *out_len = 0;
        NSPasteboard *pb = [NSPasteboard generalPasteboard];
        NSString *str = [pb stringForType:NSPasteboardTypeString];
        if (!str) return false;
        if (out_ptr) *out_ptr = dup_utf8_bytes(str, out_len);
        return true;
    }
}

int64_t snaplex_mac_clipboard_change_count(void) {
    return (int64_t)[[NSPasteboard generalPasteboard] changeCount];
}

bool snaplex_mac_clipboard_write_image(
    const uint8_t *png_ptr,
    size_t png_len,
    uint32_t width,
    uint32_t height,
    double dpi_scale
) {
    @autoreleasepool {
        if (!png_ptr || png_len == 0) return false;
        NSData *png_data = [NSData dataWithBytes:png_ptr length:png_len];
        NSBitmapImageRep *rep = [NSBitmapImageRep imageRepWithData:png_data];
        double scale = (dpi_scale > 0.1) ? dpi_scale : 1.0;

        NSPasteboard *pb = [NSPasteboard generalPasteboard];
        [pb clearContents];

        NSMutableArray<NSPasteboardType> *types = [NSMutableArray arrayWithObject:NSPasteboardTypePNG];
        NSData *tiff_data = nil;
        if (rep) {
            rep.size = NSMakeSize((double)width / scale, (double)height / scale);
            tiff_data = [rep TIFFRepresentation];
            if (tiff_data) {
                [types addObject:NSPasteboardTypeTIFF];
            }
        }
        [pb declareTypes:types owner:nil];
        bool ok = [pb setData:png_data forType:NSPasteboardTypePNG];
        if (tiff_data) {
            [pb setData:tiff_data forType:NSPasteboardTypeTIFF];
        }
        return ok;
    }
}

bool snaplex_mac_clipboard_read_image(
    uint8_t **out_png_ptr,
    size_t *out_png_len,
    bool *out_has_tiff
) {
    @autoreleasepool {
        if (out_png_ptr) *out_png_ptr = NULL;
        if (out_png_len) *out_png_len = 0;
        if (out_has_tiff) *out_has_tiff = false;

        NSPasteboard *pb = [NSPasteboard generalPasteboard];
        NSData *png = [pb dataForType:NSPasteboardTypePNG];
        NSData *tiff = [pb dataForType:NSPasteboardTypeTIFF];
        if (out_has_tiff) *out_has_tiff = (tiff != nil && tiff.length > 0);
        if (png && png.length > 0) {
            if (out_png_ptr) *out_png_ptr = dup_data_bytes(png, out_png_len);
            return true;
        }
        return (tiff != nil && tiff.length > 0);
    }
}

static bool is_delayed_render_frontmost_for_pasteboard(void) {
    NSRunningApplication *app = NSWorkspace.sharedWorkspace.frontmostApplication;
    if (!app) return false;
    NSString *bid = app.bundleIdentifier.lowercaseString ?: @"";
    return [bid isEqualToString:@"com.microsoft.excel"]
        || [bid containsString:@"adobe.photoshop"]
        || [bid containsString:@"adobe.illustrator"]
        || [bid containsString:@"adobe.aftereffects"]
        || [bid containsString:@"adobe.premierepro"];
}

SnaplexMacClipSnapshot *snaplex_mac_clipboard_backup_whitelist(size_t max_bytes) {
    @autoreleasepool {
        SnaplexMacClipSnapshot *snap = (SnaplexMacClipSnapshot *)calloc(1, sizeof(SnaplexMacClipSnapshot));
        if (!snap) return NULL;
        if (is_delayed_render_frontmost_for_pasteboard()) {
            snap->skipped_delayed_render = true;
            return snap;
        }

        NSArray<NSString *> *whitelist = @[
            @"public.utf8-plain-text",
            @"public.html",
            @"public.rtf",
            @"public.png",
            @"public.tiff",
            @"public.file-url",
        ];

        NSPasteboard *pb = [NSPasteboard generalPasteboard];
        NSArray<NSPasteboardItem *> *items = pb.pasteboardItems;
        if (!items || items.count == 0) {
            return snap;
        }

        size_t cap = 0;
        SnaplexMacClipEntry *entries = NULL;

        for (size_t item_idx = 0; item_idx < (size_t)items.count; item_idx++) {
            NSPasteboardItem *item = items[item_idx];
            NSArray<NSPasteboardType> *available = item.types;
            if (!available || available.count == 0) continue;

            for (NSString *uti in whitelist) {
                if (![available containsObject:uti]) continue;
                NSData *data = [item dataForType:uti];
                if (!data || data.length == 0) continue;
                if (snap->total_bytes + data.length > max_bytes) {
                    continue;
                }
                if (snap->count >= cap) {
                    size_t next_cap = (cap == 0) ? 8 : (cap * 2);
                    SnaplexMacClipEntry *grown = (SnaplexMacClipEntry *)realloc(
                        entries,
                        next_cap * sizeof(SnaplexMacClipEntry)
                    );
                    if (!grown) {
                        continue;
                    }
                    entries = grown;
                    cap = next_cap;
                }
                uint8_t *bytes = dup_data_bytes(data, NULL);
                char *uti_copy = strdup(uti.UTF8String);
                if (!bytes || !uti_copy) {
                    free(bytes);
                    free(uti_copy);
                    continue;
                }
                SnaplexMacClipEntry *e = &entries[snap->count++];
                e->item_index = item_idx;
                e->uti = uti_copy;
                e->bytes = bytes;
                e->len = data.length;
                snap->total_bytes += data.length;
            }
        }
        snap->entries = entries;
        return snap;
    }
}

bool snaplex_mac_clipboard_restore_with_transient(const SnaplexMacClipSnapshot *snap) {
    @autoreleasepool {
        if (!snap) return false;
        if (snap->count == 0 && snap->skipped_delayed_render) {
            return true;
        }
        NSPasteboard *pb = [NSPasteboard generalPasteboard];
        [pb clearContents];

        if (snap->count == 0) {
            // Originally empty clipboard: leave it clean without injecting transient marker types.
            return true;
        }

        // Group entries by item_index into NSPasteboardItem objects to preserve multi-file copies.
        NSMutableArray<NSPasteboardItem *> *pbItems = [NSMutableArray array];
        NSMutableDictionary<NSNumber *, NSPasteboardItem *> *byIndex = [NSMutableDictionary dictionary];
        for (size_t i = 0; i < snap->count; i++) {
            const SnaplexMacClipEntry *e = &snap->entries[i];
            NSString *uti = [NSString stringWithUTF8String:e->uti];
            if (!uti) continue;
            NSNumber *key = @(e->item_index);
            NSPasteboardItem *item = byIndex[key];
            if (!item) {
                item = [[NSPasteboardItem alloc] init];
                byIndex[key] = item;
                [pbItems addObject:item];
            }
            NSData *data = [NSData dataWithBytes:e->bytes length:e->len];
            [item setData:data forType:uti];
        }
        if (pbItems.count == 0) {
            return true;
        }
        // Standard macOS clipboard manager exclusion markers on the first item.
        NSData *empty = [NSData data];
        NSPasteboardItem *first = pbItems.firstObject;
        [first setData:empty forType:@"org.nspasteboard.TransientType"];
        [first setData:empty forType:@"org.nspasteboard.AutoGeneratedType"];
        [first setData:empty forType:@"org.nspasteboard.ConcealedType"];
        return [pb writeObjects:pbItems];
    }
}

void snaplex_mac_clipboard_free_snapshot(SnaplexMacClipSnapshot *snap) {
    if (!snap) return;
    if (snap->entries) {
        for (size_t i = 0; i < snap->count; i++) {
            free(snap->entries[i].uti);
            free(snap->entries[i].bytes);
        }
        free(snap->entries);
    }
    free(snap);
}

// ---- Foreground App, AX Selection & Global Input ----
bool snaplex_mac_get_foreground_app(
    uint32_t *out_pid,
    char *out_name,
    size_t name_len,
    char *out_bundle_id,
    size_t bundle_len,
    char *out_title,
    size_t title_len
) {
    @autoreleasepool {
        NSRunningApplication *app = NSWorkspace.sharedWorkspace.frontmostApplication;
        if (!app) return false;
        pid_t pid = app.processIdentifier;
        if (out_pid) *out_pid = (uint32_t)pid;
        copy_cstr(out_name, name_len, app.localizedName ?: @"");
        copy_cstr(out_bundle_id, bundle_len, app.bundleIdentifier ?: @"");

        if (out_title && title_len > 0) {
            out_title[0] = '\0';
            if (AXIsProcessTrusted()) {
                AXUIElementRef ax_app = AXUIElementCreateApplication(pid);
                if (ax_app) {
                    CFTypeRef win = NULL;
                    if (AXUIElementCopyAttributeValue(ax_app, kAXFocusedWindowAttribute, &win) == kAXErrorSuccess && win) {
                        CFTypeRef title = NULL;
                        if (AXUIElementCopyAttributeValue((AXUIElementRef)win, kAXTitleAttribute, &title) == kAXErrorSuccess && title) {
                            if (CFGetTypeID(title) == CFStringGetTypeID()) {
                                copy_cstr(out_title, title_len, (__bridge NSString *)title);
                            }
                            CFRelease(title);
                        }
                        CFRelease(win);
                    }
                    CFRelease(ax_app);
                }
            }
        }
        return true;
    }
}

bool snaplex_mac_is_point_in_self_process(double x, double y) {
    @autoreleasepool {
        pid_t self_pid = getpid();
        CFArrayRef list = CGWindowListCopyWindowInfo(
            kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
            kCGNullWindowID
        );
        if (!list) return false;
        NSArray *windows = (__bridge_transfer NSArray *)list;
        CGPoint pt = CGPointMake(x, y);
        for (NSDictionary *info in windows) {
            NSNumber *layer = info[(NSString *)kCGWindowLayer];
            // Skip desktop/menu/system backdrop layers below normal windows
            if (layer && layer.intValue < 0) continue;
            NSDictionary *boundsDict = info[(NSString *)kCGWindowBounds];
            CGRect bounds = CGRectZero;
            if (!boundsDict || !CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)boundsDict, &bounds)) {
                continue;
            }
            if (!CGRectContainsPoint(bounds, pt)) continue;
            NSNumber *alpha = info[(NSString *)kCGWindowAlpha];
            if (alpha && alpha.doubleValue <= 0.01) continue;
            NSNumber *ownerPid = info[(NSString *)kCGWindowOwnerPID];
            if (ownerPid && ownerPid.intValue == self_pid) {
                return true;
            }
            // Skip non-interactive system overlay layers (e.g. recording indicator, translucent status overlays)
            if (layer && layer.intValue > 0) {
                NSString *ownerName = info[(NSString *)kCGWindowOwnerName];
                if ([ownerName isEqualToString:@"Window Server"] ||
                    [ownerName isEqualToString:@"Control Center"] ||
                    [ownerName isEqualToString:@"SystemUIServer"] ||
                    [ownerName isEqualToString:@"Notification Center"]) {
                    continue;
                }
            }
            return false;
        }
        return false;
    }
}

bool snaplex_mac_is_fullscreen_dnd(void) {
    CGDirectDisplayID displays[16];
    uint32_t count = 0;
    if (CGGetActiveDisplayList(16, displays, &count) != kCGErrorSuccess || count == 0) {
        return false;
    }
    CGRect bounds_list[16];
    for (uint32_t i = 0; i < count; i++) {
        if (CGDisplayIsCaptured(displays[i])) {
            return true;
        }
        bounds_list[i] = CGDisplayBounds(displays[i]);
    }
    @autoreleasepool {
        NSRunningApplication *front = NSWorkspace.sharedWorkspace.frontmostApplication;
        if (!front) return false;
        pid_t front_pid = front.processIdentifier;
        pid_t self_pid = getpid();
        if (front_pid == self_pid) return false;

        CFArrayRef list = CGWindowListCopyWindowInfo(
            kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
            kCGNullWindowID
        );
        if (!list) return false;
        NSArray *windows = (__bridge_transfer NSArray *)list;
        for (NSDictionary *info in windows) {
            NSNumber *ownerPid = info[(NSString *)kCGWindowOwnerPID];
            if (!ownerPid || ownerPid.intValue != front_pid) continue;
            NSNumber *layer = info[(NSString *)kCGWindowLayer];
            // Only treat elevated-layer fullscreen windows (e.g. Keynote/PowerPoint presentations,
            // exclusive fullscreen overlays) as DND; leave normal layer==0 Spaces fullscreen apps alone.
            if (!layer || layer.intValue <= kCGNormalWindowLevel) continue;
            NSDictionary *boundsDict = info[(NSString *)kCGWindowBounds];
            CGRect wb = CGRectZero;
            if (!boundsDict || !CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)boundsDict, &wb)) {
                continue;
            }
            NSNumber *alpha = info[(NSString *)kCGWindowAlpha];
            if (alpha && alpha.doubleValue <= 0.01) continue;
            for (uint32_t i = 0; i < count; i++) {
                CGRect db = bounds_list[i];
                if (db.size.width <= 0 || db.size.height <= 0) continue;
                if (wb.size.width >= db.size.width * 0.98 && wb.size.height >= db.size.height * 0.98) {
                    CGRect inter = CGRectIntersection(wb, db);
                    if (!CGRectIsEmpty(inter) &&
                        inter.size.width >= db.size.width * 0.98 &&
                        inter.size.height >= db.size.height * 0.98) {
                        return true;
                    }
                }
            }
        }
    }
    return false;
}

bool snaplex_mac_is_non_text_chrome_hit(double x, double y) {
    @autoreleasepool {
        if (!AXIsProcessTrusted()) return false;
        AXUIElementRef sys = AXUIElementCreateSystemWide();
        if (!sys) return false;
        AXUIElementRef el = NULL;
        AXError err = AXUIElementCopyElementAtPosition(sys, (float)x, (float)y, &el);
        CFRelease(sys);
        if (err != kAXErrorSuccess || !el) return false;

        bool is_chrome = false;
        CFTypeRef role = NULL;
        if (AXUIElementCopyAttributeValue(el, kAXRoleAttribute, &role) == kAXErrorSuccess && role) {
            if (CFGetTypeID(role) == CFStringGetTypeID()) {
                NSString *r = (__bridge NSString *)role;
                static NSSet<NSString *> *chromeRoles = nil;
                static dispatch_once_t onceToken;
                dispatch_once(&onceToken, ^{
                    chromeRoles = [NSSet setWithArray:@[
                        @"AXTitleBar",
                        @"AXCloseButton",
                        @"AXMinimizeButton",
                        @"AXZoomButton",
                        @"AXFullScreenButton",
                        @"AXScrollBar",
                        @"AXValueIndicator",
                        @"AXToolbar",
                        @"AXSplitter",
                        @"AXMenuBar",
                        @"AXMenuBarItem",
                        @"AXTabGroup",
                    ]];
                });
                is_chrome = [chromeRoles containsObject:r];
            }
            CFRelease(role);
        }
        CFRelease(el);
        return is_chrome;
    }
}

static bool ax_is_password_element(AXUIElementRef el) {
    CFTypeRef subrole = NULL;
    if (AXUIElementCopyAttributeValue(el, kAXSubroleAttribute, &subrole) == kAXErrorSuccess && subrole) {
        bool is_pwd = (CFGetTypeID(subrole) == CFStringGetTypeID()) &&
            [(__bridge NSString *)subrole isEqualToString:@"AXSecureTextField"];
        CFRelease(subrole);
        if (is_pwd) return true;
    }
    CFTypeRef role = NULL;
    if (AXUIElementCopyAttributeValue(el, kAXRoleAttribute, &role) == kAXErrorSuccess && role) {
        bool is_pwd = (CFGetTypeID(role) == CFStringGetTypeID()) &&
            [(__bridge NSString *)role isEqualToString:@"AXSecureTextField"];
        CFRelease(role);
        if (is_pwd) return true;
    }
    return false;
}

static void extract_from_ax_element(
    AXUIElementRef el,
    int *out_status,
    uint8_t **out_text_ptr,
    size_t *out_text_len,
    uint8_t **out_para_ptr,
    size_t *out_para_len
) {
    if (!el) return;
    if (ax_is_password_element(el)) {
        *out_status = 2; // PasswordBlocked
        return;
    }

    CFTypeRef sel_val = NULL;
    if (AXUIElementCopyAttributeValue(el, kAXSelectedTextAttribute, &sel_val) != kAXErrorSuccess || !sel_val) {
        return;
    }
    if (CFGetTypeID(sel_val) != CFStringGetTypeID()) {
        CFRelease(sel_val);
        return;
    }
    NSString *sel_str = (__bridge NSString *)sel_val;
    NSString *trimmed = [sel_str stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
    if (trimmed.length == 0) {
        CFRelease(sel_val);
        return;
    }

    *out_text_ptr = dup_utf8_bytes(sel_str, out_text_len);
    *out_status = 1; // Found

    // Best-effort enclosing paragraph/window for sentence extraction
    CFTypeRef full_val = NULL;
    if (AXUIElementCopyAttributeValue(el, kAXValueAttribute, &full_val) == kAXErrorSuccess && full_val) {
        if (CFGetTypeID(full_val) == CFStringGetTypeID()) {
            NSString *full_str = (__bridge NSString *)full_val;
            NSUInteger total_len = full_str.length;
            if (total_len > 0 && total_len <= 100000) {
                NSRange slice = NSMakeRange(0, MIN(total_len, (NSUInteger)2048));
                CFTypeRef range_ref = NULL;
                if (AXUIElementCopyAttributeValue(el, kAXSelectedTextRangeAttribute, &range_ref) == kAXErrorSuccess && range_ref) {
                    CFRange cr = CFRangeMake(0, 0);
                    if (AXValueGetValue((AXValueRef)range_ref, kAXValueCFRangeType, &cr) && cr.location >= 0) {
                        NSUInteger start = (cr.location > 1024) ? (NSUInteger)(cr.location - 1024) : 0;
                        NSUInteger end_req = (NSUInteger)cr.location + (NSUInteger)MAX(cr.length, 0) + 1024;
                        NSUInteger end = MIN(total_len, end_req);
                        if (end > start) {
                            slice = NSMakeRange(start, end - start);
                        }
                    }
                    CFRelease(range_ref);
                } else {
                    NSRange hit = [full_str rangeOfString:sel_str];
                    if (hit.location != NSNotFound) {
                        NSUInteger start = (hit.location > 1024) ? hit.location - 1024 : 0;
                        NSUInteger end = MIN(total_len, hit.location + hit.length + 1024);
                        slice = NSMakeRange(start, end - start);
                    }
                }
                slice = [full_str rangeOfComposedCharacterSequencesForRange:slice];
                NSString *para = [full_str substringWithRange:slice];
                *out_para_ptr = dup_utf8_bytes(para, out_para_len);
            }
        }
        CFRelease(full_val);
    }

    CFRelease(sel_val);
}

void snaplex_mac_extract_ax_selection(
    double cursor_x,
    double cursor_y,
    bool has_cursor,
    int *out_status,
    uint8_t **out_text_ptr,
    size_t *out_text_len,
    uint8_t **out_para_ptr,
    size_t *out_para_len
) {
    @autoreleasepool {
        *out_status = 0; // Empty
        *out_text_ptr = NULL;
        *out_text_len = 0;
        *out_para_ptr = NULL;
        *out_para_len = 0;

        if (!AXIsProcessTrusted()) {
            *out_status = 3; // Unavailable
            return;
        }

        AXUIElementRef sys = AXUIElementCreateSystemWide();
        if (!sys) {
            *out_status = 3;
            return;
        }
        AXUIElementSetMessagingTimeout(sys, 0.08f);

        CFTypeRef focused = NULL;
        if (AXUIElementCopyAttributeValue(sys, kAXFocusedUIElementAttribute, &focused) == kAXErrorSuccess && focused) {
            AXUIElementSetMessagingTimeout((AXUIElementRef)focused, 0.08f);
            extract_from_ax_element((AXUIElementRef)focused, out_status, out_text_ptr, out_text_len, out_para_ptr, out_para_len);
            CFRelease(focused);
            if (*out_status != 0) {
                CFRelease(sys);
                return;
            }
        }

        NSRunningApplication *front = NSWorkspace.sharedWorkspace.frontmostApplication;
        if (front) {
            pid_t front_pid = front.processIdentifier;
            AXUIElementRef app_el = AXUIElementCreateApplication(front_pid);
            if (app_el) {
                AXUIElementSetMessagingTimeout(app_el, 0.08f);
                // Enable manual accessibility tree once per PID for Chromium/Electron apps.
                static os_unfair_lock ax_pid_lock = OS_UNFAIR_LOCK_INIT;
                static NSMutableSet<NSNumber *> *ax_enabled_pids = nil;
                BOOL should_enable_manual = NO;
                os_unfair_lock_lock(&ax_pid_lock);
                if (!ax_enabled_pids) {
                    ax_enabled_pids = [NSMutableSet setWithCapacity:64];
                }
                if (ax_enabled_pids.count >= 64) {
                    [ax_enabled_pids removeAllObjects];
                }
                NSNumber *pid_num = @(front_pid);
                if (![ax_enabled_pids containsObject:pid_num]) {
                    [ax_enabled_pids addObject:pid_num];
                    should_enable_manual = YES;
                }
                os_unfair_lock_unlock(&ax_pid_lock);
                if (should_enable_manual) {
                    AXUIElementSetAttributeValue(app_el, CFSTR("AXManualAccessibility"), kCFBooleanTrue);
                }

                CFTypeRef app_focused = NULL;
                if (AXUIElementCopyAttributeValue(app_el, kAXFocusedUIElementAttribute, &app_focused) == kAXErrorSuccess && app_focused) {
                    AXUIElementSetMessagingTimeout((AXUIElementRef)app_focused, 0.08f);
                    extract_from_ax_element((AXUIElementRef)app_focused, out_status, out_text_ptr, out_text_len, out_para_ptr, out_para_len);
                    CFRelease(app_focused);
                }
                CFRelease(app_el);
                if (*out_status != 0) {
                    CFRelease(sys);
                    return;
                }
            }
        }

        if (has_cursor) {
            AXUIElementRef at_pt = NULL;
            if (AXUIElementCopyElementAtPosition(sys, (float)cursor_x, (float)cursor_y, &at_pt) == kAXErrorSuccess && at_pt) {
                AXUIElementSetMessagingTimeout(at_pt, 0.08f);
                extract_from_ax_element(at_pt, out_status, out_text_ptr, out_text_len, out_para_ptr, out_para_len);
                CFRelease(at_pt);
            }
        }

        CFRelease(sys);
    }
}

uint64_t snaplex_mac_modifier_flags(void) {
    return (uint64_t)CGEventSourceFlagsState(kCGEventSourceStateHIDSystemState);
}

bool snaplex_mac_send_cmd_c(void) {
    CGEventSourceRef src = CGEventSourceCreate(kCGEventSourceStatePrivate);
    if (!src) return false;
    // Virtual keycode 8 = kVK_ANSI_C
    CGEventRef down = CGEventCreateKeyboardEvent(src, (CGKeyCode)8, true);
    CGEventRef up = CGEventCreateKeyboardEvent(src, (CGKeyCode)8, false);
    if (!down || !up) {
        if (down) CFRelease(down);
        if (up) CFRelease(up);
        CFRelease(src);
        return false;
    }
    CGEventSetFlags(down, kCGEventFlagMaskCommand);
    CGEventSetFlags(up, kCGEventFlagMaskCommand);
    CGEventPost(kCGHIDEventTap, down);
    usleep(8000);
    CGEventPost(kCGHIDEventTap, up);
    CFRelease(down);
    CFRelease(up);
    CFRelease(src);
    return true;
}

uint64_t snaplex_mac_double_click_interval_ms(void) {
    double secs = [NSEvent doubleClickInterval];
    uint64_t ms = (uint64_t)(secs * 1000.0);
    return ms < 250 ? 250 : ms;
}

bool snaplex_mac_is_key_down(uint16_t keycode) {
    return CGEventSourceKeyState(kCGEventSourceStateCombinedSessionState, (CGKeyCode)keycode);
}

typedef struct {
    SnaplexMacEventCallback cb;
    void *ctx;
    CFMachPortRef tap;
} EventTapCtx;

static CGEventRef event_tap_callback(
    CGEventTapProxy proxy,
    CGEventType type,
    CGEventRef event,
    void *user_info
) {
    EventTapCtx *t = (EventTapCtx *)user_info;
    if (!t) return event;

    if (type == kCGEventTapDisabledByTimeout || type == kCGEventTapDisabledByUserInput) {
        if (t->tap) {
            CGEventTapEnable(t->tap, true);
        }
        return event;
    }

    int kind = 0;
    switch (type) {
        case kCGEventLeftMouseDown: kind = 1; break;
        case kCGEventLeftMouseUp: kind = 2; break;
        case kCGEventRightMouseDown: kind = 3; break;
        case kCGEventOtherMouseDown: kind = 4; break;
        case kCGEventScrollWheel: kind = 5; break;
        default: break;
    }
    if (kind != 0 && t->cb) {
        CGPoint loc = CGEventGetLocation(event);
        t->cb(t->ctx, kind, loc.x, loc.y);
    }
    return event;
}

struct SnaplexMacEventTapHandle {
    os_unfair_lock lock;
    CFRunLoopRef runloop;
    bool stop_requested;
};

SnaplexMacEventTapHandle *snaplex_mac_event_tap_handle_create(void) {
    SnaplexMacEventTapHandle *h = (SnaplexMacEventTapHandle *)calloc(1, sizeof(SnaplexMacEventTapHandle));
    if (!h) return NULL;
    h->lock = OS_UNFAIR_LOCK_INIT;
    h->runloop = NULL;
    h->stop_requested = false;
    return h;
}

void snaplex_mac_event_tap_handle_destroy(SnaplexMacEventTapHandle *handle) {
    if (!handle) return;
    CFRunLoopRef rl = NULL;
    os_unfair_lock_lock(&handle->lock);
    handle->stop_requested = true;
    rl = handle->runloop;
    handle->runloop = NULL;
    os_unfair_lock_unlock(&handle->lock);
    if (rl) {
        CFRunLoopStop(rl);
        CFRelease(rl);
    }
    free(handle);
}

void snaplex_mac_event_tap_run(
    SnaplexMacEventTapHandle *handle,
    SnaplexMacEventCallback cb,
    void *ctx,
    SnaplexMacReadyCallback ready_cb
) {
    @autoreleasepool {
        if (!handle) {
            if (ready_cb) ready_cb(ctx, false);
            return;
        }
        os_unfair_lock_lock(&handle->lock);
        if (handle->stop_requested) {
            os_unfair_lock_unlock(&handle->lock);
            if (ready_cb) ready_cb(ctx, false);
            return;
        }
        os_unfair_lock_unlock(&handle->lock);

        EventTapCtx tap_ctx;
        tap_ctx.cb = cb;
        tap_ctx.ctx = ctx;
        tap_ctx.tap = NULL;

        CGEventMask mask =
            CGEventMaskBit(kCGEventLeftMouseDown) |
            CGEventMaskBit(kCGEventLeftMouseUp) |
            CGEventMaskBit(kCGEventRightMouseDown) |
            CGEventMaskBit(kCGEventOtherMouseDown) |
            CGEventMaskBit(kCGEventScrollWheel);

        CFMachPortRef tap = CGEventTapCreate(
            kCGHIDEventTap,
            kCGHeadInsertEventTap,
            kCGEventTapOptionListenOnly,
            mask,
            event_tap_callback,
            &tap_ctx
        );
        if (!tap) {
            if (ready_cb) ready_cb(ctx, false);
            return;
        }
        tap_ctx.tap = tap;

        CFRunLoopSourceRef source = CFMachPortCreateRunLoopSource(kCFAllocatorDefault, tap, 0);
        if (!source) {
            CFRelease(tap);
            if (ready_cb) ready_cb(ctx, false);
            return;
        }

        CFRunLoopRef rl = CFRunLoopGetCurrent();
        os_unfair_lock_lock(&handle->lock);
        if (handle->stop_requested) {
            os_unfair_lock_unlock(&handle->lock);
            CFRelease(source);
            CFRelease(tap);
            if (ready_cb) ready_cb(ctx, false);
            return;
        }
        handle->runloop = (CFRunLoopRef)CFRetain(rl);
        os_unfair_lock_unlock(&handle->lock);

        CFRunLoopAddSource(rl, source, kCFRunLoopCommonModes);
        CGEventTapEnable(tap, true);

        if (ready_cb) ready_cb(ctx, true);

        for (;;) {
            os_unfair_lock_lock(&handle->lock);
            bool stop = handle->stop_requested;
            os_unfair_lock_unlock(&handle->lock);
            if (stop) break;
            CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.25, false);
        }

        CGEventTapEnable(tap, false);
        CFRunLoopRemoveSource(rl, source, kCFRunLoopCommonModes);
        CFRelease(source);
        CFRelease(tap);

        CFRunLoopRef old_rl = NULL;
        os_unfair_lock_lock(&handle->lock);
        old_rl = handle->runloop;
        handle->runloop = NULL;
        os_unfair_lock_unlock(&handle->lock);
        if (old_rl) {
            CFRelease(old_rl);
        }
    }
}

void snaplex_mac_event_tap_stop(SnaplexMacEventTapHandle *handle) {
    if (!handle) return;
    CFRunLoopRef rl = NULL;
    os_unfair_lock_lock(&handle->lock);
    handle->stop_requested = true;
    if (handle->runloop) {
        rl = (CFRunLoopRef)CFRetain(handle->runloop);
    }
    os_unfair_lock_unlock(&handle->lock);
    if (rl) {
        CFRunLoopStop(rl);
        CFRelease(rl);
    }
}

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
) {
    @autoreleasepool {
        if (out_json_ptr) *out_json_ptr = NULL;
        if (out_json_len) *out_json_len = 0;

        size_t expected = (size_t)width * (size_t)height * 4;
        if (width == 0 || height == 0 || !bgra_ptr || bgra_len < expected) {
            copy_cstr(err_buf, err_len, @"无效的 OCR 图像缓冲区");
            return false;
        }

        CGDataProviderRef provider = CGDataProviderCreateWithData(NULL, bgra_ptr, expected, NULL);
        if (!provider) {
            copy_cstr(err_buf, err_len, @"创建 CGDataProvider 失败");
            return false;
        }
        CGColorSpaceRef cs = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        if (!cs) cs = CGColorSpaceCreateDeviceRGB();
        CGBitmapInfo info = (CGBitmapInfo)kCGBitmapByteOrder32Little | (CGBitmapInfo)kCGImageAlphaPremultipliedFirst;
        CGImageRef img = CGImageCreate(
            width,
            height,
            8,
            32,
            (size_t)width * 4,
            cs,
            info,
            provider,
            NULL,
            false,
            kCGRenderingIntentDefault
        );
        CGColorSpaceRelease(cs);
        CGDataProviderRelease(provider);

        if (!img) {
            copy_cstr(err_buf, err_len, @"创建 CGImage 失败");
            return false;
        }

        VNRecognizeTextRequest *req = [[VNRecognizeTextRequest alloc] init];
        req.recognitionLevel = VNRequestTextRecognitionLevelAccurate;
        req.usesLanguageCorrection = YES;
        if (@available(macOS 13.0, *)) {
            req.automaticallyDetectsLanguage = YES;
        }
        req.recognitionLanguages = @[@"zh-Hans", @"en-US", @"zh-Hant", @"ja-JP", @"ko-KR"];

        NSError *err = nil;
        VNImageRequestHandler *handler = [[VNImageRequestHandler alloc] initWithCGImage:img options:@{}];
        BOOL ok = [handler performRequests:@[req] error:&err];
        CGImageRelease(img);

        if (!ok) {
            copy_cstr(err_buf, err_len, err ? err.localizedDescription : @"Apple Vision OCR 执行失败");
            return false;
        }

        NSMutableArray<NSDictionary *> *items = [NSMutableArray array];
        for (VNRecognizedTextObservation *obs in req.results) {
            VNRecognizedText *top = [obs topCandidates:1].firstObject;
            if (!top || top.string.length == 0) continue;
            CGRect bb = obs.boundingBox;
            // Vision uses normalized bottom-left coordinates; convert to top-left pixel coordinates.
            int left = (int)llround(bb.origin.x * (double)width);
            int right = (int)llround((bb.origin.x + bb.size.width) * (double)width);
            int top_px = (int)llround((1.0 - (bb.origin.y + bb.size.height)) * (double)height);
            int bottom = (int)llround((1.0 - bb.origin.y) * (double)height);
            [items addObject:@{
                @"text": top.string,
                @"score": @(top.confidence),
                @"left": @(left),
                @"top": @(top_px),
                @"right": @(right),
                @"bottom": @(bottom),
            }];
        }

        NSError *json_err = nil;
        NSData *json_data = [NSJSONSerialization dataWithJSONObject:items options:0 error:&json_err];
        if (!json_data) {
            copy_cstr(err_buf, err_len, json_err ? json_err.localizedDescription : @"序列化 OCR 结果失败");
            return false;
        }

        if (out_json_ptr) *out_json_ptr = dup_data_bytes(json_data, out_json_len);
        return true;
    }
}

// ---- Keychain, Crypto, Proxy, Theme, Memory ----
int32_t snaplex_mac_keychain_get_or_create_master_key(
    const char *service,
    const char *account,
    uint8_t out_key[32]
) {
    @autoreleasepool {
        if (!service || !account || !out_key) return errSecParam;
        NSString *svc = [NSString stringWithUTF8String:service];
        NSString *acc = [NSString stringWithUTF8String:account];

        NSDictionary *query = @{
            (__bridge id)kSecClass: (__bridge id)kSecClassGenericPassword,
            (__bridge id)kSecAttrService: svc,
            (__bridge id)kSecAttrAccount: acc,
            (__bridge id)kSecReturnData: @YES,
            (__bridge id)kSecMatchLimit: (__bridge id)kSecMatchLimitOne,
        };
        CFTypeRef result = NULL;
        OSStatus status = SecItemCopyMatching((__bridge CFDictionaryRef)query, &result);
        if (status == errSecSuccess && result) {
            NSData *data = (__bridge_transfer NSData *)result;
            if (data.length == 32) {
                memcpy(out_key, data.bytes, 32);
                return errSecSuccess;
            }
            return errSecDecode;
        }
        if (status != errSecItemNotFound) {
            return (int32_t)status;
        }

        uint8_t new_key[32];
        if (SecRandomCopyBytes(kSecRandomDefault, 32, new_key) != errSecSuccess) {
            return errSecAllocate;
        }
        NSData *key_data = [NSData dataWithBytes:new_key length:32];
        NSDictionary *add_query = @{
            (__bridge id)kSecClass: (__bridge id)kSecClassGenericPassword,
            (__bridge id)kSecAttrService: svc,
            (__bridge id)kSecAttrAccount: acc,
            (__bridge id)kSecValueData: key_data,
            (__bridge id)kSecAttrAccessible: (__bridge id)kSecAttrAccessibleAfterFirstUnlock,
        };
        OSStatus add_status = SecItemAdd((__bridge CFDictionaryRef)add_query, NULL);
        if (add_status == errSecSuccess) {
            memcpy(out_key, new_key, 32);
            memset_s(new_key, sizeof(new_key), 0, sizeof(new_key));
            return errSecSuccess;
        }
        memset_s(new_key, sizeof(new_key), 0, sizeof(new_key));
        if (add_status == errSecDuplicateItem) {
            CFTypeRef retry_result = NULL;
            OSStatus retry_status = SecItemCopyMatching((__bridge CFDictionaryRef)query, &retry_result);
            if (retry_status == errSecSuccess && retry_result) {
                NSData *data = (__bridge_transfer NSData *)retry_result;
                if (data.length == 32) {
                    memcpy(out_key, data.bytes, 32);
                    return errSecSuccess;
                }
                return errSecDecode;
            }
            return (int32_t)retry_status;
        }
        return (int32_t)add_status;
    }
}

static bool aes256_ctr_crypt(
    const uint8_t key[32],
    const uint8_t iv[16],
    const uint8_t *in_buf,
    size_t len,
    uint8_t *out_buf
) {
    CCCryptorRef cryptor = NULL;
    CCCryptorStatus st = CCCryptorCreateWithMode(
        kCCEncrypt,
        kCCModeCTR,
        kCCAlgorithmAES,
        ccNoPadding,
        iv,
        key,
        32,
        NULL,
        0,
        0,
        kCCModeOptionCTR_BE,
        &cryptor
    );
    if (st != kCCSuccess || !cryptor) return false;
    size_t moved = 0;
    st = CCCryptorUpdate(cryptor, in_buf, len, out_buf, len, &moved);
    CCCryptorRelease(cryptor);
    return (st == kCCSuccess && moved == len);
}

static void compute_hmac_sha256_parts(
    const uint8_t key[32],
    const uint8_t *p1,
    size_t l1,
    const uint8_t *p2,
    size_t l2,
    uint8_t out_mac[32]
) {
    CCHmacContext ctx;
    CCHmacInit(&ctx, kCCHmacAlgSHA256, key, 32);
    if (p1 && l1 > 0) CCHmacUpdate(&ctx, p1, l1);
    if (p2 && l2 > 0) CCHmacUpdate(&ctx, p2, l2);
    CCHmacFinal(&ctx, out_mac);
}

static void derive_subkeys(const uint8_t master[32], uint8_t enc_key[32], uint8_t mac_key[32]) {
    const uint8_t enc_lbl[] = "snaplex-mac-enc-v1";
    const uint8_t mac_lbl[] = "snaplex-mac-auth-v1";
    CCHmac(kCCHmacAlgSHA256, master, 32, enc_lbl, sizeof(enc_lbl) - 1, enc_key);
    CCHmac(kCCHmacAlgSHA256, master, 32, mac_lbl, sizeof(mac_lbl) - 1, mac_key);
}

static const uint8_t MAGIC_SMK1[4] = { 'S', 'M', 'K', '1' };

bool snaplex_mac_aes256_ctr_hmac_encrypt(
    const uint8_t key[32],
    const uint8_t *plain,
    size_t plain_len,
    uint8_t **out_ptr,
    size_t *out_len
) {
    if (!key || !out_ptr || !out_len) return false;
    *out_ptr = NULL;
    *out_len = 0;

    if (plain_len > SIZE_MAX - 52) return false;
    size_t total = 4 + 16 + plain_len + 32;
    uint8_t *buf = (uint8_t *)malloc(total);
    if (!buf) return false;

    memcpy(buf, MAGIC_SMK1, 4);
    if (SecRandomCopyBytes(kSecRandomDefault, 16, buf + 4) != errSecSuccess) {
        free(buf);
        return false;
    }

    uint8_t enc_key[32], mac_key[32];
    derive_subkeys(key, enc_key, mac_key);

    bool ok = true;
    if (plain_len > 0) {
        ok = aes256_ctr_crypt(enc_key, buf + 4, plain, plain_len, buf + 20);
    }
    if (ok) {
        compute_hmac_sha256_parts(mac_key, buf, 20 + plain_len, NULL, 0, buf + 20 + plain_len);
    }
    memset_s(enc_key, sizeof(enc_key), 0, sizeof(enc_key));
    memset_s(mac_key, sizeof(mac_key), 0, sizeof(mac_key));

    if (!ok) {
        free(buf);
        return false;
    }
    *out_ptr = buf;
    *out_len = total;
    return true;
}

bool snaplex_mac_aes256_ctr_hmac_decrypt(
    const uint8_t key[32],
    const uint8_t *cipher,
    size_t cipher_len,
    uint8_t **out_ptr,
    size_t *out_len
) {
    if (!key || !cipher || !out_ptr || !out_len) return false;
    *out_ptr = NULL;
    *out_len = 0;
    if (cipher_len < 4 + 16 + 32) return false;
    if (memcmp(cipher, MAGIC_SMK1, 4) != 0) return false;

    size_t body_len = cipher_len - (4 + 16 + 32);
    uint8_t enc_key[32], mac_key[32];
    derive_subkeys(key, enc_key, mac_key);

    uint8_t expected_mac[32];
    compute_hmac_sha256_parts(mac_key, cipher, 20 + body_len, NULL, 0, expected_mac);
    const uint8_t *actual_mac = cipher + 20 + body_len;

    if (timingsafe_bcmp(expected_mac, actual_mac, 32) != 0) {
        memset_s(enc_key, sizeof(enc_key), 0, sizeof(enc_key));
        memset_s(mac_key, sizeof(mac_key), 0, sizeof(mac_key));
        return false;
    }

    uint8_t *plain = (uint8_t *)malloc(body_len > 0 ? body_len : 1);
    bool ok = true;
    if (plain && body_len > 0) {
        ok = aes256_ctr_crypt(enc_key, cipher + 4, cipher + 20, body_len, plain);
    } else if (!plain) {
        ok = false;
    }
    memset_s(enc_key, sizeof(enc_key), 0, sizeof(enc_key));
    memset_s(mac_key, sizeof(mac_key), 0, sizeof(mac_key));

    if (!ok) {
        free(plain);
        return false;
    }
    *out_ptr = plain;
    *out_len = body_len;
    return true;
}

bool snaplex_mac_system_prefers_dark(void) {
    @autoreleasepool {
        NSString *style = [[NSUserDefaults standardUserDefaults] stringForKey:@"AppleInterfaceStyle"];
        return style && [style caseInsensitiveCompare:@"Dark"] == NSOrderedSame;
    }
}

bool snaplex_mac_read_system_proxy(
    bool *out_enabled,
    char *out_server,
    size_t server_len,
    char *out_override,
    size_t override_len,
    char *out_pac,
    size_t pac_len
) {
    @autoreleasepool {
        if (out_enabled) *out_enabled = false;
        if (out_server && server_len > 0) out_server[0] = '\0';
        if (out_override && override_len > 0) out_override[0] = '\0';
        if (out_pac && pac_len > 0) out_pac[0] = '\0';

        CFDictionaryRef raw = SCDynamicStoreCopyProxies(NULL);
        if (!raw) return false;
        NSDictionary *dict = (__bridge_transfer NSDictionary *)raw;

        BOOL enabled = NO;
        NSMutableArray<NSString *> *servers = [NSMutableArray array];

        if ([dict[(__bridge id)kSCPropNetProxiesHTTPEnable] boolValue]) {
            enabled = YES;
            NSString *h = dict[(__bridge id)kSCPropNetProxiesHTTPProxy];
            NSNumber *p = dict[(__bridge id)kSCPropNetProxiesHTTPPort];
            if (h.length > 0 && p) {
                [servers addObject:[NSString stringWithFormat:@"http=%@:%@", h, p]];
            }
        }
        if ([dict[(__bridge id)kSCPropNetProxiesHTTPSEnable] boolValue]) {
            enabled = YES;
            NSString *h = dict[(__bridge id)kSCPropNetProxiesHTTPSProxy];
            NSNumber *p = dict[(__bridge id)kSCPropNetProxiesHTTPSPort];
            if (h.length > 0 && p) {
                [servers addObject:[NSString stringWithFormat:@"https=%@:%@", h, p]];
            }
        }
        if ([dict[(__bridge id)kSCPropNetProxiesSOCKSEnable] boolValue]) {
            enabled = YES;
            NSString *h = dict[(__bridge id)kSCPropNetProxiesSOCKSProxy];
            NSNumber *p = dict[(__bridge id)kSCPropNetProxiesSOCKSPort];
            if (h.length > 0 && p) {
                [servers addObject:[NSString stringWithFormat:@"socks=%@:%@", h, p]];
            }
        }
        if (out_enabled) *out_enabled = enabled;
        if (enabled && servers.count > 0) {
            copy_cstr(out_server, server_len, [servers componentsJoinedByString:@";"]);
        }

        NSArray *exceptions = dict[(__bridge id)kSCPropNetProxiesExceptionsList];
        if (enabled && [exceptions isKindOfClass:[NSArray class]] && exceptions.count > 0) {
            copy_cstr(out_override, override_len, [exceptions componentsJoinedByString:@","]);
        }

        if ([dict[(__bridge id)kSCPropNetProxiesProxyAutoConfigEnable] boolValue]) {
            NSString *pac = dict[(__bridge id)kSCPropNetProxiesProxyAutoConfigURLString];
            if (pac.length > 0) {
                copy_cstr(out_pac, pac_len, pac);
            }
        }
        return true;
    }
}

bool snaplex_mac_process_memory_stats(uint64_t *out_rss, uint64_t *out_footprint) {
    task_vm_info_data_t vm_info;
    mach_msg_type_number_t count = TASK_VM_INFO_COUNT;
    kern_return_t kr = task_info(mach_task_self(), TASK_VM_INFO, (task_info_t)&vm_info, &count);
    if (kr != KERN_SUCCESS) return false;
    if (out_rss) *out_rss = (uint64_t)vm_info.resident_size;
    if (out_footprint) *out_footprint = (uint64_t)vm_info.phys_footprint;
    return true;
}

bool snaplex_mac_random_bytes(uint8_t *buf, size_t len) {
    if (!buf || len == 0) return false;
    return SecRandomCopyBytes(kSecRandomDefault, len, buf) == errSecSuccess;
}

bool snaplex_mac_app_has_modal_or_panel_focus(void) {
    if (!appkit_main_loop_running()) return false;
    __block bool has_focus = false;
    run_on_main_sync_if_running(^{
        @autoreleasepool {
            if (!NSApp.isActive) return;
            if (NSApp.modalWindow != nil) {
                has_focus = true;
                return;
            }
            NSWindow *kw = NSApp.keyWindow;
            if (kw != nil && ([kw isKindOfClass:[NSPanel class]] || kw.sheetParent != nil)) {
                has_focus = true;
            }
        }
    });
    return has_focus;
}

void snaplex_mac_activate_app(void) {
    if (!appkit_main_loop_running()) return;
    dispatch_async(dispatch_get_main_queue(), ^{
        @autoreleasepool {
            [NSApp activateIgnoringOtherApps:YES];
        }
    });
}

static os_unfair_lock g_hk_cap_lock = OS_UNFAIR_LOCK_INIT;
static id g_hk_cap_monitor = nil;
static SnaplexMacHotkeyCaptureCallback g_hk_cap_cb = NULL;
static void *g_hk_cap_ctx = NULL;

static const char *mac_keycode_to_hotkey_name(unsigned short code, bool *out_is_fn) {
    if (out_is_fn) *out_is_fn = false;
    switch (code) {
        case 0x00: return "A";
        case 0x0B: return "B";
        case 0x08: return "C";
        case 0x02: return "D";
        case 0x0E: return "E";
        case 0x03: return "F";
        case 0x05: return "G";
        case 0x04: return "H";
        case 0x22: return "I";
        case 0x26: return "J";
        case 0x28: return "K";
        case 0x25: return "L";
        case 0x2E: return "M";
        case 0x2D: return "N";
        case 0x1F: return "O";
        case 0x23: return "P";
        case 0x0C: return "Q";
        case 0x0F: return "R";
        case 0x01: return "S";
        case 0x11: return "T";
        case 0x20: return "U";
        case 0x09: return "V";
        case 0x0D: return "W";
        case 0x07: return "X";
        case 0x10: return "Y";
        case 0x06: return "Z";
        case 0x1D: return "0";
        case 0x12: return "1";
        case 0x13: return "2";
        case 0x14: return "3";
        case 0x15: return "4";
        case 0x17: return "5";
        case 0x16: return "6";
        case 0x1A: return "7";
        case 0x1C: return "8";
        case 0x19: return "9";
        case 0x7A: if (out_is_fn) *out_is_fn = true; return "F1";
        case 0x78: if (out_is_fn) *out_is_fn = true; return "F2";
        case 0x63: if (out_is_fn) *out_is_fn = true; return "F3";
        case 0x76: if (out_is_fn) *out_is_fn = true; return "F4";
        case 0x60: if (out_is_fn) *out_is_fn = true; return "F5";
        case 0x61: if (out_is_fn) *out_is_fn = true; return "F6";
        case 0x62: if (out_is_fn) *out_is_fn = true; return "F7";
        case 0x64: if (out_is_fn) *out_is_fn = true; return "F8";
        case 0x65: if (out_is_fn) *out_is_fn = true; return "F9";
        case 0x6D: if (out_is_fn) *out_is_fn = true; return "F10";
        case 0x67: if (out_is_fn) *out_is_fn = true; return "F11";
        case 0x6F: if (out_is_fn) *out_is_fn = true; return "F12";
        case 0x69: if (out_is_fn) *out_is_fn = true; return "F13";
        case 0x6B: if (out_is_fn) *out_is_fn = true; return "F14";
        case 0x71: if (out_is_fn) *out_is_fn = true; return "F15";
        case 0x6A: if (out_is_fn) *out_is_fn = true; return "F16";
        case 0x40: if (out_is_fn) *out_is_fn = true; return "F17";
        case 0x4F: if (out_is_fn) *out_is_fn = true; return "F18";
        case 0x50: if (out_is_fn) *out_is_fn = true; return "F19";
        case 0x5A: if (out_is_fn) *out_is_fn = true; return "F20";
        case 0x31: return "Space";
        case 0x30: return "Tab";
        case 0x24: return "Enter";
        case 0x7E: return "Up";
        case 0x7D: return "Down";
        case 0x7B: return "Left";
        case 0x7C: return "Right";
        case 0x73: return "Home";
        case 0x77: return "End";
        case 0x74: return "PageUp";
        case 0x79: return "PageDown";
        case 0x1B: return "Minus";
        case 0x18: return "Equal";
        case 0x21: return "BracketLeft";
        case 0x1E: return "BracketRight";
        case 0x2A: return "Backslash";
        case 0x29: return "Semicolon";
        case 0x27: return "Quote";
        case 0x2B: return "Comma";
        case 0x2F: return "Period";
        case 0x2C: return "Slash";
        case 0x32: return "Backquote";
        default: return NULL;
    }
}

void snaplex_mac_stop_hotkey_capture(void) {
    __block id old_monitor = nil;
    os_unfair_lock_lock(&g_hk_cap_lock);
    old_monitor = g_hk_cap_monitor;
    g_hk_cap_monitor = nil;
    g_hk_cap_cb = NULL;
    g_hk_cap_ctx = NULL;
    os_unfair_lock_unlock(&g_hk_cap_lock);

    if (old_monitor && appkit_main_loop_running()) {
        run_on_main_sync_if_running(^{
            @autoreleasepool {
                [NSEvent removeMonitor:old_monitor];
            }
        });
    }
}

void snaplex_mac_start_hotkey_capture(SnaplexMacHotkeyCaptureCallback cb, void *ctx) {
    if (!appkit_main_loop_running() || !cb) return;

    snaplex_mac_stop_hotkey_capture();

    os_unfair_lock_lock(&g_hk_cap_lock);
    g_hk_cap_cb = cb;
    g_hk_cap_ctx = ctx;
    os_unfair_lock_unlock(&g_hk_cap_lock);

    run_on_main_sync_if_running(^{
        @autoreleasepool {
            id monitor = [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskKeyDown
                                                               handler:^NSEvent *(NSEvent *event) {
                if (event.isARepeat) {
                    return nil;
                }
                unsigned short code = event.keyCode;
                NSEventModifierFlags flags =
                    event.modifierFlags & NSEventModifierFlagDeviceIndependentFlagsMask;
                bool ctrl = (flags & NSEventModifierFlagControl) != 0;
                bool alt = (flags & NSEventModifierFlagOption) != 0;
                bool shift = (flags & NSEventModifierFlagShift) != 0;
                bool cmd = (flags & NSEventModifierFlagCommand) != 0;

                const char *emit = NULL;
                char buf[128];

                if (code == 0x35) {
                    emit = "__cancel__";
                } else if ((code == 0x33 || code == 0x75) && !ctrl && !alt && !shift && !cmd) {
                    emit = "__clear__";
                } else {
                    bool is_fn = false;
                    const char *main_key = mac_keycode_to_hotkey_name(code, &is_fn);
                    if (!main_key) {
                        return nil;
                    }
                    if (!ctrl && !alt && !shift && !cmd && !is_fn) {
                        return nil;
                    }
                    size_t pos = 0;
                    if (ctrl) pos += (size_t)snprintf(buf + pos, sizeof(buf) - pos, "Ctrl+");
                    if (alt && pos < sizeof(buf)) pos += (size_t)snprintf(buf + pos, sizeof(buf) - pos, "Alt+");
                    if (shift && pos < sizeof(buf)) pos += (size_t)snprintf(buf + pos, sizeof(buf) - pos, "Shift+");
                    if (cmd && pos < sizeof(buf)) pos += (size_t)snprintf(buf + pos, sizeof(buf) - pos, "Super+");
                    if (pos < sizeof(buf)) {
                        snprintf(buf + pos, sizeof(buf) - pos, "%s", main_key);
                    }
                    emit = buf;
                }

                os_unfair_lock_lock(&g_hk_cap_lock);
                SnaplexMacHotkeyCaptureCallback snap_cb = g_hk_cap_cb;
                void *snap_ctx = g_hk_cap_ctx;
                os_unfair_lock_unlock(&g_hk_cap_lock);

                if (snap_cb && emit) {
                    snap_cb(snap_ctx, emit);
                }
                return nil;
            }];

            os_unfair_lock_lock(&g_hk_cap_lock);
            if (g_hk_cap_cb != NULL) {
                g_hk_cap_monitor = monitor;
                monitor = nil;
            }
            os_unfair_lock_unlock(&g_hk_cap_lock);

            if (monitor) {
                [NSEvent removeMonitor:monitor];
            }
        }
    });
}
