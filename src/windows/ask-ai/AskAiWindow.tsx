import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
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
  Image as ImageIcon,
  Loader2,
  MessageSquare,
  PanelLeft,
  PanelLeftClose,
  PanelLeftOpen,
  Pin,
  PinOff,
  RefreshCw,
  Send,
  Settings,
  Square,
  SquarePen,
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

const SIDEBAR_STORAGE_KEY = "snaplex-ask-ai-sidebar-open";

const IMAGE_QUICK_PROMPTS: QuickPrompt[] = [
  {
    id: "img-describe",
    label: "描述并分析",
    prompt: "请详细描述这张截图的内容，并总结关键信息与要点。",
  },
  {
    id: "img-ocr",
    label: "提取图中文字",
    prompt: "请准确提取截图中的全部文字内容，保持原有的段落、列表或表格结构。",
  },
  {
    id: "img-translate",
    label: "翻译图中内容",
    prompt: "请将截图中的文字准确翻译成自然地道的简体中文（若主要为中文则翻译为英文）。",
  },
  {
    id: "img-solve",
    label: "解答图中问题",
    prompt: "请仔细分析截图中的问题、报错或题目，给出清晰的解答步骤与结论。",
  },
];

function normalizeSession(
  raw: AskAiSessionState,
  fallbackPinned: boolean
): AskAiSessionState {
  return {
    sessionId: typeof raw.sessionId === "string" ? raw.sessionId : "",
    selectedText:
      typeof raw.selectedText === "string" ? raw.selectedText : undefined,
    imageDataUrl:
      typeof raw.imageDataUrl === "string" && raw.imageDataUrl.trim()
        ? raw.imageDataUrl
        : undefined,
    sourceApp:
      typeof raw.sourceApp === "string" && raw.sourceApp.trim()
        ? raw.sourceApp
        : undefined,
    title:
      typeof raw.title === "string" && raw.title.trim() ? raw.title : undefined,
    turns: Array.isArray(raw.turns) ? raw.turns : [],
    pinned: typeof raw.pinned === "boolean" ? raw.pinned : fallbackPinned,
    updatedAt: typeof raw.updatedAt === "number" ? raw.updatedAt : undefined,
  };
}

function truncateLine(raw: string, maxLen: number): string {
  const firstLine = raw
    .split(/\r?\n/)
    .map((l) => l.trim())
    .find((l) => l.length > 0);
  if (!firstLine) return "";
  if (firstLine.length <= maxLen) return firstLine;
  return `${firstLine.slice(0, maxLen)}…`;
}

function deriveSessionTitle(s: AskAiSessionState): string {
  if (s.title && s.title.trim()) {
    return truncateLine(s.title, 34);
  }
  const firstUser = s.turns.find(
    (t) => t.role === "user" && t.content.trim().length > 0
  );
  if (firstUser) {
    return truncateLine(firstUser.content, 34);
  }
  if (typeof s.selectedText === "string" && s.selectedText.trim()) {
    return `引用: ${truncateLine(s.selectedText, 28)}`;
  }
  if (typeof s.imageDataUrl === "string" && s.imageDataUrl.trim()) {
    return "截图提问";
  }
  return "新会话";
}

function formatRelativeTime(ts?: number): string {
  if (!ts || ts <= 0) return "";
  const nowSecs = Math.floor(Date.now() / 1000);
  const diff = Math.max(0, nowSecs - ts);
  if (diff < 60) return "刚刚";
  if (diff < 3600) return `${Math.floor(diff / 60)} 分钟前`;
  if (diff < 86400) return `${Math.floor(diff / 3600)} 小时前`;
  if (diff < 172800) return "昨天";
  const d = new Date(ts * 1000);
  return `${d.getMonth() + 1}/${d.getDate()}`;
}

export interface AskAiWindowProps {
  mode?: "formal" | "quick";
}

