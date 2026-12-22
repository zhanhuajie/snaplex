#import "bridge.h"

#import <AppKit/AppKit.h>
#import <CoreGraphics/CoreGraphics.h>
#import <Foundation/Foundation.h>
#import <math.h>
#import <os/lock.h>
#import <stdlib.h>
#import <string.h>
#import <unistd.h>

static void run_overlay_main_async(dispatch_block_t block) {
    if ([NSThread isMainThread]) block();
    else dispatch_async(dispatch_get_main_queue(), block);
}

static void run_overlay_main_sync(dispatch_block_t block) {
    if ([NSThread isMainThread]) block();
    else dispatch_sync(dispatch_get_main_queue(), block);
}

static NSColor *ov_hex(uint32_t rgb, CGFloat alpha) {
    return [NSColor colorWithSRGBRed:((rgb >> 16) & 0xFF) / 255.0
                               green:((rgb >> 8) & 0xFF) / 255.0
                                blue:(rgb & 0xFF) / 255.0
                               alpha:alpha];
}

typedef NS_ENUM(NSInteger, OvDragKind) {
    OvDragNone = 0,
    OvDragCreate,
    OvDragMove,
    OvDragN,
    OvDragS,
    OvDragE,
    OvDragW,
    OvDragNw,
    OvDragNe,
    OvDragSw,
    OvDragSe,
};

@interface SnaplexOverlayWindow : NSWindow
@end

@implementation SnaplexOverlayWindow
- (BOOL)canBecomeKeyWindow { return YES; }
- (BOOL)canBecomeMainWindow { return YES; }
@end

@class SnaplexOverlayView;

@interface SnaplexOverlayController : NSObject {
@public
    os_unfair_lock stateLock;
    BOOL destroyed;
    SnaplexMacOverlayCallback cb;
    void *ctx;
    BOOL visible;
    BOOL darkMode;
    int mode; // 0=Normal, 1=SilentOcr, 2=Translate
    NSString *frameId;
    uint32_t frameW;
    uint32_t frameH;
    int32_t boundsX;
    int32_t boundsY;
    double maxScale;
    CGImageRef fullImage;
}
@property (nonatomic, strong) NSMutableArray<SnaplexOverlayWindow *> *windows;
@property (nonatomic, strong) NSMutableArray<SnaplexOverlayView *> *views;
@property (nonatomic, weak) SnaplexOverlayView *activeSelectionView;
@property (nonatomic, strong) NSRunningApplication *previousApp;
- (void)hideAll;
- (void)emitCancel;
- (void)emitAction:(int)action localPxRect:(NSRect)pxRect;
- (void)clearSelectionExcept:(SnaplexOverlayView *)keepView;
@end

@interface SnaplexOverlayView : NSView {
@public
    CGImageRef sliceImage;
    NSRect slicePxRect; // inside fullImage
    double displayScale;
    BOOL hasMoved;
    NSPoint cursorPt;
    BOOL hasSelection;
    NSRect selRect; // view logical coordinates (flipped)
    OvDragKind dragKind;
    NSPoint dragStart;
    NSRect dragOrig;
    NSInteger hoveredToolbarIdx;
    NSRect toolbarRect;
    BOOL toolbarVisible;
}
@property (nonatomic, weak) SnaplexOverlayController *controller;
@property (nonatomic, strong) NSTrackingArea *trackingArea;
- (void)resetState;
@end

static const CGFloat OV_MIN_SEL = 4.0;
static const NSInteger OV_TB_COUNT = 6; // 复制, 识别文本, 翻译, 问AI, 搜图, 取消
static const CGFloat OV_TB_W = 396.0;
static const CGFloat OV_TB_H = 36.0;

static NSRect clamp_sel(NSRect r, CGFloat maxW, CGFloat maxH) {
    CGFloat w = MAX(1.0, MIN(r.size.width, maxW));
    CGFloat h = MAX(1.0, MIN(r.size.height, maxH));
    CGFloat x = MAX(0.0, MIN(r.origin.x, maxW - w));
    CGFloat y = MAX(0.0, MIN(r.origin.y, maxH - h));
    return NSMakeRect(x, y, w, h);
}

static NSRect resize_sel(NSRect o, OvDragKind kind, CGFloat dx, CGFloat dy, CGFloat maxW, CGFloat maxH) {
    CGFloat l = o.origin.x, t = o.origin.y, r = NSMaxX(o), b = NSMaxY(o);
    switch (kind) {
        case OvDragN:  t += dy; break;
        case OvDragS:  b += dy; break;
        case OvDragW:  l += dx; break;
        case OvDragE:  r += dx; break;
        case OvDragNw: l += dx; t += dy; break;
        case OvDragNe: r += dx; t += dy; break;
        case OvDragSw: l += dx; b += dy; break;
        case OvDragSe: r += dx; b += dy; break;
        default: break;
    }
    if (l > r) { CGFloat tmp = l; l = r; r = tmp; }
    if (t > b) { CGFloat tmp = t; t = b; b = tmp; }
    l = MAX(0.0, MIN(l, maxW - OV_MIN_SEL));
    t = MAX(0.0, MIN(t, maxH - OV_MIN_SEL));
    r = MAX(l + OV_MIN_SEL, MIN(r, maxW));
    b = MAX(t + OV_MIN_SEL, MIN(b, maxH));
    return NSMakeRect(l, t, r - l, b - t);
}

@implementation SnaplexOverlayView

