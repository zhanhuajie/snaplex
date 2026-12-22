import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  AlertCircle,
  Copy,
  Languages,
  Loader2,
  MessageSquare,
  ScanText,
  Search,
  X,
} from "lucide-react";
import { useTheme } from "@/hooks/useTheme";
import {
  computeOverlayToolbarAndBadge,
  resizeOverlayRect,
  type OverlayResizeHandle,
} from "../../utils/overlayLayout";
import { isMacOs, modKeyLabel } from "@/utils/platform";
import type { FrameMetadata, PhysicalRect } from "../../types";

type OverlayMode = "normal" | "silent_ocr" | "translate";
type HandleId = OverlayResizeHandle;

interface CssRect {
  x: number;
  y: number;
  w: number;
  h: number;
}

interface InteractionState {
  kind: "create" | "move" | HandleId;
  startX: number;
  startY: number;
  orig: CssRect;
}

const MIN_SELECT_CSS = 4;

function clampRect(r: CssRect, maxW: number, maxH: number): CssRect {
  const w = Math.max(1, Math.min(r.w, maxW));
  const h = Math.max(1, Math.min(r.h, maxH));
  const x = Math.max(0, Math.min(r.x, maxW - w));
  const y = Math.max(0, Math.min(r.y, maxH - h));
  return { x, y, w, h };
}

function findScaleAtPhysicalPoint(
  meta: FrameMetadata | null,
  localPx: number,
  localPy: number
): number | null {
  if (!meta) return null;
  const gx = meta.bounds.x + localPx;
  const gy = meta.bounds.y + localPy;
  const hit = meta.displays.find(
    (d) =>
      !d.isVirtual &&
      gx >= d.x &&
      gx < d.x + d.width &&
      gy >= d.y &&
      gy < d.y + d.height
  );
  return hit ? hit.scaleFactor : meta.primaryScale;
}

