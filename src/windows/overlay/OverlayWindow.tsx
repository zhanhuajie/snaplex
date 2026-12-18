import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { FrameMetadata, PhysicalRect } from "../../types";

interface DragBox {
  x0: number;
  y0: number;
  x1: number;
  y1: number;
}

export const OverlayWindow: React.FC<{ frameId: string }> = ({ frameId }) => {
  const [meta, setMeta] = useState<FrameMetadata | null>(null);
  const [imgLoadedMs, setImgLoadedMs] = useState<number | null>(null);
  const [imgError, setImgError] = useState<string | null>(null);
  const [drag, setDrag] = useState<DragBox | null>(null);
  const [isDragging, setIsDragging] = useState(false);
  const [cursor, setCursor] = useState({ x: 0, y: 0 });
  const [busy, setBusy] = useState<string | null>(null);
  const mountTs = useRef<number>(performance.now());

  // On Windows WebView2, Tauri custom protocol `snap` is served on `http://snap.localhost/...`
  const frameUrl = useMemo(
    () => `http://snap.localhost/frame/${encodeURIComponent(frameId)}.bmp`,
    [frameId]
  );

  useEffect(() => {
    invoke<FrameMetadata>("get_frame_metadata", { frameId })
      .then(setMeta)
      .catch((e) => setImgError(String(e)));
  }, [frameId]);

  const normalizedCssRect = useMemo(() => {
    if (!drag) return null;
    const x = Math.min(drag.x0, drag.x1);
    const y = Math.min(drag.y0, drag.y1);
    const w = Math.abs(drag.x1 - drag.x0);
    const h = Math.abs(drag.y1 - drag.y0);
    return { x, y, w, h };
  }, [drag]);

  // Convert CSS logical pixels to exact 1:1 physical pixels using actual frame dimensions vs viewport
  const physicalRect = useMemo((): PhysicalRect | null => {
    if (!normalizedCssRect) return null;
    const vw = window.innerWidth || 1;
    const vh = window.innerHeight || 1;
    const scaleX = meta ? meta.width / vw : window.devicePixelRatio;
    const scaleY = meta ? meta.height / vh : window.devicePixelRatio;
    return {
      x: Math.round(normalizedCssRect.x * scaleX),
      y: Math.round(normalizedCssRect.y * scaleY),
      width: Math.max(1, Math.round(normalizedCssRect.w * scaleX)),
      height: Math.max(1, Math.round(normalizedCssRect.h * scaleY)),
    };
  }, [normalizedCssRect, meta]);

  const handleCancel = useCallback(() => {
    void invoke("cancel_overlay", { frameId });
  }, [frameId]);

  const handleCopyImage = useCallback(async () => {
    if (!physicalRect || physicalRect.width < 2 || physicalRect.height < 2 || busy) return;
    setBusy("正在复制图像...");
    try {
      await invoke("copy_cropped_frame", { frameId, rect: physicalRect });
    } catch (e) {
      console.error(e);
      setBusy(null);
    }
  }, [physicalRect, busy, frameId]);

  const handleOcrCopy = useCallback(async () => {
    if (!physicalRect || physicalRect.width < 2 || physicalRect.height < 2 || busy) return;
    setBusy("正在 RapidOCR 识别...");
    try {
      await invoke("ocr_cropped_frame", {
        frameId,
        rect: physicalRect,
        mergeParagraphs: true,
      });
    } catch (e) {
      console.error(e);
      setBusy(null);
    }
  }, [physicalRect, busy, frameId]);

  const keyHandlersRef = useRef({ handleCancel, handleCopyImage });
  keyHandlersRef.current = { handleCancel, handleCopyImage };

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        keyHandlersRef.current.handleCancel();
      } else if (e.key === "Enter" || (e.ctrlKey && e.key.toLowerCase() === "c")) {
        void keyHandlersRef.current.handleCopyImage();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  const hasSelection = Boolean(
    normalizedCssRect && normalizedCssRect.w > 1 && normalizedCssRect.h > 1
  );

  return (
    <div
      className="relative h-screen w-screen overflow-hidden select-none cursor-crosshair bg-black"
      onContextMenu={(e) => {
        e.preventDefault();
        handleCancel();
      }}
      onMouseDown={(e) => {
        if (e.button !== 0 || busy) return;
        setIsDragging(true);
        setDrag({ x0: e.clientX, y0: e.clientY, x1: e.clientX, y1: e.clientY });
      }}
      onMouseMove={(e) => {
        setCursor({ x: e.clientX, y: e.clientY });
        if (isDragging && drag) {
          setDrag({ ...drag, x1: e.clientX, y1: e.clientY });
        }
      }}
      onMouseUp={() => {
        setIsDragging(false);
      }}
      onDoubleClick={() => {
        void handleCopyImage();
      }}
    >
      {/* Single frozen 4K desktop frame served via zero-Base64 snap:// protocol */}
      <img
        src={frameUrl}
        alt="Frozen Desktop"
        draggable={false}
        onLoad={() => setImgLoadedMs(Math.round(performance.now() - mountTs.current))}
        onError={() => setImgError("snap:// 图像加载失败")}
        className="pointer-events-none absolute inset-0 h-full w-full object-fill"
      />

      {/* Dimming mask: single full-screen layer before selection, or 4 crisp panels around selection (zero 2px offset, zero double-decode) */}
      {!hasSelection ? (
        <>
          <div className="pointer-events-none absolute inset-0 bg-black/45" />
          <div
            className="pointer-events-none absolute top-0 bottom-0 w-px bg-sky-400/60"
            style={{ left: cursor.x }}
          />
          <div
            className="pointer-events-none absolute left-0 right-0 h-px bg-sky-400/60"
            style={{ top: cursor.y }}
          />
        </>
      ) : (
        normalizedCssRect && (
          <>
            {/* Top dim */}
            <div
              className="pointer-events-none absolute left-0 right-0 top-0 bg-black/45"
              style={{ height: Math.max(0, normalizedCssRect.y) }}
            />
            {/* Bottom dim */}
            <div
              className="pointer-events-none absolute left-0 right-0 bottom-0 bg-black/45"
              style={{ top: normalizedCssRect.y + normalizedCssRect.h }}
            />
            {/* Left dim */}
            <div
              className="pointer-events-none absolute left-0 bg-black/45"
              style={{
                top: normalizedCssRect.y,
                width: Math.max(0, normalizedCssRect.x),
                height: normalizedCssRect.h,
              }}
            />
            {/* Right dim */}
            <div
              className="pointer-events-none absolute right-0 bg-black/45"
              style={{
                top: normalizedCssRect.y,
                left: normalizedCssRect.x + normalizedCssRect.w,
                height: normalizedCssRect.h,
              }}
            />

            {/* Crisp outer border ring (does not shift or occlude interior pixels) */}
            <div
              className="pointer-events-none absolute ring-2 ring-sky-400"
              style={{
                left: normalizedCssRect.x,
                top: normalizedCssRect.y,
                width: normalizedCssRect.w,
                height: normalizedCssRect.h,
              }}
            />

            {physicalRect && (
              <div
                className="pointer-events-none absolute rounded bg-zinc-950/90 px-2 py-0.5 font-mono text-xs text-sky-300 shadow"
                style={{
                  left: Math.min(window.innerWidth - 200, Math.max(8, normalizedCssRect.x)),
                  top:
                    normalizedCssRect.y >= 32
                      ? normalizedCssRect.y - 26
                      : normalizedCssRect.y + 8,
                }}
              >
                {physicalRect.width} × {physicalRect.height} px
                {meta ? ` (${Math.round(meta.primaryScale * 100)}% DPI)` : ""}
              </div>
            )}

            {/* Selection action toolbar */}
            {!isDragging && (
              <div
                className="absolute z-20 flex items-center gap-1 rounded-lg border border-zinc-700 bg-zinc-900/95 p-1 text-xs text-zinc-100 shadow-2xl"
                style={{
                  left: Math.min(
                    Math.max(8, window.innerWidth - 240),
                    Math.max(8, normalizedCssRect.x + normalizedCssRect.w - 220)
                  ),
                  top:
                    normalizedCssRect.y + normalizedCssRect.h + 48 <= window.innerHeight
                      ? normalizedCssRect.y + normalizedCssRect.h + 8
                      : Math.max(8, normalizedCssRect.y - 44),
                }}
                onMouseDown={(e) => e.stopPropagation()}
                onDoubleClick={(e) => e.stopPropagation()}
              >
                <button
                  type="button"
                  disabled={Boolean(busy)}
                  onClick={() => void handleCopyImage()}
                  className="rounded px-2.5 py-1 hover:bg-zinc-700/80"
                >
                  复制
                </button>
                <button
                  type="button"
                  disabled={Boolean(busy)}
                  onClick={() => void handleOcrCopy()}
                  className="rounded px-2.5 py-1 text-sky-300 hover:bg-zinc-700/80"
                >
                  识别文本
                </button>
                <button
                  type="button"
                  disabled={Boolean(busy)}
                  onClick={handleCancel}
                  className="rounded px-2.5 py-1 text-zinc-400 hover:bg-zinc-700/80 hover:text-zinc-100"
                >
                  取消
                </button>
              </div>
            )}
          </>
        )
      )}

      {/* Telemetry pill */}
      <div className="pointer-events-none fixed left-3 top-3 rounded bg-zinc-950/80 px-2.5 py-1 font-mono text-[11px] text-zinc-300">
        {imgError
          ? imgError
          : meta
          ? `${meta.width}×${meta.height} · ${meta.captureBackend} ${meta.captureMs}ms · snap:// ${imgLoadedMs ?? "..."}ms`
          : "Loading frozen frame..."}
        {busy ? ` · ${busy}` : " · Esc / 右键取消"}
      </div>
    </div>
  );
};
