#import "bridge.h"

#import <AppKit/AppKit.h>
#import <CoreGraphics/CoreGraphics.h>
#import <Foundation/Foundation.h>
#import <QuartzCore/QuartzCore.h>
#import <os/lock.h>

static const CGFloat ACTION_BAR_BASE_WIDTH_MOUSE = 356.0;
static const CGFloat ACTION_BAR_BASE_WIDTH_KEYBOARD = 436.0;
static const CGFloat ACTION_BAR_HEIGHT = 40.0;

static NSColor *color_hex(uint32_t rgb, CGFloat alpha) {
    CGFloat r = ((rgb >> 16) & 0xFF) / 255.0;
    CGFloat g = ((rgb >> 8) & 0xFF) / 255.0;
    CGFloat b = (rgb & 0xFF) / 255.0;
    return [NSColor colorWithSRGBRed:r green:g blue:b alpha:alpha];
}

static CGFloat main_screen_height_ui(void) {
    NSScreen *first = NSScreen.screens.firstObject;
    return first ? first.frame.size.height : CGDisplayBounds(CGMainDisplayID()).size.height;
}

static NSRect quartz_to_appkit_ui(NSRect q) {
    CGFloat prim_h = main_screen_height_ui();
    return NSMakeRect(q.origin.x, prim_h - (q.origin.y + q.size.height), q.size.width, q.size.height);
}

static NSPoint appkit_to_quartz_point_ui(NSPoint p) {
    CGFloat prim_h = main_screen_height_ui();
    return NSMakePoint(p.x, prim_h - p.y);
}

static void run_on_main_async(dispatch_block_t block) {
    if ([NSThread isMainThread]) {
        block();
    } else {
        dispatch_async(dispatch_get_main_queue(), block);
    }
}

static void run_on_main_sync(dispatch_block_t block) {
    if ([NSThread isMainThread]) {
        block();
    } else {
        dispatch_sync(dispatch_get_main_queue(), block);
    }
}

static NSScreen *screen_for_quartz_point(NSPoint qp) {
    NSArray<NSScreen *> *screens = NSScreen.screens;
    if (!screens || screens.count == 0) return nil;
    CGFloat prim_h = screens.firstObject.frame.size.height;
    for (NSScreen *s in screens) {
        NSRect qf = NSMakeRect(
            s.frame.origin.x,
            prim_h - (s.frame.origin.y + s.frame.size.height),
            s.frame.size.width,
            s.frame.size.height
        );
        if (NSPointInRect(qp, qf)) return s;
    }
    return screens.firstObject;
}

// ---- Non-Activating Panel ----
@interface SnaplexNonActivatingPanel : NSPanel
@end

@implementation SnaplexNonActivatingPanel
- (BOOL)canBecomeKeyWindow { return NO; }
- (BOOL)canBecomeMainWindow { return NO; }
@end

// ---- Action Bar View ----
@interface SnaplexActionBarView : NSView
@property (nonatomic) BOOL darkMode;
@property (nonatomic) BOOL keyboardNav;
@property (nonatomic) NSInteger hoveredIdx;
@property (nonatomic) NSInteger pressedIdx;
@property (nonatomic) NSInteger focusedIdx;
@property (nonatomic) BOOL hasEntered;
@property (nonatomic, copy) void (^onAction)(NSInteger idx);
@property (nonatomic, strong) NSTrackingArea *trackingArea;
@end

@implementation SnaplexActionBarView

- (instancetype)initWithFrame:(NSRect)frame {
    self = [super initWithFrame:frame];
    if (self) {
        _hoveredIdx = -1;
        _pressedIdx = -1;
        _focusedIdx = -1;
        self.wantsLayer = YES;
    }
    return self;
}

- (BOOL)isFlipped { return YES; }
- (BOOL)acceptsFirstMouse:(NSEvent *)event { return YES; }

- (void)updateTrackingAreas {
    [super updateTrackingAreas];
    if (self.trackingArea) {
        [self removeTrackingArea:self.trackingArea];
    }
    self.trackingArea = [[NSTrackingArea alloc] initWithRect:self.bounds
                                                     options:(NSTrackingMouseMoved | NSTrackingMouseEnteredAndExited | NSTrackingActiveAlways | NSTrackingInVisibleRect)
                                                       owner:self
                                                    userInfo:nil];
    [self addTrackingArea:self.trackingArea];
}

- (NSRect)buttonRectAtIndex:(NSInteger)idx {
    CGFloat padX = 6.0;
    CGFloat padY = 4.0;
    CGFloat usableW = self.bounds.size.width - padX * 2.0;
    CGFloat btnW = usableW / 5.0;
    CGFloat left = padX + idx * btnW;
    CGFloat w = (idx == 4) ? (self.bounds.size.width - padX - left) : btnW;
    return NSMakeRect(left, padY, w, self.bounds.size.height - padY * 2.0);
}

- (NSInteger)hitTestPoint:(NSPoint)pt {
    for (NSInteger i = 0; i < 5; i++) {
        if (NSPointInRect(pt, [self buttonRectAtIndex:i])) {
            return i;
        }
    }
    return -1;
}

- (void)mouseEntered:(NSEvent *)event {
    self.hasEntered = YES;
}

- (void)mouseMoved:(NSEvent *)event {
    self.hasEntered = YES;
    NSPoint pt = [self convertPoint:event.locationInWindow fromView:nil];
    NSInteger hit = [self hitTestPoint:pt];
    if (hit != self.hoveredIdx) {
        self.hoveredIdx = hit;
        [self setNeedsDisplay:YES];
    }
}

- (void)mouseExited:(NSEvent *)event {
    self.hoveredIdx = -1;
    self.pressedIdx = -1;
    [self setNeedsDisplay:YES];
}

- (void)mouseDown:(NSEvent *)event {
    NSPoint pt = [self convertPoint:event.locationInWindow fromView:nil];
    self.pressedIdx = [self hitTestPoint:pt];
    [self setNeedsDisplay:YES];
}