- (instancetype)initWithFrame:(NSRect)frame {
    self = [super initWithFrame:frame];
    if (self) {
        hoveredToolbarIdx = -1;
        self.wantsLayer = YES;
    }
    return self;
}

- (void)dealloc {
    if (sliceImage) {
        CGImageRelease(sliceImage);
        sliceImage = NULL;
    }
}

- (BOOL)isFlipped { return YES; }
- (BOOL)acceptsFirstResponder { return YES; }
- (BOOL)acceptsFirstMouse:(NSEvent *)event { return YES; }

- (void)resetState {
    hasMoved = NO;
    hasSelection = NO;
    selRect = NSZeroRect;
    dragKind = OvDragNone;
    hoveredToolbarIdx = -1;
    toolbarVisible = NO;
    toolbarRect = NSZeroRect;
    [self setNeedsDisplay:YES];
}

- (void)updateTrackingAreas {
    [super updateTrackingAreas];
    if (self.trackingArea) [self removeTrackingArea:self.trackingArea];
    self.trackingArea = [[NSTrackingArea alloc] initWithRect:self.bounds
                                                     options:(NSTrackingMouseMoved | NSTrackingMouseEnteredAndExited | NSTrackingActiveAlways | NSTrackingInVisibleRect)
                                                       owner:self
                                                    userInfo:nil];
    [self addTrackingArea:self.trackingArea];
}

- (void)mouseExited:(NSEvent *)event {
    if (dragKind == OvDragNone) {
        hasMoved = NO;
        hoveredToolbarIdx = -1;
        [self setNeedsDisplay:YES];
    }
}

- (NSRect)toFullImagePxRect:(NSRect)viewRect {
    CGFloat vw = MAX(1.0, self.bounds.size.width);
    CGFloat vh = MAX(1.0, self.bounds.size.height);
    CGFloat sx = slicePxRect.size.width / vw;
    CGFloat sy = slicePxRect.size.height / vh;
    return NSMakeRect(
        round(slicePxRect.origin.x + viewRect.origin.x * sx),
        round(slicePxRect.origin.y + viewRect.origin.y * sy),
        MAX(1.0, round(viewRect.size.width * sx)),
        MAX(1.0, round(viewRect.size.height * sy))
    );
}

- (void)computeToolbarLayout {
    SnaplexOverlayController *ctrl = self.controller;
    if (!ctrl || !hasSelection || dragKind != OvDragNone || ctrl->mode != 0) {
        toolbarVisible = NO;
        toolbarRect = NSZeroRect;
        return;
    }
    CGFloat vw = self.bounds.size.width;
    CGFloat vh = self.bounds.size.height;
    CGFloat tx = MAX(8.0, MIN(NSMaxX(selRect) - OV_TB_W, vw - OV_TB_W - 8.0));
    CGFloat ty = NSMaxY(selRect) + 8.0;
    if (ty + OV_TB_H + 8.0 > vh) {
        ty = selRect.origin.y - OV_TB_H - 8.0;
    }
    if (ty < 8.0) {
        ty = MAX(8.0, NSMaxY(selRect) - OV_TB_H - 8.0);
    }
    toolbarRect = NSMakeRect(tx, ty, OV_TB_W, OV_TB_H);
    toolbarVisible = YES;
}

- (NSRect)toolbarButtonRect:(NSInteger)idx {
    static const CGFloat widths[6] = { 62, 78, 58, 62, 58, 62 };
    CGFloat x = toolbarRect.origin.x + 4.0;
    for (NSInteger i = 0; i < idx; i++) x += widths[i] + 1.5;
    return NSMakeRect(x, toolbarRect.origin.y + 4.0, widths[idx], OV_TB_H - 8.0);
}

- (NSInteger)hitTestToolbar:(NSPoint)pt {
    if (!toolbarVisible || !NSPointInRect(pt, toolbarRect)) return -1;
    for (NSInteger i = 0; i < OV_TB_COUNT; i++) {
        if (NSPointInRect(pt, [self toolbarButtonRect:i])) return i;
    }
    return -1;
}

- (OvDragKind)hitTestSelection:(NSPoint)pt {
    SnaplexOverlayController *ctrl = self.controller;
    if (!ctrl || !hasSelection || ctrl->mode != 0) return OvDragCreate;
    CGFloat l = selRect.origin.x, t = selRect.origin.y, r = NSMaxX(selRect), b = NSMaxY(selRect);
    CGFloat mx = (l + r) / 2.0, my = (t + b) / 2.0;
    CGFloat hs = 9.0;
    if (fabs(pt.x - l) <= hs && fabs(pt.y - t) <= hs) return OvDragNw;
    if (fabs(pt.x - r) <= hs && fabs(pt.y - t) <= hs) return OvDragNe;
    if (fabs(pt.x - l) <= hs && fabs(pt.y - b) <= hs) return OvDragSw;
    if (fabs(pt.x - r) <= hs && fabs(pt.y - b) <= hs) return OvDragSe;
    if (fabs(pt.x - mx) <= hs && fabs(pt.y - t) <= hs) return OvDragN;
    if (fabs(pt.x - mx) <= hs && fabs(pt.y - b) <= hs) return OvDragS;
    if (fabs(pt.x - l) <= hs && fabs(pt.y - my) <= hs) return OvDragW;
    if (fabs(pt.x - r) <= hs && fabs(pt.y - my) <= hs) return OvDragE;

    if (pt.x >= l && pt.x <= r && fabs(pt.y - t) <= 5.0) return OvDragN;
    if (pt.x >= l && pt.x <= r && fabs(pt.y - b) <= 5.0) return OvDragS;
    if (pt.y >= t && pt.y <= b && fabs(pt.x - l) <= 5.0) return OvDragW;
    if (pt.y >= t && pt.y <= b && fabs(pt.x - r) <= 5.0) return OvDragE;
    if (NSPointInRect(pt, selRect)) return OvDragMove;
    return OvDragCreate;
}

