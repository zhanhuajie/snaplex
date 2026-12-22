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
  Languages,
  Loader2,
  MessageSquare,
  Pin,
  PinOff,
  RefreshCw,
  Send,
  Settings,
  Sparkles,
  Square,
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
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { Textarea } from "@/components/ui/textarea";
import { useTheme } from "@/hooks/useTheme";
import { useToast } from "@/hooks/useToast";
import { formatAiError } from "@/utils/aiError";
import { copyTextReliable } from "@/utils/clipboard";
import { buildResultCardAskAiHandoff } from "@/utils/resultCardHandoff";
import {
  DEFAULT_TARGET_LANGUAGE,
  getTargetLanguageOptions,
  inferVlmResolvedTargetLang,
  normalizeTargetLanguageCode,
  resolveQuickTranslateTargetLang,
} from "@/utils/targetLanguages";
import { parseVlmTags } from "@/utils/vlmParser";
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

export const ResultCardWindow: React.FC = () => {
  useTheme();
  const { toast, showToast } = useToast(2400);

  const [task, setTask] = useState<ResultCardInitPayload | null>(null);
  const [markdown, setMarkdown] = useState("");
  const [reasoningText, setReasoningText] = useState("");
  const [reasoningOpen, setReasoningOpen] = useState(false);
  const [finishReason, setFinishReason] = useState<string | null>(null);
  const [streaming, setStreaming] = useState(false);
  const [modelId, setModelId] = useState<string | null>(null);
  const [resolvedMode, setResolvedMode] = useState<ResolvedIntensiveMode>("sentence");
  const [selectedTargetLang, setSelectedTargetLang] = useState<string>(DEFAULT_TARGET_LANGUAGE);
  const [langSelectOpen, setLangSelectOpen] = useState(false);
  const [fromCache, setFromCache] = useState(false);
  const [elapsedMs, setElapsedMs] = useState<number | null>(null);
  const [error, setError] = useState<AiError | null>(null);
  const [sourceOpen, setSourceOpen] = useState(false);
  const [pinned, setPinned] = useState(false);
  const [copied, setCopied] = useState(false);
  const [longTextAccepted, setLongTextAccepted] = useState(false);
  const [activeTextOverride, setActiveTextOverride] = useState<string | null>(null);
  const [retryingVlm, setRetryingVlm] = useState(false);
  const [followUpInput, setFollowUpInput] = useState("");
  const [handingOff, setHandingOff] = useState(false);

  const activeRequestIdRef = useRef<string | null>(null);
  const streamEpochRef = useRef(0);
  const lastLoadedTaskIdRef = useRef<string | null>(null);
  const explicitTargetLangRef = useRef(false);
  const copiedTimerRef = useRef<number | null>(null);

  const cancelActiveStream = useCallback(async (invalidatePending = true) => {
    if (invalidatePending) {
      streamEpochRef.current += 1;
    }
    const reqId = activeRequestIdRef.current;
    if (reqId) {
      activeRequestIdRef.current = null;
      setStreaming(false);
      await invoke("cancel_ai_stream", { requestId: reqId }).catch(() => {});
    }
  }, []);

  const runTaskStream = useCallback(
    async (
      currentTask: ResultCardInitPayload,
      overrideMode?: IntensiveMode,
      bypassCache = false,
      textOverride?: string,
      allowLongText = false,
      targetLangOverride?: string,
      explicitTargetLang = false
    ) => {
      const epoch = ++streamEpochRef.current;
      await cancelActiveStream(false);
      if (streamEpochRef.current !== epoch) return;

      if (
        currentTask.kind === "screenshot_ocr_empty" ||
        currentTask.kind === "screenshot_recognizing" ||
        currentTask.kind === "screenshot_ocr_recognizing" ||
        currentTask.kind === "screenshot_ocr_result"
      ) {
        setMarkdown("");
        setReasoningText("");
        setReasoningOpen(false);
        setFinishReason(null);
        setError(null);
        setStreaming(false);
        setModelId(null);
        setFromCache(false);
        setElapsedMs(null);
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
        setReasoningText("");
        setReasoningOpen(false);
        setFinishReason(null);
        setError(null);
        setStreaming(false);
        setModelId(null);
        setFromCache(false);
        setElapsedMs(null);
        return;
      }

      const canStream =
        ((currentTask.kind === "translate" || currentTask.kind === "screenshot_translate") &&
          Boolean(payload)) ||
        (currentTask.kind === "intensive" && Boolean(payload)) ||
        (currentTask.kind === "screenshot_vlm_translate" && Boolean(currentTask.imageDataUrl));
      if (!canStream) {
        setStreaming(false);
        return;
      }

      const reqId = crypto.randomUUID();
      activeRequestIdRef.current = reqId;
      setMarkdown("");
      setReasoningText("");
      setReasoningOpen(false);
      setFinishReason(null);
      setError(null);
      setStreaming(true);
      setModelId(null);
      setFromCache(false);
      setElapsedMs(null);

      const effectiveTargetLang = normalizeTargetLanguageCode(
        targetLangOverride ?? currentTask.targetLang
      );

      const channel = new Channel<AiStreamEvent>();
      channel.onmessage = (ev) => {
        if (activeRequestIdRef.current !== reqId) return;
        switch (ev.event) {
          case "started":
            setModelId(ev.modelId);
            setFromCache(ev.fromCache);
            if (ev.resolvedMode) setResolvedMode(ev.resolvedMode);
            break;
          case "reasoning_delta":
            setReasoningText((prev) => prev + ev.delta);
            break;
          case "delta":
            setMarkdown((prev) => prev + ev.delta);
            break;
          case "done":
            setMarkdown(ev.fullText);
            setFromCache(ev.fromCache);
            setElapsedMs(ev.elapsedMs);
            setFinishReason(ev.finishReason ?? null);
            setStreaming(false);
            activeRequestIdRef.current = null;
            if (currentTask.kind === "screenshot_vlm_translate" && !explicitTargetLang) {
              const parsed = parseVlmTags(ev.fullText, false);
              const inferred = inferVlmResolvedTargetLang(
                effectiveTargetLang,
                parsed.source,
                parsed.translation
              );
              if (inferred !== effectiveTargetLang) {
                setSelectedTargetLang(inferred);
                setTask((prev) =>
                  prev && prev.taskId === currentTask.taskId
                    ? { ...prev, targetLang: inferred }
                    : prev
                );
              }
            }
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
            targetLang: effectiveTargetLang,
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
            targetLang: effectiveTargetLang,
            explicitTargetLang,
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
      if (nextTask.taskId && lastLoadedTaskIdRef.current === nextTask.taskId) {
        return;
      }
      lastLoadedTaskIdRef.current = nextTask.taskId || null;
      explicitTargetLangRef.current = false;
      const initialTargetLang =
        (nextTask.kind === "translate" || nextTask.kind === "screenshot_translate") &&
        nextTask.payload?.text
          ? resolveQuickTranslateTargetLang(nextTask.payload.text, nextTask.targetLang)
          : normalizeTargetLanguageCode(nextTask.targetLang);
      const normalizedTask: ResultCardInitPayload = {
        ...nextTask,
        targetLang: initialTargetLang,
      };
      setTask(normalizedTask);
      setSelectedTargetLang(initialTargetLang);
      setLangSelectOpen(false);
      setResolvedMode(nextTask.requestedMode === "auto" ? "sentence" : nextTask.requestedMode);
      setLongTextAccepted(false);
      setActiveTextOverride(null);
      setSourceOpen(false);
      setRetryingVlm(false);
      setFollowUpInput("");
      setHandingOff(false);
      void runTaskStream(
        normalizedTask,
        normalizedTask.requestedMode,
        false,
        undefined,
        false,
        initialTargetLang,
        false
      );
    },
    [runTaskStream]
  );

  useEffect(() => {
    let cancelled = false;
    let receivedLiveUpdate = false;
    let unlistenFn: (() => void) | null = null;

    invoke<boolean>("get_window_pinned", { label: "result-card" })
      .then((val) => {
        if (!cancelled) setPinned(val);
      })
      .catch(() => {});

    // Register listener BEFORE fetching pending task so fast transitions are never missed,
    // and ignore stale initial fetch results if a live update already arrived.
    void (async () => {
      const fn = await listen<ResultCardInitPayload>("result-card-update", (ev) => {
        if (cancelled) return;
        receivedLiveUpdate = true;
        loadTask(ev.payload);
      });
      if (cancelled) {
        fn();
        return;
      }
      unlistenFn = fn;
      try {
        const pending = await invoke<ResultCardInitPayload | null>("get_pending_card_task");
        if (!cancelled && !receivedLiveUpdate && pending) {
          loadTask(pending);
        }
      } catch (e) {
        console.error(e);
      }
    })();

    return () => {
      cancelled = true;
      if (copiedTimerRef.current !== null) window.clearTimeout(copiedTimerRef.current);
      if (unlistenFn) unlistenFn();
      void cancelActiveStream();
    };
  }, [loadTask, cancelActiveStream]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        if (e.defaultPrevented || langSelectOpen) return;
        if (streaming) {
          void cancelActiveStream();
        } else {
          void getCurrentWindow().close();
        }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [streaming, langSelectOpen, cancelActiveStream]);

  const parsedVlm = useMemo(() => {
    if (task?.kind === "screenshot_ocr_result") {
      return {
        translation: task.payload?.text ?? "",
        source: task.payload?.text ?? null,
      };
    }
    if (task?.kind === "screenshot_vlm_translate") {
      return parseVlmTags(markdown, streaming);
    }
    return {
      translation: markdown,
      source: activeTextOverride ?? task?.payload?.text ?? null,
    };
  }, [markdown, streaming, task, activeTextOverride]);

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
    const toastMsg =
      task?.kind === "screenshot_ocr_result"
        ? "已复制识别文本"
        : task?.kind === "translate" ||
          task?.kind === "screenshot_translate" ||
          task?.kind === "screenshot_vlm_translate"
        ? "已复制译文"
        : "已复制结果";
    void copyTextReliable(displayBody)
      .then(() => {
        setCopied(true);
        showToast(toastMsg, "success");
        if (copiedTimerRef.current !== null) window.clearTimeout(copiedTimerRef.current);
        copiedTimerRef.current = window.setTimeout(() => {
          setCopied(false);
          copiedTimerRef.current = null;
        }, 1600);
      })
      .catch((e) => {
        showToast(`复制失败：${String(e)}`, "error");
      });
  };

  const handleCopySource = (text: string) => {
    void copyTextReliable(text)
      .then(() => {
        showToast("已复制原文", "success");
      })
      .catch((e) => {
        showToast(`复制失败：${String(e)}`, "error");
      });
  };

  const handleTogglePin = async () => {
    const next = !pinned;
    setPinned(next);
    try {
      await invoke("set_window_pinned", { label: "result-card", pinned: next });
    } catch {
      setPinned(!next);
    }
  };

  const handleRetryWithVlm = async () => {
    if (retryingVlm) return;
    setRetryingVlm(true);
    try {
      await invoke("retry_empty_ocr_with_vlm");
    } catch (e) {
      setRetryingVlm(false);
      showToast(`切换视觉大模型失败：${String(e)}`, "error");
    }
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
      targetLang: selectedTargetLang,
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
      targetLang: selectedTargetLang,
      requestedMode: "auto",
    };
    loadTask(nextTask);
  };

  const handleTargetLangChange = (nextLang: string) => {
    const normalized = normalizeTargetLanguageCode(nextLang);
    if (!task || normalized === selectedTargetLang) return;
    explicitTargetLangRef.current = true;
    const updatedTask: ResultCardInitPayload = {
      ...task,
      targetLang: normalized,
    };
    setSelectedTargetLang(normalized);
    setTask((prev) => (prev ? { ...prev, targetLang: normalized } : prev));
    void runTaskStream(
      updatedTask,
      resolvedMode,
      false,
      activeTextOverride ?? undefined,
      longTextAccepted,
      normalized,
      true
    );
  };

  const handoffToAskAi = async (opts: {
    followUpQuestion?: string;
    openFormal: boolean;
  }) => {
    const handoff = buildResultCardAskAiHandoff({
      task,
      sourceText,
      displayBody,
      resolvedMode,
      followUpQuestion: opts.followUpQuestion,
      openFormal: opts.openFormal,
    });
    if (!handoff || handingOff) return;
    setHandingOff(true);
    try {
      if (streaming) {
        await cancelActiveStream();
      }
      await invoke("open_ask_ai_with_payload", {
        payload: handoff.payload,
        imageDataUrl: handoff.imageDataUrl,
        initialTurns: handoff.initialTurns,
        initialQuestion: handoff.initialQuestion,
        openFormal: handoff.openFormal,
      });
      if (opts.followUpQuestion) {
        setFollowUpInput("");
      }
    } catch (e) {
      showToast(`打开对话窗口失败：${String(e)}`, "error");
    } finally {
      setHandingOff(false);
    }
  };

  const handleOpenAskAi = () => {
    void handoffToAskAi({ openFormal: false });
  };

  const handleSubmitFollowUp = () => {
    const trimmed = followUpInput.trim();
    if (!trimmed) return;
    void handoffToAskAi({ followUpQuestion: trimmed, openFormal: true });
  };

  const titleLabel =
    task === null
      ? "Snaplex"
      : task.kind === "intensive"
      ? "英语精翻"
      : task.kind === "screenshot_ocr_recognizing" || task.kind === "screenshot_ocr_result"
      ? "识别文本"
      : task.kind === "screenshot_vlm_translate"
      ? "截图翻译 (VLM)"
      : task.kind === "screenshot_translate" ||
        task.kind === "screenshot_ocr_empty" ||
        task.kind === "screenshot_recognizing"
      ? "截图翻译"
      : "快速翻译";

  const friendlyError = error ? formatAiError(error) : null;
  const intensiveAnchorText =
    task?.kind === "intensive" && !isLongIntensiveBlocked ? sourceText?.trim() || null : null;
  const isTranslateTask =
    task?.kind === "translate" ||
    task?.kind === "screenshot_translate" ||
    task?.kind === "screenshot_vlm_translate";
  const targetLanguageOptions = useMemo(
    () => getTargetLanguageOptions(selectedTargetLang),
    [selectedTargetLang]
  );

  return (
    <div className="flex h-screen w-screen flex-col overflow-hidden border border-border bg-background text-foreground">
      {/* Frameless Draggable Header — exact same bg-background as window body */}
      <header
        data-tauri-drag-region
        className="flex shrink-0 items-center justify-between border-b border-border bg-background px-3.5 py-2.5 select-none"
      >
        <div data-tauri-drag-region className="flex min-w-0 flex-1 items-center gap-2">
          <BrandLogo className="pointer-events-none size-5 shrink-0" />
          <span className="pointer-events-none shrink-0 text-[13px] font-semibold text-foreground">
            {titleLabel}
          </span>
          {isTranslateTask && (
            <div className="ml-1 flex shrink-0 items-center gap-1.5">
              <Languages className="size-3.5 shrink-0 text-muted-foreground" />
              <span className="hidden shrink-0 text-xs text-muted-foreground min-[440px]:inline">
                目标语言
              </span>
              <Select
                open={langSelectOpen}
                onOpenChange={setLangSelectOpen}
                value={selectedTargetLang}
                onValueChange={handleTargetLangChange}
              >
                <SelectTrigger
                  size="sm"
                  aria-label="切换目标语言"
                  title="切换目标语言"
                  className="h-7 w-auto min-w-[100px] gap-1.5 px-2 text-xs"
                >
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {targetLanguageOptions.map((lang) => (
                    <SelectItem key={lang.code} value={lang.code} className="text-xs">
                      {lang.label}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
          )}
          {!isTranslateTask && modelId && (
            <Badge
              variant="secondary"
              className="pointer-events-none truncate px-1.5 py-0 font-mono text-[11px] font-normal text-muted-foreground"
            >
              {modelId}
            </Badge>
          )}
          {fromCache && (
            <Badge
              variant="outline"
              className="pointer-events-none shrink-0 px-1.5 py-0 text-[11px] font-normal text-emerald-600 dark:text-emerald-400"
            >
              缓存 0 Token
            </Badge>
          )}
          {!isTranslateTask && elapsedMs !== null && !streaming && (
            <span className="pointer-events-none shrink-0 font-mono text-xs text-muted-foreground">
              {elapsedMs} ms
            </span>
          )}
        </div>

        <div className="flex shrink-0 items-center gap-0.5">
          {streaming ? (
            <Button
              type="button"
              variant="secondary"
              size="sm"
              onClick={() => void cancelActiveStream()}
              aria-label="停止生成"
              title="停止生成 (Esc)"
              className="h-7 gap-1 px-2 text-xs"
            >
              <Square className="size-3 fill-current" />
              <span>停止</span>
            </Button>
          ) : (
            task &&
            task.kind !== "screenshot_ocr_empty" &&
            task.kind !== "screenshot_recognizing" &&
            task.kind !== "screenshot_ocr_recognizing" &&
            task.kind !== "screenshot_ocr_result" &&
            !isLongIntensiveBlocked && (
              <Button
                type="button"
                variant="ghost"
                size="icon-sm"
                onClick={() =>
                  void runTaskStream(
                    task,
                    resolvedMode,
                    true,
                    activeTextOverride ?? undefined,
                    longTextAccepted,
                    selectedTargetLang,
                    explicitTargetLangRef.current
                  )
                }
                aria-label="重新生成"
                title="重新生成（绕过缓存）"
                className="text-muted-foreground hover:text-foreground"
              >
                <RefreshCw className="size-3.5" />
              </Button>
            )
          )}
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            onClick={handleCopyResult}
            disabled={!displayBody.trim()}
            aria-label="复制结果"
            title="复制结果"
            className="text-muted-foreground hover:text-foreground"
          >
            {copied ? (
              <Check className="size-3.5 text-emerald-600 dark:text-emerald-400" />
            ) : (
              <Copy className="size-3.5" />
            )}
          </Button>
          <Button
            type="button"
            variant={pinned ? "secondary" : "ghost"}
            size="icon-sm"
            onClick={() => void handleTogglePin()}
            aria-label={pinned ? "取消窗口置顶" : "置顶窗口"}
            aria-pressed={pinned}
            title={pinned ? "已置顶（点击取消置顶）" : "置顶窗口（未置顶时点击外部自动关闭）"}
            className={pinned ? "text-foreground" : "text-muted-foreground hover:text-foreground"}
          >
            {pinned ? <Pin className="size-3.5" /> : <PinOff className="size-3.5" />}
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            onClick={() => void getCurrentWindow().close()}
            aria-label="关闭窗口"
            title="关闭 (Esc)"
            className="text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
          >
            <X className="size-3.5" />
          </Button>
        </div>
      </header>

      {/* Intensive granularity switcher */}
      {task?.kind === "intensive" && (
        <div className="flex shrink-0 items-center justify-between gap-2 border-b border-border bg-background px-3.5 py-2">
          <Tabs
            value={resolvedMode}
            onValueChange={(val) => {
              const mode = val as ResolvedIntensiveMode;
              setResolvedMode(mode);
              setLongTextAccepted(true);
              void runTaskStream(
                task,
                mode,
                false,
                activeTextOverride ?? undefined,
                true
              );
            }}
          >
            <TabsList aria-label="精翻粒度" className="h-7 p-[2px]">
              {INTENSIVE_TABS.map((tab) => (
                <TabsTrigger key={tab.id} value={tab.id} className="h-6 px-2.5 text-xs">
                  {tab.label}
                </TabsTrigger>
              ))}
            </TabsList>
          </Tabs>
          {task.payload?.sourceApp && (
            <span className="truncate font-mono text-xs text-muted-foreground">
              {task.payload.sourceApp}
            </span>
          )}
        </div>
      )}

      {/* Collapsible Source Text */}
      {sourceText &&
        task?.kind !== "intensive" &&
        task?.kind !== "screenshot_ocr_result" && (
        <Collapsible
          open={sourceOpen}
          onOpenChange={setSourceOpen}
          className="shrink-0 border-b border-border bg-muted/20 px-3.5 py-1.5"
        >
          <div className="flex items-center justify-between gap-2">
            <CollapsibleTrigger asChild>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="h-6 gap-1 px-1.5 text-xs font-normal text-muted-foreground hover:text-foreground"
              >
                {sourceOpen ? (
                  <ChevronDown className="size-3.5" />
                ) : (
                  <ChevronRight className="size-3.5" />
                )}
                <span>查看原文（{sourceText.length} 字）</span>
              </Button>
            </CollapsibleTrigger>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              onClick={() => handleCopySource(sourceText)}
              className="h-6 px-2 text-xs font-normal text-muted-foreground hover:text-foreground"
            >
              复制原文
            </Button>
          </div>
          <CollapsibleContent>
            <div className="mt-1.5 mb-1 max-h-28 overflow-y-auto rounded-md border border-border bg-background p-2.5 text-[13px] leading-relaxed text-muted-foreground select-text">
              <div className="whitespace-pre-wrap">{sourceText}</div>
              {task?.payload?.surroundingSentence && (
                <div className="mt-1.5 border-t border-border pt-1.5 text-xs">
                  整句语境：{task.payload.surroundingSentence}
                </div>
              )}
            </div>
          </CollapsibleContent>
        </Collapsible>
      )}

      {/* Main Content */}
      <main className="flex-1 overflow-y-auto p-4">
        {/* Intensive First-Screen Target Anchor */}
        {intensiveAnchorText && (
          <div className="mb-3.5 rounded-lg border border-border bg-muted/40 px-3.5 py-2.5">
            <div className="flex items-start justify-between gap-2">
              <div className="min-w-0 flex-1">
                <div className="flex items-center gap-2">
                  <Badge variant="outline" className="px-1.5 py-0 text-[11px] font-normal text-muted-foreground">
                    精讲目标
                  </Badge>
                  {activeTextOverride && (
                    <Badge variant="secondary" className="px-1.5 py-0 text-[11px] font-normal">
                      已截取前 2 句
                    </Badge>
                  )}
                </div>
                <div className="mt-1.5 max-h-24 overflow-y-auto whitespace-pre-wrap text-[15px] font-semibold leading-snug text-foreground select-text">
                  {intensiveAnchorText}
                </div>
                {task?.payload?.surroundingSentence &&
                  task.payload.surroundingSentence !== intensiveAnchorText && (
                    <div className="mt-1.5 text-xs leading-relaxed text-muted-foreground select-text">
                      语境：{task.payload.surroundingSentence}
                    </div>
                  )}
              </div>
              <Button
                type="button"
                variant="ghost"
                size="icon-sm"
                onClick={() => handleCopySource(intensiveAnchorText)}
                aria-label="复制原文"
                title="复制原文"
                className="shrink-0 text-muted-foreground hover:text-foreground"
              >
                <Copy className="size-3.5" />
              </Button>
            </div>
          </div>
        )}

        {(task?.kind === "screenshot_recognizing" ||
          task?.kind === "screenshot_ocr_recognizing") && (
          <div className="flex items-center gap-2 py-2 text-[13px] text-muted-foreground">
            <Loader2 className="size-3.5 animate-spin" />
            <span>{task.statusMessage || "正在识别截图文字..."}</span>
          </div>
        )}

        {task?.kind === "screenshot_ocr_result" &&
          (displayBody.trim() ? (
            <div className="whitespace-pre-wrap break-words text-sm leading-relaxed text-foreground select-text">
              {displayBody}
            </div>
          ) : (
            <Alert>
              <AlertTriangle className="size-4 text-amber-600 dark:text-amber-400" />
              <AlertTitle>未识别到文本</AlertTitle>
              <AlertDescription>
                未在截选区域内检测到可识别的文字，可调整选区后重试。
              </AlertDescription>
            </Alert>
          ))}

        {task?.kind === "screenshot_ocr_empty" && (
          <Alert>
            <AlertTriangle className="size-4 text-amber-600 dark:text-amber-400" />
            <AlertTitle>本地 OCR 未识别到文字</AlertTitle>
            <AlertDescription className="space-y-3">
              <p>
                截图区域可能包含艺术字体、复杂背景或数学公式。你可以改用已配置的在线视觉大模型（VLM）直接识图翻译。
              </p>
              <div className="flex flex-wrap gap-2">
                <Button
                  type="button"
                  size="sm"
                  disabled={retryingVlm}
                  onClick={() => void handleRetryWithVlm()}
                >
                  {retryingVlm && <Loader2 className="size-3.5 animate-spin" />}
                  <span>{retryingVlm ? "正在切换 VLM..." : "改用视觉大模型识图翻译"}</span>
                </Button>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  onClick={() => void invoke("open_settings_window", { section: "providers" })}
                >
                  检查 VLM 模型设置
                </Button>
              </div>
            </AlertDescription>
          </Alert>
        )}

        {isLongIntensiveBlocked && task?.payload && (
          <Alert>
            <AlertTriangle className="size-4 text-amber-600 dark:text-amber-400" />
            <AlertTitle>文本较长（{task.payload.text.length} 字符）</AlertTitle>
            <AlertDescription className="space-y-3">
              <p>
                「英语精翻」会对逐句语法与词汇做深度拆解，超长文本会产生较高 Token 消耗与等待时间。
              </p>
              <div className="flex flex-wrap gap-2">
                <Button
                  type="button"
                  size="sm"
                  onClick={() => {
                    const first2 = extractFirstTwoSentences(task.payload!.text);
                    setActiveTextOverride(first2);
                    setLongTextAccepted(true);
                    void runTaskStream(task, task.requestedMode, false, first2, true);
                  }}
                >
                  仅精翻前 2 句
                </Button>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  onClick={handleSwitchToTranslate}
                >
                  改用快速翻译
                </Button>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  onClick={handleOpenAskAi}
                >
                  带入问 AI 总结
                </Button>
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  onClick={() => {
                    setActiveTextOverride(null);
                    setLongTextAccepted(true);
                    void runTaskStream(task, task.requestedMode, false, task.payload!.text, true);
                  }}
                >
                  仍精翻全文
                </Button>
              </div>
            </AlertDescription>
          </Alert>
        )}

        {friendlyError && (
          <Alert variant="destructive" className="mb-3">
            <AlertTriangle className="size-4" />
            <AlertTitle>{friendlyError.title}</AlertTitle>
            <AlertDescription className="space-y-3">
              <p>{friendlyError.detail}</p>
              <div className="flex flex-wrap gap-2">
                {task && (
                  <Button
                    type="button"
                    variant="destructive"
                    size="sm"
                    onClick={() =>
                      void runTaskStream(
                        task,
                        resolvedMode,
                        true,
                        activeTextOverride ?? undefined,
                        longTextAccepted,
                        selectedTargetLang,
                        explicitTargetLangRef.current
                      )
                    }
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

        {reasoningText.trim().length > 0 && (
          <Collapsible
            open={reasoningOpen}
            onOpenChange={setReasoningOpen}
            className="mb-3 rounded-lg border border-border bg-muted/25 px-3 py-1.5"
          >
            <CollapsibleTrigger asChild>
              <button
                type="button"
                className="flex w-full cursor-pointer items-center gap-1.5 py-0.5 text-left text-xs text-muted-foreground hover:text-foreground"
              >
                {reasoningOpen ? (
                  <ChevronDown className="size-3.5 shrink-0" />
                ) : (
                  <ChevronRight className="size-3.5 shrink-0" />
                )}
                {streaming && !displayBody && (
                  <Loader2 className="size-3 shrink-0 animate-spin" />
                )}
                <span>
                  {streaming && !displayBody
                    ? "正在思考..."
                    : `已思考（${reasoningText.trim().length} 字）`}
                </span>
              </button>
            </CollapsibleTrigger>
            <CollapsibleContent>
              <div className="mt-1.5 mb-1 max-h-40 overflow-y-auto whitespace-pre-wrap rounded-md border border-border/60 bg-background/70 p-2.5 font-mono text-xs leading-relaxed text-muted-foreground select-text">
                {reasoningText}
              </div>
            </CollapsibleContent>
          </Collapsible>
        )}

        {task?.kind !== "screenshot_ocr_result" &&
          (displayBody ? (
            <>
              <MarkdownView content={displayBody} />
              {!streaming && finishReason === "length" && (
                <Alert className="mt-3 border-amber-500/40 bg-amber-500/5">
                  <AlertTriangle className="size-4 text-amber-600 dark:text-amber-400" />
                  <AlertTitle>输出已达长度上限</AlertTitle>
                  <AlertDescription className="space-y-2.5">
                    <p>
                      当前内容可能未完整生成（未写入缓存）。建议重试，或在设置中降低该场景的「思考等级」。
                    </p>
                    <div className="flex flex-wrap gap-2">
                      {task && (
                        <Button
                          type="button"
                          variant="outline"
                          size="sm"
                          onClick={() =>
                            void runTaskStream(
                              task,
                              resolvedMode,
                              true,
                              activeTextOverride ?? undefined,
                              longTextAccepted,
                              selectedTargetLang,
                              explicitTargetLangRef.current
                            )
                          }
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
                          void invoke("open_settings_window", { section: "providers" })
                        }
                      >
                        <Settings className="size-3.5" />
                        <span>调整思考等级</span>
                      </Button>
                    </div>
                  </AlertDescription>
                </Alert>
              )}
            </>
          ) : streaming ? (
            <div className="flex items-center gap-2 py-2 text-[13px] text-muted-foreground">
              <Loader2 className="size-3.5 animate-spin" />
              <span>{reasoningText ? "模型正在思考..." : "正在流式生成..."}</span>
            </div>
          ) : null)}
      </main>

      {/* Follow-up Question Input (English Intensive Reading) */}
      {task?.kind === "intensive" &&
        !isLongIntensiveBlocked &&
        Boolean(sourceText?.trim()) && (
          <div className="shrink-0 border-t border-border bg-background px-3.5 py-2.5">
            <div className="flex items-end gap-2">
              <Textarea
                value={followUpInput}
                onChange={(e) => setFollowUpInput(e.target.value)}
                onKeyDown={(e) => {
                  if (e.nativeEvent.isComposing || e.keyCode === 229) return;
                  if (e.key === "Enter" && !e.shiftKey) {
                    e.preventDefault();
                    void handleSubmitFollowUp();
                  }
                }}
                rows={1}
                aria-label="针对精翻内容继续提问"
                placeholder={
                  streaming
                    ? "等待精翻生成或直接输入追问... (Enter 跳转对话窗口)"
                    : "针对以上精翻内容继续提问... (Enter 跳转对话窗口)"
                }
                className="min-h-8 max-h-20 flex-1 resize-none bg-background px-2.5 py-1.5 text-xs leading-snug"
              />
              <Button
                type="button"
                size="sm"
                disabled={!followUpInput.trim() || handingOff}
                onClick={() => void handleSubmitFollowUp()}
                aria-label="继续提问并跳转到对话窗口"
                className="h-8 shrink-0 gap-1.5 px-3 text-xs"
              >
                <Send className="size-3.5" />
                <span>提问</span>
              </Button>
            </div>
          </div>
        )}

      {/* Footer Handoff */}
      {task &&
        task.kind !== "intensive" &&
        task.kind !== "screenshot_ocr_empty" &&
        task.kind !== "screenshot_recognizing" &&
        task.kind !== "screenshot_ocr_recognizing" && (
        <footer className="flex shrink-0 items-center justify-between border-t border-border bg-background px-3.5 py-2 text-xs">
          <div className="flex items-center gap-2">
            {task.kind === "screenshot_ocr_result" ? (
              <>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  disabled={!displayBody.trim()}
                  className="h-7 gap-1.5 px-2.5 text-xs"
                  onClick={handleCopyResult}
                >
                  {copied ? (
                    <Check className="size-3.5 text-emerald-600 dark:text-emerald-400" />
                  ) : (
                    <Copy className="size-3.5" />
                  )}
                  <span>{copied ? "已复制" : "复制"}</span>
                </Button>
                {displayBody.trim() && (
                  <>
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      className="h-7 gap-1.5 px-2.5 text-xs"
                      onClick={handleSwitchToTranslate}
                    >
                      <span>翻译</span>
                    </Button>
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      className="h-7 gap-1.5 px-2.5 text-xs"
                      onClick={handleOpenAskAi}
                    >
                      <MessageSquare className="size-3.5" />
                      <span>带入问 AI</span>
                    </Button>
                  </>
                )}
              </>
            ) : (
              <>
                {(task.kind === "translate" ||
                  task.kind === "screenshot_translate" ||
                  task.kind === "screenshot_vlm_translate") && (
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    disabled={!displayBody.trim()}
                    className="h-7 gap-1.5 px-2.5 text-xs"
                    onClick={handleCopyResult}
                  >
                    {copied ? (
                      <Check className="size-3.5 text-emerald-600 dark:text-emerald-400" />
                    ) : (
                      <Copy className="size-3.5" />
                    )}
                    <span>{copied ? "已复制" : "复制译文"}</span>
                  </Button>
                )}
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  className="h-7 gap-1.5 px-2.5 text-xs"
                  onClick={handleSwitchToIntensive}
                >
                  <Sparkles className="size-3.5" />
                  <span>转入精翻</span>
                </Button>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  className="h-7 gap-1.5 px-2.5 text-xs"
                  onClick={handleOpenAskAi}
                >
                  <MessageSquare className="size-3.5" />
                  <span>带入问 AI</span>
                </Button>
              </>
            )}
          </div>
          <span className="text-xs text-muted-foreground">
            {streaming ? "Esc 停止生成" : "Esc 关闭"}
          </span>
        </footer>
      )}

      <Toast toast={toast} />
    </div>
  );
};