- (void)mouseUp:(NSEvent *)event {
    NSPoint pt = [self convertPoint:event.locationInWindow fromView:nil];
    NSInteger hit = [self hitTestPoint:pt];
    NSInteger pressed = self.pressedIdx;
    self.pressedIdx = -1;
    if (pressed >= 0 && pressed == hit && self.onAction) {
        self.onAction(hit);
    } else {
        [self setNeedsDisplay:YES];
    }
}

- (void)drawIconAtIndex:(NSInteger)idx center:(NSPoint)c color:(NSColor *)color {
    static NSArray<NSString *> *symbols = nil;
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        symbols = @[@"doc.on.doc", @"globe", @"sparkles", @"bubble.left", @"magnifyingglass"];
    });
    if (@available(macOS 11.0, *)) {
        NSImage *img = [NSImage imageWithSystemSymbolName:symbols[idx] accessibilityDescription:nil];
        if (img) {
            NSImageSymbolConfiguration *cfg = [NSImageSymbolConfiguration configurationWithPointSize:12.5 weight:NSFontWeightMedium];
            if (@available(macOS 12.0, *)) {
                NSImageSymbolConfiguration *colorCfg = [NSImageSymbolConfiguration configurationWithHierarchicalColor:color];
                cfg = [cfg configurationByApplyingConfiguration:colorCfg];
            }
            img = [img imageWithSymbolConfiguration:cfg];
            NSSize sz = img.size;
            if (sz.width <= 0.1 || sz.height <= 0.1) {
                sz = NSMakeSize(14.0, 14.0);
            }
            NSRect target = NSMakeRect(c.x - sz.width / 2.0, c.y - sz.height / 2.0, sz.width, sz.height);
            [img drawInRect:target fromRect:NSZeroRect operation:NSCompositingOperationSourceOver fraction:1.0 respectFlipped:YES hints:nil];
            return;
        }
    }
    [color setStroke];
    NSBezierPath *dot = [NSBezierPath bezierPathWithOvalInRect:NSMakeRect(c.x - 4, c.y - 4, 8, 8)];
    dot.lineWidth = 1.4;
    [dot stroke];
}

- (void)drawRect:(NSRect)dirtyRect {
    BOOL dark = self.darkMode;
    NSColor *bgCol = dark ? color_hex(0x141414, 0.98) : color_hex(0xFFFFFF, 0.98);
    NSColor *borderCol = dark ? color_hex(0x262626, 1.0) : color_hex(0xE5E5E5, 1.0);
    NSColor *divCol = dark ? color_hex(0x262626, 1.0) : color_hex(0xE5E5E5, 1.0);
    NSColor *hoverCol = dark ? color_hex(0x262626, 1.0) : color_hex(0xF5F5F5, 1.0);
    NSColor *pressCol = dark ? color_hex(0x333333, 1.0) : color_hex(0xE5E5E5, 1.0);
    NSColor *txtCol = dark ? color_hex(0xFAFAFA, 1.0) : color_hex(0x0A0A0A, 1.0);
    NSColor *mutedCol = dark ? color_hex(0xA3A3A3, 1.0) : color_hex(0x666666, 1.0);
    NSColor *badgeBg = dark ? color_hex(0x262626, 1.0) : color_hex(0xF5F5F5, 1.0);
    NSColor *badgeFocusBg = dark ? color_hex(0xFAFAFA, 1.0) : color_hex(0x171717, 1.0);
    NSColor *badgeFocusTxt = dark ? color_hex(0x171717, 1.0) : color_hex(0xFAFAFA, 1.0);

    NSRect box = NSInsetRect(self.bounds, 0.5, 0.5);
    NSBezierPath *bgPath = [NSBezierPath bezierPathWithRoundedRect:box xRadius:9.0 yRadius:9.0];
    [bgCol setFill];
    [bgPath fill];
    [borderCol setStroke];
    bgPath.lineWidth = 1.0;
    [bgPath stroke];

    // Dividers between adjacent inactive buttons
    [divCol setStroke];
    for (NSInteger i = 0; i < 4; i++) {
        if (self.hoveredIdx == i || self.hoveredIdx == i + 1 ||
            self.pressedIdx == i || self.pressedIdx == i + 1 ||
            self.focusedIdx == i || self.focusedIdx == i + 1) {
            continue;
        }
        NSRect r = [self buttonRectAtIndex:i];
        CGFloat dx = NSMaxX(r);
        NSBezierPath *line = [NSBezierPath bezierPath];
        [line moveToPoint:NSMakePoint(dx, 10.0)];
        [line lineToPoint:NSMakePoint(dx, self.bounds.size.height - 10.0)];
        line.lineWidth = 1.0;
        [line stroke];
    }

    NSArray<NSString *> *labels = @[@"复制", @"翻译", @"精翻", @"问AI", @"搜索"];
    NSFont *font = [NSFont systemFontOfSize:12.5 weight:NSFontWeightMedium];
    NSFont *badgeFont = [NSFont monospacedDigitSystemFontOfSize:10.0 weight:NSFontWeightSemibold];

    for (NSInteger i = 0; i < 5; i++) {
        NSRect br = [self buttonRectAtIndex:i];
        BOOL isPressed = (self.pressedIdx == i);
        BOOL isHovered = (self.hoveredIdx == i);
        BOOL isFocused = (self.focusedIdx == i);

        if (isPressed || isHovered || isFocused) {
            NSRect pill = NSInsetRect(br, 1.0, 1.0);
            NSBezierPath *p = [NSBezierPath bezierPathWithRoundedRect:pill xRadius:6.5 yRadius:6.5];
            [(isPressed ? pressCol : hoverCol) setFill];
            [p fill];
            if (isFocused) {
                [(dark ? color_hex(0xA3A3A3, 1.0) : color_hex(0x171717, 1.0)) setStroke];
                p.lineWidth = 1.0;
                [p stroke];
            }
        }

        NSColor *iconCol = (isHovered || isPressed || isFocused) ? txtCol : mutedCol;
        CGFloat iconCx = br.origin.x + (self.keyboardNav ? 14.0 : 15.0);
        [self drawIconAtIndex:i center:NSMakePoint(iconCx, NSMidY(br)) color:iconCol];

        NSDictionary *attrs = @{
            NSFontAttributeName: font,
            NSForegroundColorAttributeName: txtCol,
        };
        NSSize ts = [labels[i] sizeWithAttributes:attrs];
        CGFloat tx = br.origin.x + (self.keyboardNav ? 24.0 : 26.0);
        [labels[i] drawAtPoint:NSMakePoint(tx, NSMidY(br) - ts.height / 2.0) withAttributes:attrs];

        if (self.keyboardNav) {
            CGFloat bw = 14.0, bh = 16.0;
            NSRect krc = NSMakeRect(NSMaxX(br) - 5.0 - bw, NSMidY(br) - bh / 2.0, bw, bh);
            NSBezierPath *kp = [NSBezierPath bezierPathWithRoundedRect:krc xRadius:4.0 yRadius:4.0];
            [(isFocused ? badgeFocusBg : badgeBg) setFill];
            [kp fill];
            if (!isFocused) {
                [divCol setStroke];
                kp.lineWidth = 0.8;
                [kp stroke];
            }
            NSString *digit = [NSString stringWithFormat:@"%ld", (long)(i + 1)];
            NSDictionary *bAttrs = @{
                NSFontAttributeName: badgeFont,
                NSForegroundColorAttributeName: isFocused ? badgeFocusTxt : mutedCol,
            };
            NSSize bs = [digit sizeWithAttributes:bAttrs];
            [digit drawAtPoint:NSMakePoint(NSMidX(krc) - bs.width / 2.0, NSMidY(krc) - bs.height / 2.0) withAttributes:bAttrs];
        }
    }
}