- (void)triggerActionForIdx:(NSInteger)tbIdx {
    SnaplexOverlayController *ctrl = self.controller;
    if (!ctrl) return;
    if (tbIdx == 5) {
        [ctrl emitCancel];
        return;
    }
    if (!hasSelection) return;
    int action = (int)tbIdx; // 0=Copy, 1=OcrCopy, 2=Translate, 3=AskAi, 4=ImageSearch
    [ctrl emitAction:action localPxRect:[self toFullImagePxRect:selRect]];
}

- (void)triggerPrimary {
    SnaplexOverlayController *ctrl = self.controller;
    if (!ctrl || !hasSelection) return;
    int m = ctrl->mode;
    int action = (m == 1) ? 1 : (m == 2 ? 2 : 0);
    [ctrl emitAction:action localPxRect:[self toFullImagePxRect:selRect]];
}

- (void)keyDown:(NSEvent *)event {
    SnaplexOverlayController *ctrl = self.controller;
    if (!ctrl) return;
    unsigned short keyCode = event.keyCode;
    if (keyCode == 53) { // Esc
        [ctrl emitCancel];
        return;
    }
    if (keyCode == 36 || keyCode == 76) { // Return / Enter
        [self triggerPrimary];
        return;
    }
    if ((event.modifierFlags & (NSEventModifierFlagCommand | NSEventModifierFlagControl)) && keyCode == 8) { // Cmd+C / Ctrl+C
        if (hasSelection) {
            [ctrl emitAction:0 localPxRect:[self toFullImagePxRect:selRect]];
        }
        return;
    }
}

- (void)rightMouseDown:(NSEvent *)event {
    SnaplexOverlayController *ctrl = self.controller;
    if (!ctrl) return;
    [ctrl emitCancel];
}

- (void)mouseMoved:(NSEvent *)event {
    SnaplexOverlayController *ctrl = self.controller;
    if (!ctrl) return;
    hasMoved = YES;
    cursorPt = [self convertPoint:event.locationInWindow fromView:nil];
    NSInteger hit = [self hitTestToolbar:cursorPt];
    hoveredToolbarIdx = hit;
    if (hit >= 0) {
        [[NSCursor pointingHandCursor] set];
    } else if (hasSelection && ctrl->mode == 0) {
        OvDragKind k = [self hitTestSelection:cursorPt];
        switch (k) {
            case OvDragMove: [[NSCursor openHandCursor] set]; break;
            case OvDragN: case OvDragS: [[NSCursor resizeUpDownCursor] set]; break;
            case OvDragE: case OvDragW: [[NSCursor resizeLeftRightCursor] set]; break;
            case OvDragNw: case OvDragSe:
            case OvDragNe: case OvDragSw:
                [[NSCursor crosshairCursor] set]; break;
            default: [[NSCursor crosshairCursor] set]; break;
        }
    } else {
        [[NSCursor crosshairCursor] set];
    }
    [self setNeedsDisplay:YES];
}

- (void)mouseDown:(NSEvent *)event {
    SnaplexOverlayController *ctrl = self.controller;
    if (!ctrl) return;
    [self.window makeKeyAndOrderFront:nil];
    [self.window makeFirstResponder:self];
    NSPoint pt = [self convertPoint:event.locationInWindow fromView:nil];
    hasMoved = YES;
    cursorPt = pt;

    if (event.clickCount == 2 && hasSelection && NSPointInRect(pt, selRect) && [self hitTestToolbar:pt] < 0) {
        [self triggerPrimary];
        return;
    }

    NSInteger tbHit = [self hitTestToolbar:pt];
    if (tbHit >= 0) {
        [self triggerActionForIdx:tbHit];
        return;
    }

    OvDragKind kind = [self hitTestSelection:pt];
    [ctrl clearSelectionExcept:self];
    dragKind = kind;
    dragStart = pt;
    if (kind == OvDragCreate) {
        hasSelection = YES;
        selRect = NSMakeRect(pt.x, pt.y, 0, 0);
        dragOrig = selRect;
    } else {
        dragOrig = selRect;
    }
    toolbarVisible = NO;
    [self setNeedsDisplay:YES];
}

- (void)mouseDragged:(NSEvent *)event {
    if (dragKind == OvDragNone) return;
    NSPoint pt = [self convertPoint:event.locationInWindow fromView:nil];
    CGFloat vw = self.bounds.size.width;
    CGFloat vh = self.bounds.size.height;
    pt.x = MAX(0.0, MIN(pt.x, vw));
    pt.y = MAX(0.0, MIN(pt.y, vh));
    cursorPt = pt;
    CGFloat dx = pt.x - dragStart.x;
    CGFloat dy = pt.y - dragStart.y;

    if (dragKind == OvDragCreate) {
        CGFloat x = MIN(dragStart.x, pt.x);
        CGFloat y = MIN(dragStart.y, pt.y);
        selRect = NSMakeRect(x, y, fabs(dx), fabs(dy));
    } else if (dragKind == OvDragMove) {
        selRect = clamp_sel(NSMakeRect(dragOrig.origin.x + dx, dragOrig.origin.y + dy, dragOrig.size.width, dragOrig.size.height), vw, vh);
    } else {
        selRect = resize_sel(dragOrig, dragKind, dx, dy, vw, vh);
    }
    [self setNeedsDisplay:YES];
}

