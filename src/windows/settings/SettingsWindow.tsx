import React, { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Toast } from "../../components/Toast";
import type {
  DisplayInfo,
  ProcessMemoryStats,
  ProviderPreset,
  SelectionEvent,
} from "../../types";

export const SettingsWindow: React.FC = () => {
  const [displays, setDisplays] = useState<DisplayInfo[]>([]);
  const [memory, setMemory] = useState<ProcessMemoryStats | null>(null);
  const [presets, setPresets] = useState<ProviderPreset[]>([]);
  const [selPaused, setSelPaused] = useState(false);
  const [selections, setSelections] = useState<SelectionEvent[]>([]);
  const [toast, setToast] = useState<string | null>(null);

  const showToast = (msg: string) => {
    setToast(msg);
    window.setTimeout(() => setToast(null), 3500);
  };

  const refreshTelemetry = async () => {
    try {
      const [d, m, p, paused] = await Promise.all([
        invoke<DisplayInfo[]>("get_displays"),
        invoke<ProcessMemoryStats>("get_memory_stats"),
        invoke<ProviderPreset[]>("get_provider_presets"),
        invoke<boolean>("get_selection_paused"),
      ]);
      setDisplays(d);
      setMemory(m);
      setPresets(p);
      setSelPaused(paused);
    } catch (e) {
      showToast(`读取状态失败: ${String(e)}`);
    }
  };

  useEffect(() => {
    void refreshTelemetry();
    const timer = window.setInterval(() => {
      invoke<ProcessMemoryStats>("get_memory_stats").then(setMemory).catch(() => {});
    }, 3000);

    const unlistenSel = listen<SelectionEvent>("selection-detected", (ev) => {
      setSelections((prev) => [ev.payload, ...prev].slice(0, 8));
    });
    const unlistenToast = listen<string>("snaplex-toast", (ev) => {
      showToast(ev.payload);
    });

    return () => {
      window.clearInterval(timer);
      void unlistenSel.then((fn) => fn());
      void unlistenToast.then((fn) => fn());
    };
  }, []);

  const formatMb = (bytes: number) => (bytes / (1024 * 1024)).toFixed(1);

  return (
    <div className="min-h-screen bg-zinc-950 p-6 text-zinc-100">
      <header className="mb-6 flex items-center justify-between border-b border-zinc-800 pb-4">
        <div>
          <h1 className="text-xl font-semibold tracking-tight text-white">
            Snaplex — 工程底座与 Phase 0 PoC 验证台
          </h1>
          <p className="mt-1 text-xs text-zinc-400">
            Tauri v2 · Rust Core Workspace (`snaplex-core`) · React + TypeScript + Tailwind CSS
          </p>
        </div>
        <div className="flex items-center gap-3 text-xs">
          {memory && (
            <div className="rounded-md border border-zinc-800 bg-zinc-900 px-3 py-1.5 font-mono text-zinc-300">
              WS {formatMb(memory.workingSetBytes)} MB · Private {formatMb(memory.privateUsageBytes)} MB
            </div>
          )}
          <button
            type="button"
            onClick={() => void refreshTelemetry()}
            className="rounded-md border border-zinc-700 bg-zinc-800 px-3 py-1.5 hover:bg-zinc-700"
          >
            刷新
          </button>
        </div>
      </header>

      <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
        {/* PoC 3: 4K Screenshot Overlay */}
        <section className="rounded-xl border border-zinc-800 bg-zinc-900/70 p-4">
          <div className="flex items-center justify-between">
            <h2 className="text-sm font-semibold text-sky-300">PoC 3 · 4K 150% DPI 零拷贝截图</h2>
            <button
              type="button"
              onClick={() =>
                invoke("start_screenshot_overlay").catch((e) => showToast(`截图失败: ${e}`))
              }
              className="rounded-md bg-sky-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-sky-500"
            >
              启动截图遮罩 (Ctrl+Alt+A)
            </button>
          </div>
          <div className="mt-3 space-y-1.5 text-xs">
            {displays.map((d) => (
              <div
                key={d.id}
                className={`rounded border px-2.5 py-1.5 font-mono ${
                  d.isVirtual
                    ? "border-amber-700/60 bg-amber-950/30 text-amber-300"
                    : "border-zinc-800 bg-zinc-950/70 text-zinc-300"
                }`}
              >
                <div className="flex justify-between">
                  <span>
                    {d.deviceName} · {d.width}×{d.height} @ {Math.round(d.scaleFactor * 100)}%
                  </span>
                  <span>{d.isVirtual ? "VIRTUAL (已过滤)" : d.isPrimary ? "PRIMARY" : "EXT"}</span>
                </div>
                <div className="truncate text-[11px] text-zinc-500">
                  {d.adapterName} · pos ({d.x}, {d.y})
                </div>
              </div>
            ))}
          </div>
        </section>

        {/* PoC 2: WS_EX_NOACTIVATE Floating Bar */}
        <section className="rounded-xl border border-zinc-800 bg-zinc-900/70 p-4">
          <h2 className="text-sm font-semibold text-sky-300">
            PoC 2 · WS_EX_NOACTIVATE 无焦点悬浮条对比
          </h2>
          <p className="mt-1.5 text-xs text-zinc-400">
            对比纯 Rust 原生 Win32 动作条与 WebView2 子类化动作条的焦点保持能力。
          </p>
          <div className="mt-3 flex flex-wrap gap-2">
            <button
              type="button"
              onClick={() =>
                invoke("show_native_action_bar", { x: 640, y: 360 }).catch((e) =>
                  showToast(String(e))
                )
              }
              className="rounded-md bg-emerald-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-emerald-500"
            >
              显示原生 Win32 浮条
            </button>
            <button
              type="button"
              onClick={() => void invoke("hide_native_action_bar")}
              className="rounded-md border border-zinc-700 bg-zinc-800 px-3 py-1.5 text-xs hover:bg-zinc-700"
            >
              隐藏原生浮条
            </button>
            <button
              type="button"
              onClick={() =>
                invoke("show_webview_action_bar", { x: 640, y: 420 })
                  .then((n) => showToast(`WebView2 已子类化 ${n} 个 HWND`))
                  .catch((e) => showToast(String(e)))
              }
              className="rounded-md border border-sky-700 bg-sky-950/60 px-3 py-1.5 text-xs text-sky-200 hover:bg-sky-900/60"
            >
              测试 WebView2 浮条
            </button>
          </div>
        </section>

        {/* PoC 1: Live Global Selection Feed */}
        <section className="rounded-xl border border-zinc-800 bg-zinc-900/70 p-4">
          <div className="flex items-center justify-between">
            <h2 className="text-sm font-semibold text-sky-300">PoC 1 · 全局划词实时事件</h2>
            <button
              type="button"
              onClick={() =>
                invoke<boolean>("set_selection_paused", { paused: !selPaused }).then(setSelPaused)
              }
              className={`rounded-md px-3 py-1 text-xs font-medium ${
                selPaused
                  ? "bg-amber-600/80 text-white hover:bg-amber-500"
                  : "bg-zinc-800 text-zinc-200 hover:bg-zinc-700"
              }`}
            >
              {selPaused ? "已暂停 · 点击恢复" : "监听中 · 点击暂停"}
            </button>
          </div>
          <div className="mt-3 max-h-44 space-y-2 overflow-y-auto text-xs">
            {selections.length === 0 ? (
              <p className="text-zinc-500">
                在外部应用（如 Chrome / VS Code / 记事本）拖选或双击文本即可实时观测取词耗时与整句上下文。
              </p>
            ) : (
              selections.map((s, idx) => (
                <div
                  key={idx}
                  className="rounded border border-zinc-800 bg-zinc-950/70 p-2 font-mono"
                >
                  <div className="flex justify-between text-[11px] text-sky-400">
                    <span>
                      {s.payload.sourceApp} · {s.method.toUpperCase()}
                    </span>
                    <span>{s.elapsedMs} ms</span>
                  </div>
                  <div className="mt-1 text-zinc-100">{s.payload.text}</div>
                  {s.payload.surroundingSentence && (
                    <div className="mt-1 text-[11px] text-zinc-500">
                      句境: {s.payload.surroundingSentence}
                    </div>
                  )}
                </div>
              ))
            )}
          </div>
        </section>

        {/* Locked BYOK Provider Presets */}
        <section className="rounded-xl border border-zinc-800 bg-zinc-900/70 p-4">
          <h2 className="text-sm font-semibold text-sky-300">BYOK 供应商预设（已锁定）</h2>
          <div className="mt-3 grid grid-cols-2 gap-2 text-xs">
            {presets.map((p) => (
              <div key={p.id} className="rounded border border-zinc-800 bg-zinc-950/70 p-2">
                <div className="font-medium text-zinc-100">{p.name}</div>
                <div className="truncate font-mono text-[10px] text-zinc-500">{p.baseUrl}</div>
              </div>
            ))}
          </div>
        </section>
      </div>

      <Toast message={toast} />
    </div>
  );
};