@end

// ---- Action Bar Controller ----
@interface SnaplexActionBarController : NSObject {
@public
    os_unfair_lock stateLock;
    BOOL destroyed;
    SnaplexMacActionBarCallback cb;
    void *ctx;
    BOOL visible;
    BOOL darkMode;
    NSRect quartzRect;
    NSPoint anchorQuartz;
    uint16_t prevKeyMask;
    CFMachPortRef keyTap;
    CFRunLoopSourceRef keyTapSource;
}
@property (nonatomic, strong) SnaplexNonActivatingPanel *panel;
@property (nonatomic, strong) SnaplexActionBarView *barView;
@property (nonatomic, strong) NSTimer *pollTimer;
- (void)hideBar;
- (void)triggerActionOnMain:(int)idx;
@end

static CGEventRef action_bar_key_tap_callback(
    CGEventTapProxy proxy,
    CGEventType type,
    CGEventRef event,
    void *user_info
) {
    SnaplexActionBarController *ctrl = (__bridge SnaplexActionBarController *)user_info;
    if (!ctrl) return event;
    if (type == kCGEventTapDisabledByTimeout || type == kCGEventTapDisabledByUserInput) {
        if (ctrl->keyTap) {
            CGEventTapEnable(ctrl->keyTap, true);
        }
        return event;
    }
    if (type != kCGEventKeyDown) return event;

    os_unfair_lock_lock(&ctrl->stateLock);
    BOOL active = ctrl->visible && !ctrl->destroyed;
    os_unfair_lock_unlock(&ctrl->stateLock);
    if (!active) return event;

    int64_t keyCode = CGEventGetIntegerValueField(event, kCGKeyboardEventKeycode);
    CGEventFlags flags = CGEventGetFlags(event);
    BOOL modHeld = (flags & (kCGEventFlagMaskCommand | kCGEventFlagMaskControl | kCGEventFlagMaskAlternate | kCGEventFlagMaskShift)) != 0;

    if (keyCode == 53) { // Escape always dismisses
        dispatch_async(dispatch_get_main_queue(), ^{
            os_unfair_lock_lock(&ctrl->stateLock);
            BOOL d = ctrl->destroyed;
            os_unfair_lock_unlock(&ctrl->stateLock);
            if (!d) [ctrl hideBar];
        });
        return NULL;
    }
    if (modHeld) return event;

    // 1..5 top row: 18, 19, 20, 21, 23; numpad: 83, 84, 85, 86, 87
    int actionIdx = -1;
    switch (keyCode) {
        case 18: case 83: actionIdx = 0; break;
        case 19: case 84: actionIdx = 1; break;
        case 20: case 85: actionIdx = 2; break;
        case 21: case 86: actionIdx = 3; break;
        case 23: case 87: actionIdx = 4; break;
        default: break;
    }
    if (actionIdx >= 0) {
        dispatch_async(dispatch_get_main_queue(), ^{
            [ctrl triggerActionOnMain:actionIdx];
        });
        return NULL;
    }
    if (keyCode == 123) { // Left
        dispatch_async(dispatch_get_main_queue(), ^{
            os_unfair_lock_lock(&ctrl->stateLock);
            BOOL d = ctrl->destroyed || !ctrl->visible;
            os_unfair_lock_unlock(&ctrl->stateLock);
            if (d || !ctrl.barView) return;
            NSInteger cur = ctrl.barView.focusedIdx;
            ctrl.barView.focusedIdx = (cur <= 0) ? 4 : cur - 1;
            ctrl.barView.hoveredIdx = -1;
            [ctrl.barView setNeedsDisplay:YES];
        });
        return NULL;
    }
    if (keyCode == 124) { // Right
        dispatch_async(dispatch_get_main_queue(), ^{
            os_unfair_lock_lock(&ctrl->stateLock);
            BOOL d = ctrl->destroyed || !ctrl->visible;
            os_unfair_lock_unlock(&ctrl->stateLock);
            if (d || !ctrl.barView) return;
            NSInteger cur = ctrl.barView.focusedIdx;
            ctrl.barView.focusedIdx = (cur >= 4 || cur < 0) ? 0 : cur + 1;
            ctrl.barView.hoveredIdx = -1;
            [ctrl.barView setNeedsDisplay:YES];
        });
        return NULL;
    }
    if (keyCode == 36 || keyCode == 76) { // Return / KeypadEnter
        dispatch_async(dispatch_get_main_queue(), ^{
            os_unfair_lock_lock(&ctrl->stateLock);
            BOOL d = ctrl->destroyed || !ctrl->visible;
            os_unfair_lock_unlock(&ctrl->stateLock);
            if (d || !ctrl.barView) return;
            NSInteger idx = ctrl.barView.focusedIdx;
            if (idx >= 0) [ctrl triggerActionOnMain:(int)idx];
        });
        return NULL;
    }
    return event;
}

