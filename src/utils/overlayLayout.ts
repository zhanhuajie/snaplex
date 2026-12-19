export interface OverlayCssRect {
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface ToolbarLayout {
  left: number;
  top: number;
  placement: "below" | "inside" | "above";
}

export interface BadgeLayout {
  left: number;
  top: number;
}

export const OVERLAY_TOOLBAR_WIDTH = 344;
export const OVERLAY_TOOLBAR_HEIGHT = 42;
export const OVERLAY_BADGE_WIDTH = 190;
export const OVERLAY_BADGE_HEIGHT = 26;

/**
 * Computes clamped, non-overlapping screen coordinates for the screenshot selection toolbar
 * and dimension badge within a `(vw, vh)` viewport.
 */
export function computeOverlayToolbarAndBadge(
  rect: OverlayCssRect,
  vw: number,
  vh: number,
  showToolbar: boolean
): { toolbar: ToolbarLayout; badge: BadgeLayout } {
  const maxToolbarLeft = Math.max(8, vw - OVERLAY_TOOLBAR_WIDTH - 8);
  const clampedRightAligned = Math.min(
    maxToolbarLeft,
    Math.max(8, rect.x + rect.w - OVERLAY_TOOLBAR_WIDTH)
  );

  let toolbar: ToolbarLayout;
  if (rect.y + rect.h + OVERLAY_TOOLBAR_HEIGHT + 10 <= vh) {
    toolbar = {
      left: clampedRightAligned,
      top: rect.y + rect.h + 10,
      placement: "below",
    };
  } else if (rect.h >= 92) {
    const insideLeft = Math.min(
      maxToolbarLeft,
      Math.max(8, rect.x + rect.w - OVERLAY_TOOLBAR_WIDTH - 8)
    );
    toolbar = {
      left: insideLeft,
      top: rect.y + rect.h - OVERLAY_TOOLBAR_HEIGHT - 8,
      placement: "inside",
    };
  } else {
    toolbar = {
      left: clampedRightAligned,
      top: Math.max(8, rect.y - OVERLAY_TOOLBAR_HEIGHT - 10),
      placement: "above",
    };
  }

  const maxBadgeLeft = Math.max(8, vw - OVERLAY_BADGE_WIDTH - 8);
  const badgeLeft = Math.min(maxBadgeLeft, Math.max(8, rect.x));
  const toolbarIsAbove = showToolbar && toolbar.placement === "above";
  const collidesAbove =
    toolbarIsAbove &&
    badgeLeft + OVERLAY_BADGE_WIDTH >= toolbar.left - 6 &&
    badgeLeft <= toolbar.left + OVERLAY_TOOLBAR_WIDTH + 6;

  let badge: BadgeLayout;
  if (rect.y >= OVERLAY_BADGE_HEIGHT + 10 && !collidesAbove) {
    badge = { left: badgeLeft, top: rect.y - OVERLAY_BADGE_HEIGHT - 6 };
  } else if (collidesAbove && toolbar.top >= OVERLAY_BADGE_HEIGHT + 12) {
    // Place badge cleanly above the toolbar so thin bottom-edge selections remain unobstructed
    badge = { left: badgeLeft, top: toolbar.top - OVERLAY_BADGE_HEIGHT - 6 };
  } else {
    badge = {
      left: Math.min(maxBadgeLeft, Math.max(8, rect.x + 8)),
      top: Math.min(Math.max(8, vh - OVERLAY_BADGE_HEIGHT - 8), rect.y + 8),
    };
  }

  return { toolbar, badge };
}

export type OverlayResizeHandle = "n" | "s" | "e" | "w" | "nw" | "ne" | "sw" | "se";

/**
 * Resizes an overlay selection rectangle by dragging one of its 8 handles, keeping the opposite
 * edge anchored even when the dragged handle crosses viewport boundaries (`0..vw`, `0..vh`).
 */
export function resizeOverlayRect(
  orig: OverlayCssRect,
  handle: OverlayResizeHandle,
  dx: number,
  dy: number,
  vw: number,
  vh: number,
  minSize = 4
): OverlayCssRect {
  let left = orig.x;
  let top = orig.y;
  let right = orig.x + orig.w;
  let bottom = orig.y + orig.h;

  if (handle.includes("w")) {
    left = Math.max(0, Math.min(orig.x + dx, right - minSize));
  }
  if (handle.includes("e")) {
    right = Math.min(vw, Math.max(orig.x + orig.w + dx, left + minSize));
  }
  if (handle.includes("n")) {
    top = Math.max(0, Math.min(orig.y + dy, bottom - minSize));
  }
  if (handle.includes("s")) {
    bottom = Math.min(vh, Math.max(orig.y + orig.h + dy, top + minSize));
  }

  return {
    x: left,
    y: top,
    w: Math.max(minSize, right - left),
    h: Math.max(minSize, bottom - top),
  };
}