- (void)mouseUp:(NSEvent *)event {
    SnaplexOverlayController *ctrl = self.controller;
    if (!ctrl || dragKind == OvDragNone) return;
    OvDragKind ended = dragKind;
    dragKind = OvDragNone;
    if (ended == OvDragCreate) {
        if (selRect.size.width < OV_MIN_SEL || selRect.size.height < OV_MIN_SEL) {
            hasSelection = NO;
            selRect = NSZeroRect;
            [self setNeedsDisplay:YES];
            return;
        }
        int m = ctrl->mode;
        if (m == 1) {
            [ctrl emitAction:1 localPxRect:[self toFullImagePxRect:selRect]];
            return;
        }
        if (m == 2) {
            [ctrl emitAction:2 localPxRect:[self toFullImagePxRect:selRect]];
            return;
        }
    }
    [self computeToolbarLayout];
    [self setNeedsDisplay:YES];
}

- (void)drawRect:(NSRect)dirtyRect {
    SnaplexOverlayController *ctrl = self.controller;
    if (!ctrl) return;
    CGContextRef ctx = [[NSGraphicsContext currentContext] CGContext];
    CGFloat vw = self.bounds.size.width;
    CGFloat vh = self.bounds.size.height;

    if (sliceImage) {
        CGContextSaveGState(ctx);
        // Flip back for CGContextDrawImage inside isFlipped NSView
        CGContextTranslateCTM(ctx, 0, vh);
        CGContextScaleCTM(ctx, 1.0, -1.0);
        CGContextDrawImage(ctx, CGRectMake(0, 0, vw, vh), sliceImage);
        CGContextRestoreGState(ctx);
    }

    BOOL activeSel = hasSelection && selRect.size.width >= OV_MIN_SEL && selRect.size.height >= OV_MIN_SEL;
    [[NSColor colorWithWhite:0.0 alpha:0.46] setFill];
    if (!activeSel) {
        NSRectFillUsingOperation(self.bounds, NSCompositingOperationSourceOver);
        if (hasMoved) {
            [[NSColor colorWithWhite:1.0 alpha:0.55] setStroke];
            NSBezierPath *ch = [NSBezierPath bezierPath];
            [ch moveToPoint:NSMakePoint(cursorPt.x, 0)];
            [ch lineToPoint:NSMakePoint(cursorPt.x, vh)];
            [ch moveToPoint:NSMakePoint(0, cursorPt.y)];
            [ch lineToPoint:NSMakePoint(vw, cursorPt.y)];
            ch.lineWidth = 0.8;
            [ch stroke];
        }
    } else {
        // Four dark dim rects around selection cutout
        NSRectFillUsingOperation(NSMakeRect(0, 0, vw, selRect.origin.y), NSCompositingOperationSourceOver);
        NSRectFillUsingOperation(NSMakeRect(0, NSMaxY(selRect), vw, vh - NSMaxY(selRect)), NSCompositingOperationSourceOver);
        NSRectFillUsingOperation(NSMakeRect(0, selRect.origin.y, selRect.origin.x, selRect.size.height), NSCompositingOperationSourceOver);
        NSRectFillUsingOperation(NSMakeRect(NSMaxX(selRect), selRect.origin.y, vw - NSMaxX(selRect), selRect.size.height), NSCompositingOperationSourceOver);

        // Selection dashed border
        NSBezierPath *border = [NSBezierPath bezierPathWithRect:selRect];
        CGFloat pattern[2] = { 4.0, 3.0 };
        [border setLineDash:pattern count:2 phase:0.0];
        border.lineWidth = 1.5;
        [ov_hex(0xFFFFFF, 0.9) setStroke];
        [border stroke];

        // 8 resize handles
        if (ctrl->mode == 0) {
            CGFloat l = selRect.origin.x, t = selRect.origin.y, r = NSMaxX(selRect), b = NSMaxY(selRect);
            CGFloat mx = (l + r) / 2.0, my = (t + b) / 2.0;
            NSPoint pts[8] = {
                {l, t}, {mx, t}, {r, t}, {l, my}, {r, my}, {l, b}, {mx, b}, {r, b}
            };
            for (int i = 0; i < 8; i++) {
                NSRect hr = NSMakeRect(pts[i].x - 4.0, pts[i].y - 4.0, 8.0, 8.0);
                [[NSColor whiteColor] setFill];
                NSRectFill(hr);
                [ov_hex(0x171717, 1.0) setStroke];
                NSBezierPath *hp = [NSBezierPath bezierPathWithRect:hr];
                hp.lineWidth = 1.0;
                [hp stroke];
            }
        }

        // Size badge (in this display's native pixel resolution)
        os_unfair_lock_lock(&ctrl->stateLock);
        BOOL dark = ctrl->darkMode;
        os_unfair_lock_unlock(&ctrl->stateLock);
        long long nativeW = MAX(1LL, llround(selRect.size.width * displayScale));
        long long nativeH = MAX(1LL, llround(selRect.size.height * displayScale));
        NSString *badge = [NSString stringWithFormat:@"%lld × %lld px · %d%%", nativeW, nativeH, (int)round(displayScale * 100.0)];
        NSFont *bf = [NSFont monospacedDigitSystemFontOfSize:11.0 weight:NSFontWeightMedium];
        NSDictionary *bAttrs = @{ NSFontAttributeName: bf, NSForegroundColorAttributeName: dark ? ov_hex(0xFAFAFA, 1.0) : ov_hex(0x0A0A0A, 1.0) };
        NSSize bs = [badge sizeWithAttributes:bAttrs];
        CGFloat bw = bs.width + 16.0, bh = 22.0;
        CGFloat bx = MAX(8.0, MIN(selRect.origin.x, vw - bw - 8.0));
        CGFloat by = selRect.origin.y - bh - 6.0;
        if (by < 8.0) by = selRect.origin.y + 6.0;
        NSRect brc = NSMakeRect(bx, by, bw, bh);
        NSBezierPath *bp = [NSBezierPath bezierPathWithRoundedRect:brc xRadius:5.0 yRadius:5.0];
        [(dark ? ov_hex(0x141414, 0.92) : ov_hex(0xFFFFFF, 0.92)) setFill];
        [bp fill];
        [(dark ? ov_hex(0x262626, 1.0) : ov_hex(0xE5E5E5, 1.0)) setStroke];
        bp.lineWidth = 1.0;
        [bp stroke];
        [badge drawAtPoint:NSMakePoint(bx + 8.0, by + (bh - bs.height) / 2.0) withAttributes:bAttrs];
    }

    os_unfair_lock_lock(&ctrl->stateLock);
    BOOL dark = ctrl->darkMode;
    os_unfair_lock_unlock(&ctrl->stateLock);

    // Floating toolbar
    if (toolbarVisible) {
        NSBezierPath *tbp = [NSBezierPath bezierPathWithRoundedRect:toolbarRect xRadius:8.0 yRadius:8.0];
        [(dark ? ov_hex(0x141414, 0.96) : ov_hex(0xFFFFFF, 0.96)) setFill];
        [tbp fill];
        [(dark ? ov_hex(0x262626, 1.0) : ov_hex(0xE5E5E5, 1.0)) setStroke];
        tbp.lineWidth = 1.0;
        [tbp stroke];

        NSArray<NSString *> *titles = @[@"复制 ↵", @"识别文本", @"翻译", @"问AI", @"搜图", @"取消"];
        NSFont *tf = [NSFont systemFontOfSize:12.0 weight:NSFontWeightMedium];
        for (NSInteger i = 0; i < OV_TB_COUNT; i++) {
            NSRect br = [self toolbarButtonRect:i];
            if (hoveredToolbarIdx == i) {
                NSBezierPath *hp = [NSBezierPath bezierPathWithRoundedRect:br xRadius:5.5 yRadius:5.5];
                [(dark ? ov_hex(0x262626, 1.0) : ov_hex(0xF5F5F5, 1.0)) setFill];
                [hp fill];
            }
            NSColor *fg = (hoveredToolbarIdx == i)
                ? (dark ? ov_hex(0xFAFAFA, 1.0) : ov_hex(0x0A0A0A, 1.0))
                : (dark ? ov_hex(0xA3A3A3, 1.0) : ov_hex(0x525252, 1.0));
            NSDictionary *attrs = @{ NSFontAttributeName: tf, NSForegroundColorAttributeName: fg };
            NSSize ts = [titles[i] sizeWithAttributes:attrs];
            [titles[i] drawAtPoint:NSMakePoint(NSMidX(br) - ts.width / 2.0, NSMidY(br) - ts.height / 2.0) withAttributes:attrs];
        }
    }

    // Live 4x magnifier while choosing/dragging
    if (hasMoved && (!activeSel || dragKind != OvDragNone) && sliceImage) {
        CGFloat magSize = 112.0;
        CGFloat ml = (cursorPt.x + 148.0 <= vw) ? cursorPt.x + 18.0 : MAX(8.0, cursorPt.x - 134.0);
        CGFloat mt = (cursorPt.y + 158.0 <= vh) ? cursorPt.y + 18.0 : MAX(8.0, cursorPt.y - 148.0);
        NSRect box = NSMakeRect(ml, mt, magSize, magSize + 24.0);
        NSBezierPath *mp = [NSBezierPath bezierPathWithRoundedRect:box xRadius:8.0 yRadius:8.0];
        [(dark ? ov_hex(0x141414, 0.96) : ov_hex(0xFFFFFF, 0.96)) setFill];
        [mp fill];
        [(dark ? ov_hex(0x262626, 1.0) : ov_hex(0xE5E5E5, 1.0)) setStroke];
        mp.lineWidth = 1.0;
        [mp stroke];

        NSRect imgBox = NSMakeRect(ml + 1.0, mt + 1.0, magSize - 2.0, magSize - 2.0);
        [(dark ? ov_hex(0x0A0A0A, 1.0) : ov_hex(0xF5F5F5, 1.0)) setFill];
        NSRectFill(imgBox);

        CGFloat sx = slicePxRect.size.width / MAX(1.0, vw);
        CGFloat sy = slicePxRect.size.height / MAX(1.0, vh);
        CGFloat sample = 28.0;
        CGRect crop = CGRectMake(
            cursorPt.x * sx - sample / 2.0,
            cursorPt.y * sy - sample / 2.0,
            sample,
            sample
        );
        CGRect imgBounds = CGRectMake(0, 0, (CGFloat)CGImageGetWidth(sliceImage), (CGFloat)CGImageGetHeight(sliceImage));
        CGRect valid = CGRectIntersection(crop, imgBounds);
        if (!CGRectIsEmpty(valid)) {
            CGImageRef magCrop = CGImageCreateWithImageInRect(sliceImage, valid);
            if (magCrop) {
                CGFloat subX = imgBox.origin.x + ((valid.origin.x - crop.origin.x) / sample) * imgBox.size.width;
                CGFloat subY = imgBox.origin.y + ((valid.origin.y - crop.origin.y) / sample) * imgBox.size.height;
                CGFloat subW = (valid.size.width / sample) * imgBox.size.width;
                CGFloat subH = (valid.size.height / sample) * imgBox.size.height;
                CGRect dest = CGRectMake(subX, subY, subW, subH);
                CGContextSaveGState(ctx);
                CGContextClipToRect(ctx, imgBox);
                CGContextSetInterpolationQuality(ctx, kCGInterpolationNone);
                CGContextTranslateCTM(ctx, 0, CGRectGetMaxY(dest) + dest.origin.y);
                CGContextScaleCTM(ctx, 1.0, -1.0);
                CGContextDrawImage(ctx, dest, magCrop);
                CGContextRestoreGState(ctx);
                CGImageRelease(magCrop);
            }
        }
        // Crosshair inside magnifier
        [[NSColor whiteColor] setStroke];
        NSBezierPath *xh = [NSBezierPath bezierPath];
        [xh moveToPoint:NSMakePoint(NSMidX(imgBox), imgBox.origin.y)];
        [xh lineToPoint:NSMakePoint(NSMidX(imgBox), NSMaxY(imgBox))];
        [xh moveToPoint:NSMakePoint(imgBox.origin.x, NSMidY(imgBox))];
        [xh lineToPoint:NSMakePoint(NSMaxX(imgBox), NSMidY(imgBox))];
        xh.lineWidth = 1.0;
        [xh stroke];

        NSString *coord = activeSel
            ? [NSString stringWithFormat:@"%lld×%lld", MAX(1LL, llround(selRect.size.width * displayScale)), MAX(1LL, llround(selRect.size.height * displayScale))]
            : [NSString stringWithFormat:@"%lld, %lld", llround(cursorPt.x * displayScale), llround(cursorPt.y * displayScale)];
        NSFont *cf = [NSFont monospacedDigitSystemFontOfSize:11.0 weight:NSFontWeightRegular];
        NSDictionary *cAttrs = @{ NSFontAttributeName: cf, NSForegroundColorAttributeName: dark ? ov_hex(0xFAFAFA, 1.0) : ov_hex(0x0A0A0A, 1.0) };
        NSSize cs = [coord sizeWithAttributes:cAttrs];
        [coord drawAtPoint:NSMakePoint(ml + (magSize - cs.width) / 2.0, mt + magSize + (24.0 - cs.height) / 2.0) withAttributes:cAttrs];
    }

    // Top-center mode hint capsule when no selection yet
    if (!activeSel) {
        int m = ctrl->mode;
        NSString *hint = (m == 1)
            ? @"识别文本 · 框选松手后弹窗查看 · Esc / 右键取消"
            : (m == 2 ? @"截图翻译 · 框选松手即翻译 · Esc / 右键取消"
                      : @"截图取景 · 拖拽选区，双击或 Enter 复制 · Esc / 右键取消");
        NSFont *hf = [NSFont systemFontOfSize:12.0 weight:NSFontWeightMedium];
        NSDictionary *hAttrs = @{ NSFontAttributeName: hf, NSForegroundColorAttributeName: dark ? ov_hex(0xFAFAFA, 1.0) : ov_hex(0x0A0A0A, 1.0) };
        NSSize hs = [hint sizeWithAttributes:hAttrs];
        CGFloat pw = hs.width + 32.0, ph = 30.0;
        NSRect pr = NSMakeRect((vw - pw) / 2.0, 18.0, pw, ph);
        NSBezierPath *pp = [NSBezierPath bezierPathWithRoundedRect:pr xRadius:15.0 yRadius:15.0];
        [(dark ? ov_hex(0x141414, 0.90) : ov_hex(0xFFFFFF, 0.90)) setFill];
        [pp fill];
        [(dark ? ov_hex(0x262626, 1.0) : ov_hex(0xE5E5E5, 1.0)) setStroke];
        pp.lineWidth = 1.0;
        [pp stroke];
        [hint drawAtPoint:NSMakePoint(pr.origin.x + 16.0, pr.origin.y + (ph - hs.height) / 2.0) withAttributes:hAttrs];
    }
}