@implementation SnaplexActionBarController

- (instancetype)init {
    self = [super init];
    if (self) {
        stateLock = OS_UNFAIR_LOCK_INIT;
    }
    return self;
}

- (void)dealloc {
    [self teardownKeyTap];
}

- (void)setupKeyTap {
    if (keyTap) return;
    CFMachPortRef tap = CGEventTapCreate(
        kCGHIDEventTap,
        kCGHeadInsertEventTap,
        kCGEventTapOptionDefault,
        CGEventMaskBit(kCGEventKeyDown),
        action_bar_key_tap_callback,
        (__bridge void *)self
    );
    if (!tap) return;
    CFRunLoopSourceRef src = CFMachPortCreateRunLoopSource(kCFAllocatorDefault, tap, 0);
    if (!src) {
        CFRelease(tap);
        return;
    }
    keyTap = tap;
    keyTapSource = src;
    CFRunLoopAddSource(CFRunLoopGetMain(), src, kCFRunLoopCommonModes);
    CGEventTapEnable(tap, true);
}

- (void)teardownKeyTap {
    if (keyTap) {
        CGEventTapEnable(keyTap, false);
    }
    if (keyTapSource) {
        CFRunLoopRemoveSource(CFRunLoopGetMain(), keyTapSource, kCFRunLoopCommonModes);
        CFRelease(keyTapSource);
        keyTapSource = NULL;
    }
    if (keyTap) {
        CFRelease(keyTap);
        keyTap = NULL;
    }
}

- (void)triggerActionOnMain:(int)idx {
    os_unfair_lock_lock(&stateLock);
    if (destroyed) {
        os_unfair_lock_unlock(&stateLock);
        return;
    }
    SnaplexMacActionBarCallback localCb = cb;
    void *localCtx = ctx;
    os_unfair_lock_unlock(&stateLock);

    [self hideBar];
    if (localCb) localCb(localCtx, idx);
}

- (void)ensureWindow {
    if (self.panel) return;
    NSRect frame = NSMakeRect(0, 0, ACTION_BAR_BASE_WIDTH_MOUSE, ACTION_BAR_HEIGHT);
    self.panel = [[SnaplexNonActivatingPanel alloc] initWithContentRect:frame
                                                              styleMask:(NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel)
                                                                backing:NSBackingStoreBuffered
                                                                  defer:NO];
    self.panel.releasedWhenClosed = NO;
    self.panel.level = NSPopUpMenuWindowLevel;
    self.panel.opaque = NO;
    self.panel.backgroundColor = [NSColor clearColor];
    self.panel.hasShadow = YES;
    self.panel.hidesOnDeactivate = NO;
    self.panel.collectionBehavior = (NSWindowCollectionBehaviorCanJoinAllSpaces |
                                     NSWindowCollectionBehaviorFullScreenAuxiliary |
                                     NSWindowCollectionBehaviorTransient |
                                     NSWindowCollectionBehaviorIgnoresCycle);

    self.barView = [[SnaplexActionBarView alloc] initWithFrame:frame];
    os_unfair_lock_lock(&stateLock);
    self.barView.darkMode = darkMode;
    os_unfair_lock_unlock(&stateLock);
    __weak SnaplexActionBarController *weakSelf = self;
    self.barView.onAction = ^(NSInteger idx) {
        SnaplexActionBarController *s = weakSelf;
        if (!s) return;
        [s triggerActionOnMain:(int)idx];
    };
    self.panel.contentView = self.barView;
}

static uint16_t mac_poll_key_mask(BOOL keyboardNav, BOOL *outModHeld) {
    uint16_t mask = 0;
    // Escape = 53
    if (CGEventSourceKeyState(kCGEventSourceStateCombinedSessionState, 53)) {
        mask |= (1u << 0);
    }
    if (!keyboardNav) {
        if (outModHeld) *outModHeld = NO;
        return mask;
    }
    CGEventFlags flags = CGEventSourceFlagsState(kCGEventSourceStateCombinedSessionState);
    BOOL modHeld = (flags & (kCGEventFlagMaskCommand | kCGEventFlagMaskControl | kCGEventFlagMaskAlternate | kCGEventFlagMaskShift)) != 0;
    if (outModHeld) *outModHeld = modHeld;

    // 1..5 top row: 18, 19, 20, 21, 23; numpad: 83, 84, 85, 86, 87
    const uint16_t digits[5] = { 18, 19, 20, 21, 23 };
    const uint16_t numpad[5] = { 83, 84, 85, 86, 87 };
    for (int i = 0; i < 5; i++) {
        if (CGEventSourceKeyState(kCGEventSourceStateCombinedSessionState, digits[i]) ||
            CGEventSourceKeyState(kCGEventSourceStateCombinedSessionState, numpad[i])) {
            mask |= (uint16_t)(1u << (1 + i));
        }
    }
    // Left=123, Right=124, Return=36, KeypadEnter=76
    if (CGEventSourceKeyState(kCGEventSourceStateCombinedSessionState, 123)) mask |= (1u << 6);
    if (CGEventSourceKeyState(kCGEventSourceStateCombinedSessionState, 124)) mask |= (1u << 7);
    if (CGEventSourceKeyState(kCGEventSourceStateCombinedSessionState, 36) ||
        CGEventSourceKeyState(kCGEventSourceStateCombinedSessionState, 76)) mask |= (1u << 8);
    return mask;
}

