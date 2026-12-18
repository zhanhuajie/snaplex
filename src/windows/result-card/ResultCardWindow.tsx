import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Channel, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  AlertTriangle,
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  Pin,
  PinOff,
  RefreshCw,
  Settings,
  Sparkles,
  Square,
  X,
} from "lucide-react";
import { MarkdownView } from "../../components/MarkdownView";
import { Toast } from "../../components/Toast";
import type {
  AiError,
  AiStreamEvent,
  IntensiveMode,
  ResolvedIntensiveMode,
  ResultCardInitPayload,
  TextPayload,
} from "../../types";

const INTENSIVE_TABS: { id: ResolvedIntensiveMode; label: string }[] = [
  { id: "word", label: "单词" },
  { id: "phrase", label: "短语" },
  { id: "sentence", label: "句子" },
  { id: "zh_to_en", label: "中译英" },
];

function extractFirstTwoSentences(text: string): string {
  const parts = text.match(/[^.!?。！？\n]+[.!?。！？]?/g);
  if (!parts || parts.length <= 2) return text;
  return parts.slice(0, 2).join(" ").trim();
}

function parseVlmTags(raw: string): { translation: string; source: string | null } {
  const tOpen = raw.indexOf("<translation>");
  const sOpen = raw.indexOf("<source>");

  if (tOpen === -1 && sOpen === -1) {
    return { translation: raw, source: null };
  }

  let translation = raw;
  if (tOpen !== -1) {
    const afterOpen = raw.slice(tOpen + "<translation>".length);
    const tClose = afterOpen.indexOf("</translation>");
    translation = tClose !== -1 ? afterOpen.slice(0, tClose) : afterOpen;
  }

  let source: string | null = null;
  if (sOpen !== -1) {
    const afterOpen = raw.slice(sOpen + "<source>".length);
    const sClose = afterOpen.indexOf("</source>");
    source = (sClose !== -1 ? afterOpen.slice(0, sClose) : afterOpen).trim();
  }

  return { translation: translation.trim(), source };
}