@end

@implementation SnaplexOverlayController

- (instancetype)init {
    self = [super init];
    if (self) {
        stateLock = OS_UNFAIR_LOCK_INIT;
        _windows = [NSMutableArray array];
        _views = [NSMutableArray array];
    }
    return self;
}

- (void)dealloc {
    if (fullImage) {
        CGImageRelease(fullImage);
        fullImage = NULL;
    }
}

- (void)clearSelectionExcept:(SnaplexOverlayView *)keepView {
    for (SnaplexOverlayView *v in self.views) {
        if (v != keepView && v->hasSelection) {
            v->hasSelection = NO;
            v->selRect = NSZeroRect;
            v->toolbarVisible = NO;
            [v setNeedsDisplay:YES];
        }
    }
    self.activeSelectionView = keepView;
}

- (void)hideAll {
    os_unfair_lock_lock(&stateLock);
    visible = NO;
    os_unfair_lock_unlock(&stateLock);
    self.previousApp = nil;
    NSArray<SnaplexOverlayWindow *> *oldWindows = [self.windows copy];
    [self.windows removeAllObjects];
    [self.views removeAllObjects];
    self.activeSelectionView = nil;
    if (fullImage) {
        CGImageRelease(fullImage);
        fullImage = NULL;
    }
    for (SnaplexOverlayWindow *w in oldWindows) {
        [w orderOut:nil];
    }
    if (oldWindows.count > 0) {
        dispatch_async(dispatch_get_main_queue(), ^{
            for (SnaplexOverlayWindow *w in oldWindows) {
                [w close];
            }
        });
    }
}

