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
  ImagePlus,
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
import { modKeyLabel } from "@/utils/platform";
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
import {
  canRegenerateAssistantTurn,
  deriveSessionTitle,
  deriveSummaryTitle,
  mergeSameSessionUpdate,
  normalizeSessionSummary,
  resolveQuestionImages,
  resolveRegenerateLastAction,
  resolveRetryFailedAction,
  sessionHasContent,
  summarizeAskAiSession,
} from "@/utils/askAiSession";
import { copyTextReliable } from "@/utils/clipboard";
import {
  extractClipboardImageFiles,
  isSupportedImageFile,
  MAX_PENDING_IMAGES,
  normalizeImageFileToDataUrl,
} from "@/utils/imagePaste";
import { createSerialLatestQueue, type SerialLatestQueue } from "@/utils/serialQueue";
import { cn } from "@/lib/utils";
import type {
  AiError,
  AiStreamEvent,
  AppConfig,
  AskAiSessionState,
  AskAiSessionSummary,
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
  const turns: AskAiTurn[] = Array.isArray(raw.turns)
    ? raw.turns.map((t) => {
        const cleanedImgs = Array.isArray(t.images)
          ? t.images.filter((u): u is string => typeof u === "string" && u.trim().length > 0)
          : [];
        return cleanedImgs.length > 0 ? { ...t, images: cleanedImgs } : { ...t, images: undefined };
      })
    : [];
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
    turns,
    pinned: typeof raw.pinned === "boolean" ? raw.pinned : fallbackPinned,
    updatedAt: typeof raw.updatedAt === "number" ? raw.updatedAt : undefined,
  };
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
  const [historyList, setHistoryList] = useState<AskAiSessionSummary[]>([]);
  const [sidebarOpen, setSidebarOpen] = useState<boolean>(() => {
    try {
      return window.localStorage.getItem(SIDEBAR_STORAGE_KEY) !== "false";
    } catch {
      return true;
    }
  });
  const [quickPrompts, setQuickPrompts] = useState<QuickPrompt[]>([]);
  const [input, setInput] = useState("");
  const [pendingImages, setPendingImages] = useState<string[]>([]);
  const [attachingImages, setAttachingImages] = useState(false);
  const [previewImageUrl, setPreviewImageUrl] = useState<string | null>(null);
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
  const [pendingAutoQuestion, setPendingAutoQuestion] = useState<{
    sessionId: string;
    question: string;
  } | null>(null);

  const activeRequestIdRef = useRef<string | null>(null);
  const streamMetaRef = useRef<ActiveStreamMeta | null>(null);
  const sessionOpEpochRef = useRef(0);
  const pendingSwitchTargetRef = useRef<string | null>(null);
  const sessionRef = useRef<AskAiSessionState>(session);
  sessionRef.current = session;
  const pendingImagesRef = useRef<string[]>(pendingImages);
  pendingImagesRef.current = pendingImages;
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const copiedTimerRef = useRef<number | null>(null);
  const quotePersistTimerRef = useRef<number | null>(null);
  const persistQueueRef = useRef<SerialLatestQueue<AskAiSessionState> | null>(null);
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

  const cancelPendingQuotePersist = useCallback(() => {
    if (quotePersistTimerRef.current !== null) {
      window.clearTimeout(quotePersistTimerRef.current);
      quotePersistTimerRef.current = null;
    }
  }, []);

  const getPersistQueue = useCallback((): SerialLatestQueue<AskAiSessionState> => {
    if (!persistQueueRef.current) {
      persistQueueRef.current = createSerialLatestQueue<AskAiSessionState>(async (target) => {
        if (!target.sessionId) return true;
        try {
          await invoke("save_ask_ai_session", { session: target });
          return true;
        } catch {
          return false;
        }
      });
    }
    return persistQueueRef.current;
  }, []);

  const persistSession = useCallback(
    (next: AskAiSessionState): Promise<void> => {
      cancelPendingQuotePersist();
      const queue = getPersistQueue();
      if (!next.sessionId) {
        return queue.drain();
      }
      return queue.enqueue(next).then(() => undefined);
    },
    [cancelPendingQuotePersist, getPersistQueue]
  );

  const flushPendingQuotePersist = useCallback(async (): Promise<void> => {
    const queue = getPersistQueue();
    while (quotePersistTimerRef.current !== null || queue.isBusy()) {
      if (quotePersistTimerRef.current !== null) {
        await persistSession(sessionRef.current);
      } else {
        await queue.drain();
      }
    }
  }, [getPersistQueue, persistSession]);

  const scheduleQuotePersist = useCallback(() => {
    if (quotePersistTimerRef.current !== null) {
      window.clearTimeout(quotePersistTimerRef.current);
    }
    quotePersistTimerRef.current = window.setTimeout(() => {
      quotePersistTimerRef.current = null;
      void persistSession(sessionRef.current);
    }, 300);
  }, [persistSession]);

  const refreshHistory = useCallback(() => {
    if (!isFormal) return;
    invoke<AskAiSessionSummary[]>("get_ask_ai_history")
      .then((list) => {
        if (Array.isArray(list)) {
          setHistoryList(list.map(normalizeSessionSummary));
        }
      })
      .catch(() => {});
  }, [isFormal]);

  const clearDraftState = useCallback(() => {
    pendingImagesRef.current = [];
    setPendingImages([]);
    setPreviewImageUrl(null);
    setStreamDraft("");
    setReasoningDraft("");
    setReasoningOpen(false);
    setToolStatus(null);
    setError(null);
    setQuoteOpen(false);
    setEditingQuote(false);
    setCopiedIdx(null);
  }, []);

  const attachImageFiles = useCallback(
    async (rawFiles: File[]) => {
      const supported = rawFiles.filter((f) => isSupportedImageFile(f));
      if (supported.length === 0) return;

      const remaining = MAX_PENDING_IMAGES - pendingImagesRef.current.length;
      if (remaining <= 0) {
        showToast(`每条消息最多附加 ${MAX_PENDING_IMAGES} 张图片`, "warning");
        return;
      }

      const toProcess = supported.slice(0, remaining);
      if (supported.length > remaining) {
        showToast(
          `每条消息最多附加 ${MAX_PENDING_IMAGES} 张图片，已忽略多余的 ${
            supported.length - remaining
          } 张`,
          "warning"
        );
      }

      const startSessionId = sessionRef.current.sessionId;
      setAttachingImages(true);
      try {
        const added: string[] = [];
        for (const file of toProcess) {
          try {
            const dataUrl = await normalizeImageFileToDataUrl(file);
            if (dataUrl) {
              added.push(dataUrl);
            }
          } catch (err) {
            if (sessionRef.current.sessionId === startSessionId) {
              showToast(
                `添加图片失败：${err instanceof Error ? err.message : String(err)}`,
                "error"
              );
            }
          }
        }
        if (added.length > 0 && sessionRef.current.sessionId === startSessionId) {
          setPendingImages((prev) => {
            const merged = [...prev];
            for (const url of added) {
              if (merged.length >= MAX_PENDING_IMAGES) break;
              if (!merged.includes(url)) {
                merged.push(url);
              }
            }
            pendingImagesRef.current = merged;
            return merged;
          });
          inputRef.current?.focus();
        }
      } finally {
        setAttachingImages(false);
      }
    },
    [showToast]
  );

  useEffect(() => {
    const onPaste = (e: ClipboardEvent) => {
      const imageFiles = extractClipboardImageFiles(e.clipboardData);
      if (imageFiles.length === 0) return;

      const plainText = e.clipboardData?.getData("text/plain") ?? "";
      const activeEl = document.activeElement;
      const inQuoteEditor =
        activeEl instanceof HTMLElement &&
        activeEl.getAttribute("aria-label") === "编辑引用文本";
      if (inQuoteEditor && plainText.trim().length > 0) {
        return;
      }
      if (plainText.trim().length === 0) {
        e.preventDefault();
      }
      void attachImageFiles(imageFiles);
    };
    window.addEventListener("paste", onPaste);
    return () => window.removeEventListener("paste", onPaste);
  }, [attachImageFiles]);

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
    let cancelled = false;
    let receivedLiveSessionUpdate = false;
    let closingWithFlush = false;
    let unlistenSessionFn: (() => void) | null = null;
    let unlistenHistoryFn: (() => void) | null = null;
    let unlistenTitleFn: (() => void) | null = null;
    let unlistenConfigFn: (() => void) | null = null;
    let unlistenCloseFn: (() => void) | null = null;

    invoke<AppConfig>("get_app_config")
      .then((cfg) => {
        if (cancelled) return;
        setQuickPrompts(cfg.quickPrompts);
        setModelId((prev) => prev ?? (cfg.bindings?.askAi?.model?.trim() || null));
      })
      .catch(() => {});

    const updateEventName = isQuick
      ? "quick-ask-ai-session-update"
      : "ask-ai-session-update";

    const consumePendingAutoQuestion = (sessionId: string) => {
      const sid = sessionId.trim();
      if (!sid) return;
      invoke<string | null>("take_pending_ask_ai_question", { sessionId: sid })
        .then((q) => {
          const trimmed = q?.trim();
          if (!cancelled && trimmed && sessionRef.current.sessionId === sid) {
            setPendingAutoQuestion({ sessionId: sid, question: trimmed });
          }
        })
        .catch(() => {});
    };

    // Register listeners BEFORE fetching initial session so rapid promote/selection updates are never missed or overwritten.
    void (async () => {
      const fnSession = await listen<AskAiSessionState>(updateEventName, (ev) => {
        if (cancelled) return;
        receivedLiveSessionUpdate = true;
        sessionOpEpochRef.current += 1;
        const incoming = normalizeSession(ev.payload, sessionRef.current.pinned);
        if (incoming.sessionId && incoming.sessionId === sessionRef.current.sessionId) {
          setSession((prev) => {
            const merged = mergeSameSessionUpdate(prev, incoming, {
              isQuick,
              isStreaming: Boolean(activeRequestIdRef.current),
              hasPendingLocalQuoteEdit: quotePersistTimerRef.current !== null,
            });
            sessionRef.current = merged;
            return merged;
          });
          consumePendingAutoQuestion(incoming.sessionId);
          window.setTimeout(() => inputRef.current?.focus(), 60);
          return;
        }
        cancelPendingQuotePersist();
        void cancelActiveStream(false);
        clearDraftState();
        setInput("");
        setPendingAutoQuestion(null);
        setSession((prev) => {
          const next: AskAiSessionState = {
            ...incoming,
            pinned: isQuick
              ? typeof ev.payload.pinned === "boolean"
                ? ev.payload.pinned
                : prev.pinned
              : false,
          };
          sessionRef.current = next;
          return next;
        });
        if (incoming.sessionId) {
          consumePendingAutoQuestion(incoming.sessionId);
        }
        refreshHistory();
        window.setTimeout(() => inputRef.current?.focus(), 60);
      });
      if (cancelled) {
        fnSession();
        return;
      }
      unlistenSessionFn = fnSession;

      const pinPromise = isQuick
        ? invoke<boolean>("get_window_pinned", { label: "quick-ask-ai" }).catch(() => false)
        : Promise.resolve(false);

      Promise.all([
        invoke<AskAiSessionState | null>("get_ask_ai_session", { windowLabel }),
        pinPromise,
      ])
        .then(([s, isPinned]) => {
          if (cancelled || receivedLiveSessionUpdate) return;
          if (s) {
            const normalized = normalizeSession(s, isPinned);
            sessionRef.current = normalized;
            setSession(normalized);
            if (normalized.sessionId) {
              consumePendingAutoQuestion(normalized.sessionId);
            }
          } else {
            setSession((prev) => {
              const next = { ...prev, pinned: isPinned };
              sessionRef.current = next;
              return next;
            });
          }
        })
        .catch(console.error);

      refreshHistory();
    })();

    if (isFormal) {
      void listen("ask-ai-history-updated", () => {
        if (!cancelled) refreshHistory();
      }).then((fn) => {
        if (cancelled) fn();
        else unlistenHistoryFn = fn;
      });
    }

    void listen<{ sessionId: string; title: string }>("ask-ai-title-updated", (ev) => {
      if (cancelled) return;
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
    }).then((fn) => {
      if (cancelled) fn();
      else unlistenTitleFn = fn;
    });

    void listen<AppConfig>("config-updated", (ev) => {
      if (cancelled) return;
      setQuickPrompts(ev.payload.quickPrompts);
      if (!activeRequestIdRef.current) {
        setModelId(ev.payload.bindings?.askAi?.model?.trim() || null);
      }
    }).then((fn) => {
      if (cancelled) fn();
      else unlistenConfigFn = fn;
    });

    void getCurrentWindow()
      .onCloseRequested((event) => {
        if (closingWithFlush) {
          event.preventDefault();
          return;
        }
        if (quotePersistTimerRef.current !== null || getPersistQueue().isBusy()) {
          closingWithFlush = true;
          event.preventDefault();
          void flushPendingQuotePersist().finally(() => {
            void getCurrentWindow().destroy();
          });
        }
      })
      .then((fn) => {
        if (cancelled) fn();
        else unlistenCloseFn = fn;
      });

    window.setTimeout(() => inputRef.current?.focus(), 60);
    return () => {
      cancelled = true;
      if (copiedTimerRef.current !== null) window.clearTimeout(copiedTimerRef.current);
      if (quotePersistTimerRef.current !== null) {
        window.clearTimeout(quotePersistTimerRef.current);
        quotePersistTimerRef.current = null;
        if (sessionRef.current.sessionId) {
          void invoke("save_ask_ai_session", { session: sessionRef.current }).catch(() => {});
        }
      } else {
        const pending = getPersistQueue().peekPending();
        if (pending) {
          getPersistQueue().clearPending();
          if (pending.sessionId) {
            void invoke("save_ask_ai_session", { session: pending }).catch(() => {});
          }
        }
      }
      if (unlistenSessionFn) unlistenSessionFn();
      if (unlistenHistoryFn) unlistenHistoryFn();
      if (unlistenTitleFn) unlistenTitleFn();
      if (unlistenConfigFn) unlistenConfigFn();
      if (unlistenCloseFn) unlistenCloseFn();
      void cancelActiveStream(false);
    };
  }, [
    cancelActiveStream,
    cancelPendingQuotePersist,
    clearDraftState,
    flushPendingQuotePersist,
    getPersistQueue,
    isFormal,
    isQuick,
    refreshHistory,
    windowLabel,
  ]);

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
    const opEpoch = ++sessionOpEpochRef.current;
    pendingSwitchTargetRef.current = null;
    await flushPendingQuotePersist();
    await cancelActiveStream(true);
    if (sessionOpEpochRef.current !== opEpoch) return;
    try {
      const created = await invoke<AskAiSessionState>("create_new_ask_ai_session");
      if (sessionOpEpochRef.current !== opEpoch) return;
      const next = normalizeSession(created, false);
      sessionRef.current = next;
      setSession(next);
      clearDraftState();
      setInput("");
      refreshHistory();
      window.setTimeout(() => inputRef.current?.focus(), 40);
    } catch (e) {
      if (sessionOpEpochRef.current === opEpoch) {
        showToast(`新建会话失败：${String(e)}`, "error");
      }
    }
  }, [
    cancelActiveStream,
    clearDraftState,
    flushPendingQuotePersist,
    isFormal,
    refreshHistory,
    showToast,
  ]);

  const handleSwitchHistory = useCallback(
    async (targetSessionId: string) => {
      if (!targetSessionId || targetSessionId === sessionRef.current.sessionId) {
        return;
      }
      const opEpoch = ++sessionOpEpochRef.current;
      pendingSwitchTargetRef.current = targetSessionId;
      await flushPendingQuotePersist();
      await cancelActiveStream(true);
      if (sessionOpEpochRef.current !== opEpoch) return;
      try {
        const nextRaw = await invoke<AskAiSessionState>("switch_ask_ai_session", {
          sessionId: targetSessionId,
        });
        if (sessionOpEpochRef.current !== opEpoch) return;
        const next = normalizeSession(nextRaw, false);
        sessionRef.current = next;
        setSession(next);
        clearDraftState();
        refreshHistory();
        window.setTimeout(() => inputRef.current?.focus(), 40);
      } catch (e) {
        if (sessionOpEpochRef.current === opEpoch) {
          showToast(`切换会话失败：${String(e)}`, "error");
        }
      } finally {
        if (
          sessionOpEpochRef.current === opEpoch &&
          pendingSwitchTargetRef.current === targetSessionId
        ) {
          pendingSwitchTargetRef.current = null;
        }
      }
    },
    [cancelActiveStream, clearDraftState, flushPendingQuotePersist, refreshHistory, showToast]
  );

  const handleDeleteSession = useCallback(
    async (targetSessionId: string) => {
      const queue = getPersistQueue();
      const deletingActive = targetSessionId === sessionRef.current.sessionId;
      const deletingPendingSwitch = targetSessionId === pendingSwitchTargetRef.current;
      let opEpoch: number | null = null;
      if (deletingActive || deletingPendingSwitch) {
        opEpoch = ++sessionOpEpochRef.current;
        if (deletingPendingSwitch) {
          pendingSwitchTargetRef.current = null;
        }
      }
      if (deletingActive) {
        cancelPendingQuotePersist();
        queue.clearPending((s) => s.sessionId === targetSessionId);
        await cancelActiveStream(false);
      } else {
        queue.clearPending((s) => s.sessionId === targetSessionId);
      }
      await queue.drain();
      if (opEpoch !== null && sessionOpEpochRef.current !== opEpoch) return;
      try {
        const nextRaw = await invoke<AskAiSessionState>("delete_ask_ai_session", {
          sessionId: targetSessionId,
        });
        const next = normalizeSession(nextRaw, false);
        const shouldReplaceActive =
          ((deletingActive || !sessionRef.current.sessionId) &&
            (opEpoch === null || sessionOpEpochRef.current === opEpoch)) ||
          sessionRef.current.sessionId === targetSessionId;
        if (shouldReplaceActive) {
          sessionRef.current = next;
          setSession(next);
          clearDraftState();
          setInput("");
        }
        refreshHistory();
        showToast("已删除会话", "success");
      } catch (e) {
        if (opEpoch === null || sessionOpEpochRef.current === opEpoch) {
          showToast(`删除会话失败：${String(e)}`, "error");
        }
      }
    },
    [cancelActiveStream, cancelPendingQuotePersist, clearDraftState, getPersistQueue, refreshHistory, showToast]
  );

  const handlePromoteToFormal = useCallback(async () => {
    const targetId = sessionRef.current.sessionId;
    await flushPendingQuotePersist();
    await cancelActiveStream(true);
    try {
      await invoke("promote_quick_ask_to_formal", {
        sessionId: targetId || null,
      });
    } catch (e) {
      showToast(`打开完整会话窗口失败：${String(e)}`, "error");
    }
  }, [cancelActiveStream, flushPendingQuotePersist, showToast]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && previewImageUrl) {
        e.preventDefault();
        setPreviewImageUrl(null);
        return;
      }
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
          void flushPendingQuotePersist().finally(() => {
            void getCurrentWindow().close();
          });
        }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [
    previewImageUrl,
    streaming,
    isFormal,
    cancelActiveStream,
    flushPendingQuotePersist,
    handleNewSession,
    toggleSidebar,
  ]);

  const sendQuestion = useCallback(
    async (
      questionText: string,
      baseTurns?: AskAiTurn[],
      imagesOverride?: string[],
      options?: { preserveComposer?: boolean }
    ) => {
      const q = questionText.trim();
      const imgs = resolveQuestionImages(imagesOverride, pendingImagesRef.current);
      if ((!q && imgs.length === 0) || streaming || attachingImages) return;

      const currentSession = sessionRef.current;
      if (!currentSession.sessionId) return;
      const priorTurns = baseTurns ?? currentSession.turns;
      const newTurn: AskAiTurn =
        imgs.length > 0
          ? { role: "user", content: q, images: imgs }
          : { role: "user", content: q };
      const withUser: AskAiTurn[] = [...priorTurns, newTurn];
      const nextSession: AskAiSessionState = {
        ...currentSession,
        turns: withUser,
        updatedAt: Math.floor(Date.now() / 1000),
      };
      sessionRef.current = nextSession;
      setSession(nextSession);
      void persistSession(nextSession).then(refreshHistory);
      if (!options?.preserveComposer) {
        setInput("");
        pendingImagesRef.current = [];
        setPendingImages([]);
      }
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
          sessionId: currentSession.sessionId?.trim() ? currentSession.sessionId : null,
          selectedText:
            typeof currentSession.selectedText === "string" && currentSession.selectedText.trim()
              ? currentSession.selectedText
              : null,
          imageDataUrl:
            typeof currentSession.imageDataUrl === "string" && currentSession.imageDataUrl.trim()
              ? currentSession.imageDataUrl
              : null,
          history: priorTurns,
          question: q,
          questionImages: imgs.length > 0 ? imgs : null,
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
    [attachingImages, commitInterruptedIfNeeded, persistSession, refreshHistory, showToast, streamScope, streaming]
  );

  useEffect(() => {
    if (!pendingAutoQuestion) return;
    if (pendingAutoQuestion.sessionId !== session.sessionId) {
      setPendingAutoQuestion(null);
      return;
    }
    if (streaming || attachingImages) return;
    const question = pendingAutoQuestion.question;
    setPendingAutoQuestion(null);
    void sendQuestion(question, undefined, [], { preserveComposer: true });
  }, [pendingAutoQuestion, session.sessionId, streaming, attachingImages, sendQuestion]);

  const handleRegenerateLast = () => {
    if (streaming || attachingImages) return;
    const plan = resolveRegenerateLastAction(sessionRef.current.turns);
    if (!plan) return;
    void sendQuestion(plan.question, plan.baseTurns, plan.images, { preserveComposer: true });
  };

  const handleRetryFailed = () => {
    if (streaming || attachingImages) return;
    const plan = resolveRetryFailedAction(sessionRef.current.turns);
    if (!plan) return;
    void sendQuestion(plan.question, plan.baseTurns, plan.images, { preserveComposer: true });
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
    void copyTextReliable(content)
      .then(() => {
        setCopiedIdx(idx);
        showToast("已复制消息", "success");
        if (copiedTimerRef.current !== null) window.clearTimeout(copiedTimerRef.current);
        copiedTimerRef.current = window.setTimeout(() => {
          setCopiedIdx(null);
          copiedTimerRef.current = null;
        }, 1600);
      })
      .catch((e) => {
        showToast(`复制失败：${String(e)}`, "error");
      });
  };

  const sidebarSessions = useMemo<AskAiSessionSummary[]>(() => {
    const seen = new Set<string>();
    const list: AskAiSessionSummary[] = [];
    if (session.sessionId && sessionHasContent(session)) {
      seen.add(session.sessionId);
      list.push(summarizeAskAiSession(session));
    }
    for (const item of historyList) {
      if (!item.sessionId || seen.has(item.sessionId)) continue;
      if (item.turnCount <= 0) continue;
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
              title={`收起侧边栏 (${modKeyLabel()}+B)`}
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
              <Kbd className="text-[10px]">{modKeyLabel()}+N</Kbd>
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
              const title = deriveSummaryTitle(item);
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
                        <span>{item.turnCount} 条</span>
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
                      title={`展开会话列表 (${modKeyLabel()}+B)`}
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
                      title={`新建会话 (${modKeyLabel()}+N)`}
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
                onClick={() => {
                  void flushPendingQuotePersist().finally(() => {
                    void getCurrentWindow().close();
                  });
                }}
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
                  const next = {
                    ...sessionRef.current,
                    imageDataUrl: undefined,
                    updatedAt: Math.floor(Date.now() / 1000),
                  };
                  sessionRef.current = next;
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
                    if (editingQuote) {
                      void flushPendingQuotePersist();
                    }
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
                    const next = {
                      ...sessionRef.current,
                      selectedText: undefined,
                      updatedAt: Math.floor(Date.now() / 1000),
                    };
                    sessionRef.current = next;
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
                    const next = {
                      ...sessionRef.current,
                      selectedText: e.target.value,
                      updatedAt: Math.floor(Date.now() / 1000),
                    };
                    sessionRef.current = next;
                    setSession(next);
                    scheduleQuotePersist();
                  }}
                  onBlur={() => {
                    void flushPendingQuotePersist();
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
                        <Kbd>Shift+Enter</Kbd> 换行，<Kbd>{modKeyLabel()}+N</Kbd> 新建会话）。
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
                    <div className="flex items-center gap-0.5">
                      {canRegenerateAssistantTurn(session.turns, idx) && !streaming && (
                        <Button
                          type="button"
                          variant="ghost"
                          size="sm"
                          disabled={attachingImages}
                          onClick={handleRegenerateLast}
                          aria-label="重新生成此条回复"
                          title="重新生成"
                          className="h-6 gap-1 px-2 text-xs font-normal text-muted-foreground hover:text-foreground"
                        >
                          <RefreshCw className="size-3" />
                          <span>重新生成</span>
                        </Button>
                      )}
                      {!(turn.role === "user" && !turn.content.trim()) && (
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
                      )}
                    </div>
                  </div>
                  {turn.role === "user" ? (
                    <div className="space-y-2">
                      {turn.images && turn.images.length > 0 && (
                        <div className="flex flex-wrap gap-2">
                          {turn.images.map((imgUrl, imgIdx) => (
                            <button
                              key={`${idx}-img-${imgIdx}`}
                              type="button"
                              title="点击查看大图"
                              onClick={() => setPreviewImageUrl(imgUrl)}
                              className="block cursor-pointer overflow-hidden rounded-md border border-border bg-background/80 p-0.5 transition-opacity hover:opacity-90"
                            >
                              <img
                                src={imgUrl}
                                alt={`用户附加图片 ${imgIdx + 1}`}
                                className={cn(
                                  "block rounded-sm",
                                  turn.images && turn.images.length === 1
                                    ? "max-h-48 max-w-full object-contain"
                                    : "h-24 w-24 object-cover"
                                )}
                              />
                            </button>
                          ))}
                        </div>
                      )}
                      {turn.content.trim().length > 0 && (
                        <div className="whitespace-pre-wrap select-text">
                          {turn.content}
                        </div>
                      )}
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

            {(pendingImages.length > 0 || attachingImages) && (
              <div className="mb-2 flex flex-wrap items-center gap-2">
                {pendingImages.map((imgUrl, imgIdx) => (
                  <div key={`pending-${imgIdx}`} className="group relative">
                    <button
                      type="button"
                      title="点击查看大图"
                      onClick={() => setPreviewImageUrl(imgUrl)}
                      className="block size-14 cursor-pointer overflow-hidden rounded-md border border-border bg-muted/40 transition-opacity hover:opacity-90"
                    >
                      <img
                        src={imgUrl}
                        alt={`待发送图片 ${imgIdx + 1}`}
                        className="size-full object-cover"
                      />
                    </button>
                    <button
                      type="button"
                      aria-label="移除已粘贴图片"
                      title="移除图片"
                      onClick={() => {
                        setPendingImages((prev) => {
                          const next = prev.filter((_, i) => i !== imgIdx);
                          pendingImagesRef.current = next;
                          return next;
                        });
                      }}
                      className="absolute -top-1.5 -right-1.5 flex size-4 cursor-pointer items-center justify-center rounded-full border border-border bg-background text-muted-foreground shadow-sm transition-colors hover:bg-destructive hover:text-destructive-foreground"
                    >
                      <X className="size-2.5" />
                    </button>
                  </div>
                ))}
                {attachingImages && (
                  <div className="inline-flex h-14 items-center gap-1.5 rounded-md border border-dashed border-border px-2.5 text-xs text-muted-foreground">
                    <Loader2 className="size-3.5 animate-spin" />
                    <span>正在处理图片...</span>
                  </div>
                )}
              </div>
            )}

            <input
              ref={fileInputRef}
              type="file"
              accept="image/png,image/jpeg,image/webp,image/gif,image/bmp"
              multiple
              className="hidden"
              onChange={(e) => {
                const files = e.target.files ? Array.from(e.target.files) : [];
                e.target.value = "";
                if (files.length > 0) {
                  void attachImageFiles(files);
                }
              }}
            />

            <div className="flex items-end gap-2">
              <Button
                type="button"
                variant="ghost"
                size="icon"
                disabled={streaming || attachingImages || pendingImages.length >= MAX_PENDING_IMAGES}
                onClick={() => fileInputRef.current?.click()}
                aria-label="附加图片"
                title={`粘贴图片 (${modKeyLabel()}+V) 或选择图片`}
                className="size-9 shrink-0 text-muted-foreground hover:text-foreground"
              >
                <ImagePlus className="size-4" />
              </Button>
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
                placeholder={
                  isQuick
                    ? `输入问题或 ${modKeyLabel()}+V 粘贴图片...`
                    : `输入你的问题，支持 ${modKeyLabel()}+V 粘贴图片... (Enter 发送，Shift+Enter 换行)`
                }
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
                  disabled={(!input.trim() && pendingImages.length === 0) || attachingImages}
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

      {previewImageUrl && (
        <div
          role="dialog"
          aria-modal="true"
          aria-label="图片预览"
          onClick={() => setPreviewImageUrl(null)}
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/75 p-6 backdrop-blur-xs"
        >
          <Button
            type="button"
            variant="secondary"
            size="icon-sm"
            aria-label="关闭预览"
            onClick={(e) => {
              e.stopPropagation();
              setPreviewImageUrl(null);
            }}
            className="absolute top-4 right-4 rounded-full"
          >
            <X className="size-4" />
          </Button>
          <img
            src={previewImageUrl}
            alt="大图预览"
            onClick={(e) => e.stopPropagation()}
            className="max-h-full max-w-full rounded-lg object-contain shadow-2xl"
          />
        </div>
      )}

      <Toast toast={toast} />
    </div>
  );
};
