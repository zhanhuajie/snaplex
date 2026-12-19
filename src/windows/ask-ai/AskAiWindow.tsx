import React, { useCallback, useEffect, useRef, useState } from "react";
import { Channel, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  AlertTriangle,
  ArrowDown,
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  Edit3,
  ExternalLink,
  Globe,
  History,
  Loader2,
  Pin,
  PinOff,
  RefreshCw,
  RotateCcw,
  Send,
  Settings,
  Square,
  Trash2,
  X,
} from "lucide-react";
import { BrandLogo } from "@/components/BrandLogo";
import { MarkdownView } from "@/components/MarkdownView";
import { Toast } from "@/components/Toast";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
} from "@/components/ui/collapsible";
import { Kbd } from "@/components/ui/kbd";
import {
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@/components/ui/popover";
import { Textarea } from "@/components/ui/textarea";
import { useTheme } from "@/hooks/useTheme";
import { useToast } from "@/hooks/useToast";
import { formatAiError } from "@/utils/aiError";
import { copyTextReliable } from "@/utils/clipboard";
import { cn } from "@/lib/utils";
import type {
  AiError,
  AiStreamEvent,
  AppConfig,
  AskAiSessionState,
  AskAiTurn,
  QuickPrompt,
} from "../../types";

interface ActiveStreamMeta {
  reqId: string;
  sessionId: string;
  acc: string;
  baseTurnsWithUser: AskAiTurn[];
  committed: boolean;
  discardOnCancel: boolean;
}

export const AskAiWindow: React.FC = () => {
  useTheme();
  const { toast, showToast } = useToast(2400);

  const [session, setSession] = useState<AskAiSessionState>({
    sessionId: "",
    selectedText: undefined,
    sourceApp: "",
    turns: [],
    pinned: false,
  });
  const [historyList, setHistoryList] = useState<AskAiSessionState[]>([]);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [quickPrompts, setQuickPrompts] = useState<QuickPrompt[]>([]);
  const [input, setInput] = useState("");
  const [streaming, setStreaming] = useState(false);
  const [streamDraft, setStreamDraft] = useState("");
  const [reasoningDraft, setReasoningDraft] = useState("");
  const [reasoningOpen, setReasoningOpen] = useState(false);
  const [toolStatus, setToolStatus] = useState<string | null>(null);
  const [modelId, setModelId] = useState<string | null>(null);
  const [error, setError] = useState<AiError | null>(null);
  const [quoteOpen, setQuoteOpen] = useState(false);
  const [editingQuote, setEditingQuote] = useState(false);
  const [copiedIdx, setCopiedIdx] = useState<number | null>(null);
  const [showScrollBottom, setShowScrollBottom] = useState(false);
  const [clearedBackup, setClearedBackup] = useState<AskAiTurn[] | null>(null);

  const activeRequestIdRef = useRef<string | null>(null);
  const streamMetaRef = useRef<ActiveStreamMeta | null>(null);
  const sessionRef = useRef<AskAiSessionState>(session);
  sessionRef.current = session;
  const copiedTimerRef = useRef<number | null>(null);
  const isNearBottomRef = useRef<boolean>(true);
  const inputRef = useRef<HTMLTextAreaElement | null>(null);
  const scrollRef = useRef<HTMLDivElement | null>(null);

  const persistSession = useCallback((next: AskAiSessionState): Promise<void> => {
    return invoke("save_ask_ai_session", { session: next })
      .then(() => undefined)
      .catch(() => undefined);
  }, []);

  const refreshHistory = useCallback(() => {
    invoke<AskAiSessionState[]>("get_ask_ai_history")
      .then(setHistoryList)
      .catch(() => {});
  }, []);

  const commitInterruptedIfNeeded = useCallback(
    async (reqId: string, preservePartial: boolean): Promise<void> => {
      const meta = streamMetaRef.current;
      if (!meta || meta.reqId !== reqId || meta.committed) return;
      meta.committed = true;

      let toPersist: AskAiSessionState | null = null;
      if (preservePartial && !meta.discardOnCancel && meta.acc.trim().length > 0) {
        const nextTurns: AskAiTurn[] = [
          ...meta.baseTurnsWithUser,
          { role: "assistant", content: `${meta.acc}\n\n*(已中断)*` },
        ];
        const cur = sessionRef.current;
        if (cur.sessionId === meta.sessionId) {
          const merged: AskAiSessionState = { ...cur, turns: nextTurns };
          sessionRef.current = merged;
          setSession(merged);
          toPersist = merged;
        }
      }
      setStreamDraft("");
      setReasoningDraft("");
      setReasoningOpen(false);
      setToolStatus(null);
      setStreaming(false);
      if (activeRequestIdRef.current === reqId) {
        activeRequestIdRef.current = null;
      }
      streamMetaRef.current = null;
      if (toPersist) {
        await persistSession(toPersist);
      }
    },
    [persistSession]
  );

  const cancelActiveStream = useCallback(
    async (preservePartial = true) => {
      const reqId = activeRequestIdRef.current;
      if (!reqId) return;
      const meta = streamMetaRef.current;
      if (!preservePartial) {
        if (meta && meta.reqId === reqId) {
          meta.discardOnCancel = true;
          meta.committed = true;
        }
        activeRequestIdRef.current = null;
        streamMetaRef.current = null;
        setStreamDraft("");
        setReasoningDraft("");
        setReasoningOpen(false);
        setToolStatus(null);
        setStreaming(false);
        await invoke("cancel_ai_stream", { requestId: reqId }).catch(() => {});
        return;
      }
      await invoke("cancel_ai_stream", { requestId: reqId }).catch(() => {});
      await commitInterruptedIfNeeded(reqId, true);
    },
    [commitInterruptedIfNeeded]
  );

  const adjustTextareaHeight = useCallback(() => {
    const el = inputRef.current;
    if (!el) return;
    el.style.height = "auto";
    const nextHeight = Math.min(Math.max(el.scrollHeight, 36), 118);
    el.style.height = `${nextHeight}px`;
  }, []);

  useEffect(() => {
    adjustTextareaHeight();
  }, [input, adjustTextareaHeight]);

  useEffect(() => {
    invoke<AppConfig>("get_app_config")
      .then((cfg) => setQuickPrompts(cfg.quickPrompts))
      .catch(() => {});

    Promise.all([
      invoke<AskAiSessionState | null>("get_ask_ai_session"),
      invoke<boolean>("get_window_pinned", { label: "ask-ai" }),
    ])
      .then(([s, isPinned]) => {
        if (s) {
          setSession({ ...s, pinned: isPinned });
        } else {
          setSession((prev) => ({ ...prev, pinned: isPinned }));
        }
      })
      .catch(console.error);

    refreshHistory();

    const unlistenSession = listen<AskAiSessionState>("ask-ai-session-update", (ev) => {
      if (ev.payload.sessionId && ev.payload.sessionId === sessionRef.current.sessionId) {
        setSession((prev) => ({
          ...prev,
          pinned: typeof ev.payload.pinned === "boolean" ? ev.payload.pinned : prev.pinned,
        }));
        window.setTimeout(() => inputRef.current?.focus(), 60);
        return;
      }
      void cancelActiveStream(false);
      setStreamDraft("");
      setReasoningDraft("");
      setReasoningOpen(false);
      setToolStatus(null);
      setError(null);
      setQuoteOpen(false);
      setEditingQuote(false);
      setInput("");
      setCopiedIdx(null);
      setClearedBackup(null);
      setHistoryOpen(false);
      setSession((prev) => ({
        ...ev.payload,
        pinned: typeof ev.payload.pinned === "boolean" ? ev.payload.pinned : prev.pinned,
      }));
      refreshHistory();
      window.setTimeout(() => inputRef.current?.focus(), 60);
    });

    const unlistenConfig = listen<AppConfig>("config-updated", (ev) => {
      setQuickPrompts(ev.payload.quickPrompts);
    });

    window.setTimeout(() => inputRef.current?.focus(), 60);
    return () => {
      if (copiedTimerRef.current !== null) window.clearTimeout(copiedTimerRef.current);
      void unlistenSession.then((fn) => fn());
      void unlistenConfig.then((fn) => fn());
      void cancelActiveStream(false);
    };
  }, [cancelActiveStream, refreshHistory]);

  const handleScroll = useCallback(() => {
    const el = scrollRef.current;
    if (!el) return;
    const distanceToBottom = el.scrollHeight - el.scrollTop - el.clientHeight;
    const near = distanceToBottom <= 40;
    isNearBottomRef.current = near;
    setShowScrollBottom(!near && el.scrollHeight > el.clientHeight + 80);
  }, []);

  const scrollToBottom = useCallback(() => {
    const el = scrollRef.current;
    if (!el) return;
    el.scrollTop = el.scrollHeight;
    isNearBottomRef.current = true;
    setShowScrollBottom(false);
  }, []);

  useEffect(() => {
    if (isNearBottomRef.current && scrollRef.current) {
      scrollRef.current.scrollTop = scrollRef.current.scrollHeight;
    }
  }, [session.turns, streamDraft]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        if (historyOpen) {
          setHistoryOpen(false);
        } else if (streaming) {
          void cancelActiveStream(true);
        } else {
          void getCurrentWindow().close();
        }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [streaming, historyOpen, cancelActiveStream]);

  const sendQuestion = useCallback(
    async (questionText: string, baseTurns?: AskAiTurn[]) => {
      const q = questionText.trim();
      if (!q || streaming) return;

      const priorTurns = baseTurns ?? session.turns;
      const withUser: AskAiTurn[] = [...priorTurns, { role: "user", content: q }];
      const nextSession: AskAiSessionState = { ...session, turns: withUser };
      sessionRef.current = nextSession;
      setSession(nextSession);
      persistSession(nextSession);
      setInput("");
      setError(null);
      setClearedBackup(null);
      setStreamDraft("");
      setReasoningDraft("");
      setReasoningOpen(false);
      setToolStatus(null);
      setStreaming(true);
      isNearBottomRef.current = true;

      const reqId = crypto.randomUUID();
      activeRequestIdRef.current = reqId;
      const meta: ActiveStreamMeta = {
        reqId,
        sessionId: nextSession.sessionId,
        acc: "",
        baseTurnsWithUser: withUser,
        committed: false,
        discardOnCancel: false,
      };
      streamMetaRef.current = meta;

      const channel = new Channel<AiStreamEvent>();
      channel.onmessage = (ev) => {
        if (activeRequestIdRef.current !== reqId) return;
        switch (ev.event) {
          case "started":
            setModelId(ev.modelId);
            break;
          case "reasoning_delta":
            setReasoningDraft((prev) => prev + ev.delta);
            break;
          case "tool_status":
            setToolStatus(ev.message);
            if (meta.acc.length > 0) {
              meta.acc = "";
              setStreamDraft("");
            }
            break;
          case "delta":
            setToolStatus(null);
            meta.acc += ev.delta;
            setStreamDraft(meta.acc);
            break;
          case "done": {
            if (meta.committed) return;
            meta.committed = true;
            const finalText = ev.fullText || meta.acc;
            const nextTurns: AskAiTurn[] = [
              ...withUser,
              {
                role: "assistant",
                content: finalText,
                sources: ev.sources && ev.sources.length > 0 ? ev.sources : undefined,
              },
            ];
            const cur = sessionRef.current;
            if (cur.sessionId === meta.sessionId) {
              const merged: AskAiSessionState = { ...cur, turns: nextTurns };
              sessionRef.current = merged;
              setSession(merged);
              void persistSession(merged);
            }
            setStreamDraft("");
            setReasoningDraft("");
            setReasoningOpen(false);
            setToolStatus(null);
            setStreaming(false);
            activeRequestIdRef.current = null;
            streamMetaRef.current = null;
            if (ev.finishReason === "length") {
              showToast("回复已达长度上限，内容可能不完整", "warning");
            }
            break;
          }
          case "error":
            if (ev.error.kind === "cancelled") {
              void commitInterruptedIfNeeded(reqId, !meta.discardOnCancel);
            } else {
              meta.committed = true;
              setStreaming(false);
              setStreamDraft("");
              setReasoningDraft("");
              setReasoningOpen(false);
              setToolStatus(null);
              activeRequestIdRef.current = null;
              streamMetaRef.current = null;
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
          meta.committed = true;
          setStreaming(false);
          setStreamDraft("");
          setReasoningDraft("");
          setReasoningOpen(false);
          setToolStatus(null);
          activeRequestIdRef.current = null;
          streamMetaRef.current = null;
          setError({ kind: "network", message: String(e) });
        }
      }
    },
    [commitInterruptedIfNeeded, persistSession, session, showToast, streaming]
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

  const handleRetryFailed = () => {
    if (streaming || session.turns.length === 0) return;
    const turns = [...session.turns];
    const last = turns[turns.length - 1];
    if (last?.role === "user") {
      turns.pop();
      void sendQuestion(last.content, turns);
    } else {
      handleRegenerateLast();
    }
  };

  const handleClearTurns = () => {
    if (session.turns.length === 0 && !streaming) return;
    void cancelActiveStream(false);
    const prevTurns = session.turns;
    const cleared: AskAiSessionState = { ...session, turns: [] };
    setSession(cleared);
    persistSession(cleared);
    setStreamDraft("");
    setReasoningDraft("");
    setReasoningOpen(false);
    setToolStatus(null);
    setError(null);
    if (prevTurns.length > 0) {
      setClearedBackup(prevTurns);
    }
  };

  const handleUndoClear = () => {
    if (!clearedBackup) return;
    const restored: AskAiSessionState = { ...session, turns: clearedBackup };
    setSession(restored);
    persistSession(restored);
    setClearedBackup(null);
    showToast("已恢复对话记录", "success");
  };

  const handleSwitchHistory = async (targetSessionId: string) => {
    await cancelActiveStream(true);
    try {
      const next = await invoke<AskAiSessionState>("switch_ask_ai_session", {
        sessionId: targetSessionId,
      });
      const actualPinned = await invoke<boolean>("get_window_pinned", {
        label: "ask-ai",
      }).catch(() => next.pinned);
      setSession((prev) => ({
        ...next,
        pinned: typeof actualPinned === "boolean" ? actualPinned : prev.pinned,
      }));
      setStreamDraft("");
      setReasoningDraft("");
      setReasoningOpen(false);
      setToolStatus(null);
      setError(null);
      setQuoteOpen(false);
      setEditingQuote(false);
      setClearedBackup(null);
      setHistoryOpen(false);
      refreshHistory();
    } catch (e) {
      showToast(`切换会话失败：${String(e)}`, "error");
    }
  };

  const handleTogglePin = async () => {
    const nextPinned = !session.pinned;
    setSession((prev) => ({ ...prev, pinned: nextPinned }));
    try {
      await invoke("set_window_pinned", { label: "ask-ai", pinned: nextPinned });
    } catch {
      setSession((prev) => ({ ...prev, pinned: !nextPinned }));
    }
  };

  const handleCopyMessage = (content: string, idx: number) => {
    void copyTextReliable(content).then(() => {
      setCopiedIdx(idx);
      showToast("已复制消息", "success");
      if (copiedTimerRef.current !== null) window.clearTimeout(copiedTimerRef.current);
      copiedTimerRef.current = window.setTimeout(() => {
        setCopiedIdx(null);
        copiedTimerRef.current = null;
      }, 1600);
    });
  };

  const friendlyError = error ? formatAiError(error) : null;

  return (
    <div className="flex h-screen w-screen flex-col overflow-hidden border border-border bg-background text-foreground">
      {/* Frameless Draggable Header — exact same bg-background as window body */}
      <header
        data-tauri-drag-region
        className="flex shrink-0 items-center justify-between border-b border-border bg-background px-3.5 py-2.5 select-none"
      >
        <div data-tauri-drag-region className="flex min-w-0 flex-1 items-center gap-2">
          <BrandLogo className="pointer-events-none size-5 shrink-0" />
          <span className="pointer-events-none text-[13px] font-semibold text-foreground">
            问 AI
          </span>
          {modelId && (
            <Badge
              variant="secondary"
              className="pointer-events-none truncate px-1.5 py-0 font-mono text-[11px] font-normal text-muted-foreground"
            >
              {modelId}
            </Badge>
          )}
          {session.sourceApp && (
            <span className="pointer-events-none hidden truncate font-mono text-xs text-muted-foreground sm:inline">
              · {session.sourceApp}
            </span>
          )}
        </div>

        <div className="flex shrink-0 items-center gap-0.5">
          {historyList.length > 0 && (
            <Popover open={historyOpen} onOpenChange={setHistoryOpen}>
              <PopoverTrigger asChild>
                <Button
                  type="button"
                  variant={historyOpen ? "secondary" : "ghost"}
                  size="icon-sm"
                  aria-label="切换历史会话"
                  title="最近会话历史"
                  className={
                    historyOpen
                      ? "text-foreground"
                      : "text-muted-foreground hover:text-foreground"
                  }
                >
                  <History className="size-3.5" />
                </Button>
              </PopoverTrigger>
              <PopoverContent align="end" className="w-72 p-1.5">
                <div className="px-2 py-1.5 text-xs font-medium text-muted-foreground">
                  最近归档会话（点击恢复）
                </div>
                <div className="max-h-60 space-y-0.5 overflow-y-auto">
                  {historyList.map((item) => {
                    const preview =
                      item.turns[0]?.content || item.selectedText || "（空白会话）";
                    return (
                      <button
                        key={item.sessionId}
                        type="button"
                        onClick={() => void handleSwitchHistory(item.sessionId)}
                        className="block w-full rounded-sm px-2.5 py-2 text-left text-xs transition-colors hover:bg-accent hover:text-accent-foreground cursor-pointer"
                      >
                        <div className="truncate font-medium text-foreground">{preview}</div>
                        <div className="mt-0.5 flex items-center justify-between text-muted-foreground">
                          <span>{item.turns.length} 条消息</span>
                          {item.sourceApp && <span className="font-mono">{item.sourceApp}</span>}
                        </div>
                      </button>
                    );
                  })}
                </div>
              </PopoverContent>
            </Popover>
          )}

          {session.turns.length > 0 && !streaming && (
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              onClick={handleRegenerateLast}
              aria-label="重新生成上一条回答"
              title="重新生成上一条回答"
              className="text-muted-foreground hover:text-foreground"
            >
              <RefreshCw className="size-3.5" />
            </Button>
          )}
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            onClick={handleClearTurns}
            disabled={session.turns.length === 0 && !streaming}
            aria-label="清空对话"
            title="清空当前对话"
            className="text-muted-foreground hover:text-foreground"
          >
            <Trash2 className="size-3.5" />
          </Button>
          <Button
            type="button"
            variant={session.pinned ? "secondary" : "ghost"}
            size="icon-sm"
            onClick={() => void handleTogglePin()}
            aria-label={session.pinned ? "取消窗口置顶" : "置顶窗口"}
            aria-pressed={session.pinned}
            title={session.pinned ? "已置顶（点击取消置顶）" : "置顶窗口（未置顶时点击外部自动关闭）"}
            className={
              session.pinned
                ? "text-foreground"
                : "text-muted-foreground hover:text-foreground"
            }
          >
            {session.pinned ? <Pin className="size-3.5" /> : <PinOff className="size-3.5" />}
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            onClick={() => void getCurrentWindow().close()}
            aria-label="关闭窗口"
            title="关闭（保留会话，可用快捷键恢复）"
            className="text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
          >
            <X className="size-3.5" />
          </Button>
        </div>
      </header>

      {/* Collapsible Quoted Selection Context */}
      {session.selectedText !== undefined && (
        <Collapsible
          open={quoteOpen}
          onOpenChange={setQuoteOpen}
          className="shrink-0 border-b border-border bg-muted/25 px-3.5 py-1.5 text-xs"
        >
          <div className="flex items-center justify-between gap-2">
            <CollapsibleTrigger asChild>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="h-6 min-w-0 gap-1 px-1.5 text-xs font-normal text-muted-foreground hover:text-foreground"
              >
                {quoteOpen ? (
                  <ChevronDown className="size-3.5 shrink-0" />
                ) : (
                  <ChevronRight className="size-3.5 shrink-0" />
                )}
                <span className="truncate">
                  引用选中文本（{session.selectedText.length} 字）
                </span>
              </Button>
            </CollapsibleTrigger>
            <div className="flex shrink-0 items-center gap-1">
              <Button
                type="button"
                variant="ghost"
                size="sm"
                onClick={() => {
                  setQuoteOpen(true);
                  setEditingQuote((v) => !v);
                }}
                className="h-6 gap-1 px-2 text-xs font-normal text-muted-foreground hover:text-foreground"
              >
                <Edit3 className="size-3" />
                <span>{editingQuote ? "完成" : "编辑"}</span>
              </Button>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                onClick={() => {
                  const next = { ...session, selectedText: undefined };
                  setSession(next);
                  persistSession(next);
                  setEditingQuote(false);
                  setQuoteOpen(false);
                }}
                className="h-6 px-2 text-xs font-normal text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
              >
                移除引用
              </Button>
            </div>
          </div>

          <CollapsibleContent className="pt-1.5 pb-1">
            {editingQuote ? (
              <Textarea
                value={session.selectedText}
                onChange={(e) => {
                  const next = { ...session, selectedText: e.target.value };
                  setSession(next);
                  persistSession(next);
                }}
                rows={4}
                aria-label="编辑引用文本"
                placeholder="输入或裁剪要附带给 AI 的引用文本..."
                className="font-mono text-xs"
              />
            ) : (
              <div className="max-h-28 overflow-y-auto whitespace-pre-wrap rounded-md border border-border bg-background p-2.5 text-[13px] leading-relaxed text-muted-foreground select-text">
                {session.selectedText || "（引用内容为空，可点击「编辑」补充或「移除引用」）"}
              </div>
            )}
          </CollapsibleContent>
        </Collapsible>
      )}

      {/* Undo clear banner */}
      {clearedBackup && (
        <div className="flex shrink-0 items-center justify-between border-b border-border bg-muted/60 px-3.5 py-2 text-xs text-foreground">
          <span>已清空 {clearedBackup.length} 条对话记录</span>
          <div className="flex items-center gap-1.5">
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={handleUndoClear}
              className="h-6 gap-1 px-2 text-xs"
            >
              <RotateCcw className="size-3" />
              <span>撤销</span>
            </Button>
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              onClick={() => setClearedBackup(null)}
              aria-label="关闭撤销提示"
              className="size-6 text-muted-foreground hover:text-foreground"
            >
              <X className="size-3.5" />
            </Button>
          </div>
        </div>
      )}

      {/* Conversation History */}
      <div className="relative flex-1 overflow-hidden">
        <div
          ref={scrollRef}
          onScroll={handleScroll}
          className="h-full space-y-3 overflow-y-auto p-4"
        >
          {session.turns.length === 0 && !streamDraft && (
            <div className="rounded-lg border border-border bg-card p-4 text-[13px] leading-relaxed text-muted-foreground">
              点击下方快捷预设，或直接输入你的问题（<Kbd>Enter</Kbd> 发送，<Kbd>Shift+Enter</Kbd> 换行）。
            </div>
          )}

          {session.turns.map((turn, idx) => (
            <div
              key={idx}
              className={cn(
                "rounded-lg border p-3.5",
                turn.role === "user"
                  ? "ml-8 border-border bg-muted/60 text-sm leading-relaxed text-foreground"
                  : "mr-3 border-border bg-card"
              )}
            >
              <div className="mb-1.5 flex items-center justify-between text-xs text-muted-foreground">
                <span className="font-medium">
                  {turn.role === "user" ? "你" : "AI 助手"}
                </span>
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  onClick={() => handleCopyMessage(turn.content, idx)}
                  aria-label="复制此条消息"
                  className="h-6 gap-1 px-2 text-xs font-normal text-muted-foreground hover:text-foreground"
                >
                  {copiedIdx === idx ? (
                    <>
                      <Check className="size-3 text-emerald-600 dark:text-emerald-400" />
                      <span className="text-emerald-600 dark:text-emerald-400">已复制</span>
                    </>
                  ) : (
                    <>
                      <Copy className="size-3" />
                      <span>复制</span>
                    </>
                  )}
                </Button>
              </div>
              {turn.role === "user" ? (
                <div className="whitespace-pre-wrap select-text">{turn.content}</div>
              ) : (
                <>
                  <MarkdownView content={turn.content} />
                  {turn.sources && turn.sources.length > 0 && (
                    <div className="mt-2.5 border-t border-border/70 pt-2">
                      <div className="mb-1.5 flex items-center gap-1 text-[11px] font-medium text-muted-foreground">
                        <Globe className="size-3" />
                        <span>参考来源</span>
                      </div>
                      <div className="flex flex-wrap gap-1.5">
                        {turn.sources.map((src, sIdx) => {
                          let label = src.title?.trim() || src.url;
                          try {
                            const host = new URL(src.url).hostname.replace(/^www\./, "");
                            if (!src.title?.trim()) label = host;
                          } catch {
                            // keep raw label
                          }
                          return (
                            <button
                              key={`${src.url}-${sIdx}`}
                              type="button"
                              title={src.url}
                              onClick={() =>
                                void invoke("open_external_url", { url: src.url }).catch(() => {})
                              }
                              className="inline-flex max-w-[220px] cursor-pointer items-center gap-1 rounded-md border border-border bg-muted/40 px-2 py-0.5 text-[11px] text-muted-foreground transition-colors hover:bg-accent hover:text-accent-foreground"
                            >
                              <span className="truncate">{label}</span>
                              <ExternalLink className="size-2.5 shrink-0 opacity-70" />
                            </button>
                          );
                        })}
                      </div>
                    </div>
                  )}
                </>
              )}
            </div>
          ))}

          {streaming && (
            <div className="mr-3 rounded-lg border border-border bg-card p-3.5">
              <div className="mb-1.5 flex items-center gap-2 text-xs font-medium text-muted-foreground">
                {toolStatus && !streamDraft ? (
                  <>
                    <Globe className="size-3.5 shrink-0 animate-pulse" />
                    <span className="truncate">{toolStatus}</span>
                  </>
                ) : (
                  <>
                    <Loader2 className="size-3.5 shrink-0 animate-spin" />
                    <span>{!streamDraft && reasoningDraft ? "AI 正在思考..." : "AI 正在回复..."}</span>
                  </>
                )}
              </div>
              {reasoningDraft.trim().length > 0 && (
                <Collapsible
                  open={reasoningOpen}
                  onOpenChange={setReasoningOpen}
                  className="mb-2 rounded-md border border-border bg-muted/25 px-2.5 py-1"
                >
                  <CollapsibleTrigger asChild>
                    <button
                      type="button"
                      className="flex w-full cursor-pointer items-center gap-1 text-left text-[11px] text-muted-foreground hover:text-foreground"
                    >
                      {reasoningOpen ? (
                        <ChevronDown className="size-3 shrink-0" />
                      ) : (
                        <ChevronRight className="size-3 shrink-0" />
                      )}
                      <span>思考过程（{reasoningDraft.trim().length} 字）</span>
                    </button>
                  </CollapsibleTrigger>
                  <CollapsibleContent>
                    <div className="mt-1 mb-0.5 max-h-32 overflow-y-auto whitespace-pre-wrap rounded border border-border/60 bg-background/70 p-2 font-mono text-[11px] leading-relaxed text-muted-foreground select-text">
                      {reasoningDraft}
                    </div>
                  </CollapsibleContent>
                </Collapsible>
              )}
              {streamDraft && <MarkdownView content={streamDraft} />}
            </div>
          )}

          {friendlyError && (
            <Alert variant="destructive">
              <AlertTriangle className="size-4" />
              <AlertTitle>{friendlyError.title}</AlertTitle>
              <AlertDescription className="space-y-3">
                <p>{friendlyError.detail}</p>
                <div className="flex flex-wrap gap-2">
                  {session.turns.length > 0 && (
                    <Button
                      type="button"
                      variant="destructive"
                      size="sm"
                      onClick={handleRetryFailed}
                    >
                      <RefreshCw className="size-3.5" />
                      <span>重试</span>
                    </Button>
                  )}
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    onClick={() =>
                      void invoke("open_settings_window", {
                        section: friendlyError.settingsSection,
                      })
                    }
                    className="text-foreground"
                  >
                    <Settings className="size-3.5" />
                    <span>{friendlyError.actionLabel}</span>
                  </Button>
                </div>
              </AlertDescription>
            </Alert>
          )}
        </div>

        {/* Sticky-bottom return pill */}
        {showScrollBottom && (
          <Button
            type="button"
            variant="outline"
            size="sm"
            onClick={scrollToBottom}
            aria-label="滚动到底部"
            className="absolute bottom-3 left-1/2 z-20 h-7 -translate-x-1/2 rounded-full bg-background/95 px-3 text-xs shadow-sm backdrop-blur-sm"
          >
            <ArrowDown className="size-3.5" />
            <span>回到底部</span>
          </Button>
        )}
      </div>

      {/* Quick Prompts + Composer */}
      <div className="shrink-0 border-t border-border bg-background p-3">
        {quickPrompts.length > 0 && (
          <div className="mb-2.5 flex flex-wrap gap-1.5">
            {quickPrompts.map((qp) => (
              <Button
                key={qp.id}
                type="button"
                variant="outline"
                size="sm"
                disabled={streaming}
                title={qp.prompt}
                onClick={() => void sendQuestion(qp.prompt)}
                className="h-7 rounded-full px-3 text-xs font-normal text-muted-foreground hover:text-foreground"
              >
                {qp.label}
              </Button>
            ))}
          </div>
        )}

        <div className="flex items-end gap-2">
          <Textarea
            ref={inputRef}
            value={input}
            onChange={(e) => setInput(e.target.value)}
            onKeyDown={(e) => {
              if (e.nativeEvent.isComposing || e.keyCode === 229) return;
              if (e.key === "Enter" && !e.shiftKey) {
                e.preventDefault();
                void sendQuestion(input);
              }
            }}
            rows={1}
            aria-label="输入问题"
            placeholder="输入你的问题... (Enter 发送，Shift+Enter 换行)"
            className="min-h-9 max-h-[118px] flex-1 resize-none px-3 py-2 text-[13px] leading-snug"
          />
          {streaming ? (
            <Button
              type="button"
              variant="secondary"
              onClick={() => void cancelActiveStream(true)}
              aria-label="停止生成"
              className="h-9 shrink-0 px-3.5 text-[13px]"
            >
              <Square className="size-3 fill-current" />
              <span>停止</span>
            </Button>
          ) : (
            <Button
              type="button"
              disabled={!input.trim()}
              onClick={() => void sendQuestion(input)}
              aria-label="发送问题"
              className="h-9 shrink-0 px-3.5 text-[13px]"
            >
              <Send className="size-3.5" />
              <span>发送</span>
            </Button>
          )}
        </div>
      </div>

      <Toast toast={toast} />
    </div>
  );
};