- (void)emitCancel {
    os_unfair_lock_lock(&stateLock);
    if (destroyed) {
        os_unfair_lock_unlock(&stateLock);
        return;
    }
    SnaplexMacOverlayCallback localCb = cb;
    void *localCtx = ctx;
    os_unfair_lock_unlock(&stateLock);

    NSString *fid = frameId ?: @"";
    NSRunningApplication *prev = self.previousApp;
    self.previousApp = nil;
    [self hideAll];
    if (prev && !prev.terminated) {
        [prev activateWithOptions:NSApplicationActivateIgnoringOtherApps];
    }
    if (localCb) {
        localCb(localCtx, fid.UTF8String, -1, 0, 0, 0, 0);
    }
}

- (void)emitAction:(int)action localPxRect:(NSRect)pxRect {
    os_unfair_lock_lock(&stateLock);
    if (destroyed) {
        os_unfair_lock_unlock(&stateLock);
        return;
    }
    SnaplexMacOverlayCallback localCb = cb;
    void *localCtx = ctx;
    os_unfair_lock_unlock(&stateLock);

    NSString *fid = frameId ?: @"";
    NSRunningApplication *prev = (action == 0) ? self.previousApp : nil;
    self.previousApp = nil;
    [self hideAll];
    if (prev && !prev.terminated) {
        [prev activateWithOptions:NSApplicationActivateIgnoringOtherApps];
    }
    if (localCb) {
        localCb(
            localCtx,
            fid.UTF8String,
            action,
            (int32_t)llround(pxRect.origin.x),
            (int32_t)llround(pxRect.origin.y),
            (uint32_t)MAX(1.0, llround(pxRect.size.width)),
            (uint32_t)MAX(1.0, llround(pxRect.size.height))
        );
    }
}