export const AskAiWindow: React.FC<AskAiWindowProps> = ({ mode = "formal" }) => {
  const isFormal = mode === "formal";
  const isQuick = mode === "quick";
  const windowLabel = isQuick ? "quick-ask-ai" : "ask-ai";
  const streamScope = isQuick ? "quick_ask_ai" : "ask_ai";

  useTheme();
  const { toast, showToast } = useToast(2400);

  const [session, setSession] = useState<AskAiSessionState>({
    sessionId: "",
    selectedText: undefined,
    imageDataUrl: undefined,
    sourceApp: undefined,
    title: undefined,
    turns: [],
    pinned: false,
    updatedAt: undefined,
  });
  const [historyList, setHistoryList] = useState<AskAiSessionState[]>([]);
  const [sidebarOpen, setSidebarOpen] = useState<boolean>(() => {
    try {
      return window.localStorage.getItem(SIDEBAR_STORAGE_KEY) !== "false";
    } catch {
      return true;
    }
  });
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
  const [imageOpen, setImageOpen] = useState(true);
  const [imageExpanded, setImageExpanded] = useState(false);
  const [editingQuote, setEditingQuote] = useState(false);
  const [copiedIdx, setCopiedIdx] = useState<number | null>(null);
  const [showScrollBottom, setShowScrollBottom] = useState(false);

  const activeRequestIdRef = useRef<string | null>(null);
  const streamMetaRef = useRef<ActiveStreamMeta | null>(null);
  const sessionRef = useRef<AskAiSessionState>(session);
  sessionRef.current = session;
  const copiedTimerRef = useRef<number | null>(null);
  const isNearBottomRef = useRef<boolean>(true);
  const inputRef = useRef<HTMLTextAreaElement | null>(null);
  const scrollRef = useRef<HTMLDivElement | null>(null);

  const toggleSidebar = useCallback(() => {
    setSidebarOpen((prev) => {
      const next = !prev;
      try {
        window.localStorage.setItem(SIDEBAR_STORAGE_KEY, String(next));
      } catch {
        // ignore storage errors
      }
      return next;
    });
  }, []);

  const persistSession = useCallback((next: AskAiSessionState): Promise<void> => {
    return invoke("save_ask_ai_session", { session: next })
      .then(() => undefined)
      .catch(() => undefined);
  }, []);

  const refreshHistory = useCallback(() => {
    if (!isFormal) return;
    invoke<AskAiSessionState[]>("get_ask_ai_history")
      .then((list) => {
        if (Array.isArray(list)) {
          setHistoryList(list.map((item) => normalizeSession(item, false)));
        }
      })
      .catch(() => {});
  }, [isFormal]);

  const clearDraftState = useCallback(() => {
    setStreamDraft("");
    setReasoningDraft("");
    setReasoningOpen(false);
    setToolStatus(null);
    setError(null);
    setQuoteOpen(false);
    setEditingQuote(false);
    setCopiedIdx(null);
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
          const merged: AskAiSessionState = {
            ...cur,
            turns: nextTurns,
            updatedAt: Math.floor(Date.now() / 1000),
          };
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
        refreshHistory();
      }
    },
    [persistSession, refreshHistory]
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
    const nextHeight = Math.min(Math.max(el.scrollHeight, 36), 132);
    el.style.height = `${nextHeight}px`;
  }, []);

  useEffect(() => {
    adjustTextareaHeight();
  }, [input, adjustTextareaHeight]);

  useEffect(() => {
    invoke<AppConfig>("get_app_config")
      .then((cfg) => {
        setQuickPrompts(cfg.quickPrompts);
        setModelId((prev) => prev ?? (cfg.bindings?.askAi?.model?.trim() || null));
      })
      .catch(() => {});

    const pinPromise = isQuick
      ? invoke<boolean>("get_window_pinned", { label: "quick-ask-ai" }).catch(
          () => false
        )
      : Promise.resolve(false);

    Promise.all([
      invoke<AskAiSessionState | null>("get_ask_ai_session", { windowLabel }),
      pinPromise,
    ])
      .then(([s, isPinned]) => {
        if (s) {
          setSession(normalizeSession(s, isPinned));
        } else {
          setSession((prev) => ({ ...prev, pinned: isPinned }));
        }
      })
      .catch(console.error);

    refreshHistory();

    const updateEventName = isQuick
      ? "quick-ask-ai-session-update"
      : "ask-ai-session-update";
    const unlistenSession = listen<AskAiSessionState>(updateEventName, (ev) => {
      const incoming = normalizeSession(ev.payload, sessionRef.current.pinned);
      if (incoming.sessionId && incoming.sessionId === sessionRef.current.sessionId) {
        setSession((prev) => ({
          ...prev,
          title: incoming.title ?? prev.title,
          pinned: isQuick ? incoming.pinned : false,
        }));
        window.setTimeout(() => inputRef.current?.focus(), 60);
        return;
      }
      void cancelActiveStream(false);
      clearDraftState();
      setInput("");
      setSession((prev) => ({
        ...incoming,
        pinned: isQuick
          ? typeof ev.payload.pinned === "boolean"
            ? ev.payload.pinned
            : prev.pinned
          : false,
      }));
      refreshHistory();
      window.setTimeout(() => inputRef.current?.focus(), 60);
    });

    const unlistenHistory = isFormal
      ? listen("ask-ai-history-updated", () => {
          refreshHistory();
        })
      : null;

    const unlistenTitle = listen<{ sessionId: string; title: string }>(
      "ask-ai-title-updated",
      (ev) => {
        const targetId = ev.payload?.sessionId;
        const nextTitle = ev.payload?.title?.trim();
        if (!targetId || !nextTitle) return;
        if (sessionRef.current.sessionId === targetId) {
          const updated = { ...sessionRef.current, title: nextTitle };
          sessionRef.current = updated;
          setSession(updated);
        }
        if (isFormal) {
          setHistoryList((prev) =>
            prev.map((item) =>
              item.sessionId === targetId ? { ...item, title: nextTitle } : item
            )
          );
        }
      }
    );

    const unlistenConfig = listen<AppConfig>("config-updated", (ev) => {
      setQuickPrompts(ev.payload.quickPrompts);
      if (!activeRequestIdRef.current) {
        setModelId(ev.payload.bindings?.askAi?.model?.trim() || null);
      }
    });

    window.setTimeout(() => inputRef.current?.focus(), 60);
    return () => {
      if (copiedTimerRef.current !== null) window.clearTimeout(copiedTimerRef.current);
      void unlistenSession.then((fn) => fn());
      if (unlistenHistory) {
        void unlistenHistory.then((fn) => fn());
      }
      void unlistenTitle.then((fn) => fn());
      void unlistenConfig.then((fn) => fn());
      void cancelActiveStream(false);
    };
  }, [cancelActiveStream, clearDraftState, isFormal, isQuick, refreshHistory, windowLabel]);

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

  const handleNewSession = useCallback(async () => {
    if (!isFormal) return;
    await cancelActiveStream(true);
    try {
      const created = await invoke<AskAiSessionState>("create_new_ask_ai_session");
      const next = normalizeSession(created, false);
      sessionRef.current = next;
      setSession(next);
      clearDraftState();
      setInput("");
      refreshHistory();
      window.setTimeout(() => inputRef.current?.focus(), 40);
    } catch (e) {
      showToast(`新建会话失败：${String(e)}`, "error");
    }
  }, [cancelActiveStream, clearDraftState, isFormal, refreshHistory, showToast]);

  const handleSwitchHistory = useCallback(
    async (targetSessionId: string) => {
      if (!targetSessionId || targetSessionId === sessionRef.current.sessionId) {
        return;
      }
      await cancelActiveStream(true);
      try {
        const nextRaw = await invoke<AskAiSessionState>("switch_ask_ai_session", {
          sessionId: targetSessionId,
        });
        const next = normalizeSession(nextRaw, false);
        sessionRef.current = next;
        setSession(next);
        clearDraftState();
        refreshHistory();
        window.setTimeout(() => inputRef.current?.focus(), 40);
      } catch (e) {
        showToast(`切换会话失败：${String(e)}`, "error");
      }
    },
    [cancelActiveStream, clearDraftState, refreshHistory, showToast]
  );

  const handleDeleteSession = useCallback(
    async (targetSessionId: string) => {
      const deletingActive = targetSessionId === sessionRef.current.sessionId;
      if (deletingActive) {
        await cancelActiveStream(false);
      }
      try {
        const nextRaw = await invoke<AskAiSessionState>("delete_ask_ai_session", {
          sessionId: targetSessionId,
        });
        const next = normalizeSession(nextRaw, false);
        if (deletingActive || !sessionRef.current.sessionId) {
          sessionRef.current = next;
          setSession(next);
          clearDraftState();
          setInput("");
        }
        refreshHistory();
        showToast("已删除会话", "success");
      } catch (e) {
        showToast(`删除会话失败：${String(e)}`, "error");
      }
    },
    [cancelActiveStream, clearDraftState, refreshHistory, showToast]
  );

  const handlePromoteToFormal = useCallback(async () => {
    const targetId = sessionRef.current.sessionId;
    await cancelActiveStream(true);
    try {
      await invoke("promote_quick_ask_to_formal", {
        sessionId: targetId || null,
      });
    } catch (e) {
      showToast(`打开完整会话窗口失败：${String(e)}`, "error");
    }
  }, [cancelActiveStream, showToast]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const key = e.key.toLowerCase();
      if (isFormal) {
        if ((e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey && key === "n") {
          e.preventDefault();
          void handleNewSession();
          return;
        }
        if ((e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey && key === "b") {
          e.preventDefault();
          toggleSidebar();
          return;
        }
        return;
      }
      if (e.key === "Escape") {
        if (streaming) {
          void cancelActiveStream(true);
        } else {
          void getCurrentWindow().close();
        }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [streaming, isFormal, cancelActiveStream, handleNewSession, toggleSidebar]);

  const sendQuestion = useCallback(
    async (questionText: string, baseTurns?: AskAiTurn[]) => {
      const q = questionText.trim();
      if (!q || streaming) return;

      const priorTurns = baseTurns ?? session.turns;
      const withUser: AskAiTurn[] = [...priorTurns, { role: "user", content: q }];
      const nextSession: AskAiSessionState = {
        ...session,
        turns: withUser,
        updatedAt: Math.floor(Date.now() / 1000),
      };
      sessionRef.current = nextSession;
      setSession(nextSession);
      void persistSession(nextSession).then(refreshHistory);
      setInput("");
      setError(null);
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
                sources:
                  ev.sources && ev.sources.length > 0 ? ev.sources : undefined,
              },
            ];
            const cur = sessionRef.current;
            if (cur.sessionId === meta.sessionId) {
              const merged: AskAiSessionState = {
                ...cur,
                turns: nextTurns,
                updatedAt: Math.floor(Date.now() / 1000),
              };
              sessionRef.current = merged;
              setSession(merged);
              void persistSession(merged).then(refreshHistory);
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
          selectedText:
            typeof session.selectedText === "string" && session.selectedText.trim()
              ? session.selectedText
              : null,
          imageDataUrl:
            typeof session.imageDataUrl === "string" && session.imageDataUrl.trim()
              ? session.imageDataUrl
              : null,
          history: priorTurns,
          question: q,
          streamScope,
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
    [commitInterruptedIfNeeded, persistSession, refreshHistory, session, showToast, streamScope, streaming]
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

  const handleTogglePin = async () => {
    if (!isQuick) return;
    const nextPinned = !session.pinned;
    setSession((prev) => ({ ...prev, pinned: nextPinned }));
    try {
      await invoke("set_window_pinned", {
        label: "quick-ask-ai",
        pinned: nextPinned,
      });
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

  const sidebarSessions = useMemo(() => {
    const hasMessages = (item: AskAiSessionState) =>
      item.turns.some((t) => t.content.trim().length > 0);
    const seen = new Set<string>();
    const list: AskAiSessionState[] = [];
    if (session.sessionId && hasMessages(session)) {
      seen.add(session.sessionId);
      list.push(session);
    }
    for (const item of historyList) {
      if (!item.sessionId || seen.has(item.sessionId)) continue;
      if (!hasMessages(item)) continue;
      seen.add(item.sessionId);
      list.push(item);
    }
    list.sort((a, b) => (b.updatedAt ?? 0) - (a.updatedAt ?? 0));
    return list;
  }, [session, historyList]);

  const activeTitle = deriveSessionTitle(session);
  const friendlyError = error ? formatAiError(error) : null;

  return (
    <div
      className={cn(
        "flex h-screen w-screen overflow-hidden bg-background text-foreground",
        isQuick && "border border-border"
      )}
    >
      {/* Collapsible Left Session Sidebar (formal window only) */}
      {isFormal && sidebarOpen && (
        <aside className="flex w-[228px] shrink-0 flex-col border-r border-border bg-muted/25 select-none">
          <div className="flex h-11 shrink-0 items-center justify-between border-b border-border/70 px-3">
            <div className="flex min-w-0 items-center gap-2">
              <BrandLogo className="pointer-events-none size-5 shrink-0" />
              <span className="pointer-events-none truncate text-[13px] font-semibold text-foreground">
                问 AI
              </span>
            </div>
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              onClick={toggleSidebar}
              aria-label="收起侧边栏"
              title="收起侧边栏 (Ctrl+B)"
              className="text-muted-foreground hover:text-foreground"
            >
              <PanelLeftClose className="size-3.5" />
            </Button>
          </div>

          <div className="shrink-0 p-2.5">
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={() => void handleNewSession()}
              className="h-8 w-full justify-between px-2.5 text-xs font-medium"
            >
              <span className="flex items-center gap-1.5">
                <SquarePen className="size-3.5" />
                <span>新建会话</span>
              </span>
              <Kbd className="text-[10px]">Ctrl+N</Kbd>
            </Button>
          </div>

          <div className="flex-1 space-y-0.5 overflow-y-auto px-2 pb-2">
            {sidebarSessions.length === 0 && (
              <div className="px-2 py-6 text-center text-xs text-muted-foreground">
                暂无历史会话
              </div>
            )}
            {sidebarSessions.map((item) => {
              const isActive = item.sessionId === session.sessionId;
              const title = deriveSessionTitle(item);
              const relTime = formatRelativeTime(item.updatedAt);
              return (
                <div
                  key={item.sessionId}
                  className={cn(
                    "group relative flex items-center rounded-md transition-colors",
                    isActive
                      ? "bg-accent text-accent-foreground"
                      : "text-muted-foreground hover:bg-accent/60 hover:text-foreground"
                  )}
                >
                  <button
                    type="button"
                    onClick={() => void handleSwitchHistory(item.sessionId)}
                    className="flex min-w-0 flex-1 cursor-pointer items-start gap-2 rounded-md py-2 pr-7 pl-2 text-left"
                  >
                    <MessageSquare
                      className={cn(
                        "mt-0.5 size-3.5 shrink-0",
                        isActive ? "text-foreground" : "opacity-65"
                      )}
                    />
                    <div className="min-w-0 flex-1">
                      <div
                        className={cn(
                          "truncate text-xs leading-snug",
                          isActive
                            ? "font-medium text-foreground"
                            : "font-normal text-foreground/90"
                        )}
                      >
                        {title}
                      </div>
                      <div className="mt-0.5 flex items-center gap-1.5 truncate text-[10px] text-muted-foreground">
                        <span>{item.turns.length} 条</span>
                        {relTime && <span>· {relTime}</span>}
                        {item.sourceApp && (
                          <span className="truncate font-mono opacity-80">
                            · {item.sourceApp}
                          </span>
                        )}
                      </div>
                    </div>
                  </button>
                  <button
                    type="button"
                    aria-label="删除会话"
                    title="删除会话"
                    onClick={(e) => {
                      e.stopPropagation();
                      void handleDeleteSession(item.sessionId);
                    }}
                    className="absolute right-1.5 flex size-6 cursor-pointer items-center justify-center rounded text-muted-foreground opacity-0 transition-opacity hover:bg-destructive/15 hover:text-destructive group-hover:opacity-100 focus:opacity-100"
                  >
                    <Trash2 className="size-3" />
                  </button>
                </div>
              );
            })}
          </div>

          <div className="flex shrink-0 items-center justify-between border-t border-border/70 px-3 py-2 text-[11px] text-muted-foreground">
            <span>共 {sidebarSessions.length} 个会话</span>
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              onClick={() =>
                void invoke("open_settings_window", { section: "providers" }).catch(() => {})
              }
              aria-label="打开设置"
              title="打开设置中心"
              className="size-6 text-muted-foreground hover:text-foreground"
            >
              <Settings className="size-3.5" />
            </Button>
          </div>
        </aside>
      )}

      {/* Main Chat Pane */}
      <div className="flex min-w-0 flex-1 flex-col bg-background">
        {/* Header: frameless drag bar in quick mode; clean native-window header in formal mode */}
        <header
          {...(isQuick ? { "data-tauri-drag-region": true } : {})}
          className="flex h-11 shrink-0 items-center justify-between gap-2 border-b border-border bg-background px-3.5 select-none"
        >
          <div
            {...(isQuick ? { "data-tauri-drag-region": true } : {})}
            className="flex min-w-0 flex-1 items-center gap-2"
          >
            {isQuick ? (
              <>
                <BrandLogo className="pointer-events-none size-4 shrink-0" />
                <span className="pointer-events-none shrink-0 text-[13px] font-semibold text-foreground">
                  问 AI
                </span>
              </>
            ) : (
              <>
                {!sidebarOpen && (
                  <>
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon-sm"
                      onClick={toggleSidebar}
                      aria-label="展开侧边栏"
                      title="展开会话列表 (Ctrl+B)"
                      className="text-muted-foreground hover:text-foreground"
                    >
                      <PanelLeft className="size-3.5" />
                    </Button>
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon-sm"
                      onClick={() => void handleNewSession()}
                      aria-label="新建会话"
                      title="新建会话 (Ctrl+N)"
                      className="text-muted-foreground hover:text-foreground"
                    >
                      <SquarePen className="size-3.5" />
                    </Button>
                    <BrandLogo className="pointer-events-none size-4 shrink-0" />
                  </>
                )}
                <span className="pointer-events-none truncate text-[13px] font-semibold text-foreground">
                  {activeTitle}
                </span>
              </>
            )}
            {modelId && (
              <Badge
                variant="secondary"
                className="pointer-events-none shrink-0 truncate px-1.5 py-0 font-mono text-[11px] font-normal text-muted-foreground"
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

          {isQuick && (
            <div className="flex shrink-0 items-center gap-0.5">
              <Button
                type="button"
                variant="ghost"
                size="sm"
                onClick={() => void handlePromoteToFormal()}
                aria-label="在完整 AI 会话窗口打开"
                title="在正式 AI 会话窗口打开"
                className="h-7 gap-1 px-2 text-xs font-normal text-muted-foreground hover:text-foreground"
              >
                <PanelLeftOpen className="size-3.5" />
                <span>完整窗口</span>
              </Button>
              <Button
                type="button"
                variant={session.pinned ? "secondary" : "ghost"}
                size="icon-sm"
                onClick={() => void handleTogglePin()}
                aria-label={session.pinned ? "取消窗口置顶" : "置顶窗口"}
                aria-pressed={session.pinned}
                title={
                  session.pinned
                    ? "已置顶（点击取消置顶）"
                    : "置顶窗口（未置顶时点击外部自动关闭）"
                }
                className={
                  session.pinned
                    ? "text-foreground"
                    : "text-muted-foreground hover:text-foreground"
                }
              >
                {session.pinned ? (
                  <Pin className="size-3.5" />
                ) : (
                  <PinOff className="size-3.5" />
                )}
              </Button>
              <Button
                type="button"
                variant="ghost"
                size="icon-sm"
                onClick={() => void getCurrentWindow().close()}
                aria-label="关闭窗口"
                title="关闭窗口"
                className="text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
              >
                <X className="size-3.5" />
              </Button>
            </div>
          )}
        </header>

        {/* Collapsible Quoted Screenshot Context */}
        {typeof session.imageDataUrl === "string" && session.imageDataUrl.length > 0 && (
          <Collapsible
            open={imageOpen}
            onOpenChange={setImageOpen}
            className="shrink-0 border-b border-border bg-muted/25 px-3.5 py-1.5 text-xs"
          >
            <div className="mx-auto flex w-full max-w-3xl items-center justify-between gap-2">
              <CollapsibleTrigger asChild>
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  className="h-6 min-w-0 gap-1 px-1.5 text-xs font-normal text-muted-foreground hover:text-foreground"
                >
                  {imageOpen ? (
                    <ChevronDown className="size-3.5 shrink-0" />
                  ) : (
                    <ChevronRight className="size-3.5 shrink-0" />
                  )}
                  <ImageIcon className="size-3.5 shrink-0" />
                  <span className="truncate">引用截图</span>
                </Button>
              </CollapsibleTrigger>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                onClick={() => {
                  const next = { ...session, imageDataUrl: undefined };
                  setSession(next);
                  void persistSession(next).then(refreshHistory);
                  setImageExpanded(false);
                }}
                className="h-6 px-2 text-xs font-normal text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
              >
                移除图片
              </Button>
            </div>

            <CollapsibleContent className="mx-auto w-full max-w-3xl pt-1.5 pb-1">
              <button
                type="button"
                onClick={() => setImageExpanded((v) => !v)}
                title={imageExpanded ? "点击收起大图" : "点击查看大图"}
                className="block cursor-pointer overflow-hidden rounded-md border border-border bg-background p-1"
              >
                <img
                  src={session.imageDataUrl}
                  alt="引用截图"
                  className={cn(
                    "block max-w-full rounded-sm object-contain transition-all",
                    imageExpanded ? "max-h-72" : "max-h-28"
                  )}
                />
              </button>
            </CollapsibleContent>
          </Collapsible>
        )}

        {/* Collapsible Quoted Selection Context */}
        {typeof session.selectedText === "string" && (
          <Collapsible
            open={quoteOpen}
            onOpenChange={setQuoteOpen}
            className="shrink-0 border-b border-border bg-muted/25 px-3.5 py-1.5 text-xs"
          >
            <div className="mx-auto flex w-full max-w-3xl items-center justify-between gap-2">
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
                    void persistSession(next).then(refreshHistory);
                    setEditingQuote(false);
                    setQuoteOpen(false);
                  }}
                  className="h-6 px-2 text-xs font-normal text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
                >
                  移除引用
                </Button>
              </div>
            </div>

            <CollapsibleContent className="mx-auto w-full max-w-3xl pt-1.5 pb-1">
              {editingQuote ? (
                <Textarea
                  value={session.selectedText}
                  onChange={(e) => {
                    const next = { ...session, selectedText: e.target.value };
                    setSession(next);
                    void persistSession(next);
                  }}
                  rows={4}
                  aria-label="编辑引用文本"
                  placeholder="输入或裁剪要附带给 AI 的引用文本..."
                  className="font-mono text-xs"
                />
              ) : (
                <div className="max-h-28 overflow-y-auto whitespace-pre-wrap rounded-md border border-border bg-background p-2.5 text-[13px] leading-relaxed text-muted-foreground select-text">
                  {session.selectedText ||
                    "（引用内容为空，可点击「编辑」补充或「移除引用」）"}
                </div>
              )}
            </CollapsibleContent>
          </Collapsible>
        )}

        {/* Conversation History */}
        <div className="relative flex-1 overflow-hidden">
          <div
            ref={scrollRef}
            onScroll={handleScroll}
            className="h-full overflow-y-auto p-4"
          >
            <div className="mx-auto w-full max-w-3xl space-y-3">
              {session.turns.length === 0 && !streamDraft && !streaming && (
                <div className="rounded-xl border border-border bg-card p-6 text-center">
                  <div className="mx-auto mb-2.5 flex size-10 items-center justify-center rounded-full border border-border bg-muted/40">
                    <BrandLogo className="size-5" />
                  </div>
                  <div className="text-sm font-semibold text-foreground">
                    {typeof session.imageDataUrl === "string" &&
                    session.imageDataUrl.trim()
                      ? "基于截图内容提问"
                      : typeof session.selectedText === "string" &&
                        session.selectedText.trim()
                      ? "基于选中内容提问"
                      : "开始新对话"}
                  </div>
                  <p className="mt-1.5 text-[13px] leading-relaxed text-muted-foreground">
                    {isQuick ? (
                      <>
                        点击下方快捷预设，或直接输入你的问题（<Kbd>Enter</Kbd>{" "}
                        发送，<Kbd>Shift+Enter</Kbd> 换行）。
                      </>
                    ) : (
                      <>
                        直接输入你的问题（<Kbd>Enter</Kbd> 发送，
                        <Kbd>Shift+Enter</Kbd> 换行，<Kbd>Ctrl+N</Kbd> 新建会话）。
                      </>
                    )}
                  </p>
                </div>
              )}

              {session.turns.map((turn, idx) => (
                <div
                  key={idx}
                  className={cn(
                    "rounded-lg border p-3.5",
                    turn.role === "user"
                      ? "ml-10 border-border bg-muted/60 text-sm leading-relaxed text-foreground"
                      : "mr-4 border-border bg-card"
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
                          <span className="text-emerald-600 dark:text-emerald-400">
                            已复制
                          </span>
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
                    <div className="whitespace-pre-wrap select-text">
                      {turn.content}
                    </div>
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
                                const host = new URL(src.url).hostname.replace(
                                  /^www\./,
                                  ""
                                );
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
                                    void invoke("open_external_url", {
                                      url: src.url,
                                    }).catch(() => {})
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
                <div className="mr-4 rounded-lg border border-border bg-card p-3.5">
                  <div className="mb-1.5 flex items-center gap-2 text-xs font-medium text-muted-foreground">
                    {toolStatus && !streamDraft ? (
                      <>
                        <Globe className="size-3.5 shrink-0 animate-pulse" />
                        <span className="truncate">{toolStatus}</span>
                      </>
                    ) : (
                      <>
                        <Loader2 className="size-3.5 shrink-0 animate-spin" />
                        <span>
                          {!streamDraft && reasoningDraft
                            ? "AI 正在思考..."
                            : "AI 正在回复..."}
                        </span>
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

        {/* Quick Prompts (quick card only) + Composer */}
        <div className="shrink-0 border-t border-border bg-background p-3">
          <div className="mx-auto w-full max-w-3xl">
            {isQuick && (() => {
              const hasAttachedImage =
                typeof session.imageDataUrl === "string" && session.imageDataUrl.trim().length > 0;
              const hasAttachedText =
                typeof session.selectedText === "string" && session.selectedText.trim().length > 0;
              const chips = hasAttachedImage && !hasAttachedText ? IMAGE_QUICK_PROMPTS : quickPrompts;
              if (chips.length === 0) return null;
              return (
                <div className="mb-2.5 flex flex-wrap gap-1.5">
                  {chips.map((qp) => (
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
              );
            })()}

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
                className="min-h-9 max-h-[132px] flex-1 resize-none px-3 py-2 text-[13px] leading-snug"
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
        </div>
      </div>

      <Toast toast={toast} />
    </div>
  );
};