export const ResultCardWindow: React.FC = () => {
  const [task, setTask] = useState<ResultCardInitPayload | null>(null);
  const [markdown, setMarkdown] = useState("");
  const [streaming, setStreaming] = useState(false);
  const [modelId, setModelId] = useState<string | null>(null);
  const [resolvedMode, setResolvedMode] = useState<ResolvedIntensiveMode>("sentence");
  const [fromCache, setFromCache] = useState(false);
  const [elapsedMs, setElapsedMs] = useState<number | null>(null);
  const [error, setError] = useState<AiError | null>(null);
  const [sourceOpen, setSourceOpen] = useState(false);
  const [pinned, setPinned] = useState(false);
  const [copied, setCopied] = useState(false);
  const [toast, setToast] = useState<string | null>(null);
  const [longTextAccepted, setLongTextAccepted] = useState(false);

  const activeRequestIdRef = useRef<string | null>(null);

  const showToast = (msg: string) => {
    setToast(msg);
    window.setTimeout(() => setToast(null), 2600);
  };

  const cancelActiveStream = useCallback(async () => {
    const reqId = activeRequestIdRef.current;
    if (reqId) {
      activeRequestIdRef.current = null;
      await invoke("cancel_ai_stream", { requestId: reqId }).catch(() => {});
      setStreaming(false);
    }
  }, []);

  const runTaskStream = useCallback(
    async (
      currentTask: ResultCardInitPayload,
      overrideMode?: IntensiveMode,
      bypassCache = false,
      textOverride?: string,
      allowLongText = false
    ) => {
      await cancelActiveStream();

      if (currentTask.kind === "screenshot_ocr_empty") {
        setMarkdown("");
        setError(null);
        setStreaming(false);
        return;
      }

      const payload: TextPayload | undefined = currentTask.payload
        ? {
            ...currentTask.payload,
            text: textOverride ?? currentTask.payload.text,
          }
        : undefined;

      if (
        currentTask.kind === "intensive" &&
        payload &&
        payload.text.length > 1500 &&
        !allowLongText &&
        !textOverride
      ) {
        setMarkdown("");
        setError(null);
        setStreaming(false);
        return;
      }

      const reqId = crypto.randomUUID();
      activeRequestIdRef.current = reqId;
      setMarkdown("");
      setError(null);
      setStreaming(true);
      setFromCache(false);
      setElapsedMs(null);

      const channel = new Channel<AiStreamEvent>();
      channel.onmessage = (ev) => {
        if (activeRequestIdRef.current !== reqId) return;
        switch (ev.event) {
          case "started":
            setModelId(ev.modelId);
            setFromCache(ev.fromCache);
            if (ev.resolvedMode) setResolvedMode(ev.resolvedMode);
            break;
          case "delta":
            setMarkdown((prev) => prev + ev.delta);
            break;
          case "done":
            setMarkdown(ev.fullText);
            setFromCache(ev.fromCache);
            setElapsedMs(ev.elapsedMs);
            setStreaming(false);
            activeRequestIdRef.current = null;
            break;
          case "error":
            setStreaming(false);
            activeRequestIdRef.current = null;
            if (ev.error.kind !== "cancelled") {
              setError(ev.error);
            }
            break;
        }
      };

      try {
        if (
          (currentTask.kind === "translate" || currentTask.kind === "screenshot_translate") &&
          payload
        ) {
          await invoke("start_translate_stream", {
            requestId: reqId,
            payload,
            targetLang: currentTask.targetLang,
            channel,
          });
        } else if (currentTask.kind === "intensive" && payload) {
          await invoke("start_intensive_stream", {
            requestId: reqId,
            payload,
            requestedMode: overrideMode ?? currentTask.requestedMode,
            bypassCache,
            channel,
          });
        } else if (
          currentTask.kind === "screenshot_vlm_translate" &&
          currentTask.imageDataUrl
        ) {
          await invoke("start_vlm_translate_stream", {
            requestId: reqId,
            imageDataUrl: currentTask.imageDataUrl,
            targetLang: currentTask.targetLang,
            channel,
          });
        }
      } catch (e) {
        if (activeRequestIdRef.current === reqId) {
          setStreaming(false);
          activeRequestIdRef.current = null;
          setError({ kind: "network", message: String(e) });
        }
      }
    },
    [cancelActiveStream]
  );

  const loadTask = useCallback(
    (nextTask: ResultCardInitPayload) => {
      setTask(nextTask);
      setLongTextAccepted(false);
      setSourceOpen(false);
      void runTaskStream(nextTask, nextTask.requestedMode, false, undefined, false);
    },
    [runTaskStream]
  );

  useEffect(() => {
    invoke<ResultCardInitPayload | null>("get_pending_card_task")
      .then((t) => {
        if (t) loadTask(t);
      })
      .catch(console.error);

    const unlisten = listen<ResultCardInitPayload>("result-card-update", (ev) => {
      loadTask(ev.payload);
    });
    return () => {
      void unlisten.then((fn) => fn());
      void cancelActiveStream();
    };
  }, [loadTask, cancelActiveStream]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        if (streaming) {
          void cancelActiveStream();
        } else {
          void getCurrentWindow().close();
        }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [streaming, cancelActiveStream]);

  const parsedVlm = useMemo(() => {
    if (task?.kind === "screenshot_vlm_translate") {
      return parseVlmTags(markdown);
    }
    return { translation: markdown, source: task?.payload?.text ?? null };
  }, [markdown, task]);

  const displayBody = parsedVlm.translation;
  const sourceText = parsedVlm.source;

  const isLongIntensiveBlocked =
    task?.kind === "intensive" &&
    Boolean(task.payload && task.payload.text.length > 1500) &&
    !longTextAccepted &&
    !markdown &&
    !streaming;

  const handleCopyResult = () => {
    if (!displayBody.trim()) return;
    void navigator.clipboard.writeText(displayBody).then(() => {
      setCopied(true);
      showToast("已复制结果");
      window.setTimeout(() => setCopied(false), 1500);
    });
  };

  const handleTogglePin = async () => {
    const next = !pinned;
    setPinned(next);
    await invoke("set_window_pinned", { label: "result-card", pinned: next }).catch(() => {});
  };

  const handleSwitchToIntensive = () => {
    if (!task) return;
    const text = sourceText?.trim() || displayBody.trim();
    if (!text) return;
    const nextTask: ResultCardInitPayload = {
      taskId: crypto.randomUUID(),
      kind: "intensive",
      payload: {
        text,
        surroundingSentence: task.payload?.surroundingSentence,
        sourceApp: task.payload?.sourceApp ?? "屏幕截图",
        sourceType: task.payload?.sourceType ?? "screenshot_ocr",
      },
      targetLang: task.targetLang,
      requestedMode: "auto",
    };
    loadTask(nextTask);
  };

  const handleSwitchToTranslate = () => {
    if (!task?.payload) return;
    const nextTask: ResultCardInitPayload = {
      taskId: crypto.randomUUID(),
      kind: "translate",
      payload: task.payload,
      targetLang: task.targetLang,
      requestedMode: "auto",
    };
    loadTask(nextTask);
  };

  const handleOpenAskAi = () => {
    const text = sourceText?.trim() || task?.payload?.text || displayBody.trim();
    if (!text) return;
    void invoke("open_ask_ai_with_payload", {
      payload: {
        text,
        surroundingSentence: task?.payload?.surroundingSentence,
        sourceApp: task?.payload?.sourceApp ?? "Snaplex",
        sourceType: task?.payload?.sourceType ?? "selection",
      } satisfies TextPayload,
    });
  };

  const titleLabel =
    task?.kind === "intensive"
      ? "英语精翻"
      : task?.kind === "screenshot_vlm_translate"
      ? "截图翻译 (VLM 直译)"
      : task?.kind === "screenshot_translate"
      ? "截图翻译 (OCR + LLM)"
      : task?.kind === "screenshot_ocr_empty"
      ? "截图翻译"
      : "快速翻译";

  return (
    <div className="flex h-screen w-screen flex-col bg-zinc-950 text-zinc-100">
      {/* Header */}
      <header className="flex items-center justify-between border-b border-zinc-800 bg-zinc-900/80 px-3.5 py-2.5">
        <div className="flex items-center gap-2">
          <span className="text-xs font-semibold text-sky-300">{titleLabel}</span>
          {modelId && (
            <span className="rounded bg-zinc-800 px-1.5 py-0.5 font-mono text-[10px] text-zinc-400">
              {modelId}
            </span>
          )}
          {fromCache && (
            <span className="rounded bg-emerald-950/80 px-1.5 py-0.5 text-[10px] text-emerald-300 border border-emerald-800/60">
              缓存 0 Token
            </span>
          )}
          {elapsedMs !== null && !streaming && (
            <span className="font-mono text-[10px] text-zinc-500">{elapsedMs} ms</span>
          )}
        </div>

        <div className="flex items-center gap-1">
          {streaming ? (
            <button
              type="button"
              onClick={() => void cancelActiveStream()}
              title="停止生成 (Esc)"
              className="inline-flex items-center gap-1 rounded px-2 py-1 text-xs text-amber-300 hover:bg-zinc-800"
            >
              <Square className="h-3.5 w-3.5 fill-current" />
              <span>停止</span>
            </button>
          ) : (
            task &&
            task.kind !== "screenshot_ocr_empty" && (
              <button
                type="button"
                onClick={() => void runTaskStream(task, resolvedMode, true, undefined, longTextAccepted)}
                title="重新生成（绕过缓存）"
                className="rounded p-1.5 text-zinc-400 hover:bg-zinc-800 hover:text-zinc-100"
              >
                <RefreshCw className="h-3.5 w-3.5" />
              </button>
            )
          )}
          <button
            type="button"
            onClick={handleCopyResult}
            disabled={!displayBody.trim()}
            title="复制结果"
            className="rounded p-1.5 text-zinc-400 hover:bg-zinc-800 hover:text-zinc-100 disabled:opacity-40"
          >
            {copied ? (
              <Check className="h-3.5 w-3.5 text-emerald-400" />
            ) : (
              <Copy className="h-3.5 w-3.5" />
            )}
          </button>
          <button
            type="button"
            onClick={() => void handleTogglePin()}
            title={pinned ? "取消置顶" : "置顶窗口"}
            className={`rounded p-1.5 hover:bg-zinc-800 ${
              pinned ? "text-sky-400" : "text-zinc-400 hover:text-zinc-100"
            }`}
          >
            {pinned ? <Pin className="h-3.5 w-3.5" /> : <PinOff className="h-3.5 w-3.5" />}
          </button>
          <button
            type="button"
            onClick={() => void getCurrentWindow().close()}
            title="关闭 (Esc)"
            className="rounded p-1.5 text-zinc-400 hover:bg-zinc-800 hover:text-red-300"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      </header>

      {/* Intensive granularity switcher */}
      {task?.kind === "intensive" && (
        <div className="flex items-center justify-between border-b border-zinc-800/80 bg-zinc-900/40 px-3.5 py-1.5 text-xs">
          <div className="flex items-center gap-1">
            {INTENSIVE_TABS.map((tab) => {
              const active = resolvedMode === tab.id;
              return (
                <button
                  key={tab.id}
                  type="button"
                  onClick={() => {
                    setResolvedMode(tab.id);
                    setLongTextAccepted(true);
                    void runTaskStream(task, tab.id, false, undefined, true);
                  }}
                  className={`rounded px-2.5 py-1 transition ${
                    active
                      ? "bg-sky-600 font-medium text-white"
                      : "text-zinc-400 hover:bg-zinc-800 hover:text-zinc-200"
                  }`}
                >
                  {tab.label}
                </button>
              );
            })}
          </div>
          {task.payload?.sourceApp && (
            <span className="font-mono text-[10px] text-zinc-500">{task.payload.sourceApp}</span>
          )}
        </div>
      )}

      {/* Collapsible Source Text */}
      {sourceText && (
        <div className="border-b border-zinc-800/80 bg-zinc-900/25 px-3.5 py-1.5">
          <div className="flex items-center justify-between">
            <button
              type="button"
              onClick={() => setSourceOpen((v) => !v)}
              className="flex items-center gap-1 text-xs text-zinc-400 hover:text-zinc-200"
            >
              {sourceOpen ? (
                <ChevronDown className="h-3.5 w-3.5" />
              ) : (
                <ChevronRight className="h-3.5 w-3.5" />
              )}
              <span>查看原文（{sourceText.length} 字）</span>
            </button>
            <button
              type="button"
              onClick={() => {
                void navigator.clipboard.writeText(sourceText);
                showToast("已复制原文");
              }}
              className="rounded px-1.5 py-0.5 text-[11px] text-zinc-400 hover:bg-zinc-800 hover:text-zinc-200"
            >
              复制原文
            </button>
          </div>
          {sourceOpen && (
            <div className="mt-1.5 max-h-28 overflow-y-auto rounded border border-zinc-800 bg-zinc-900/70 p-2 text-xs text-zinc-300 select-text">
              <div className="whitespace-pre-wrap">{sourceText}</div>
              {task?.payload?.surroundingSentence && (
                <div className="mt-1.5 border-t border-zinc-800 pt-1 text-[11px] text-zinc-500">
                  整句语境：{task.payload.surroundingSentence}
                </div>
              )}
            </div>
          )}
        </div>
      )}

      {/* Main Content */}
      <main className="flex-1 overflow-y-auto p-4">
        {task?.kind === "screenshot_ocr_empty" && (
          <div className="rounded-xl border border-amber-800/60 bg-amber-950/30 p-4 text-xs">
            <div className="flex items-center gap-2 font-medium text-amber-300">
              <AlertTriangle className="h-4 w-4" />
              <span>本地 OCR 未识别到文字</span>
            </div>
            <p className="mt-1.5 text-zinc-300">
              截图区域可能包含艺术字体、复杂背景或数学公式。你可以改用已配置的在线视觉大模型（VLM）直接识图翻译。
            </p>
            <div className="mt-3 flex gap-2">
              <button
                type="button"
                onClick={() => void invoke("retry_empty_ocr_with_vlm")}
                className="rounded-md bg-sky-600 px-3 py-1.5 font-medium text-white hover:bg-sky-500"
              >
                改用视觉大模型识图翻译
              </button>
              <button
                type="button"
                onClick={() => void invoke("open_settings_window", { section: "providers" })}
                className="rounded-md border border-zinc-700 bg-zinc-800 px-3 py-1.5 text-zinc-200 hover:bg-zinc-700"
              >
                检查 VLM 模型设置
              </button>
            </div>
          </div>
        )}

        {isLongIntensiveBlocked && task?.payload && (
          <div className="rounded-xl border border-amber-800/60 bg-amber-950/30 p-4 text-xs">
            <div className="flex items-center gap-2 font-medium text-amber-300">
              <AlertTriangle className="h-4 w-4" />
              <span>文本较长（{task.payload.text.length} 字符）</span>
            </div>
            <p className="mt-1.5 text-zinc-300">
              「英语精翻」会对逐句语法与词汇做深度拆解，超长文本会产生较高 Token 消耗与等待时间。
            </p>
            <div className="mt-3 flex flex-wrap gap-2">
              <button
                type="button"
                onClick={() => {
                  const first2 = extractFirstTwoSentences(task.payload!.text);
                  setLongTextAccepted(true);
                  void runTaskStream(task, resolvedMode, false, first2, true);
                }}
                className="rounded-md bg-sky-600 px-3 py-1.5 font-medium text-white hover:bg-sky-500"
              >
                仅精翻前 2 句
              </button>
              <button
                type="button"
                onClick={handleSwitchToTranslate}
                className="rounded-md border border-zinc-700 bg-zinc-800 px-3 py-1.5 text-zinc-100 hover:bg-zinc-700"
              >
                改用快速翻译
              </button>
              <button
                type="button"
                onClick={handleOpenAskAi}
                className="rounded-md border border-zinc-700 bg-zinc-800 px-3 py-1.5 text-zinc-100 hover:bg-zinc-700"
              >
                带入问 AI 总结
              </button>
              <button
                type="button"
                onClick={() => {
                  setLongTextAccepted(true);
                  void runTaskStream(task, resolvedMode, false, task.payload!.text, true);
                }}
                className="rounded-md px-2.5 py-1.5 text-zinc-400 hover:text-zinc-200"
              >
                仍精翻全文
              </button>
            </div>
          </div>
        )}

        {error && (
          <div className="mb-3 rounded-xl border border-red-800/70 bg-red-950/40 p-3.5 text-xs">
            <div className="font-medium text-red-300">请求失败：{error.kind}</div>
            <p className="mt-1 text-red-200/90">{error.message}</p>
            <div className="mt-3 flex gap-2">
              {task && (
                <button
                  type="button"
                  onClick={() => void runTaskStream(task, resolvedMode, true, undefined, longTextAccepted)}
                  className="rounded bg-red-700/80 px-2.5 py-1 text-white hover:bg-red-600"
                >
                  重试
                </button>
              )}
              <button
                type="button"
                onClick={() => void invoke("open_settings_window", { section: "providers" })}
                className="inline-flex items-center gap-1 rounded border border-zinc-700 bg-zinc-900 px-2.5 py-1 text-zinc-200 hover:bg-zinc-800"
              >
                <Settings className="h-3 w-3" />
                <span>打开设置</span>
              </button>
            </div>
          </div>
        )}

        {displayBody ? (
          <MarkdownView content={displayBody} />
        ) : streaming ? (
          <div className="flex items-center gap-2 text-xs text-zinc-400">
            <span className="h-2 w-2 animate-pulse rounded-full bg-sky-400" />
            <span>正在流式生成...</span>
          </div>
        ) : null}
      </main>

      {/* Footer Handoff */}
      {task && task.kind !== "screenshot_ocr_empty" && (
        <footer className="flex items-center justify-between border-t border-zinc-800 bg-zinc-900/60 px-3.5 py-2 text-xs">
          <div className="flex items-center gap-2">
            {task.kind !== "intensive" && (
              <button
                type="button"
                onClick={handleSwitchToIntensive}
                className="inline-flex items-center gap-1 rounded-md border border-zinc-700 bg-zinc-800 px-2.5 py-1 text-zinc-200 hover:bg-zinc-700"
              >
                <Sparkles className="h-3 w-3 text-sky-400" />
                <span>转入精翻</span>
              </button>
            )}
            <button
              type="button"
              onClick={handleOpenAskAi}
              className="inline-flex items-center gap-1 rounded-md border border-zinc-700 bg-zinc-800 px-2.5 py-1 text-zinc-200 hover:bg-zinc-700"
            >
              <span>带入问 AI</span>
            </button>
          </div>
          <span className="text-[11px] text-zinc-500">
            {streaming ? "Esc 停止生成" : "Esc 关闭"}
          </span>
        </footer>
      )}

      <Toast message={toast} />
    </div>
  );
};