- (void)showWithFrameId:(NSString *)fid
                   mode:(int)ovMode
                   bgra:(NSData *)bgraData
                 frameW:(uint32_t)fw
                 frameH:(uint32_t)fh
                boundsX:(int32_t)bx
                boundsY:(int32_t)by
               maxScale:(double)ms
{
    [self hideAll];
    frameId = [fid copy];
    mode = ovMode;
    frameW = fw;
    frameH = fh;
    boundsX = bx;
    boundsY = by;
    maxScale = ms > 0.1 ? ms : 1.0;

    CGDataProviderRef provider = CGDataProviderCreateWithCFData((__bridge CFDataRef)bgraData);
    CGColorSpaceRef cs = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    if (!cs) cs = CGColorSpaceCreateDeviceRGB();
    CGBitmapInfo info = (CGBitmapInfo)kCGBitmapByteOrder32Little | (CGBitmapInfo)kCGImageAlphaPremultipliedFirst;
    fullImage = CGImageCreate(fw, fh, 8, 32, (size_t)fw * 4, cs, info, provider, NULL, false, kCGRenderingIntentDefault);
    CGColorSpaceRelease(cs);
    CGDataProviderRelease(provider);
    if (!fullImage) return;

    NSArray<NSScreen *> *screens = NSScreen.screens;
    if (!screens || screens.count == 0) {
        CGImageRelease(fullImage);
        fullImage = NULL;
        return;
    }
    CGFloat primH = screens.firstObject.frame.size.height;
    NSPoint mouseAk = [NSEvent mouseLocation];

    NSRunningApplication *front = NSWorkspace.sharedWorkspace.frontmostApplication;
    self.previousApp = (front && front.processIdentifier != getpid()) ? front : nil;

    SnaplexOverlayWindow *keyCandidate = nil;
    SnaplexOverlayWindow *mainCandidate = nil;
    for (NSScreen *screen in screens) {
        NSRect sf = screen.frame;
        SnaplexOverlayWindow *win = [[SnaplexOverlayWindow alloc] initWithContentRect:sf
                                                                            styleMask:NSWindowStyleMaskBorderless
                                                                              backing:NSBackingStoreBuffered
                                                                                defer:NO];
        win.releasedWhenClosed = NO;
        win.level = NSScreenSaverWindowLevel;
        win.opaque = YES;
        win.hasShadow = NO;
        win.acceptsMouseMovedEvents = YES;
        win.hidesOnDeactivate = NO;
        win.collectionBehavior = (NSWindowCollectionBehaviorCanJoinAllSpaces |
                                  NSWindowCollectionBehaviorFullScreenAuxiliary |
                                  NSWindowCollectionBehaviorStationary |
                                  NSWindowCollectionBehaviorIgnoresCycle);

        SnaplexOverlayView *view = [[SnaplexOverlayView alloc] initWithFrame:NSMakeRect(0, 0, sf.size.width, sf.size.height)];
        view.controller = self;
        view->displayScale = screen.backingScaleFactor > 0.1 ? screen.backingScaleFactor : 1.0;

        // Convert this NSScreen's frame to Quartz top-left logical, then into fullImage pixel space
        CGFloat qx = sf.origin.x;
        CGFloat qy = primH - (sf.origin.y + sf.size.height);
        CGRect pxSlice = CGRectMake(
            round(qx * maxScale) - (double)bx,
            round(qy * maxScale) - (double)by,
            round(sf.size.width * maxScale),
            round(sf.size.height * maxScale)
        );
        view->slicePxRect = pxSlice;
        view->sliceImage = CGImageCreateWithImageInRect(fullImage, pxSlice);

        win.contentView = view;
        [win setFrame:sf display:YES];
        [win orderFrontRegardless];
        [self.windows addObject:win];
        [self.views addObject:view];
        if (!keyCandidate && NSPointInRect(mouseAk, sf)) {
            keyCandidate = win;
        }
        if (!mainCandidate || [screen isEqual:NSScreen.mainScreen]) {
            mainCandidate = win;
        }
    }
    if (!keyCandidate) {
        keyCandidate = mainCandidate;
    }

    os_unfair_lock_lock(&stateLock);
    visible = YES;
    os_unfair_lock_unlock(&stateLock);
    [NSApp activateIgnoringOtherApps:YES];
    if (keyCandidate) {
        [keyCandidate makeKeyAndOrderFront:nil];
        [keyCandidate makeFirstResponder:keyCandidate.contentView];
    }
}