export const OverlayWindow: React.FC<{ frameId: string }> = ({ frameId }) => {
  useTheme();
  const overlayMode = useMemo<OverlayMode>(() => {
    const m = new URLSearchParams(window.location.search).get("mode");
    if (m === "silent_ocr" || m === "translate") return m;
    return "normal";
  }, []);

  const [meta, setMeta] = useState<FrameMetadata | null>(null);
  const [imgLoaded, setImgLoaded] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const [rect, setRect] = useState<CssRect | null>(null);
  const [interaction, setInteraction] = useState<InteractionState | null>(null);
  const [cursor, setCursor] = useState({ x: 0, y: 0 });
  const [hasMoved, setHasMoved] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);
  const [viewport, setViewport] = useState(() => ({
    vw: window.innerWidth || 1920,
    vh: window.innerHeight || 1080,
  }));

  useEffect(() => {
    const onResize = () => {
      setViewport({
        vw: window.innerWidth || 1920,
        vh: window.innerHeight || 1080,
      });
    };
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);

  const imgRef = useRef<HTMLImageElement | null>(null);
  const magCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const rectRef = useRef<CssRect | null>(null);
  const interactionRef = useRef<InteractionState | null>(null);
  const busyRef = useRef<boolean>(false);
  const revealSentRef = useRef<boolean>(false);

  const updateRect = useCallback((next: CssRect | null) => {
    rectRef.current = next;
    setRect(next);
  }, []);

  const triggerReveal = useCallback(() => {
    if (revealSentRef.current) return;
    revealSentRef.current = true;
    void invoke("reveal_overlay", { frameId }).catch(() => {});
  }, [frameId]);

  const handleImageReady = useCallback(() => {
    const img = imgRef.current;
    const finishAndReveal = () => {
      setImgLoaded(true);
      // Wait 2 animation frames so Chromium commits the decoded frozen screenshot to the GPU
      // swapchain BEFORE uncloaking, with an 80ms cap in case rAF is throttled on non-cloaked fallback.
      let settled = false;
      const done = () => {
        if (settled) return;
        settled = true;
        triggerReveal();
      };
      const cap = window.setTimeout(done, 80);
      requestAnimationFrame(() => {
        requestAnimationFrame(() => {
          window.clearTimeout(cap);
          done();
        });
      });
    };

    if (img && typeof img.decode === "function") {
      img.decode().then(finishAndReveal).catch(finishAndReveal);
    } else {
      finishAndReveal();
    }
  }, [triggerReveal]);

  // Handle cached/already-complete <img> before React attaches onLoad
  useEffect(() => {
    const img = imgRef.current;
    if (img && img.complete && img.naturalWidth > 0) {
      handleImageReady();
    }
  }, [frameId, handleImageReady]);

  // On Windows WebView2, Tauri custom protocol `snap` is served on `http://snap.localhost/...`;
  // on macOS WKWebView, it is served on `snap://localhost/...`.
  const frameUrl = useMemo(
    () =>
      isMacOs()
        ? `snap://localhost/frame/${encodeURIComponent(frameId)}.bmp`
        : `http://snap.localhost/frame/${encodeURIComponent(frameId)}.bmp`,
    [frameId]
  );

  useEffect(() => {
    invoke<FrameMetadata>("get_frame_metadata", { frameId })
      .then(setMeta)
      .catch((e) => setActionError(`加载截屏元数据失败：${String(e)}`));
  }, [frameId]);

  const getScales = useCallback(() => {
    const vw = window.innerWidth || 1;
    const vh = window.innerHeight || 1;
    const img = imgRef.current;
    const scaleX = meta
      ? meta.width / vw
      : img && img.naturalWidth
      ? img.naturalWidth / vw
      : window.devicePixelRatio || 1;
    const scaleY = meta
      ? meta.height / vh
      : img && img.naturalHeight
      ? img.naturalHeight / vh
      : window.devicePixelRatio || 1;
    return { scaleX, scaleY, vw, vh };
  }, [meta]);

  const toPhysicalRect = useCallback(
    (r: CssRect | null): PhysicalRect | null => {
      if (!r) return null;
      const { scaleX, scaleY } = getScales();
      return {
        x: Math.round(r.x * scaleX),
        y: Math.round(r.y * scaleY),
        width: Math.max(1, Math.round(r.w * scaleX)),
        height: Math.max(1, Math.round(r.h * scaleY)),
      };
    },
    [getScales]
  );

  const physicalRect = useMemo(() => toPhysicalRect(rect), [rect, toPhysicalRect]);

  const physicalCursor = useMemo(() => {
    const { scaleX, scaleY } = getScales();
    return {
      x: Math.round(cursor.x * scaleX),
      y: Math.round(cursor.y * scaleY),
    };
  }, [cursor, getScales]);

  const activeDpiScale = useMemo(() => {
    if (physicalRect) {
      return findScaleAtPhysicalPoint(
        meta,
        physicalRect.x + Math.round(physicalRect.width / 2),
        physicalRect.y + Math.round(physicalRect.height / 2)
      );
    }
    return findScaleAtPhysicalPoint(meta, physicalCursor.x, physicalCursor.y);
  }, [meta, physicalRect, physicalCursor]);

  // Draw zoomed 4x magnifier preview around cursor
  useEffect(() => {
    if (!hasMoved) return;
    const canvas = magCanvasRef.current;
    const img = imgRef.current;
    if (!canvas || !img || !imgLoaded) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const { scaleX, scaleY } = getScales();
    const px = cursor.x * scaleX;
    const py = cursor.y * scaleY;
    const sampleSize = 28;

    ctx.imageSmoothingEnabled = false;
    ctx.fillStyle = "#09090b";
    ctx.fillRect(0, 0, canvas.width, canvas.height);
    ctx.drawImage(
      img,
      px - sampleSize / 2,
      py - sampleSize / 2,
      sampleSize,
      sampleSize,
      0,
      0,
      canvas.width,
      canvas.height
    );
  }, [cursor, hasMoved, imgLoaded, getScales]);

  const handleCancel = useCallback(() => {
    void invoke("cancel_overlay", { frameId });
  }, [frameId]);

  const runCopyImage = useCallback(
    async (target: PhysicalRect | null) => {
      if (!target || target.width < 2 || target.height < 2 || busyRef.current) return;
      busyRef.current = true;
      setActionError(null);
      setBusy("正在复制图像...");
      try {
        await invoke("copy_cropped_frame", { frameId, rect: target });
      } catch (e) {
        setActionError(`复制图像失败：${String(e)}`);
        busyRef.current = false;
        setBusy(null);
      }
    },
    [frameId]
  );

  const runOcrCopy = useCallback(
    async (target: PhysicalRect | null) => {
      if (!target || target.width < 2 || target.height < 2 || busyRef.current) return;
      busyRef.current = true;
      setActionError(null);
      setBusy("正在识别文本...");
      try {
        await invoke("ocr_cropped_frame", {
          frameId,
          rect: target,
        });
      } catch (e) {
        setActionError(`文字识别失败：${String(e)}`);
        busyRef.current = false;
        setBusy(null);
      }
    },
    [frameId]
  );

  const runAskAiCrop = useCallback(
    async (target: PhysicalRect | null) => {
      if (!target || target.width < 2 || target.height < 2 || busyRef.current) return;
      busyRef.current = true;
      setActionError(null);
      setBusy("正在打开问 AI...");
      try {
        await invoke("ask_ai_cropped_frame", { frameId, rect: target });
      } catch (e) {
        setActionError(`打开问 AI 失败：${String(e)}`);
        busyRef.current = false;
        setBusy(null);
      }
    },
    [frameId]
  );

  const runImageSearchCrop = useCallback(
    async (target: PhysicalRect | null) => {
      if (!target || target.width < 2 || target.height < 2 || busyRef.current) return;
      busyRef.current = true;
      setActionError(null);
      setBusy("正在上传截图并搜图...");
      try {
        await invoke("image_search_cropped_frame", { frameId, rect: target });
      } catch (e) {
        setActionError(`搜图失败：${String(e)}`);
        busyRef.current = false;
        setBusy(null);
      }
    },
    [frameId]
  );

  const runTranslateCrop = useCallback(
    async (target: PhysicalRect | null) => {
      if (!target || target.width < 2 || target.height < 2 || busyRef.current) return;
      busyRef.current = true;
      setActionError(null);
      setBusy("正在启动截图翻译...");
      try {
        await invoke("translate_cropped_frame", {
          frameId,
          rect: target,
        });
      } catch (e) {
        setActionError(`截图翻译失败：${String(e)}`);
        busyRef.current = false;
        setBusy(null);
      }
    },
    [frameId]
  );

  const runPrimaryAction = useCallback(
    (target: PhysicalRect | null) => {
      if (overlayMode === "silent_ocr") {
        void runOcrCopy(target);
      } else if (overlayMode === "translate") {
        void runTranslateCrop(target);
      } else {
        void runCopyImage(target);
      }
    },
    [overlayMode, runCopyImage, runOcrCopy, runTranslateCrop]
  );

  const keyHandlersRef = useRef({ handleCancel, runPrimaryAction, runCopyImage, physicalRect });
  keyHandlersRef.current = { handleCancel, runPrimaryAction, runCopyImage, physicalRect };

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        keyHandlersRef.current.handleCancel();
      } else if (e.key === "Enter") {
        e.preventDefault();
        keyHandlersRef.current.runPrimaryAction(keyHandlersRef.current.physicalRect);
      } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "c") {
        e.preventDefault();
        void keyHandlersRef.current.runCopyImage(keyHandlersRef.current.physicalRect);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  const beginHandle = (kind: InteractionState["kind"], e: React.MouseEvent) => {
    e.stopPropagation();
    const curRect = rectRef.current;
    if (e.button !== 0 || busyRef.current || !curRect) return;
    const next: InteractionState = {
      kind,
      startX: e.clientX,
      startY: e.clientY,
      orig: { ...curRect },
    };
    interactionRef.current = next;
    setInteraction(next);
  };

  const applyPointerMove = useCallback(
    (clientX: number, clientY: number) => {
      setHasMoved((prev) => (prev ? prev : true));
      setCursor({ x: clientX, y: clientY });
      const active = interactionRef.current;
      if (!active) return;

      const vw = window.innerWidth || 1;
      const vh = window.innerHeight || 1;
      const clampedX = Math.max(0, Math.min(clientX, vw));
      const clampedY = Math.max(0, Math.min(clientY, vh));
      const dx = clampedX - active.startX;
      const dy = clampedY - active.startY;
      const o = active.orig;

      if (active.kind === "create") {
        const x = Math.min(active.startX, clampedX);
        const y = Math.min(active.startY, clampedY);
        const w = Math.abs(dx);
        const h = Math.abs(dy);
        updateRect({ x, y, w, h });
        return;
      }

      if (active.kind === "move") {
        updateRect(clampRect({ x: o.x + dx, y: o.y + dy, w: o.w, h: o.h }, vw, vh));
        return;
      }

      updateRect(resizeOverlayRect(o, active.kind, dx, dy, vw, vh, MIN_SELECT_CSS));
    },
    [updateRect]
  );

  const handleMouseMove = (e: React.MouseEvent) => {
    applyPointerMove(e.clientX, e.clientY);
  };

  const handleMouseUp = useCallback(() => {
    // Atomically consume active interaction so React onMouseUp + window mouseup never fire twice
    const active = interactionRef.current;
    if (!active) return;
    interactionRef.current = null;
    const kind = active.kind;
    setInteraction(null);

    if (kind === "create") {
      // Always read synchronous rectRef so fast flick-drags in the same frame never see stale state
      const latestRect = rectRef.current;
      // Clear tiny accidental drags (< 4px) so no ghost selection lingers
      if (!latestRect || latestRect.w < MIN_SELECT_CSS || latestRect.h < MIN_SELECT_CSS) {
        updateRect(null);
        return;
      }
      const target = toPhysicalRect(latestRect);
      if (overlayMode === "silent_ocr") {
        void runOcrCopy(target);
      } else if (overlayMode === "translate") {
        void runTranslateCrop(target);
      }
    }
  }, [overlayMode, runOcrCopy, runTranslateCrop, toPhysicalRect, updateRect]);

  // Guarantee mousemove/mouseup finish interaction cleanly even at screen edges
  useEffect(() => {
    if (!interaction) return;
    const onWindowMove = (e: MouseEvent) => applyPointerMove(e.clientX, e.clientY);
    window.addEventListener("mousemove", onWindowMove);
    window.addEventListener("mouseup", handleMouseUp);
    return () => {
      window.removeEventListener("mousemove", onWindowMove);
      window.removeEventListener("mouseup", handleMouseUp);
    };
  }, [interaction, applyPointerMove, handleMouseUp]);

  const hasSelection = Boolean(rect && rect.w >= MIN_SELECT_CSS && rect.h >= MIN_SELECT_CSS);
  const modeHint =
    overlayMode === "silent_ocr"
      ? "识别文本 · 框选松手后弹窗查看 · Esc / 右键取消"
      : overlayMode === "translate"
      ? "截图翻译 · 框选松手即翻译 · Esc / 右键取消"
      : "截图取景 · 拖拽选区，双击或 Enter 复制 · Esc / 右键取消";

  const showMagnifier = hasMoved && (!hasSelection || Boolean(interaction));
  const { vw, vh } = viewport;
  const magLeft = cursor.x + 150 <= vw ? cursor.x + 18 : Math.max(8, cursor.x - 134);
  const magTop = cursor.y + 158 <= vh ? cursor.y + 18 : Math.max(8, cursor.y - 148);

  const handles: { id: HandleId; cursor: string; x: number; y: number }[] = rect
    ? [
        { id: "nw", cursor: "nwse-resize", x: rect.x, y: rect.y },
        { id: "n", cursor: "ns-resize", x: rect.x + rect.w / 2, y: rect.y },
        { id: "ne", cursor: "nesw-resize", x: rect.x + rect.w, y: rect.y },
        { id: "w", cursor: "ew-resize", x: rect.x, y: rect.y + rect.h / 2 },
        { id: "e", cursor: "ew-resize", x: rect.x + rect.w, y: rect.y + rect.h / 2 },
        { id: "sw", cursor: "nesw-resize", x: rect.x, y: rect.y + rect.h },
        { id: "s", cursor: "ns-resize", x: rect.x + rect.w / 2, y: rect.y + rect.h },
        { id: "se", cursor: "nwse-resize", x: rect.x + rect.w, y: rect.y + rect.h },
      ]
    : [];

  // Smart clamped, non-overlapping placement for toolbar and size badge
  const { toolbar: toolbarPos, badge: badgePos } = useMemo(() => {
    if (!rect) {
      return {
        toolbar: { left: 8, top: 8, placement: "below" as const },
        badge: { left: 8, top: 8 },
      };
    }
    const showToolbar = !interaction && overlayMode === "normal";
    return computeOverlayToolbarAndBadge(rect, vw, vh, showToolbar);
  }, [rect, vw, vh, interaction, overlayMode]);

  return (
    <div
      className="relative h-screen w-screen overflow-hidden select-none cursor-crosshair bg-transparent"
      onContextMenu={(e) => {
        e.preventDefault();
        handleCancel();
      }}
      onMouseDown={(e) => {
        if (e.button !== 0 || busyRef.current) return;
        setHasMoved(true);
        setCursor({ x: e.clientX, y: e.clientY });
        const orig = { x: e.clientX, y: e.clientY, w: 0, h: 0 };
        updateRect(orig);
        const next: InteractionState = { kind: "create", startX: e.clientX, startY: e.clientY, orig };
        interactionRef.current = next;
        setInteraction(next);
      }}
      onMouseMove={handleMouseMove}
      onMouseUp={handleMouseUp}
      onDoubleClick={() => {
        if (hasSelection) {
          runPrimaryAction(physicalRect);
        }
      }}
    >
      <img
        ref={imgRef}
        src={frameUrl}
        alt="Frozen Desktop"
        crossOrigin="anonymous"
        draggable={false}
        onLoad={handleImageReady}
        onError={() => {
          setActionError("截屏图像加载失败，请按 Esc 取消后重试");
          triggerReveal();
        }}
        className="pointer-events-none absolute inset-0 h-full w-full object-fill"
      />

      {!hasSelection ? (
        <>
          <div className="pointer-events-none absolute inset-0 bg-black/45" />
          {hasMoved && (
            <>
            <div
              className="pointer-events-none absolute top-0 bottom-0 w-px bg-white/60"
              style={{ left: cursor.x }}
            />
            <div
              className="pointer-events-none absolute left-0 right-0 h-px bg-white/60"
              style={{ top: cursor.y }}
            />
            </>
          )}
        </>
      ) : (
        rect && (
          <>
            <div
              className="pointer-events-none absolute left-0 right-0 top-0 bg-black/45"
              style={{ height: Math.max(0, rect.y) }}
            />
            <div
              className="pointer-events-none absolute left-0 right-0 bottom-0 bg-black/45"
              style={{ top: rect.y + rect.h }}
            />
            <div
              className="pointer-events-none absolute left-0 bg-black/45"
              style={{ top: rect.y, width: Math.max(0, rect.x), height: rect.h }}
            />
            <div
              className="pointer-events-none absolute right-0 bg-black/45"
              style={{ top: rect.y, left: rect.x + rect.w, height: rect.h }}
            />

            {/* Interior drag-to-move zone */}
            <div
              className="absolute cursor-move border-[1.5px] border-dashed border-neutral-400"
              style={{ left: rect.x, top: rect.y, width: rect.w, height: rect.h }}
              onMouseDown={(e) => beginHandle("move", e)}
            />

            {/* Four 6px invisible edge drag strips */}
            {!busy && overlayMode === "normal" && (
              <>
                <div
                  onMouseDown={(e) => beginHandle("n", e)}
                  onDoubleClick={(e) => e.stopPropagation()}
                  style={{ left: rect.x + 8, top: rect.y - 3, width: Math.max(0, rect.w - 16), height: 6, cursor: "ns-resize" }}
                  className="absolute z-10"
                />
                <div
                  onMouseDown={(e) => beginHandle("s", e)}
                  onDoubleClick={(e) => e.stopPropagation()}
                  style={{ left: rect.x + 8, top: rect.y + rect.h - 3, width: Math.max(0, rect.w - 16), height: 6, cursor: "ns-resize" }}
                  className="absolute z-10"
                />
                <div
                  onMouseDown={(e) => beginHandle("w", e)}
                  onDoubleClick={(e) => e.stopPropagation()}
                  style={{ left: rect.x - 3, top: rect.y + 8, width: 6, height: Math.max(0, rect.h - 16), cursor: "ew-resize" }}
                  className="absolute z-10"
                />
                <div
                  onMouseDown={(e) => beginHandle("e", e)}
                  onDoubleClick={(e) => e.stopPropagation()}
                  style={{ left: rect.x + rect.w - 3, top: rect.y + 8, width: 6, height: Math.max(0, rect.h - 16), cursor: "ew-resize" }}
                  className="absolute z-10"
                />
              </>
            )}

            {/* 8 resize handles: 16x16px transparent hit zone wrapping crisp 8x8px visual dot */}
            {!busy &&
              overlayMode === "normal" &&
              handles.map((h) => (
                <div
                  key={h.id}
                  onMouseDown={(e) => beginHandle(h.id, e)}
                  onDoubleClick={(e) => e.stopPropagation()}
                  style={{
                    left: h.x - 8,
                    top: h.y - 8,
                    cursor: h.cursor,
                  }}
                  className="absolute z-20 flex h-4 w-4 items-center justify-center"
                >
                  <span className="h-2.5 w-2.5 rounded-xs border border-neutral-900 bg-white shadow" />
                </div>
              ))}

            {/* Dimension & local-monitor DPI badge */}
            {physicalRect && (
              <div
                className="pointer-events-none absolute z-20 rounded-md border border-border bg-popover/95 px-2.5 py-0.5 font-mono text-xs font-medium text-popover-foreground shadow-lg backdrop-blur-sm"
                style={{ left: badgePos.left, top: badgePos.top }}
              >
                {physicalRect.width} × {physicalRect.height} px
                {activeDpiScale ? ` · ${Math.round(activeDpiScale * 100)}%` : ""}
              </div>
            )}

            {/* Floating Action Toolbar */}
            {!interaction && overlayMode === "normal" && (
              <div
                role="toolbar"
                aria-label="截图选区操作"
                className="absolute z-30 flex items-center gap-1 rounded-lg border border-border bg-popover/95 p-1 text-xs text-popover-foreground shadow-2xl backdrop-blur-md"
                style={{ left: toolbarPos.left, top: toolbarPos.top }}
                onMouseDown={(e) => e.stopPropagation()}
                onDoubleClick={(e) => e.stopPropagation()}
              >
                <button
                  type="button"
                  disabled={Boolean(busy)}
                  onClick={() => void runCopyImage(physicalRect)}
                  title={`复制图像到剪贴板 (Enter / ${modKeyLabel()}C)`}
                  className="inline-flex items-center gap-1.5 rounded-md px-2.5 py-1.5 font-medium text-muted-foreground transition-colors hover:bg-accent hover:text-accent-foreground disabled:opacity-50 cursor-pointer"
                >
                  <Copy className="h-3.5 w-3.5" />
                  <span>复制</span>
                  <span className="text-xs opacity-70">↵</span>
                </button>
                <button
                  type="button"
                  disabled={Boolean(busy)}
                  onClick={() => void runOcrCopy(physicalRect)}
                  title="识别文字并弹窗显示结果"
                  className="inline-flex items-center gap-1.5 rounded-md px-2.5 py-1.5 font-medium text-muted-foreground transition-colors hover:bg-accent hover:text-accent-foreground disabled:opacity-50 cursor-pointer"
                >
                  <ScanText className="h-3.5 w-3.5" />
                  <span>识别文本</span>
                </button>
                <button
                  type="button"
                  disabled={Boolean(busy)}
                  onClick={() => void runTranslateCrop(physicalRect)}
                  title="识别并翻译选区内容"
                  className="inline-flex items-center gap-1.5 rounded-md px-2.5 py-1.5 font-medium text-muted-foreground transition-colors hover:bg-accent hover:text-accent-foreground disabled:opacity-50 cursor-pointer"
                >
                  <Languages className="h-3.5 w-3.5" />
                  <span>翻译</span>
                </button>
                <button
                  type="button"
                  disabled={Boolean(busy)}
                  onClick={() => void runAskAiCrop(physicalRect)}
                  title="带入截图向 AI 提问"
                  className="inline-flex items-center gap-1.5 rounded-md px-2.5 py-1.5 font-medium text-muted-foreground transition-colors hover:bg-accent hover:text-accent-foreground disabled:opacity-50 cursor-pointer"
                >
                  <MessageSquare className="h-3.5 w-3.5" />
                  <span>问AI</span>
                </button>
                <button
                  type="button"
                  disabled={Boolean(busy)}
                  onClick={() => void runImageSearchCrop(physicalRect)}
                  title="以图搜图"
                  className="inline-flex items-center gap-1.5 rounded-md px-2.5 py-1.5 font-medium text-muted-foreground transition-colors hover:bg-accent hover:text-accent-foreground disabled:opacity-50 cursor-pointer"
                >
                  <Search className="h-3.5 w-3.5" />
                  <span>搜图</span>
                </button>
                <div className="mx-0.5 h-4 w-px bg-border" />
                <button
                  type="button"
                  disabled={Boolean(busy)}
                  onClick={handleCancel}
                  aria-label="取消截图"
                  title="取消截图 (Esc)"
                  className="inline-flex items-center gap-1 rounded-md px-2 py-1.5 text-muted-foreground transition-colors hover:bg-accent hover:text-accent-foreground disabled:opacity-50 cursor-pointer"
                >
                  <X className="h-3.5 w-3.5" />
                  <span>取消</span>
                </button>
              </div>
            )}
          </>
        )
      )}

      {/* Live 4x Magnifier (hidden until first cursor movement) */}
      {showMagnifier && (
        <div
          className="pointer-events-none fixed z-30 overflow-hidden rounded-lg border border-border bg-popover/95 shadow-2xl"
          style={{ left: magLeft, top: magTop, width: 116 }}
        >
          <div className="relative h-28 w-28">
            <canvas ref={magCanvasRef} width={112} height={112} className="h-full w-full" />
            <div className="pointer-events-none absolute inset-y-0 left-1/2 w-[3px] -translate-x-1/2 bg-black/75" />
            <div className="pointer-events-none absolute inset-x-0 top-1/2 h-[3px] -translate-y-1/2 bg-black/75" />
            <div className="pointer-events-none absolute inset-y-0 left-1/2 w-px -translate-x-1/2 bg-white" />
            <div className="pointer-events-none absolute inset-x-0 top-1/2 h-px -translate-y-1/2 bg-white" />
          </div>
          <div className="border-t border-border px-1.5 py-1 text-center font-mono text-xs text-popover-foreground">
            {physicalRect && hasSelection
              ? `${physicalRect.width}×${physicalRect.height}`
              : `${physicalCursor.x}, ${physicalCursor.y}`}
          </div>
        </div>
      )}

      {/* Clean Top-Center Mode Capsule (auto-fades while dragging or when selection is active) */}
      <div
        className={`pointer-events-none fixed left-1/2 top-4 z-30 -translate-x-1/2 rounded-full border border-border bg-popover/90 px-4 py-1.5 text-xs font-medium text-popover-foreground shadow-xl backdrop-blur-md transition-opacity duration-150 ${
          busy || !hasSelection ? "opacity-100" : "opacity-0"
        }`}
      >
        {busy ? (
          <span className="inline-flex items-center gap-2 text-popover-foreground">
            <Loader2 className="h-3.5 w-3.5 animate-spin" />
            <span>{busy}</span>
          </span>
        ) : (
          <span>{modeHint}</span>
        )}
      </div>

      {/* Visible Error Banner */}
      {actionError && (
        <div
          role="alert"
          onMouseDown={(e) => e.stopPropagation()}
          onDoubleClick={(e) => e.stopPropagation()}
          className="fixed left-1/2 top-16 z-40 flex max-w-lg -translate-x-1/2 items-center gap-2.5 rounded-xl border border-red-500/60 bg-red-950/95 px-4 py-2.5 text-xs text-red-100 shadow-2xl backdrop-blur"
        >
          <AlertCircle className="h-4 w-4 shrink-0 text-red-300" />
          <span className="flex-1">{actionError}</span>
          <button
            type="button"
            onClick={() => setActionError(null)}
            aria-label="关闭错误提示"
            className="rounded px-2 py-0.5 text-red-200 hover:bg-red-900/70"
          >
            知道了
          </button>
        </div>
      )}
    </div>
  );
};