- (void)showAtQuartzX:(double)cx y:(double)cy keyboardNav:(BOOL)keyboardNav {
    [self ensureWindow];
    CGFloat w = keyboardNav ? ACTION_BAR_BASE_WIDTH_KEYBOARD : ACTION_BAR_BASE_WIDTH_MOUSE;
    CGFloat h = ACTION_BAR_HEIGHT;

    NSScreen *screen = screen_for_quartz_point(NSMakePoint(cx, cy));
    CGFloat prim_h = main_screen_height_ui();
    NSRect work = screen ? NSMakeRect(
        screen.visibleFrame.origin.x,
        prim_h - (screen.visibleFrame.origin.y + screen.visibleFrame.size.height),
        screen.visibleFrame.size.width,
        screen.visibleFrame.size.height
    ) : NSMakeRect(0, 0, 1440, 900);

    CGFloat margin = 10.0;
    CGFloat x = cx - w / 2.0;
    CGFloat y = cy - h - 24.0;
    if (y < work.origin.y + margin) {
        y = cy + 24.0;
    }
    CGFloat maxX = NSMaxX(work) - w - margin;
    CGFloat maxY = NSMaxY(work) - h - margin;
    if (maxX >= work.origin.x + margin) {
        x = MAX(work.origin.x + margin, MIN(x, maxX));
    } else {
        x = work.origin.x;
    }
    if (maxY >= work.origin.y + margin) {
        y = MAX(work.origin.y + margin, MIN(y, maxY));
    } else {
        y = work.origin.y;
    }

    NSRect nextQuartz = NSMakeRect(x, y, w, h);
    os_unfair_lock_lock(&stateLock);
    BOOL isDark = darkMode;
    quartzRect = nextQuartz;
    visible = YES;
    os_unfair_lock_unlock(&stateLock);

    anchorQuartz = NSMakePoint(cx, cy);
    self.barView.darkMode = isDark;
    self.barView.keyboardNav = keyboardNav;
    self.barView.hoveredIdx = -1;
    self.barView.pressedIdx = -1;
    self.barView.focusedIdx = keyboardNav ? 0 : -1;
    self.barView.hasEntered = NO;
    prevKeyMask = mac_poll_key_mask(keyboardNav, NULL);

    if (keyboardNav) {
        [self setupKeyTap];
    } else {
        [self teardownKeyTap];
    }

    NSRect akFrame = quartz_to_appkit_ui(nextQuartz);
    [self.panel setFrame:akFrame display:YES];
    self.barView.frame = NSMakeRect(0, 0, w, h);
    [self.barView setNeedsDisplay:YES];
    [self.panel orderFrontRegardless];

    [self.pollTimer invalidate];
    self.pollTimer = [NSTimer scheduledTimerWithTimeInterval:0.02
                                                      target:self
                                                    selector:@selector(onPollTick:)
                                                    userInfo:nil
                                                     repeats:YES];
}

- (void)onPollTick:(NSTimer *)timer {
    os_unfair_lock_lock(&stateLock);
    BOOL isVis = visible && !destroyed;
    NSRect qRect = quartzRect;
    os_unfair_lock_unlock(&stateLock);

    if (!isVis) {
        [self.pollTimer invalidate];
        self.pollTimer = nil;
        return;
    }

    // Only poll keys when the event tap isn't active (fallback when Accessibility isn't granted).
    if (!keyTap) {
        BOOL modHeld = NO;
        uint16_t raw = mac_poll_key_mask(self.barView.keyboardNav, &modHeld);
        uint16_t newly = (uint16_t)(raw & (uint16_t)(~prevKeyMask));
        prevKeyMask = raw;
        uint16_t eff = modHeld ? (newly & 1u) : newly;

        if (eff & 1u) {
            [self hideBar];
            return;
        }
        if (self.barView.keyboardNav) {
            for (int i = 0; i < 5; i++) {
                if (eff & (1u << (1 + i))) {
                    [self triggerActionOnMain:i];
                    return;
                }
            }
            if (eff & (1u << 6)) {
                NSInteger cur = self.barView.focusedIdx;
                self.barView.focusedIdx = (cur <= 0) ? 4 : cur - 1;
                self.barView.hoveredIdx = -1;
                [self.barView setNeedsDisplay:YES];
            } else if (eff & (1u << 7)) {
                NSInteger cur = self.barView.focusedIdx;
                self.barView.focusedIdx = (cur >= 4 || cur < 0) ? 0 : cur + 1;
                self.barView.hoveredIdx = -1;
                [self.barView setNeedsDisplay:YES];
            } else if ((eff & (1u << 8)) && self.barView.focusedIdx >= 0) {
                [self triggerActionOnMain:(int)self.barView.focusedIdx];
                return;
            }
        }
    }

    // Distance hot-zone auto-hide
    NSPoint qp = appkit_to_quartz_point_ui([NSEvent mouseLocation]);
    CGFloat dx = 0, dy = 0;
    if (qp.x < qRect.origin.x) dx = qRect.origin.x - qp.x;
    else if (qp.x > NSMaxX(qRect)) dx = qp.x - NSMaxX(qRect);
    if (qp.y < qRect.origin.y) dy = qRect.origin.y - qp.y;
    else if (qp.y > NSMaxY(qRect)) dy = qp.y - NSMaxY(qRect);
    CGFloat distBar = MAX(dx, dy);

    if (self.barView.hasEntered) {
        if (distBar > 64.0 && self.barView.pressedIdx < 0) {
            [self hideBar];
        }
    } else {
        CGFloat distAnchor = MAX(fabs(qp.x - anchorQuartz.x), fabs(qp.y - anchorQuartz.y));
        if (distBar > 180.0 && distAnchor > 180.0) {
            [self hideBar];
        }
    }
}