@end

void *snaplex_mac_overlay_create(SnaplexMacOverlayCallback cb, void *ctx) {
    @autoreleasepool {
        __block SnaplexOverlayController *ctrl = nil;
        run_overlay_main_sync(^{
            ctrl = [[SnaplexOverlayController alloc] init];
            ctrl->cb = cb;
            ctrl->ctx = ctx;
            ctrl->darkMode = snaplex_mac_system_prefers_dark();
        });
        return (__bridge_retained void *)ctrl;
    }
}

void snaplex_mac_overlay_destroy(void *handle) {
    @autoreleasepool {
        if (!handle) return;
        SnaplexOverlayController *ctrl = (__bridge_transfer SnaplexOverlayController *)handle;
        run_overlay_main_sync(^{
            os_unfair_lock_lock(&ctrl->stateLock);
            ctrl->destroyed = YES;
            ctrl->cb = NULL;
            ctrl->ctx = NULL;
            ctrl->visible = NO;
            os_unfair_lock_unlock(&ctrl->stateLock);
            [ctrl hideAll];
        });
    }
}

void snaplex_mac_overlay_set_dark(void *handle, bool dark) {
    @autoreleasepool {
        if (!handle) return;
        SnaplexOverlayController *ctrl = (__bridge SnaplexOverlayController *)handle;
        os_unfair_lock_lock(&ctrl->stateLock);
        ctrl->darkMode = dark;
        os_unfair_lock_unlock(&ctrl->stateLock);
        run_overlay_main_async(^{
            os_unfair_lock_lock(&ctrl->stateLock);
            BOOL d = ctrl->destroyed;
            os_unfair_lock_unlock(&ctrl->stateLock);
            if (d) return;
            for (SnaplexOverlayView *v in ctrl.views) {
                [v setNeedsDisplay:YES];
            }
        });
    }
}

bool snaplex_mac_overlay_is_visible(void *handle) {
    if (!handle) return false;
    SnaplexOverlayController *ctrl = (__bridge SnaplexOverlayController *)handle;
    os_unfair_lock_lock(&ctrl->stateLock);
    bool v = ctrl->visible && !ctrl->destroyed;
    os_unfair_lock_unlock(&ctrl->stateLock);
    return v;
}

void snaplex_mac_overlay_hide(void *handle) {
    @autoreleasepool {
        if (!handle) return;
        SnaplexOverlayController *ctrl = (__bridge SnaplexOverlayController *)handle;
        run_overlay_main_async(^{
            os_unfair_lock_lock(&ctrl->stateLock);
            BOOL d = ctrl->destroyed;
            os_unfair_lock_unlock(&ctrl->stateLock);
            if (d) return;
            [ctrl hideAll];
        });
    }
}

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
) {
    @autoreleasepool {
        if (!handle || !bgra || frame_w == 0 || frame_h == 0) return;
        SnaplexOverlayController *ctrl = (__bridge SnaplexOverlayController *)handle;
        size_t len = (size_t)frame_w * (size_t)frame_h * 4;
        NSData *copy = [NSData dataWithBytes:bgra length:len];
        NSString *fid = frame_id ? [NSString stringWithUTF8String:frame_id] : @"";
        run_overlay_main_async(^{
            os_unfair_lock_lock(&ctrl->stateLock);
            BOOL d = ctrl->destroyed;
            os_unfair_lock_unlock(&ctrl->stateLock);
            if (d) return;
            [ctrl showWithFrameId:fid
                             mode:mode
                             bgra:copy
                           frameW:frame_w
                           frameH:frame_h
                          boundsX:bounds_x
                          boundsY:bounds_y
                         maxScale:max_scale];
        });
    }
}
