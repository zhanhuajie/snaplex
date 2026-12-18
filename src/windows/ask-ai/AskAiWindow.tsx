import React, { useCallback, useEffect, useRef, useState } from "react";
import { Channel, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  Edit3,
  Pin,
  PinOff,
  RefreshCw,
  Send,
  Settings,
  Square,
  Trash2,
  X,
} from "lucide-react";
import { MarkdownView } from "../../components/MarkdownView";
import { Toast } from "../../components/Toast";
import type {
  AiError,
  AiStreamEvent,
  AppConfig,
  AskAiSessionState,
  AskAiTurn,
  QuickPrompt,
} from "../../types";

export const AskAiWindow: React.FC = () => {
  const [session, setSession] = useState<AskAiSessionState>({
    sessionId: "",
    selectedText: "",
    sourceApp: "",
    turns: [],
    pinned: false,
  });
  const [quickPrompts, setQuickPrompts] = useState<QuickPrompt[]>([]);
  const [input, setInput] = useState("");
  const [streaming, setStreaming] = useState(false);
  const [streamDraft, setStreamDraft] = useState("");
  const [modelId, setModelId] = useState<string | null>(null);
  const [error, setError] = useState<AiError | null>(null);
  const [quoteOpen, setQuoteOpen] = useState(false);
  const [editingQuote, setEditingQuote] = useState(false);
  const [copiedIdx, setCopiedIdx] = useState<number | null>(null);
  const [toast, setToast] = useState<string | null>(null);

  const activeRequestIdRef = useRef<string | null>(null);
  const inputRef = useRef<HTMLTextAreaElement | null>(null);
  const scrollRef = useRef<HTMLDivElement | null>(null);

  const showToast = (msg: string) => {
    setToast(msg);
    window.setTimeout(() => setToast(null), 2400);
  };

  const persistSession = useCallback((next: AskAiSessionState) => {
    void invoke("save_ask_ai_session", { session: next }).catch(() => {});
  }, []);

  const cancelActiveStream = useCallback(async () => {
    const reqId = activeRequestIdRef.current;
    if (reqId) {
      activeRequestIdRef.current = null;
      await invoke("cancel_ai_stream", { requestId: reqId }).catch(() => {});
      setStreaming(false);
    }
  }, []);

  useEffect(() => {
    invoke<AppConfig>("get_app_config")
      .then((cfg) => setQuickPrompts(cfg.quickPrompts))
      .catch(() => {});

    invoke<AskAiSessionState | null>("get_ask_ai_session")
      .then((s) => {
        if (s) setSession(s);
      })
      .catch(console.error);

    const unlisten = listen<AskAiSessionState>("ask-ai-session-update", (ev) => {
      void cancelActiveStream();
      setStreamDraft("");
      setError(null);
      setSession(ev.payload);
      window.setTimeout(() => inputRef.current?.focus(), 60);
    });

    window.setTimeout(() => inputRef.current?.focus(), 60);
    return () => {
      void unlisten.then((fn) => fn());
      void cancelActiveStream();
    };
  }, [cancelActiveStream]);

  useEffect(() => {
    if (scrollRef.current) {
      scrollRef.current.scrollTop = scrollRef.current.scrollHeight;
    }
  }, [session.turns, streamDraft]);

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

  const sendQuestion = useCallback(
    async (questionText: string, baseTurns?: AskAiTurn[]) => {
      const q = questionText.trim();
      if (!q || streaming) return;

      const priorTurns = baseTurns ?? session.turns;
      const withUser: AskAiTurn[] = [...priorTurns, { role: "user", content: q }];
      const nextSession: AskAiSessionState = { ...session, turns: withUser };
      setSession(nextSession);
      persistSession(nextSession);
      setInput("");
      setError(null);
      setStreamDraft("");
      setStreaming(true);

      const reqId = crypto.randomUUID();
      activeRequestIdRef.current = reqId;
      let acc = "";

      const channel = new Channel<AiStreamEvent>();
      channel.onmessage = (ev) => {
        if (activeRequestIdRef.current !== reqId) return;
        switch (ev.event) {
          case "started":
            setModelId(ev.modelId);
            break;
          case "delta":
            acc += ev.delta;
            setStreamDraft(acc);
            break;
          case "done": {
            const finalText = ev.fullText || acc;
            const completed: AskAiSessionState = {
              ...nextSession,
              turns: [...withUser, { role: "assistant", content: finalText }],
            };
            setSession(completed);
            persistSession(completed);
            setStreamDraft("");
            setStreaming(false);
            activeRequestIdRef.current = null;
            break;
          }
          case "error":
            setStreaming(false);
            activeRequestIdRef.current = null;
            if (ev.error.kind === "cancelled") {
              if (acc.trim()) {
                const partial: AskAiSessionState = {
                  ...nextSession,
                  turns: [...withUser, { role: "assistant", content: `${acc}\n\n*(已中断)*` }],
                };
                setSession(partial);
                persistSession(partial);
                setStreamDraft("");
              }
            } else {
              setError(ev.error);
            }
            break;
        }
      };

      try {
        await invoke("start_ask_ai_stream", {
          requestId: reqId,
          sessionId: session.sessionId?.trim() ? session.sessionId : null,
          selectedText: session.selectedText?.trim() ? session.selectedText : null,
          history: priorTurns,
          question: q,
          channel,
        });
      } catch (e) {
        if (activeRequestIdRef.current === reqId) {
          setStreaming(false);
          activeRequestIdRef.current = null;
          setError({ kind: "network", message: String(e) });
        }
      }
    },
    [persistSession, session, streaming]
  );

  const handleRegenerateLast = () => {
    if (streaming || session.turns.length === 0) return;
    const turns = [...session.turns];
    if (turns[turns.length - 1].role === "assistant") {
      turns.pop();
    }
    const lastUser = turns.pop();
    if (!lastUser || lastUser.role !== "user") return;
    void sendQuestion(lastUser.content, turns);
  };

  const handleClearTurns = () => {
    void cancelActiveStream();
    const cleared: AskAiSessionState = { ...session, turns: [] };
    setSession(cleared);
    persistSession(cleared);
    setStreamDraft("");
    setError(null);
  };

  const handleTogglePin = async () => {
    const nextPinned = !session.pinned;
    const updated = { ...session, pinned: nextPinned };
    setSession(updated);
    persistSession(updated);
    await invoke("set_window_pinned", { label: "ask-ai", pinned: nextPinned }).catch(() => {});
  };

  return (
    <div className="flex h-screen w-screen flex-col bg-zinc-950 text-zinc-100">
      {/* Header */}
      <header className="flex items-center justify-between border-b border-zinc-800 bg-zinc-900/80 px-3.5 py-2.5">
        <div className="flex items-center gap-2">
          <span className="text-xs font-semibold text-sky-300">问 AI</span>
          {modelId && (
            <span className="rounded bg-zinc-800 px-1.5 py-0.5 font-mono text-[10px] text-zinc-400">
              {modelId}
            </span>
          )}
          {session.sourceApp && (
            <span className="font-mono text-[10px] text-zinc-500">来自 {session.sourceApp}</span>
          )}
        </div>
        <div className="flex items-center gap-1">
          {session.turns.length > 0 && !streaming && (
            <button
              type="button"
              onClick={handleRegenerateLast}
              title="重新生成上一条回答"
              className="rounded p-1.5 text-zinc-400 hover:bg-zinc-800 hover:text-zinc-100"
            >
              <RefreshCw className="h-3.5 w-3.5" />
            </button>
          )}
          <button
            type="button"
            onClick={handleClearTurns}
            title="清空对话"
            className="rounded p-1.5 text-zinc-400 hover:bg-zinc-800 hover:text-zinc-100"
          >
            <Trash2 className="h-3.5 w-3.5" />
          </button>
          <button
            type="button"
            onClick={() => void handleTogglePin()}
            title={session.pinned ? "取消置顶" : "置顶窗口"}
            className={`rounded p-1.5 hover:bg-zinc-800 ${
              session.pinned ? "text-sky-400" : "text-zinc-400 hover:text-zinc-100"
            }`}
          >
            {session.pinned ? <Pin className="h-3.5 w-3.5" /> : <PinOff className="h-3.5 w-3.5" />}
          </button>
          <button
            type="button"
            onClick={() => void getCurrentWindow().close()}
            title="关闭（保留最近会话）"
            className="rounded p-1.5 text-zinc-400 hover:bg-zinc-800 hover:text-red-300"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      </header>

      {/* Collapsible Quoted Selection Context (<selected_text>) */}
      {session.selectedText && (
        <div className="border-b border-zinc-800/80 bg-zinc-900/40 px-3.5 py-2 text-xs">
          <div className="flex items-center justify-between">
            <button
              type="button"
              onClick={() => setQuoteOpen((v) => !v)}
              className="flex items-center gap-1 text-zinc-300 hover:text-white"
            >
              {quoteOpen ? (
                <ChevronDown className="h-3.5 w-3.5" />
              ) : (
                <ChevronRight className="h-3.5 w-3.5" />
              )}
              <span>
                引用选中文本（{session.selectedText.length} 字 · 已启用防注入隔离）
              </span>
            </button>
            <div className="flex items-center gap-1.5">
              <button
                type="button"
                onClick={() => {
                  setQuoteOpen(true);
                  setEditingQuote((v) => !v);
                }}
                className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] text-zinc-400 hover:bg-zinc-800 hover:text-zinc-200"
              >
                <Edit3 className="h-3 w-3" />
                <span>{editingQuote ? "完成" : "编辑"}</span>
              </button>
              <button
                type="button"
                onClick={() => {
                  const next = { ...session, selectedText: undefined };
                  setSession(next);
                  persistSession(next);
                }}
                className="rounded px-1.5 py-0.5 text-[11px] text-zinc-400 hover:bg-zinc-800 hover:text-red-300"
              >
                移除引用
              </button>
            </div>
          </div>

          {quoteOpen && (
            <div className="mt-2">
              {editingQuote ? (
                <textarea
                  value={session.selectedText}
                  onChange={(e) => {
                    const next = { ...session, selectedText: e.target.value };
                    setSession(next);
                    persistSession(next);
                  }}
                  rows={4}
                  className="w-full rounded border border-zinc-700 bg-zinc-950 p-2 font-mono text-xs text-zinc-200 focus:border-sky-500 focus:outline-none"
                />
              ) : (
                <div className="max-h-28 overflow-y-auto whitespace-pre-wrap rounded border border-zinc-800 bg-zinc-950/70 p-2 text-zinc-300 select-text">
                  {session.selectedText}
                </div>
              )}
            </div>
          )}
        </div>
      )}

      {/* Conversation History */}
      <div ref={scrollRef} className="flex-1 space-y-3 overflow-y-auto p-4">
        {session.turns.length === 0 && !streamDraft && (
          <div className="rounded-lg border border-zinc-800/80 bg-zinc-900/40 p-3.5 text-xs text-zinc-400">
            点击下方快捷预设胶囊，或直接输入你的问题（<code className="text-zinc-300">Enter</code>{" "}
            发送，<code className="text-zinc-300">Shift+Enter</code> 换行）。
          </div>
        )}

        {session.turns.map((turn, idx) => (
          <div
            key={idx}
            className={`rounded-xl border p-3 ${
              turn.role === "user"
                ? "ml-8 border-sky-900/60 bg-sky-950/30 text-xs text-sky-100"
                : "mr-4 border-zinc-800 bg-zinc-900/70"
            }`}
          >
            <div className="mb-1 flex items-center justify-between text-[11px] text-zinc-400">
              <span>{turn.role === "user" ? "你" : "AI 助手"}</span>
              <button
                type="button"
                onClick={() => {
                  void navigator.clipboard.writeText(turn.content).then(() => {
                    setCopiedIdx(idx);
                    showToast("已复制消息");
                    window.setTimeout(() => setCopiedIdx(null), 1500);
                  });
                }}
                className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 hover:bg-zinc-800 hover:text-zinc-200"
              >
                {copiedIdx === idx ? (
                  <Check className="h-3 w-3 text-emerald-400" />
                ) : (
                  <Copy className="h-3 w-3" />
                )}
                <span>复制</span>
              </button>
            </div>
            {turn.role === "user" ? (
              <div className="whitespace-pre-wrap select-text">{turn.content}</div>
            ) : (
              <MarkdownView content={turn.content} />
            )}
          </div>
        ))}

        {streaming && (
          <div className="mr-4 rounded-xl border border-zinc-800 bg-zinc-900/70 p-3">
            <div className="mb-1 flex items-center gap-2 text-[11px] text-sky-400">
              <span className="h-2 w-2 animate-pulse rounded-full bg-sky-400" />
              <span>AI 正在回复...</span>
            </div>
            {streamDraft && <MarkdownView content={streamDraft} />}
          </div>
        )}

        {error && (
          <div className="rounded-xl border border-red-800/70 bg-red-950/40 p-3 text-xs">
            <div className="font-medium text-red-300">请求失败：{error.kind}</div>
            <p className="mt-1 text-red-200/90">{error.message}</p>
            <div className="mt-2 flex gap-2">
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
      </div>

      {/* Quick Prompts + Composer */}
      <div className="border-t border-zinc-800 bg-zinc-900/70 p-3">
        {quickPrompts.length > 0 && (
          <div className="mb-2 flex flex-wrap gap-1.5">
            {quickPrompts.map((qp) => (
              <button
                key={qp.id}
                type="button"
                disabled={streaming}
                onClick={() => void sendQuestion(qp.prompt)}
                className="rounded-full border border-zinc-700 bg-zinc-800/80 px-2.5 py-1 text-[11px] text-zinc-200 hover:border-sky-500/60 hover:bg-zinc-700 disabled:opacity-50"
              >
                {qp.label}
              </button>
            ))}
          </div>
        )}

        <div className="flex items-end gap-2">
          <textarea
            ref={inputRef}
            value={input}
            onChange={(e) => setInput(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.shiftKey) {
                e.preventDefault();
                void sendQuestion(input);
              }
            }}
            rows={2}
            placeholder="输入你的问题..."
            className="flex-1 resize-none rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-xs text-zinc-100 placeholder-zinc-500 focus:border-sky-500 focus:outline-none"
          />
          {streaming ? (
            <button
              type="button"
              onClick={() => void cancelActiveStream()}
              className="inline-flex h-9 items-center gap-1 rounded-lg bg-amber-600 px-3 text-xs font-medium text-white hover:bg-amber-500"
            >
              <Square className="h-3.5 w-3.5 fill-current" />
              <span>停止</span>
            </button>
          ) : (
            <button
              type="button"
              disabled={!input.trim()}
              onClick={() => void sendQuestion(input)}
              className="inline-flex h-9 items-center gap-1 rounded-lg bg-sky-600 px-3.5 text-xs font-medium text-white hover:bg-sky-500 disabled:opacity-40"
            >
              <Send className="h-3.5 w-3.5" />
              <span>发送</span>
            </button>
          )}
        </div>
      </div>

      <Toast message={toast} />
    </div>
  );
};