- (void)hideBar {
    os_unfair_lock_lock(&stateLock);
    visible = NO;
    os_unfair_lock_unlock(&stateLock);
    [self teardownKeyTap];
    [self.pollTimer invalidate];
    self.pollTimer = nil;
    if (self.barView) {
        self.barView.hoveredIdx = -1;
        self.barView.pressedIdx = -1;
        self.barView.focusedIdx = -1;
        self.barView.keyboardNav = NO;
        self.barView.hasEntered = NO;
    }
    [self.panel orderOut:nil];
}

@end

void *snaplex_mac_action_bar_create(SnaplexMacActionBarCallback cb, void *ctx) {
    @autoreleasepool {
        __block SnaplexActionBarController *ctrl = nil;
        run_on_main_sync(^{
            ctrl = [[SnaplexActionBarController alloc] init];
            ctrl->cb = cb;
            ctrl->ctx = ctx;
            ctrl->darkMode = snaplex_mac_system_prefers_dark();
            [ctrl ensureWindow];
        });
        return (__bridge_retained void *)ctrl;
    }
}

void snaplex_mac_action_bar_destroy(void *handle) {
    @autoreleasepool {
        if (!handle) return;
        SnaplexActionBarController *ctrl = (__bridge_transfer SnaplexActionBarController *)handle;
        run_on_main_sync(^{
            os_unfair_lock_lock(&ctrl->stateLock);
            ctrl->destroyed = YES;
            ctrl->cb = NULL;
            ctrl->ctx = NULL;
            ctrl->visible = NO;
            os_unfair_lock_unlock(&ctrl->stateLock);
            [ctrl hideBar];
            [ctrl.panel close];
            ctrl.panel = nil;
            ctrl.barView = nil;
        });
    }
}

void snaplex_mac_action_bar_set_dark(void *handle, bool dark) {
    @autoreleasepool {
        if (!handle) return;
        SnaplexActionBarController *ctrl = (__bridge SnaplexActionBarController *)handle;
        os_unfair_lock_lock(&ctrl->stateLock);
        ctrl->darkMode = dark;
        os_unfair_lock_unlock(&ctrl->stateLock);
        run_on_main_async(^{
            os_unfair_lock_lock(&ctrl->stateLock);
            BOOL d = ctrl->destroyed;
            os_unfair_lock_unlock(&ctrl->stateLock);
            if (d) return;
            if (ctrl.barView) {
                ctrl.barView.darkMode = dark;
                [ctrl.barView setNeedsDisplay:YES];
            }
        });
    }
}

void snaplex_mac_action_bar_show(void *handle, double x, double y, bool keyboard_nav) {
    @autoreleasepool {
        if (!handle) return;
        SnaplexActionBarController *ctrl = (__bridge SnaplexActionBarController *)handle;
        run_on_main_async(^{
            os_unfair_lock_lock(&ctrl->stateLock);
            BOOL d = ctrl->destroyed;
            os_unfair_lock_unlock(&ctrl->stateLock);
            if (d) return;
            [ctrl showAtQuartzX:x y:y keyboardNav:keyboard_nav];
        });
    }
}

void snaplex_mac_action_bar_hide(void *handle) {
    @autoreleasepool {
        if (!handle) return;
        SnaplexActionBarController *ctrl = (__bridge SnaplexActionBarController *)handle;
        run_on_main_async(^{
            os_unfair_lock_lock(&ctrl->stateLock);
            BOOL d = ctrl->destroyed;
            os_unfair_lock_unlock(&ctrl->stateLock);
            if (d) return;
            [ctrl hideBar];
        });
    }
}

bool snaplex_mac_action_bar_is_visible(void *handle) {
    if (!handle) return false;
    SnaplexActionBarController *ctrl = (__bridge SnaplexActionBarController *)handle;
    os_unfair_lock_lock(&ctrl->stateLock);
    bool v = ctrl->visible && !ctrl->destroyed;
    os_unfair_lock_unlock(&ctrl->stateLock);
    return v;
}

bool snaplex_mac_action_bar_contains_point(void *handle, double x, double y) {
    if (!handle) return false;
    SnaplexActionBarController *ctrl = (__bridge SnaplexActionBarController *)handle;
    os_unfair_lock_lock(&ctrl->stateLock);
    bool v = ctrl->visible && !ctrl->destroyed;
    NSRect r = ctrl->quartzRect;
    os_unfair_lock_unlock(&ctrl->stateLock);
    return v && NSPointInRect(NSMakePoint(x, y), r);
}

bool snaplex_mac_action_bar_get_rect(
    void *handle,
    double *out_x,
    double *out_y,
    double *out_w,
    double *out_h
) {
    if (!handle) return false;
    SnaplexActionBarController *ctrl = (__bridge SnaplexActionBarController *)handle;
    os_unfair_lock_lock(&ctrl->stateLock);
    NSRect r = ctrl->quartzRect;
    os_unfair_lock_unlock(&ctrl->stateLock);
    if (out_x) *out_x = r.origin.x;
    if (out_y) *out_y = r.origin.y;
    if (out_w) *out_w = r.size.width;
    if (out_h) *out_h = r.size.height;
    return true;
}

// ---- Native Toast ----
@interface SnaplexToastView : NSView
@property (nonatomic) BOOL darkMode;
@property (nonatomic) int kind;
@property (nonatomic, copy) NSString *text;
@property (nonatomic, copy) void (^onClick)(void);
@end

@implementation SnaplexToastView

