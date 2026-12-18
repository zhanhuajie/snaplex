import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { FrameMetadata, PhysicalRect } from "../../types";

type OverlayMode = "normal" | "silent_ocr" | "translate";
type HandleId = "n" | "s" | "e" | "w" | "nw" | "ne" | "sw" | "se";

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

export const OverlayWindow: React.FC<{ frameId: string }> = ({ frameId }) => {
  const overlayMode = useMemo<OverlayMode>(() => {
    const m = new URLSearchParams(window.location.search).get("mode");
    if (m === "silent_ocr" || m === "translate") return m;
    return "normal";
  }, []);

  const [meta, setMeta] = useState<FrameMetadata | null>(null);
  const [imgLoadedMs, setImgLoadedMs] = useState<number | null>(null);
  const [imgError, setImgError] = useState<string | null>(null);
  const [rect, setRect] = useState<CssRect | null>(null);
  const [interaction, setInteraction] = useState<InteractionState | null>(null);
  const [cursor, setCursor] = useState({ x: 0, y: 0 });
  const [busy, setBusy] = useState<string | null>(null);
  const mountTs = useRef<number>(performance.now());
  const imgRef = useRef<HTMLImageElement | null>(null);
  const magCanvasRef = useRef<HTMLCanvasElement | null>(null);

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

  const toPhysicalRect = useCallback(
    (r: CssRect | null): PhysicalRect | null => {
      if (!r) return null;
      const vw = window.innerWidth || 1;
      const vh = window.innerHeight || 1;
      const scaleX = meta ? meta.width / vw : window.devicePixelRatio;
      const scaleY = meta ? meta.height / vh : window.devicePixelRatio;
      return {
        x: Math.round(r.x * scaleX),
        y: Math.round(r.y * scaleY),
        width: Math.max(1, Math.round(r.w * scaleX)),
        height: Math.max(1, Math.round(r.h * scaleY)),
      };
    },
    [meta]
  );

  const physicalRect = useMemo(() => toPhysicalRect(rect), [rect, toPhysicalRect]);

  // Draw zoomed 4x magnifier preview around cursor
  useEffect(() => {
    const canvas = magCanvasRef.current;
    const img = imgRef.current;
    if (!canvas || !img || imgLoadedMs === null) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const vw = window.innerWidth || 1;
    const vh = window.innerHeight || 1;
    const scaleX = (meta ? meta.width : img.naturalWidth) / vw;
    const scaleY = (meta ? meta.height : img.naturalHeight) / vh;
    const px = cursor.x * scaleX;
    const py = cursor.y * scaleY;
    const sampleSize = 28; // 28x28 physical pixels -> 112x112 canvas (4x zoom)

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
  }, [cursor, imgLoadedMs, meta]);

  const handleCancel = useCallback(() => {
    void invoke("cancel_overlay", { frameId });
  }, [frameId]);

  const runCopyImage = useCallback(
    async (target: PhysicalRect | null) => {
      if (!target || target.width < 2 || target.height < 2 || busy) return;
      setBusy("正在复制图像...");
      try {
        await invoke("copy_cropped_frame", { frameId, rect: target });
      } catch (e) {
        console.error(e);
        setBusy(null);
      }
    },
    [busy, frameId]
  );

  const runOcrCopy = useCallback(
    async (target: PhysicalRect | null) => {
      if (!target || target.width < 2 || target.height < 2 || busy) return;
      setBusy("正在识别文本...");
      try {
        await invoke("ocr_cropped_frame", {
          frameId,
          rect: target,
        });
      } catch (e) {
        console.error(e);
        setBusy(null);
      }
    },
    [busy, frameId]
  );

  const runTranslateCrop = useCallback(
    async (target: PhysicalRect | null) => {
      if (!target || target.width < 2 || target.height < 2 || busy) return;
      setBusy("正在启动截图翻译...");
      try {
        await invoke("translate_cropped_frame", {
          frameId,
          rect: target,
        });
      } catch (e) {
        console.error(e);
        setBusy(null);
      }
    },
    [busy, frameId]
  );

  const keyHandlersRef = useRef({ handleCancel, runCopyImage, physicalRect });
  keyHandlersRef.current = { handleCancel, runCopyImage, physicalRect };

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        keyHandlersRef.current.handleCancel();
      } else if (e.key === "Enter" || (e.ctrlKey && e.key.toLowerCase() === "c")) {
        void keyHandlersRef.current.runCopyImage(keyHandlersRef.current.physicalRect);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  const beginHandle = (kind: InteractionState["kind"], e: React.MouseEvent) => {
    e.stopPropagation();
    if (e.button !== 0 || busy || !rect) return;
    setInteraction({
      kind,
      startX: e.clientX,
      startY: e.clientY,
      orig: { ...rect },
    });
  };

  const handleMouseMove = (e: React.MouseEvent) => {
    setCursor({ x: e.clientX, y: e.clientY });
    if (!interaction) return;

    const vw = window.innerWidth || 1;
    const vh = window.innerHeight || 1;
    const dx = e.clientX - interaction.startX;
    const dy = e.clientY - interaction.startY;
    const o = interaction.orig;

    if (interaction.kind === "create") {
      const x = Math.min(interaction.startX, e.clientX);
      const y = Math.min(interaction.startY, e.clientY);
      const w = Math.abs(dx);
      const h = Math.abs(dy);
      setRect({ x, y, w, h });
      return;
    }

    if (interaction.kind === "move") {
      setRect(clampRect({ x: o.x + dx, y: o.y + dy, w: o.w, h: o.h }, vw, vh));
      return;
    }

    let left = o.x;
    let top = o.y;
    let right = o.x + o.w;
    let bottom = o.y + o.h;

    if (interaction.kind.includes("w")) left = Math.min(o.x + dx, right - MIN_SELECT_CSS);
    if (interaction.kind.includes("e")) right = Math.max(o.x + o.w + dx, left + MIN_SELECT_CSS);
    if (interaction.kind.includes("n")) top = Math.min(o.y + dy, bottom - MIN_SELECT_CSS);
    if (interaction.kind.includes("s")) bottom = Math.max(o.y + o.h + dy, top + MIN_SELECT_CSS);

    setRect(
      clampRect(
        {
          x: Math.max(0, left),
          y: Math.max(0, top),
          w: Math.max(MIN_SELECT_CSS, right - left),
          h: Math.max(MIN_SELECT_CSS, bottom - top),
        },
        vw,
        vh
      )
    );
  };

  const handleMouseUp = () => {
    if (!interaction) return;
    const kind = interaction.kind;
    setInteraction(null);

    if (kind === "create" && rect && rect.w >= MIN_SELECT_CSS && rect.h >= MIN_SELECT_CSS) {
      const target = toPhysicalRect(rect);
      if (overlayMode === "silent_ocr") {
        void runOcrCopy(target);
      } else if (overlayMode === "translate") {
        void runTranslateCrop(target);
      }
    }
  };

  const hasSelection = Boolean(rect && rect.w >= MIN_SELECT_CSS && rect.h >= MIN_SELECT_CSS);
  const modeBadge =
    overlayMode === "silent_ocr"
      ? "静默识别复制模式（松手即复制）"
      : overlayMode === "translate"
      ? "截图翻译模式（松手即翻译）"
      : "截图取景模式";

  const showMagnifier = !hasSelection || Boolean(interaction);
  const magLeft =
    cursor.x + 148 <= window.innerWidth ? cursor.x + 18 : Math.max(8, cursor.x - 134);
  const magTop =
    cursor.y + 156 <= window.innerHeight ? cursor.y + 18 : Math.max(8, cursor.y - 148);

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

  return (
    <div
      className="relative h-screen w-screen overflow-hidden select-none cursor-crosshair bg-black"
      onContextMenu={(e) => {
        e.preventDefault();
        handleCancel();
      }}
      onMouseDown={(e) => {
        if (e.button !== 0 || busy) return;
        const orig = { x: e.clientX, y: e.clientY, w: 0, h: 0 };
        setRect(orig);
        setInteraction({ kind: "create", startX: e.clientX, startY: e.clientY, orig });
      }}
      onMouseMove={handleMouseMove}
      onMouseUp={handleMouseUp}
      onDoubleClick={() => {
        void runCopyImage(physicalRect);
      }}
    >
      <img
        ref={imgRef}
        src={frameUrl}
        alt="Frozen Desktop"
        draggable={false}
        onLoad={() => setImgLoadedMs(Math.round(performance.now() - mountTs.current))}
        onError={() => setImgError("snap:// 图像加载失败")}
        className="pointer-events-none absolute inset-0 h-full w-full object-fill"
      />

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
              className="absolute cursor-move ring-2 ring-sky-400"
              style={{ left: rect.x, top: rect.y, width: rect.w, height: rect.h }}
              onMouseDown={(e) => beginHandle("move", e)}
            />

            {/* 8 resize handles */}
            {!busy &&
              overlayMode === "normal" &&
              handles.map((h) => (
                <div
                  key={h.id}
                  onMouseDown={(e) => beginHandle(h.id, e)}
                  style={{
                    left: h.x - 4,
                    top: h.y - 4,
                    cursor: h.cursor,
                  }}
                  className="absolute z-10 h-2 w-2 rounded-xs border border-white bg-sky-400 shadow"
                />
              ))}

            {physicalRect && (
              <div
                className="pointer-events-none absolute rounded bg-zinc-950/90 px-2 py-0.5 font-mono text-xs text-sky-300 shadow"
                style={{
                  left: Math.min(window.innerWidth - 220, Math.max(8, rect.x)),
                  top: rect.y >= 32 ? rect.y - 26 : rect.y + 8,
                }}
              >
                {physicalRect.width} × {physicalRect.height} px
                {meta ? ` (${Math.round(meta.primaryScale * 100)}% DPI)` : ""}
              </div>
            )}

            {!interaction && overlayMode === "normal" && (
              <div
                className="absolute z-20 flex items-center gap-1 rounded-lg border border-zinc-700 bg-zinc-900/95 p-1 text-xs text-zinc-100 shadow-2xl"
                style={{
                  left: Math.min(
                    Math.max(8, window.innerWidth - 310),
                    Math.max(8, rect.x + rect.w - 290)
                  ),
                  top:
                    rect.y + rect.h + 48 <= window.innerHeight
                      ? rect.y + rect.h + 8
                      : Math.max(8, rect.y - 44),
                }}
                onMouseDown={(e) => e.stopPropagation()}
                onDoubleClick={(e) => e.stopPropagation()}
              >
                <button
                  type="button"
                  disabled={Boolean(busy)}
                  onClick={() => void runCopyImage(physicalRect)}
                  className="rounded px-2.5 py-1 hover:bg-zinc-700/80"
                >
                  复制
                </button>
                <button
                  type="button"
                  disabled={Boolean(busy)}
                  onClick={() => void runOcrCopy(physicalRect)}
                  className="rounded px-2.5 py-1 text-sky-300 hover:bg-zinc-700/80"
                >
                  识别文本
                </button>
                <button
                  type="button"
                  disabled={Boolean(busy)}
                  onClick={() => void runTranslateCrop(physicalRect)}
                  className="rounded px-2.5 py-1 text-emerald-300 hover:bg-zinc-700/80"
                >
                  翻译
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

      {/* Live 4x Magnifier */}
      {showMagnifier && (
        <div
          className="pointer-events-none fixed z-30 overflow-hidden rounded-lg border border-zinc-600 bg-zinc-950/95 shadow-2xl"
          style={{ left: magLeft, top: magTop, width: 114 }}
        >
          <div className="relative h-28 w-28">
            <canvas ref={magCanvasRef} width={112} height={112} className="h-full w-full" />
            <div className="pointer-events-none absolute inset-y-0 left-1/2 w-px bg-sky-400/75" />
            <div className="pointer-events-none absolute inset-x-0 top-1/2 h-px bg-sky-400/75" />
          </div>
          <div className="border-t border-zinc-800 px-1.5 py-0.5 text-center font-mono text-[10px] text-zinc-300">
            {physicalRect
              ? `${physicalRect.width}×${physicalRect.height}`
              : `${Math.round(cursor.x * (meta?.primaryScale || 1))},${Math.round(
                  cursor.y * (meta?.primaryScale || 1)
                )}`}
          </div>
        </div>
      )}

      {/* Telemetry & Mode pill */}
      <div className="pointer-events-none fixed left-3 top-3 rounded bg-zinc-950/85 px-2.5 py-1 font-mono text-[11px] text-zinc-300">
        {imgError
          ? imgError
          : meta
          ? `${modeBadge} · ${meta.width}×${meta.height} · ${meta.captureBackend} ${meta.captureMs}ms · snap:// ${imgLoadedMs ?? "..."}ms`
          : "Loading frozen frame..."}
        {busy ? ` · ${busy}` : " · Esc / 右键取消"}
      </div>
    </div>
  );
};