- (BOOL)isFlipped { return YES; }
- (BOOL)acceptsFirstMouse:(NSEvent *)event { return YES; }

- (void)mouseDown:(NSEvent *)event {
    if (self.onClick) self.onClick();
}

- (void)drawRect:(NSRect)dirtyRect {
    BOOL dark = self.darkMode;
    NSColor *bgCol = dark ? color_hex(0x141414, 0.96) : color_hex(0xFFFFFF, 0.96);
    NSColor *borderCol = dark ? color_hex(0x262626, 1.0) : color_hex(0xE5E5E5, 1.0);
    NSColor *txtCol = dark ? color_hex(0xFAFAFA, 1.0) : color_hex(0x0A0A0A, 1.0);
    NSColor *mutedCol = dark ? color_hex(0xA3A3A3, 1.0) : color_hex(0x666666, 1.0);

    NSRect box = NSInsetRect(self.bounds, 0.5, 0.5);
    NSBezierPath *path = [NSBezierPath bezierPathWithRoundedRect:box xRadius:9.0 yRadius:9.0];
    [bgCol setFill];
    [path fill];
    [borderCol setStroke];
    path.lineWidth = 1.0;
    [path stroke];

    NSString *symbol = @"info.circle";
    NSColor *iconCol = mutedCol;
    if (self.kind == 1) { symbol = @"checkmark.circle"; iconCol = txtCol; }
    else if (self.kind == 2) { symbol = @"exclamationmark.triangle"; iconCol = txtCol; }
    else if (self.kind == 3) { symbol = @"exclamationmark.circle"; iconCol = txtCol; }

    if (@available(macOS 11.0, *)) {
        NSImage *img = [NSImage imageWithSystemSymbolName:symbol accessibilityDescription:nil];
        if (img) {
            NSImageSymbolConfiguration *cfg = [NSImageSymbolConfiguration configurationWithPointSize:13.5 weight:NSFontWeightMedium];
            if (@available(macOS 12.0, *)) {
                NSImageSymbolConfiguration *colorCfg = [NSImageSymbolConfiguration configurationWithHierarchicalColor:iconCol];
                cfg = [cfg configurationByApplyingConfiguration:colorCfg];
            }
            img = [img imageWithSymbolConfiguration:cfg];
            NSSize sz = img.size;
            if (sz.width <= 0.1 || sz.height <= 0.1) {
                sz = NSMakeSize(15.0, 15.0);
            }
            CGFloat ix = 19.5 - sz.width / 2.0;
            CGFloat iy = (self.bounds.size.height - sz.height) / 2.0;
            [img drawInRect:NSMakeRect(ix, iy, sz.width, sz.height)
                   fromRect:NSZeroRect
                  operation:NSCompositingOperationSourceOver
                   fraction:1.0
             respectFlipped:YES
                      hints:nil];
        }
    }

    NSFont *font = [NSFont systemFontOfSize:13.0 weight:NSFontWeightMedium];
    NSMutableParagraphStyle *ps = [[NSMutableParagraphStyle alloc] init];
    ps.lineBreakMode = NSLineBreakByTruncatingTail;
    NSDictionary *attrs = @{
        NSFontAttributeName: font,
        NSForegroundColorAttributeName: txtCol,
        NSParagraphStyleAttributeName: ps,
    };
    NSString *display = self.text ?: @"";
    NSSize ts = [display sizeWithAttributes:attrs];
    NSRect tr = NSMakeRect(34.0, (self.bounds.size.height - ts.height) / 2.0, MAX(10.0, self.bounds.size.width - 48.0), ts.height + 2.0);
    [display drawInRect:tr withAttributes:attrs];
}

@end

@interface SnaplexToastController : NSObject {
@public
    os_unfair_lock stateLock;
    BOOL destroyed;
    BOOL visible;
    BOOL darkMode;
}
@property (nonatomic, strong) SnaplexNonActivatingPanel *panel;
@property (nonatomic, strong) SnaplexToastView *toastView;
@property (nonatomic, strong) NSTimer *hideTimer;
@end

@implementation SnaplexToastController

- (instancetype)init {
    self = [super init];
    if (self) {
        stateLock = OS_UNFAIR_LOCK_INIT;
    }
    return self;
}

- (void)ensureWindow {
    if (self.panel) return;
    NSRect frame = NSMakeRect(0, 0, 260, 42);
    self.panel = [[SnaplexNonActivatingPanel alloc] initWithContentRect:frame
                                                              styleMask:(NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel)
                                                                backing:NSBackingStoreBuffered
                                                                  defer:NO];
    self.panel.releasedWhenClosed = NO;
    self.panel.level = NSPopUpMenuWindowLevel;
    self.panel.opaque = NO;
    self.panel.backgroundColor = [NSColor clearColor];
    self.panel.hasShadow = YES;
    self.panel.hidesOnDeactivate = NO;
    self.panel.collectionBehavior = (NSWindowCollectionBehaviorCanJoinAllSpaces |
                                     NSWindowCollectionBehaviorFullScreenAuxiliary |
                                     NSWindowCollectionBehaviorTransient |
                                     NSWindowCollectionBehaviorIgnoresCycle);

    self.toastView = [[SnaplexToastView alloc] initWithFrame:frame];
    os_unfair_lock_lock(&stateLock);
    self.toastView.darkMode = darkMode;
    os_unfair_lock_unlock(&stateLock);
    __weak SnaplexToastController *weakSelf = self;
    self.toastView.onClick = ^{
        [weakSelf hideToast];
    };
    self.panel.contentView = self.toastView;
}

- (void)showMessage:(NSString *)msg kind:(int)kind {
    [self ensureWindow];
    NSPoint qp = appkit_to_quartz_point_ui([NSEvent mouseLocation]);
    NSScreen *screen = screen_for_quartz_point(qp);
    CGFloat prim_h = main_screen_height_ui();
    NSRect work = screen ? NSMakeRect(
        screen.visibleFrame.origin.x,
        prim_h - (screen.visibleFrame.origin.y + screen.visibleFrame.size.height),
        screen.visibleFrame.size.width,
        screen.visibleFrame.size.height
    ) : NSMakeRect(0, 0, 1440, 900);

    NSFont *font = [NSFont systemFontOfSize:13.0 weight:NSFontWeightMedium];
    NSSize ts = [(msg ?: @"") sizeWithAttributes:@{ NSFontAttributeName: font }];
    CGFloat availMaxW = MAX(200.0, work.size.width - 32.0);
    CGFloat w = MAX(200.0, MIN(ts.width + 50.0, MIN(540.0, availMaxW)));
    CGFloat h = 42.0;
    CGFloat margin = 20.0;
    CGFloat x = MAX(work.origin.x + 8.0, NSMaxX(work) - w - margin);
    CGFloat y = MAX(work.origin.y + 8.0, NSMaxY(work) - h - margin);

    os_unfair_lock_lock(&stateLock);
    BOOL isDark = darkMode;
    visible = YES;
    os_unfair_lock_unlock(&stateLock);

    self.toastView.darkMode = isDark;
    self.toastView.kind = kind;
    self.toastView.text = msg ?: @"";
    self.toastView.frame = NSMakeRect(0, 0, w, h);
    [self.panel setFrame:quartz_to_appkit_ui(NSMakeRect(x, y, w, h)) display:YES];
    [self.toastView setNeedsDisplay:YES];
    [self.panel orderFrontRegardless];

    [self.hideTimer invalidate];
    NSTimeInterval dur = (kind == 2 || kind == 3) ? 3.4 : 2.6;
    self.hideTimer = [NSTimer scheduledTimerWithTimeInterval:dur
                                                      target:self
                                                    selector:@selector(hideToast)
                                                    userInfo:nil
                                                     repeats:NO];
}

- (void)hideToast {
    os_unfair_lock_lock(&stateLock);
    visible = NO;
    os_unfair_lock_unlock(&stateLock);
    [self.hideTimer invalidate];
    self.hideTimer = nil;
    [self.panel orderOut:nil];
}

@end

void *snaplex_mac_toast_create(void) {
    @autoreleasepool {
        __block SnaplexToastController *ctrl = nil;
        run_on_main_sync(^{
            ctrl = [[SnaplexToastController alloc] init];
            ctrl->darkMode = snaplex_mac_system_prefers_dark();
            [ctrl ensureWindow];
        });
        return (__bridge_retained void *)ctrl;
    }
}

void snaplex_mac_toast_destroy(void *handle) {
    @autoreleasepool {
        if (!handle) return;
        SnaplexToastController *ctrl = (__bridge_transfer SnaplexToastController *)handle;
        run_on_main_sync(^{
            os_unfair_lock_lock(&ctrl->stateLock);
            ctrl->destroyed = YES;
            ctrl->visible = NO;
            os_unfair_lock_unlock(&ctrl->stateLock);
            [ctrl hideToast];
            [ctrl.panel close];
            ctrl.panel = nil;
            ctrl.toastView = nil;
        });
    }
}

void snaplex_mac_toast_set_dark(void *handle, bool dark) {
    @autoreleasepool {
        if (!handle) return;
        SnaplexToastController *ctrl = (__bridge SnaplexToastController *)handle;
        os_unfair_lock_lock(&ctrl->stateLock);
        ctrl->darkMode = dark;
        os_unfair_lock_unlock(&ctrl->stateLock);
        run_on_main_async(^{
            os_unfair_lock_lock(&ctrl->stateLock);
            BOOL d = ctrl->destroyed;
            os_unfair_lock_unlock(&ctrl->stateLock);
            if (d) return;
            if (ctrl.toastView) {
                ctrl.toastView.darkMode = dark;
                [ctrl.toastView setNeedsDisplay:YES];
            }
        });
    }
}

void snaplex_mac_toast_show(void *handle, const char *utf8_msg, int kind) {
    @autoreleasepool {
        if (!handle) return;
        SnaplexToastController *ctrl = (__bridge SnaplexToastController *)handle;
        NSString *msg = utf8_msg ? [NSString stringWithUTF8String:utf8_msg] : @"";
        run_on_main_async(^{
            os_unfair_lock_lock(&ctrl->stateLock);
            BOOL d = ctrl->destroyed;
            os_unfair_lock_unlock(&ctrl->stateLock);
            if (d) return;
            [ctrl showMessage:msg kind:kind];
        });
    }
}

void snaplex_mac_toast_hide(void *handle) {
    @autoreleasepool {
        if (!handle) return;
        SnaplexToastController *ctrl = (__bridge SnaplexToastController *)handle;
        run_on_main_async(^{
            os_unfair_lock_lock(&ctrl->stateLock);
            BOOL d = ctrl->destroyed;
            os_unfair_lock_unlock(&ctrl->stateLock);
            if (d) return;
            [ctrl hideToast];
        });
    }
}

bool snaplex_mac_toast_is_visible(void *handle) {
    if (!handle) return false;
    SnaplexToastController *ctrl = (__bridge SnaplexToastController *)handle;
    os_unfair_lock_lock(&ctrl->stateLock);
    bool v = ctrl->visible && !ctrl->destroyed;
    os_unfair_lock_unlock(&ctrl->stateLock);
    return v;
}

void snaplex_mac_position_nswindow_top_left(void *ns_window, double qx, double qy) {
    if (!ns_window) return;
    NSWindow *w = (__bridge NSWindow *)ns_window;
    run_on_main_sync(^{
        @autoreleasepool {
            CGFloat prim_h = main_screen_height_ui();
            NSRect f = w.frame;
            [w setFrameOrigin:NSMakePoint(qx, prim_h - (qy + f.size.height))];
        }
    });
}
