import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  Activity,
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  Bot,
  Brain,
  Camera,
  ChevronDown,
  ChevronRight,
  Keyboard,
  Monitor,
  Moon,
  MousePointerClick,
  Pencil,
  Plus,
  RotateCcw,
  ShieldAlert,
  ShieldCheck,
  SlidersHorizontal,
  Sparkles,
  Sun,
  Trash2,
} from "lucide-react";
import { BrandLogo } from "@/components/BrandLogo";
import { Toast } from "@/components/Toast";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
} from "@/components/ui/collapsible";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectLabel,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Separator } from "@/components/ui/separator";
import { Switch } from "@/components/ui/switch";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { Textarea } from "@/components/ui/textarea";
import { applyThemePreference, useTheme } from "@/hooks/useTheme";
import { useToast } from "@/hooks/useToast";
import { cn } from "@/lib/utils";
import {
  formatCapabilitiesSummary,
  getReasoningEffortOptions,
  normalizeReasoningEffort,
} from "@/utils/modelCapabilities";
import { createSerialLatestQueue, type SerialLatestQueue } from "@/utils/serialQueue";
import {
  getTargetLanguageOptions,
  normalizeTargetLanguageCode,
} from "@/utils/targetLanguages";
import { HotkeyRecorder } from "./components/HotkeyRecorder";
import { NumericInput } from "./components/NumericInput";
import { ProviderConfigModal } from "./components/ProviderConfigModal";
import type {
  AppConfig,
  CacheStats,
  DisplayInfo,
  HotkeyConfig,
  HotkeyConflict,
  ModelBinding,
  ModelCapabilities,
  PlatformInfo,
  ProcessMemoryStats,
  ProviderConfig,
  ProviderPreset,
  QuickPrompt,
  ReasoningEffort,
  RemoteModelInfo,
  SaveConfigResult,
  SelectionEvent,
  SelectionTrace,
} from "../../types";

type SectionId = "providers" | "hotkeys" | "selection" | "screenshot" | "prompts" | "general";

const UNBOUND_VALUE = "__unbound__";

const SECTIONS: { id: SectionId; label: string; icon: React.ReactNode }[] = [
  { id: "providers", label: "AI 供应商与模型", icon: <Bot className="size-4 shrink-0" /> },
  { id: "hotkeys", label: "全局快捷键", icon: <Keyboard className="size-4 shrink-0" /> },
  { id: "selection", label: "划词与黑名单", icon: <MousePointerClick className="size-4 shrink-0" /> },
  { id: "screenshot", label: "截图与 OCR", icon: <Camera className="size-4 shrink-0" /> },
  { id: "prompts", label: "问 AI 预设", icon: <Sparkles className="size-4 shrink-0" /> },
  { id: "general", label: "常规、外观与缓存", icon: <SlidersHorizontal className="size-4 shrink-0" /> },
];

const DEFAULT_HOTKEYS: HotkeyConfig = {
  screenshot: "Ctrl+Alt+A",
  silentOcr: "",
  screenshotTranslate: "",
  manualSelection: "Ctrl+Alt+S",
  restoreAskAi: "Ctrl+Alt+I",
};

const SEARCH_ENGINES = [
  { label: "Google", url: "https://www.google.com/search?q={query}" },
  { label: "Bing", url: "https://www.bing.com/search?q={query}" },
  { label: "百度", url: "https://www.baidu.com/s?wd={query}" },
  { label: "DuckDuckGo", url: "https://duckduckgo.com/?q={query}" },
] as const;

interface SettingRowProps {
  title: React.ReactNode;
  description?: React.ReactNode;
  htmlFor?: string;
  children: React.ReactNode;
}

const SettingRow: React.FC<SettingRowProps> = ({
  title,
  description,
  htmlFor,
  children,
}) => (
  <div className="flex flex-col gap-2.5 rounded-lg border border-border bg-muted/25 px-4 py-3 @md:flex-row @md:items-center @md:justify-between">
    <div className="min-w-0">
      {htmlFor ? (
        <Label htmlFor={htmlFor} className="cursor-pointer text-sm font-medium text-foreground">
          {title}
        </Label>
      ) : (
        <div className="text-sm font-medium text-foreground">{title}</div>
      )}
      {description && <div className="mt-0.5 text-xs text-muted-foreground">{description}</div>}
    </div>
    <div className="flex shrink-0 items-center">{children}</div>
  </div>
);

const VALID_SECTION_IDS = new Set<SectionId>(SECTIONS.map((s) => s.id));

function normalizeSectionId(raw: string | null | undefined): SectionId {
  const s = (raw || "").trim().toLowerCase();
  if (s === "ai") return "providers";
  if (VALID_SECTION_IDS.has(s as SectionId)) {
    return s as SectionId;
  }
  return "providers";
}

export const SettingsWindow: React.FC = () => {
  const initialSection = normalizeSectionId(
    new URLSearchParams(window.location.search).get("section")
  );

  const [activeSection, setActiveSection] = useState<SectionId>(initialSection);
  const [config, setConfig] = useState<AppConfig | null>(null);
  const [presets, setPresets] = useState<ProviderPreset[]>([]);
  const [configuredKeyIds, setConfiguredKeyIds] = useState<string[]>([]);
  const [providerModal, setProviderModal] = useState<{
    mode: "add" | "edit";
    provider: ProviderConfig;
  } | null>(null);
  const [remoteModelsByProvider, setRemoteModelsByProvider] = useState<
    Record<string, RemoteModelInfo[]>
  >({});
  const [capabilitiesByKey, setCapabilitiesByKey] = useState<
    Record<string, ModelCapabilities>
  >({});
  const [hotkeyConflicts, setHotkeyConflicts] = useState<HotkeyConflict[]>([]);
  const [recordingHotkeyKey, setRecordingHotkeyKey] = useState<
    "screenshot" | "manualSelection" | "restoreAskAi" | null
  >(null);
  const recordingHotkeyKeyRef = useRef<
    "screenshot" | "manualSelection" | "restoreAskAi" | null
  >(null);
  recordingHotkeyKeyRef.current = recordingHotkeyKey;

  const [newBlacklistApp, setNewBlacklistApp] = useState("");
  const [recentApps, setRecentApps] = useState<string[]>([]);
  const [isAdmin, setIsAdmin] = useState(false);
  const [platformInfo, setPlatformInfo] = useState<PlatformInfo | null>(null);
  const [cacheStats, setCacheStats] = useState<CacheStats | null>(null);

  // Diagnostics (collapsed by default)
  const [diagOpen, setDiagOpen] = useState(false);
  const [displays, setDisplays] = useState<DisplayInfo[]>([]);
  const [memory, setMemory] = useState<ProcessMemoryStats | null>(null);
  const [selPaused, setSelPaused] = useState(false);
  const [selections, setSelections] = useState<SelectionEvent[]>([]);
  const [selectionTraces, setSelectionTraces] = useState<SelectionTrace[]>([]);

  const latestConfigRef = useRef<AppConfig | null>(null);
  const saveQueueRef = useRef<SerialLatestQueue<AppConfig> | null>(null);
  const debounceTimerRef = useRef<number | null>(null);
  const lastSavedHotkeysRef = useRef<string>("");
  const unmountedRef = useRef(false);

  const { toast, showToast } = useToast(3000);
  const showToastRef = useRef(showToast);
  showToastRef.current = showToast;
  useTheme(config?.general.theme);

  const hasUsableProvider = useMemo(() => {
    if (!config) return true;
    return config.providers.some(
      (p) => p.enabled && (!p.requiresApiKey || configuredKeyIds.includes(p.id))
    );
  }, [config, configuredKeyIds]);

  const refreshConfiguredCapabilities = useCallback(() => {
    invoke<Record<string, ModelCapabilities>>("get_configured_model_capabilities")
      .then(setCapabilitiesByKey)
      .catch(() => {});
  }, []);

  const loadAll = useCallback(async () => {
    try {
      const [
        cfg,
        keyIds,
        presetList,
        conflicts,
        paused,
        stats,
        recent,
        runningAsAdmin,
        platInfo,
        capsMap,
      ] =
        await Promise.all([
          invoke<AppConfig>("get_app_config"),
          invoke<string[]>("get_configured_api_key_ids"),
          invoke<ProviderPreset[]>("get_provider_presets"),
          invoke<HotkeyConflict[]>("get_hotkey_conflicts"),
          invoke<boolean>("get_selection_paused"),
          invoke<CacheStats>("get_cache_stats"),
          invoke<string[]>("get_recent_source_apps"),
          invoke<boolean>("is_running_as_admin"),
          invoke<PlatformInfo>("get_platform_info").catch(() => null),
          invoke<Record<string, ModelCapabilities>>("get_configured_model_capabilities").catch(
            () => ({} as Record<string, ModelCapabilities>)
          ),
        ]);
      latestConfigRef.current = cfg;
      lastSavedHotkeysRef.current = JSON.stringify(cfg.hotkeys);
      setConfig(cfg);
      setConfiguredKeyIds(keyIds);
      setPresets(presetList);
      setHotkeyConflicts(conflicts);
      setSelPaused(paused);
      setCacheStats(stats);
      setRecentApps(recent);
      setIsAdmin(runningAsAdmin);
      setPlatformInfo(platInfo);
      setCapabilitiesByKey(capsMap);

      // Non-blocking background refresh of models.dev metadata when stale
      invoke<boolean>("refresh_model_catalog", { force: false })
        .then((updated) => {
          if (updated) {
            refreshConfiguredCapabilities();
          }
        })
        .catch(() => {});
    } catch (e) {
      showToast(`加载配置失败：${String(e)}`, "error");
    }
  }, [showToast, refreshConfiguredCapabilities]);

  const getSaveQueue = useCallback((): SerialLatestQueue<AppConfig> => {
    if (!saveQueueRef.current) {
      saveQueueRef.current = createSerialLatestQueue<AppConfig>(async (target) => {
        try {
          const res = await invoke<SaveConfigResult>("save_app_config", { config: target });
          const hotkeysChanged = JSON.stringify(target.hotkeys) !== lastSavedHotkeysRef.current;
          lastSavedHotkeysRef.current = JSON.stringify(res.config.hotkeys);
          if (unmountedRef.current) return true;
          setHotkeyConflicts(res.hotkeyConflicts);
          applyThemePreference(res.config.general.theme, true);
          if (latestConfigRef.current === target) {
            latestConfigRef.current = res.config;
            setConfig(res.config);
          }
          if (hotkeysChanged && res.hotkeyConflicts.length > 0) {
            showToastRef.current("存在快捷键冲突，请检查快捷键配置", "warning");
          }
          return true;
        } catch (e) {
          if (!unmountedRef.current) {
            showToastRef.current(`保存失败：${String(e)}`, "error");
          }
          return false;
        }
      });
    }
    return saveQueueRef.current;
  }, []);

  const drainPendingConfigSaves = useCallback(async (): Promise<void> => {
    const queue = getSaveQueue();
    while (debounceTimerRef.current !== null || queue.isBusy()) {
      if (debounceTimerRef.current !== null) {
        window.clearTimeout(debounceTimerRef.current);
        debounceTimerRef.current = null;
        if (latestConfigRef.current) {
          await queue.enqueue(latestConfigRef.current);
          continue;
        }
      }
      await queue.drain();
    }
  }, [getSaveQueue]);

  const updateConfig = useCallback(
    (next: AppConfig, options?: { debounceMs?: number }): Promise<boolean> => {
      latestConfigRef.current = next;
      setConfig(next);

      if (debounceTimerRef.current !== null) {
        window.clearTimeout(debounceTimerRef.current);
        debounceTimerRef.current = null;
      }

      if (options?.debounceMs) {
        debounceTimerRef.current = window.setTimeout(() => {
          debounceTimerRef.current = null;
          if (latestConfigRef.current) {
            void getSaveQueue().enqueue(latestConfigRef.current);
          }
        }, options.debounceMs);
        return Promise.resolve(true);
      }

      return getSaveQueue().enqueue(next);
    },
    [getSaveQueue]
  );

  useEffect(() => {
    unmountedRef.current = false;
    void loadAll();

    const unlistenSel = listen<SelectionEvent>("selection-detected", (ev) => {
      setSelections((prev) => [ev.payload, ...prev].slice(0, 8));
      invoke<string[]>("get_recent_source_apps").then(setRecentApps).catch(() => {});
    });
    const unlistenTrace = listen<SelectionTrace>("selection-trace", (ev) => {
      setSelectionTraces((prev) => [ev.payload, ...prev].slice(0, 12));
    });
    const unlistenToast = listen<string>("snaplex-toast", (ev) => {
      showToast(ev.payload);
    });
    const unlistenNav = listen<string>("settings-navigate", (ev) => {
      setActiveSection(normalizeSectionId(ev.payload));
    });
    const unlistenPaused = listen<boolean>("selection-paused-changed", (ev) => {
      setSelPaused(ev.payload);
    });
    const unlistenConflicts = listen<HotkeyConflict[]>("hotkey-conflicts-updated", (ev) => {
      setHotkeyConflicts(ev.payload);
    });
    const unlistenNativeHotkey = listen<string>("native-hotkey-recorded", (ev) => {
      const activeKey = recordingHotkeyKeyRef.current;
      if (!activeKey) return;
      const sc = ev.payload;
      setRecordingHotkeyKey(null);
      if (sc === "__cancel__") return;
      const cur = latestConfigRef.current;
      if (!cur) return;
      const nextVal = sc === "__clear__" ? "" : sc;
      void updateConfig({
        ...cur,
        hotkeys: { ...cur.hotkeys, [activeKey]: nextVal },
      });
    });

    let closingWithFlush = false;
    const unlistenClose = getCurrentWindow().onCloseRequested((event) => {
      if (closingWithFlush) {
        event.preventDefault();
        return;
      }
      if (debounceTimerRef.current !== null || getSaveQueue().isBusy()) {
        closingWithFlush = true;
        event.preventDefault();
        void drainPendingConfigSaves().finally(() => {
          void getCurrentWindow().destroy();
        });
      }
    });

    return () => {
      unmountedRef.current = true;
      if (debounceTimerRef.current !== null) {
        window.clearTimeout(debounceTimerRef.current);
        debounceTimerRef.current = null;
        if (latestConfigRef.current) {
          void getSaveQueue().enqueue(latestConfigRef.current);
        }
      }
      void unlistenSel.then((fn) => fn());
      void unlistenTrace.then((fn) => fn());
      void unlistenToast.then((fn) => fn());
      void unlistenNav.then((fn) => fn());
      void unlistenPaused.then((fn) => fn());
      void unlistenConflicts.then((fn) => fn());
      void unlistenNativeHotkey.then((fn) => fn());
      void unlistenClose.then((fn) => fn());
    };
  }, [loadAll, showToast, drainPendingConfigSaves, getSaveQueue, updateConfig]);

  // Cancel active hotkey recording when leaving the hotkeys section
  useEffect(() => {
    if (activeSection !== "hotkeys" && recordingHotkeyKey !== null) {
      setRecordingHotkeyKey(null);
    }
  }, [activeSection, recordingHotkeyKey]);

  // Suspend global shortcuts & enable native macOS NSEvent capture while recording
  const isRecordingHotkey = recordingHotkeyKey !== null;
  useEffect(() => {
    if (!isRecordingHotkey) return;
    void invoke("set_hotkey_recording", { active: true }).catch(() => {});
    return () => {
      void invoke("set_hotkey_recording", { active: false }).catch(() => {});
    };
  }, [isRecordingHotkey]);

  // Only poll diagnostics when expanded
  useEffect(() => {
    if (!diagOpen) return;
    const refreshDiag = () => {
      invoke<DisplayInfo[]>("get_displays").then(setDisplays).catch(() => {});
      invoke<ProcessMemoryStats>("get_memory_stats").then(setMemory).catch(() => {});
      invoke<SelectionTrace[]>("get_selection_traces").then(setSelectionTraces).catch(() => {});
      invoke<string[]>("get_recent_source_apps").then(setRecentApps).catch(() => {});
    };
    refreshDiag();
    const timer = window.setInterval(refreshDiag, 3000);
    return () => window.clearInterval(timer);
  }, [diagOpen]);

  const openAddPresetModal = (preset: ProviderPreset) => {
    if (!config) return;
    const exists = config.providers.some((p) => p.id === preset.id);
    const id = exists ? `${preset.id}-${Date.now().toString(36)}` : preset.id;
    setProviderModal({
      mode: "add",
      provider: {
        id,
        keyRef: id,
        name: exists ? `${preset.name} (2)` : preset.name,
        baseUrl: preset.baseUrl,
        models: [...preset.sampleModels],
        requiresApiKey: preset.requiresApiKey,
        supportsVision: preset.supportsVision,
        enabled: true,
        isBuiltin: !exists,
      },
    });
  };

  const openAddCustomModal = () => {
    const id = `custom-${Date.now().toString(36)}`;
    setProviderModal({
      mode: "add",
      provider: {
        id,
        keyRef: id,
        name: "自定义供应商",
        baseUrl: "https://api.example.com/v1",
        models: [],
        requiresApiKey: true,
        supportsVision: false,
        enabled: true,
        isBuiltin: false,
      },
    });
  };

  const openEditProviderModal = (provider: ProviderConfig) => {
    setProviderModal({
      mode: "edit",
      provider: { ...provider },
    });
  };

  const handleSaveProviderModal = async ({
    provider,
    apiKeyDraft,
    clearStoredKey,
  }: {
    provider: ProviderConfig;
    apiKeyDraft: string;
    clearStoredKey: boolean;
  }) => {
    if (!config || !providerModal) return;

    try {
      if (apiKeyDraft) {
        await invoke("set_provider_api_key", {
          providerId: provider.id,
          apiKey: apiKeyDraft,
        });
      } else if (clearStoredKey && configuredKeyIds.includes(provider.id)) {
        await invoke("delete_provider_api_key", { providerId: provider.id });
      }
    } catch (e) {
      showToast(`保存 API Key 失败：${String(e)}`, "error");
      return;
    }

    let nextConfig: AppConfig;
    if (providerModal.mode === "add") {
      const nextProviders = [...config.providers, provider];
      const firstModel = provider.models[0] ?? "";
      const fillIfEmpty = (b: ModelBinding, requireVision: boolean): ModelBinding => {
        if (b.providerId) return b;
        if (requireVision && !provider.supportsVision) return b;
        if (!provider.enabled) return b;
        return { ...b, providerId: provider.id, model: firstModel };
      };
      const nextTranslate = fillIfEmpty(config.bindings.translate, false);
      const nextAskAi = fillIfEmpty(
        config.bindings.askAi.providerId ? config.bindings.askAi : config.bindings.intensive,
        false
      );
      const nextVlm = fillIfEmpty(config.bindings.vlm, true);

      nextConfig = {
        ...config,
        providers: nextProviders,
        bindings: {
          translate: nextTranslate,
          askAi: nextAskAi,
          intensive: { ...nextAskAi },
          vlm: nextVlm,
        },
      };
    } else {
      nextConfig = {
        ...config,
        providers: config.providers.map((p) => (p.id === provider.id ? provider : p)),
      };
    }

    const ok = await updateConfig(nextConfig);
    if (!ok) return;

    const ids = await invoke<string[]>("get_configured_api_key_ids").catch(() => configuredKeyIds);
    setConfiguredKeyIds(ids);
    refreshConfiguredCapabilities();
    setProviderModal(null);
    if (providerModal.mode === "add") {
      showToast(`已添加供应商「${provider.name}」`, "success");
    } else {
      showToast(`已更新供应商「${provider.name}」`, "info");
    }
  };

  const handleDeleteProviderFromModal = async (id: string) => {
    if (!config) return;
    const target = config.providers.find((p) => p.id === id);
    if (configuredKeyIds.includes(id)) {
      await invoke("delete_provider_api_key", { providerId: id }).catch(() => {});
    }
    const remaining = config.providers.filter((p) => p.id !== id);
    const fallbackEnabled = remaining.find((p) => p.enabled);
    const fallbackVision = remaining.find((p) => p.enabled && p.supportsVision);

    const fixBinding = (b: ModelBinding, fallback?: ProviderConfig): ModelBinding => {
      if (b.providerId !== id) return b;
      return fallback
        ? { ...b, providerId: fallback.id, model: fallback.models[0] || "" }
        : { ...b, providerId: "", model: "" };
    };

    const nextTranslate = fixBinding(config.bindings.translate, fallbackEnabled);
    const nextAskAi = fixBinding(
      config.bindings.askAi.providerId ? config.bindings.askAi : config.bindings.intensive,
      fallbackEnabled
    );
    const nextVlm = fixBinding(config.bindings.vlm, fallbackVision);

    const nextConfig: AppConfig = {
      ...config,
      providers: remaining,
      bindings: {
        translate: nextTranslate,
        askAi: nextAskAi,
        intensive: { ...nextAskAi },
        vlm: nextVlm,
      },
    };

    const ok = await updateConfig(nextConfig);
    if (!ok) return;

    const ids = await invoke<string[]>("get_configured_api_key_ids").catch(() =>
      configuredKeyIds.filter((x) => x !== id)
    );
    setConfiguredKeyIds(ids);
    setRemoteModelsByProvider((prev) => {
      if (!(id in prev)) return prev;
      const next = { ...prev };
      delete next[id];
      return next;
    });
    setProviderModal(null);
    showToast(`已移除供应商「${target?.name ?? id}」`, "warning");
  };

  const handleRemoteModelsFetched = useCallback(
    (providerId: string, models: RemoteModelInfo[]) => {
      setRemoteModelsByProvider((prev) => ({ ...prev, [providerId]: models }));
      setCapabilitiesByKey((prev) => {
        const next = { ...prev };
        for (const m of models) {
          if (m.capabilities) {
            next[`${providerId}\0${m.id}`] = m.capabilities;
          }
        }
        return next;
      });
    },
    []
  );

  const presetModelsFor = (provider: ProviderConfig): string[] => {
    const exact = presets.find((p) => p.id === provider.id);
    if (exact) return exact.sampleModels;
    const byUrl = presets.find((p) => p.baseUrl === provider.baseUrl);
    return byUrl ? byUrl.sampleModels : [];
  };

  const handleAddBlacklistApp = (raw: string) => {
    if (!config) return;
    const trimmed = raw.trim();
    if (!trimmed) return;
    const exists = config.selection.customBlacklist.some(
      (item) => item.toLowerCase() === trimmed.toLowerCase()
    );
    if (exists) {
      showToast(`「${trimmed}」已在黑名单中`, "info");
      setNewBlacklistApp("");
      return;
    }
    void updateConfig({
      ...config,
      selection: {
        ...config.selection,
        customBlacklist: [...config.selection.customBlacklist, trimmed],
      },
    });
    setNewBlacklistApp("");
  };

  const handleRestoreDefaultPrompts = async () => {
    if (!config) return;
    try {
      const defaults = await invoke<QuickPrompt[]>("get_default_quick_prompts");
      const ok = await updateConfig({ ...config, quickPrompts: defaults });
      if (ok) {
        showToast("已恢复默认快捷预设", "info");
      }
    } catch (e) {
      showToast(`恢复失败：${String(e)}`, "error");
    }
  };

  const formatMb = (bytes: number) => (bytes / (1024 * 1024)).toFixed(1);
  const formatCacheSize = (bytes: number) =>
    bytes < 1024 * 1024
      ? `${(bytes / 1024).toFixed(1)} KB`
      : `${(bytes / (1024 * 1024)).toFixed(2)} MB`;

  if (!config) {
    return (
      <div className="flex h-screen w-screen items-center justify-center bg-background text-sm text-muted-foreground">
        正在加载 Snaplex 配置...
      </div>
    );
  }

  return (
    <div className="flex h-screen w-screen overflow-hidden bg-background text-foreground">
      {/* Sidebar — exact same bg-background as main content & native DWM titlebar */}
      <aside className="flex w-56 shrink-0 flex-col border-r border-border bg-background p-3">
        <div className="mb-4 flex items-center gap-2.5 px-2 pt-1">
          <BrandLogo className="size-7 shrink-0" />
          <div className="min-w-0 truncate text-sm font-semibold tracking-tight text-foreground">
            Snaplex
          </div>
        </div>

        <nav
          role="tablist"
          aria-label="设置分区"
          aria-orientation="vertical"
          className="flex-1 space-y-1"
        >
          {SECTIONS.map((s) => {
            const active = activeSection === s.id;
            const showConflictDot = s.id === "hotkeys" && hotkeyConflicts.length > 0;
            return (
              <Button
                key={s.id}
                role="tab"
                aria-selected={active}
                type="button"
                variant={active ? "secondary" : "ghost"}
                onClick={() => setActiveSection(s.id)}
                className={cn(
                  "h-9 w-full justify-between px-3 text-[13px]",
                  active
                    ? "font-medium text-foreground"
                    : "font-normal text-muted-foreground hover:text-foreground"
                )}
              >
                <span className="flex min-w-0 items-center gap-2.5">
                  {s.icon}
                  <span className="truncate">{s.label}</span>
                </span>
                {showConflictDot && (
                  <span
                    title="存在快捷键冲突"
                    className="size-2 shrink-0 rounded-full bg-amber-500"
                  />
                )}
              </Button>
            );
          })}
        </nav>
      </aside>

      {/* Main Content Area */}
      <div className="relative flex min-w-0 flex-1 flex-col overflow-hidden bg-background">
        <main className="@container flex-1 min-w-0 overflow-y-auto px-8 py-6">
          {/* ===================== SECTION: PROVIDERS ===================== */}
          {activeSection === "providers" && (
            <div className="space-y-6">
              {!hasUsableProvider && (
                <Alert>
                  <Sparkles className="size-4" />
                  <AlertTitle>欢迎使用 Snaplex — 3 步完成 BYOK AI 配置</AlertTitle>
                  <AlertDescription>
                    1. 点击右上角「添加供应商」选择主流供应商或自定义网关 → 2. 填写 API Key 并点击「拉取模型」勾选可用模型 → 3. 在下方绑定场景模型即可使用。
                  </AlertDescription>
                </Alert>
              )}

              <div className="flex flex-wrap items-center justify-between gap-3">
                <h1 className="text-lg font-semibold tracking-tight text-foreground">
                  AI 供应商与模型绑定
                </h1>

                <DropdownMenu>
                  <DropdownMenuTrigger asChild>
                    <Button type="button" variant="outline" size="sm">
                      <Plus className="size-4" />
                      <span>添加供应商</span>
                      <ChevronDown className="size-3.5 text-muted-foreground" />
                    </Button>
                  </DropdownMenuTrigger>
                  <DropdownMenuContent align="end" className="w-64">
                    <DropdownMenuLabel>主流供应商预设</DropdownMenuLabel>
                    {presets.map((preset) => {
                      const alreadyAdded = config.providers.some((p) => p.id === preset.id);
                      return (
                        <DropdownMenuItem
                          key={preset.id}
                          onSelect={() => openAddPresetModal(preset)}
                          className="justify-between gap-2"
                        >
                          <span className="truncate">{preset.name}</span>
                          <span className="flex shrink-0 items-center gap-1">
                            {!preset.requiresApiKey && (
                              <Badge variant="outline" className="px-1.5 py-0 text-[10px] font-normal">
                                免Key
                              </Badge>
                            )}
                            {preset.supportsVision && (
                              <Badge variant="secondary" className="px-1.5 py-0 text-[10px] font-normal">
                                视觉
                              </Badge>
                            )}
                            {alreadyAdded && (
                              <Badge variant="outline" className="px-1.5 py-0 text-[10px] font-normal text-muted-foreground">
                                已添加
                              </Badge>
                            )}
                          </span>
                        </DropdownMenuItem>
                      );
                    })}
                    <DropdownMenuSeparator />
                    <DropdownMenuItem onSelect={openAddCustomModal}>
                      <Plus className="size-3.5" />
                      <span>自定义供应商</span>
                    </DropdownMenuItem>
                  </DropdownMenuContent>
                </DropdownMenu>
              </div>

              {/* Added Providers List */}
              <div className="space-y-2.5">
                {config.providers.length === 0 ? (
                  <div className="rounded-lg border border-dashed border-border bg-card px-4 py-10 text-center text-sm text-muted-foreground">
                    暂未添加任何 AI 供应商，请点击右上角「添加供应商」开始配置。
                  </div>
                ) : (
                  config.providers.map((p) => {
                    const hasKey = configuredKeyIds.includes(p.id);

                    return (
                      <Card
                        key={p.id}
                        className={cn(
                          "flex-row items-center justify-between gap-4 px-4 py-3.5",
                          !p.enabled && "opacity-60"
                        )}
                      >
                        <div className="min-w-0 flex-1 space-y-1.5">
                          <div className="flex flex-wrap items-center gap-2">
                            <span className="truncate text-sm font-medium text-foreground">
                              {p.name}
                            </span>
                            <Badge
                              variant={
                                !p.enabled
                                  ? "outline"
                                  : !p.requiresApiKey || hasKey
                                  ? "secondary"
                                  : "destructive"
                              }
                              className="px-1.5 py-0 text-[11px] font-normal"
                            >
                              {!p.enabled
                                ? "已停用"
                                : !p.requiresApiKey
                                ? "免Key"
                                : hasKey
                                ? "已配置"
                                : "未设Key"}
                            </Badge>
                            {p.supportsVision && (
                              <Badge variant="outline" className="px-1.5 py-0 text-[11px] font-normal">
                                视觉
                              </Badge>
                            )}
                          </div>

                          <div className="flex flex-wrap items-center gap-1.5">
                            {p.models.length === 0 ? (
                              <span className="text-xs text-muted-foreground">
                                未选择模型，点击右侧编辑配置
                              </span>
                            ) : (
                              p.models.map((m) => {
                                const mCaps = capabilitiesByKey[`${p.id}\0${m}`];
                                const mTitle = formatCapabilitiesSummary(mCaps) ?? undefined;
                                return (
                                  <Badge
                                    key={m}
                                    variant="outline"
                                    title={mTitle}
                                    className="font-mono text-[11px] font-normal text-muted-foreground"
                                  >
                                    {m}
                                  </Badge>
                                );
                              })
                            )}
                          </div>
                        </div>

                        <Button
                          type="button"
                          variant="outline"
                          size="sm"
                          onClick={() => openEditProviderModal(p)}
                        >
                          <Pencil className="size-3.5" />
                          <span>编辑</span>
                        </Button>
                      </Card>
                    );
                  })
                )}
              </div>

              {/* Scenario Model Bindings */}
              <Card className="gap-4 py-5">
                <CardHeader className="px-5">
                  <CardTitle className="text-sm">场景模型绑定</CardTitle>
                </CardHeader>
                <CardContent className="space-y-3 px-5">
                  {(
                    [
                      {
                        key: "fast",
                        title: "轻量快速",
                        desc: "快速翻译、截图文字翻译、会话标题生成",
                        visionOnly: false,
                        binding: config.bindings.translate,
                      },
                      {
                        key: "chat",
                        title: "会话分析",
                        desc: "问 AI 多轮对话、英语精翻",
                        visionOnly: false,
                        binding: config.bindings.askAi.providerId
                          ? config.bindings.askAi
                          : config.bindings.intensive,
                      },
                      {
                        key: "vision",
                        title: "视觉理解",
                        desc: "VLM 截图识图（OCR）、截图直译",
                        visionOnly: true,
                        binding: config.bindings.vlm,
                      },
                    ] as const
                  ).map(({ key, title, desc, visionOnly, binding }) => {
                    const eligibleProviders = config.providers.filter(
                      (p) => p.enabled && (!visionOnly || p.supportsVision) && p.models.length > 0
                    );
                    const rawValue =
                      binding.providerId && binding.model
                        ? `${binding.providerId}\0${binding.model}`
                        : "";
                    const selectValue = rawValue || UNBOUND_VALUE;
                    const valueExists = eligibleProviders.some(
                      (p) => p.id === binding.providerId && p.models.includes(binding.model)
                    );
                    const fallbackLabel = binding.providerId
                      ? `${
                          config.providers.find((p) => p.id === binding.providerId)?.name ??
                          binding.providerId
                        } / ${binding.model}（未在已选列表中）`
                      : "";
                    const currentCaps = rawValue ? capabilitiesByKey[rawValue] : undefined;
                    const capsSummary = formatCapabilitiesSummary(currentCaps);
                    const effortMeta = getReasoningEffortOptions(currentCaps);
                    const effectiveEffort = normalizeReasoningEffort(
                      binding.reasoningEffort,
                      currentCaps
                    );

                    const applyBindingPatch = (patch: Partial<ModelBinding>) => {
                      if (key === "fast") {
                        void updateConfig({
                          ...config,
                          bindings: {
                            ...config.bindings,
                            translate: {
                              ...config.bindings.translate,
                              ...patch,
                            },
                          },
                        });
                      } else if (key === "chat") {
                        const base = config.bindings.askAi.providerId
                          ? config.bindings.askAi
                          : config.bindings.intensive;
                        const updated: ModelBinding = {
                          ...base,
                          ...patch,
                        };
                        void updateConfig({
                          ...config,
                          bindings: {
                            ...config.bindings,
                            askAi: updated,
                            intensive: { ...updated },
                          },
                        });
                      } else {
                        void updateConfig({
                          ...config,
                          bindings: {
                            ...config.bindings,
                            vlm: {
                              ...config.bindings.vlm,
                              ...patch,
                            },
                          },
                        });
                      }
                    };

                    const handleBindingChange = (nextRaw: string) => {
                      const val = nextRaw === UNBOUND_VALUE ? "" : nextRaw;
                      let nextProviderId = "";
                      let nextModel = "";
                      if (val) {
                        const sepIdx = val.indexOf("\0");
                        if (sepIdx >= 0) {
                          nextProviderId = val.slice(0, sepIdx);
                          nextModel = val.slice(sepIdx + 1);
                        }
                      }
                      const nextCaps = val ? capabilitiesByKey[val] : undefined;
                      const nextEffort = val
                        ? normalizeReasoningEffort(binding.reasoningEffort, nextCaps)
                        : "auto";
                      applyBindingPatch({
                        providerId: nextProviderId,
                        model: nextModel,
                        reasoningEffort: nextEffort,
                      });
                    };

                    const handleEffortChange = (nextEffort: string) => {
                      applyBindingPatch({
                        reasoningEffort: nextEffort as ReasoningEffort,
                      });
                    };

                    return (
                      <SettingRow
                        key={key}
                        title={title}
                        description={
                          <>
                            <div>{desc}</div>
                            {capsSummary && (
                              <div className="mt-0.5 font-mono text-[11px] text-muted-foreground/85">
                                {capsSummary}
                              </div>
                            )}
                            {eligibleProviders.length === 0 && (
                              <div className="mt-1">
                                {visionOnly
                                  ? "请先添加支持视觉（VLM）的供应商并勾选模型"
                                  : "请先在上方添加供应商并勾选模型"}
                              </div>
                            )}
                          </>
                        }
                      >
                        <div className="flex w-full flex-wrap items-center gap-2 @md:w-auto @md:flex-nowrap">
                          <Select value={selectValue} onValueChange={handleBindingChange}>
                            <SelectTrigger
                              size="sm"
                              aria-label={`${title} 绑定模型`}
                              className="min-w-0 flex-1 font-mono text-xs @md:w-56 @md:flex-none"
                            >
                              <SelectValue placeholder="未选择模型" />
                            </SelectTrigger>
                            <SelectContent>
                              <SelectItem value={UNBOUND_VALUE} className="text-xs">
                                未选择模型
                              </SelectItem>
                              {rawValue && !valueExists && (
                                <SelectItem value={rawValue} className="font-mono text-xs">
                                  {fallbackLabel}
                                </SelectItem>
                              )}
                              {eligibleProviders.map((p) => (
                                <SelectGroup key={p.id}>
                                  <SelectLabel>{p.name}</SelectLabel>
                                  {p.models.map((m) => (
                                    <SelectItem
                                      key={`${p.id}\0${m}`}
                                      value={`${p.id}\0${m}`}
                                      className="font-mono text-xs"
                                    >
                                      {m}
                                    </SelectItem>
                                  ))}
                                </SelectGroup>
                              ))}
                            </SelectContent>
                          </Select>

                          <Select
                            value={effectiveEffort}
                            disabled={!rawValue || !effortMeta.supported}
                            onValueChange={handleEffortChange}
                          >
                            <SelectTrigger
                              size="sm"
                              aria-label={`${title} 思考等级`}
                              title="思考等级（Reasoning Effort）"
                              className="w-28 shrink-0 text-xs"
                            >
                              <span className="flex items-center gap-1.5 truncate">
                                <Brain className="size-3.5 shrink-0 text-muted-foreground" />
                                <SelectValue />
                              </span>
                            </SelectTrigger>
                            <SelectContent>
                              {effortMeta.options.map((opt) => (
                                <SelectItem key={opt.value} value={opt.value} className="text-xs">
                                  {opt.label}
                                </SelectItem>
                              ))}
                            </SelectContent>
                          </Select>
                        </div>
                      </SettingRow>
                    );
                  })}
                </CardContent>
              </Card>

              {/* Proxy Toggle Switch */}
              <Card className="flex-row items-center justify-between gap-4 px-5 py-4">
                <div className="min-w-0 space-y-0.5">
                  <Label htmlFor="system-proxy-switch" className="cursor-pointer text-sm font-semibold">
                    网络代理
                  </Label>
                  <p className="text-xs text-muted-foreground">使用系统代理</p>
                </div>
                <Switch
                  id="system-proxy-switch"
                  checked={config.proxy.mode === "system"}
                  aria-label="使用系统代理"
                  onCheckedChange={(checked) =>
                    void updateConfig({
                      ...config,
                      proxy: {
                        mode: checked ? "system" : "none",
                        url: "",
                      },
                    })
                  }
                />
              </Card>

              {providerModal && (
                <ProviderConfigModal
                  mode={providerModal.mode}
                  initialProvider={providerModal.provider}
                  hasStoredKey={configuredKeyIds.includes(providerModal.provider.id)}
                  proxy={config.proxy}
                  presetModels={presetModelsFor(providerModal.provider)}
                  initialRemoteModels={remoteModelsByProvider[providerModal.provider.id] ?? []}
                  onRemoteModelsFetched={handleRemoteModelsFetched}
                  onClose={() => setProviderModal(null)}
                  onSave={handleSaveProviderModal}
                  onDelete={
                    providerModal.mode === "edit" ? handleDeleteProviderFromModal : undefined
                  }
                />
              )}
            </div>
          )}

          {/* ===================== SECTION: HOTKEYS ===================== */}
          {activeSection === "hotkeys" && (
            <div className="space-y-5">
              <h1 className="text-lg font-semibold tracking-tight text-foreground">
                全局快捷键
              </h1>
              <Card className="p-5">
                <div className="space-y-3">
                  {(
                    [
                      ["screenshot", "截图"],
                      ["manualSelection", "手动呼出划词浮条（键盘选词）"],
                      ["restoreAskAi", "恢复上次 AI 对话"],
                    ] as const
                  ).map(([key, label]) => (
                    <SettingRow key={key} htmlFor={`hotkey-${key}`} title={label}>
                      <HotkeyRecorder
                        id={`hotkey-${key}`}
                        label={label}
                        value={config.hotkeys[key]}
                        defaultValue={DEFAULT_HOTKEYS[key]}
                        recording={recordingHotkeyKey === key}
                        onRecordingChange={(next) => setRecordingHotkeyKey(next ? key : null)}
                        onChange={(nextVal) =>
                          void updateConfig({
                            ...config,
                            hotkeys: { ...config.hotkeys, [key]: nextVal },
                          })
                        }
                      />
                    </SettingRow>
                  ))}
                </div>
              </Card>

              {(() => {
                const entries: [string, string][] = [
                  ["截图", config.hotkeys.screenshot.trim().toLowerCase()],
                  ["手动呼出划词浮条", config.hotkeys.manualSelection.trim().toLowerCase()],
                  ["恢复上次 AI 对话", config.hotkeys.restoreAskAi.trim().toLowerCase()],
                ];
                const seen = new Map<string, string[]>();
                for (const [name, sc] of entries) {
                  if (!sc) continue;
                  const list = seen.get(sc) ?? [];
                  list.push(name);
                  seen.set(sc, list);
                }
                const dupes = Array.from(seen.entries()).filter(([, names]) => names.length > 1);
                if (dupes.length === 0) return null;
                return (
                  <Alert variant="destructive">
                    <AlertTriangle className="size-4" />
                    <AlertTitle>存在重复的快捷键分配</AlertTitle>
                    <AlertDescription>
                      <ul className="mt-1 list-disc space-y-1 pl-4">
                        {dupes.map(([sc, names]) => (
                          <li key={sc}>
                            {names.join(" 与 ")} 使用了相同快捷键{" "}
                            <code className="font-mono">{sc.toUpperCase()}</code>
                          </li>
                        ))}
                      </ul>
                    </AlertDescription>
                  </Alert>
                );
              })()}

              {hotkeyConflicts.length > 0 && (
                <Alert variant="destructive">
                  <AlertTriangle className="size-4" />
                  <AlertTitle>检测到快捷键冲突（已被其他系统或应用占用）</AlertTitle>
                  <AlertDescription>
                    <ul className="mt-1 list-disc space-y-1 pl-4">
                      {hotkeyConflicts.map((c, i) => (
                        <li key={i}>
                          <strong>{c.name}</strong>（<code className="font-mono">{c.shortcut}</code>）：
                          {c.error}
                        </li>
                      ))}
                    </ul>
                  </AlertDescription>
                </Alert>
              )}
            </div>
          )}

          {/* ===================== SECTION: SELECTION ===================== */}
          {activeSection === "selection" && (
            <div className="space-y-5">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <h1 className="text-lg font-semibold tracking-tight text-foreground">
                  全局划词与进程黑名单
                </h1>
                <div className="flex items-center gap-2">
                  <Label
                    htmlFor="selection-enabled-switch"
                    className="cursor-pointer text-sm font-normal text-foreground"
                  >
                    启用
                  </Label>
                  <Switch
                    id="selection-enabled-switch"
                    checked={!selPaused}
                    aria-label="启用全局划词"
                    onCheckedChange={(checked) =>
                      void invoke<boolean>("set_selection_paused", { paused: !checked }).then(
                        setSelPaused
                      )
                    }
                  />
                </div>
              </div>

              <Card className="p-5">
                <div className="space-y-3">
                  <SettingRow
                    htmlFor="auto-popup-bar"
                    title="自动弹出无焦点悬浮动作条"
                    description="拖选 / 双击 / 三击释放后自动弹出"
                  >
                    <Switch
                      id="auto-popup-bar"
                      checked={config.selection.autoPopupActionBar}
                      aria-label="自动弹出无焦点悬浮动作条"
                      onCheckedChange={(checked) =>
                        void updateConfig({
                          ...config,
                          selection: {
                            ...config.selection,
                            autoPopupActionBar: checked,
                          },
                        })
                      }
                    />
                  </SettingRow>
                  <SettingRow
                    htmlFor="merge-pdf-linebreaks"
                    title="自动合并 PDF / 文档硬换行"
                    description="划词复制与翻译时自动合并"
                  >
                    <Switch
                      id="merge-pdf-linebreaks"
                      checked={config.selection.mergePdfLinebreaks}
                      aria-label="自动合并 PDF / 文档硬换行"
                      onCheckedChange={(checked) =>
                        void updateConfig({
                          ...config,
                          selection: {
                            ...config.selection,
                            mergePdfLinebreaks: checked,
                          },
                        })
                      }
                    />
                  </SettingRow>
                </div>
              </Card>

              {platformInfo?.os === "macos" ? (
                <Card className="gap-3 py-5">
                  <CardHeader className="flex flex-row items-center justify-between px-5">
                    <CardTitle className="text-sm">macOS 系统权限状态</CardTitle>
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      onClick={() => {
                        void invoke<PlatformInfo>("get_platform_info")
                          .then(setPlatformInfo)
                          .catch(() => {});
                      }}
                      className="h-7 px-2.5 text-xs"
                    >
                      刷新状态
                    </Button>
                  </CardHeader>
                  <CardContent className="space-y-3 px-5">
                    <div className="flex flex-col gap-2 rounded-lg border border-border bg-muted/25 px-4 py-3 @md:flex-row @md:items-center @md:justify-between">
                      <div>
                        <div className="flex items-center gap-2 text-sm font-medium text-foreground">
                          <span>辅助功能（Accessibility）</span>
                          <Badge
                            variant={platformInfo.accessibilityGranted ? "default" : "secondary"}
                            className="text-[11px]"
                          >
                            {platformInfo.accessibilityGranted ? "已授权" : "未授权"}
                          </Badge>
                        </div>
                        <div className="mt-0.5 text-xs text-muted-foreground">
                          用于全局划词监听、读取选中文本与模拟 ⌘C 兜底
                        </div>
                      </div>
                      <div className="flex shrink-0 items-center gap-2">
                        {!platformInfo.accessibilityGranted && (
                          <Button
                            type="button"
                            size="sm"
                            onClick={() => {
                              void invoke<boolean>("request_macos_permission", {
                                kind: "accessibility",
                              })
                                .then(() => invoke<PlatformInfo>("get_platform_info"))
                                .then(setPlatformInfo)
                                .catch(() => {});
                            }}
                            className="h-8 px-3 text-xs"
                          >
                            请求授权
                          </Button>
                        )}
                        <Button
                          type="button"
                          variant="outline"
                          size="sm"
                          onClick={() => {
                            void invoke("open_macos_privacy_settings", {
                              kind: "accessibility",
                            }).catch(() => {});
                          }}
                          className="h-8 px-3 text-xs"
                        >
                          打开系统设置
                        </Button>
                      </div>
                    </div>

                    <div className="flex flex-col gap-2 rounded-lg border border-border bg-muted/25 px-4 py-3 @md:flex-row @md:items-center @md:justify-between">
                      <div>
                        <div className="flex items-center gap-2 text-sm font-medium text-foreground">
                          <span>屏幕录制（Screen Recording）</span>
                          <Badge
                            variant={platformInfo.screenRecordingGranted ? "default" : "secondary"}
                            className="text-[11px]"
                          >
                            {platformInfo.screenRecordingGranted ? "已授权" : "未授权"}
                          </Badge>
                        </div>
                        <div className="mt-0.5 text-xs text-muted-foreground">
                          用于多屏 Retina 截图、截图识别与截图翻译（授权后可能需要重启应用）
                        </div>
                      </div>
                      <div className="flex shrink-0 items-center gap-2">
                        {!platformInfo.screenRecordingGranted && (
                          <Button
                            type="button"
                            size="sm"
                            onClick={() => {
                              void invoke<boolean>("request_macos_permission", {
                                kind: "screen_recording",
                              })
                                .then(() => invoke<PlatformInfo>("get_platform_info"))
                                .then(setPlatformInfo)
                                .catch(() => {});
                            }}
                            className="h-8 px-3 text-xs"
                          >
                            请求授权
                          </Button>
                        )}
                        <Button
                          type="button"
                          variant="outline"
                          size="sm"
                          onClick={() => {
                            void invoke("open_macos_privacy_settings", {
                              kind: "screen_recording",
                            }).catch(() => {});
                          }}
                          className="h-8 px-3 text-xs"
                        >
                          打开系统设置
                        </Button>
                      </div>
                    </div>
                  </CardContent>
                </Card>
              ) : isAdmin ? (
                <Alert>
                  <ShieldCheck className="size-4 text-emerald-600 dark:text-emerald-400" />
                  <AlertTitle>当前已以管理员身份运行</AlertTitle>
                  <AlertDescription>
                    Snaplex 当前拥有管理员权限，可直接读取以「管理员身份」运行的窗口中的划词内容，不受 Windows UIPI 隔离限制。
                  </AlertDescription>
                </Alert>
              ) : (
                <Alert>
                  <ShieldAlert className="size-4 text-amber-600 dark:text-amber-400" />
                  <AlertTitle>Windows UIPI 权限说明</AlertTitle>
                  <AlertDescription>
                    受 Windows UIPI 隔离限制，普通权限运行的 Snaplex 无法读取以「管理员身份」运行的窗口中的划词内容。如需对管理员进程取词，请先彻底退出 Snaplex，再右键以管理员身份启动。
                  </AlertDescription>
                </Alert>
              )}

              <Card className="gap-3 py-5">
                <CardHeader className="px-5">
                  <CardTitle className="text-sm">自定义进程黑名单</CardTitle>
                </CardHeader>
                <CardContent className="space-y-3 px-5">
                  <div className="flex gap-2">
                    <Input
                      type="text"
                      aria-label="添加黑名单进程名"
                      value={newBlacklistApp}
                      onChange={(e) => setNewBlacklistApp(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.nativeEvent.isComposing || e.keyCode === 229) return;
                        if (e.key === "Enter") {
                          e.preventDefault();
                          handleAddBlacklistApp(newBlacklistApp);
                        }
                      }}
                      placeholder={
                        platformInfo?.os === "macos"
                          ? "输入应用名或进程名（如 Notion、WeChat）按 Enter 添加"
                          : "输入进程名（如 notion.exe）按 Enter 添加"
                      }
                      className="font-mono text-xs"
                    />
                    <Button
                      type="button"
                      size="sm"
                      className="h-9 shrink-0"
                      onClick={() => handleAddBlacklistApp(newBlacklistApp)}
                    >
                      添加
                    </Button>
                  </div>

                  {recentApps.length > 0 && (
                    <div className="space-y-1.5">
                      <div className="text-xs text-muted-foreground">
                        最近划词应用（点击一键拉黑）：
                      </div>
                      <div className="flex flex-wrap gap-1.5">
                        {recentApps.map((exe) => (
                          <Button
                            key={exe}
                            type="button"
                            variant="outline"
                            size="sm"
                            onClick={() => handleAddBlacklistApp(exe)}
                            className="h-6 px-2 font-mono text-[11px] font-normal"
                          >
                            + {exe}
                          </Button>
                        ))}
                      </div>
                    </div>
                  )}

                  <div className="space-y-1.5">
                    {config.selection.customBlacklist.length === 0 ? (
                      <div className="text-xs text-muted-foreground">暂无自定义黑名单进程</div>
                    ) : (
                      config.selection.customBlacklist.map((exe) => (
                        <div
                          key={exe}
                          className="flex items-center justify-between rounded-md border border-border bg-muted/30 px-3 py-1.5 font-mono text-xs"
                        >
                          <span className="truncate text-foreground">{exe}</span>
                          <Button
                            type="button"
                            variant="ghost"
                            size="sm"
                            onClick={() =>
                              void updateConfig({
                                ...config,
                                selection: {
                                  ...config.selection,
                                  customBlacklist: config.selection.customBlacklist.filter(
                                    (x) => x !== exe
                                  ),
                                },
                              })
                            }
                            className="h-6 px-2 font-sans text-xs text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
                          >
                            移除
                          </Button>
                        </div>
                      ))
                    )}
                  </div>
                </CardContent>
              </Card>
            </div>
          )}

          {/* ===================== SECTION: SCREENSHOT & OCR ===================== */}
          {activeSection === "screenshot" && (
            <div className="space-y-5">
              <h1 className="text-lg font-semibold tracking-tight text-foreground">
                截图、OCR 与截图翻译
              </h1>

              <Card className="p-5">
                <div className="space-y-3">
                  <SettingRow
                    htmlFor="ocr-engine"
                    title="默认文字识别引擎（OCR）"
                    description="本地离线空闲自动释放，在线 VLM 适合公式与复杂表格"
                  >
                    <Select
                      value={config.screenshot.ocrEngine}
                      onValueChange={(val) =>
                        void updateConfig({
                          ...config,
                          screenshot: {
                            ...config.screenshot,
                            ocrEngine: val as AppConfig["screenshot"]["ocrEngine"],
                          },
                        })
                      }
                    >
                      <SelectTrigger
                        id="ocr-engine"
                        size="sm"
                        className="w-full shrink-0 text-xs @md:w-64"
                      >
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value="rapid_ocr" className="text-xs">
                          {platformInfo?.os === "macos"
                            ? "本地离线 OCR（RapidOCR / Apple Vision 兜底）"
                            : "本地离线 RapidOCR（默认）"}
                        </SelectItem>
                        <SelectItem value="vlm" className="text-xs">
                          在线视觉大模型 VLM OCR
                        </SelectItem>
                      </SelectContent>
                    </Select>
                  </SettingRow>

                  <SettingRow
                    htmlFor="translate-engine"
                    title="截图翻译默认路径"
                    description="本地 OCR + 文本模型低延迟低成本，或 VLM 直接识图翻译"
                  >
                    <Select
                      value={config.screenshot.translateEngine}
                      onValueChange={(val) =>
                        void updateConfig({
                          ...config,
                          screenshot: {
                            ...config.screenshot,
                            translateEngine: val as AppConfig["screenshot"]["translateEngine"],
                          },
                        })
                      }
                    >
                      <SelectTrigger
                        id="translate-engine"
                        size="sm"
                        className="w-full shrink-0 text-xs @md:w-64"
                      >
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value="ocr_llm" className="text-xs">
                          本地 OCR + 文本大模型翻译
                        </SelectItem>
                        <SelectItem value="vlm_direct" className="text-xs">
                          在线视觉大模型直译（VLM Direct）
                        </SelectItem>
                      </SelectContent>
                    </Select>
                  </SettingRow>

                  <SettingRow
                    htmlFor="merge-ocr-paragraphs"
                    title="OCR 后处理智能合并自然段"
                    description="英文折行补空格、保留列表与空行"
                  >
                    <Switch
                      id="merge-ocr-paragraphs"
                      checked={config.screenshot.mergeOcrParagraphs}
                      aria-label="OCR 后处理智能合并自然段"
                      onCheckedChange={(checked) =>
                        void updateConfig({
                          ...config,
                          screenshot: {
                            ...config.screenshot,
                            mergeOcrParagraphs: checked,
                          },
                        })
                      }
                    />
                  </SettingRow>

                  <SettingRow
                    htmlFor="ocr-idle-unload"
                    title="本地 OCR Worker 空闲卸载时间"
                    description="空闲后自动释放内存（10–600 秒）"
                  >
                    <div className="flex items-center gap-2">
                      <NumericInput
                        id="ocr-idle-unload"
                        value={config.screenshot.ocrIdleUnloadSecs}
                        min={10}
                        max={600}
                        integer
                        onChange={(val) =>
                          void updateConfig(
                            {
                              ...config,
                              screenshot: { ...config.screenshot, ocrIdleUnloadSecs: val },
                            },
                            { debounceMs: 350 }
                          )
                        }
                        className="h-8 w-24 text-right font-mono text-xs"
                      />
                      <span className="text-xs text-muted-foreground">秒</span>
                    </div>
                  </SettingRow>

                  <SettingRow
                    htmlFor="image-search-engine"
                    title="以图搜图引擎"
                    description="截图工具栏点击「搜图」时自动上传截图并在浏览器打开搜索结果"
                  >
                    <Select
                      value={config.screenshot.imageSearchEngine || "google_lens"}
                      onValueChange={(val) =>
                        void updateConfig({
                          ...config,
                          screenshot: {
                            ...config.screenshot,
                            imageSearchEngine: val as AppConfig["screenshot"]["imageSearchEngine"],
                          },
                        })
                      }
                    >
                      <SelectTrigger
                        id="image-search-engine"
                        size="sm"
                        className="w-full shrink-0 text-xs @md:w-64"
                      >
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value="google_lens" className="text-xs">
                          Google Lens（默认）
                        </SelectItem>
                        <SelectItem value="bing" className="text-xs">
                          Bing 视觉搜索
                        </SelectItem>
                        <SelectItem value="baidu" className="text-xs">
                          百度识图
                        </SelectItem>
                        <SelectItem value="yandex" className="text-xs">
                          Yandex 搜图
                        </SelectItem>
                        <SelectItem value="saucenao" className="text-xs">
                          SauceNAO（二次元）
                        </SelectItem>
                        <SelectItem value="tineye" className="text-xs">
                          TinEye
                        </SelectItem>
                        <SelectItem value="custom" className="text-xs">
                          自定义 URL 模板
                        </SelectItem>
                      </SelectContent>
                    </Select>
                  </SettingRow>

                  {config.screenshot.imageSearchEngine === "custom" && (
                    <SettingRow
                      htmlFor="image-search-custom-url"
                      title="自定义搜图 URL 模板"
                      description="使用 {image_url} 作为上传后图片链接占位符"
                    >
                      <Input
                        id="image-search-custom-url"
                        type="text"
                        placeholder="https://example.com/search?url={image_url}"
                        value={config.screenshot.imageSearchCustomUrl || ""}
                        onChange={(e) =>
                          void updateConfig(
                            {
                              ...config,
                              screenshot: {
                                ...config.screenshot,
                                imageSearchCustomUrl: e.target.value,
                              },
                            },
                            { debounceMs: 350 }
                          )
                        }
                        className="h-8 w-full font-mono text-xs @md:w-80"
                      />
                    </SettingRow>
                  )}
                </div>
              </Card>
            </div>
          )}

          {/* ===================== SECTION: QUICK PROMPTS ===================== */}
          {activeSection === "prompts" && (
            <div className="space-y-5">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div>
                  <h1 className="text-lg font-semibold tracking-tight text-foreground">
                    问 AI 快捷预设胶囊
                  </h1>
                  <p className="mt-0.5 text-sm text-muted-foreground">
                    配置展示在「问 AI」输入框上方的常用一键指令，更改后实时同步到对话窗口。
                  </p>
                </div>
                <div className="flex items-center gap-2">
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    onClick={() => void handleRestoreDefaultPrompts()}
                  >
                    <RotateCcw className="size-3.5" />
                    <span>恢复默认</span>
                  </Button>
                  <Button
                    type="button"
                    size="sm"
                    onClick={() =>
                      void updateConfig({
                        ...config,
                        quickPrompts: [
                          ...config.quickPrompts,
                          {
                            id: `qp-${Date.now().toString(36)}`,
                            label: "新预设",
                            prompt: "请分析上述内容。",
                          },
                        ],
                      })
                    }
                  >
                    <Plus className="size-3.5" />
                    <span>新增预设</span>
                  </Button>
                </div>
              </div>

              {config.quickPrompts.length === 0 ? (
                <div className="rounded-lg border border-dashed border-border bg-card p-8 text-center text-sm text-muted-foreground">
                  当前没有快捷预设胶囊（在「问 AI」窗口中将隐藏预设栏）。你可以点击右上角「新增预设」或「恢复默认」。
                </div>
              ) : (
                <div className="space-y-3">
                  {config.quickPrompts.map((qp, idx) => (
                    <Card key={qp.id} className="gap-2.5 p-4">
                      <div className="flex items-center justify-between gap-2">
                        <Input
                          type="text"
                          aria-label={`预设 ${idx + 1} 标题`}
                          value={qp.label}
                          onChange={(e) => {
                            const list = [...config.quickPrompts];
                            list[idx] = { ...qp, label: e.target.value };
                            void updateConfig(
                              { ...config, quickPrompts: list },
                              { debounceMs: 350 }
                            );
                          }}
                          className="h-8 w-52 font-medium"
                        />
                        <div className="flex items-center gap-1">
                          <Button
                            type="button"
                            variant="ghost"
                            size="icon-sm"
                            disabled={idx === 0}
                            aria-label="上移预设"
                            onClick={() => {
                              const list = [...config.quickPrompts];
                              [list[idx - 1], list[idx]] = [list[idx], list[idx - 1]];
                              void updateConfig({ ...config, quickPrompts: list });
                            }}
                          >
                            <ArrowUp className="size-3.5" />
                          </Button>
                          <Button
                            type="button"
                            variant="ghost"
                            size="icon-sm"
                            disabled={idx === config.quickPrompts.length - 1}
                            aria-label="下移预设"
                            onClick={() => {
                              const list = [...config.quickPrompts];
                              [list[idx + 1], list[idx]] = [list[idx], list[idx + 1]];
                              void updateConfig({ ...config, quickPrompts: list });
                            }}
                          >
                            <ArrowDown className="size-3.5" />
                          </Button>
                          <Button
                            type="button"
                            variant="ghost"
                            size="icon-sm"
                            aria-label="删除预设"
                            onClick={() =>
                              void updateConfig({
                                ...config,
                                quickPrompts: config.quickPrompts.filter((_, i) => i !== idx),
                              })
                            }
                            className="text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
                          >
                            <Trash2 className="size-3.5" />
                          </Button>
                        </div>
                      </div>
                      <Textarea
                        rows={2}
                        aria-label={`预设 ${idx + 1} 提示词`}
                        value={qp.prompt}
                        onChange={(e) => {
                          const list = [...config.quickPrompts];
                          list[idx] = { ...qp, prompt: e.target.value };
                          void updateConfig(
                            { ...config, quickPrompts: list },
                            { debounceMs: 350 }
                          );
                        }}
                        className="text-[13px]"
                      />
                    </Card>
                  ))}
                </div>
              )}
            </div>
          )}

          {/* ===================== SECTION: GENERAL, THEME, CACHE & DIAGNOSTICS ===================== */}
          {activeSection === "general" && (
            <div className="space-y-5">
              <h1 className="text-lg font-semibold tracking-tight text-foreground">
                常规、外观与本地缓存
              </h1>

              {/* Appearance & Preferences */}
              <Card className="gap-4 py-5">
                <CardHeader className="px-5">
                  <CardTitle className="text-sm">外观与常规偏好</CardTitle>
                </CardHeader>
                <CardContent className="space-y-3 px-5">
                  <SettingRow title="界面主题">
                    <Tabs
                      value={config.general.theme || "system"}
                      onValueChange={(mode) => {
                        applyThemePreference(mode, false);
                        void updateConfig({
                          ...config,
                          general: { ...config.general, theme: mode },
                        });
                      }}
                      className="w-full @md:w-64"
                    >
                      <TabsList className="h-8 w-full">
                        <TabsTrigger value="system" className="px-2">
                          <Monitor className="size-3.5" />
                          <span>跟随系统</span>
                        </TabsTrigger>
                        <TabsTrigger value="light" className="px-2">
                          <Sun className="size-3.5" />
                          <span>浅色</span>
                        </TabsTrigger>
                        <TabsTrigger value="dark" className="px-2">
                          <Moon className="size-3.5" />
                          <span>深色</span>
                        </TabsTrigger>
                      </TabsList>
                    </Tabs>
                  </SettingRow>

                  <SettingRow
                    htmlFor="default-target-lang"
                    title="默认翻译目标语言"
                    description="划词翻译与截图翻译共用"
                  >
                    <Select
                      value={normalizeTargetLanguageCode(config.screenshot.targetLanguage)}
                      onValueChange={(val) =>
                        void updateConfig({
                          ...config,
                          screenshot: { ...config.screenshot, targetLanguage: val },
                        })
                      }
                    >
                      <SelectTrigger
                        id="default-target-lang"
                        size="sm"
                        className="w-full shrink-0 text-xs @md:w-64"
                      >
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {getTargetLanguageOptions(config.screenshot.targetLanguage).map((lang) => (
                          <SelectItem key={lang.code} value={lang.code} className="text-xs">
                            {lang.label}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </SettingRow>

                  <SettingRow
                    htmlFor="launch-at-startup"
                    title="开机自动启动"
                    description="开机时静默驻留系统托盘"
                  >
                    <Switch
                      id="launch-at-startup"
                      checked={config.general.launchAtStartup}
                      aria-label="开机自动启动"
                      onCheckedChange={(checked) =>
                        void updateConfig({
                          ...config,
                          general: { ...config.general, launchAtStartup: checked },
                        })
                      }
                    />
                  </SettingRow>

                  <SettingRow
                    htmlFor="show-toast"
                    title="桌面轻量 Toast 反馈"
                    description="复制、OCR 与状态提示"
                  >
                    <Switch
                      id="show-toast"
                      checked={config.general.showToast}
                      aria-label="启用桌面轻量 Toast 反馈"
                      onCheckedChange={(checked) =>
                        void updateConfig({
                          ...config,
                          general: { ...config.general, showToast: checked },
                        })
                      }
                    />
                  </SettingRow>

                  <SettingRow htmlFor="search-engine" title="搜索引擎">
                    <Select
                      value={config.general.searchUrlTemplate}
                      onValueChange={(val) =>
                        void updateConfig({
                          ...config,
                          general: { ...config.general, searchUrlTemplate: val },
                        })
                      }
                    >
                      <SelectTrigger
                        id="search-engine"
                        size="sm"
                        className="w-full shrink-0 text-xs @md:w-64"
                      >
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {SEARCH_ENGINES.map((engine) => (
                          <SelectItem key={engine.url} value={engine.url} className="text-xs">
                            {engine.label}
                          </SelectItem>
                        ))}
                        {config.general.searchUrlTemplate &&
                          !SEARCH_ENGINES.some(
                            (engine) => engine.url === config.general.searchUrlTemplate
                          ) && (
                            <SelectItem
                              value={config.general.searchUrlTemplate}
                              className="text-xs"
                            >
                              自定义（{config.general.searchUrlTemplate}）
                            </SelectItem>
                          )}
                      </SelectContent>
                    </Select>
                  </SettingRow>
                </CardContent>
              </Card>

              {/* Local Cache */}
              <Card className="flex-row items-center justify-between gap-4 px-5 py-4">
                <div className="min-w-0 space-y-0.5">
                  <div className="text-sm font-medium text-foreground">本地缓存</div>
                  <p className="font-mono text-xs text-muted-foreground">
                    缓存大小：{cacheStats ? formatCacheSize(cacheStats.dbSizeBytes) : "--"}
                  </p>
                </div>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  onClick={() =>
                    void invoke<number>("clear_intensive_cache")
                      .then((n) => {
                        showToast(`已清空 ${n} 条精翻缓存`, "success");
                        return invoke<CacheStats>("get_cache_stats").then(setCacheStats);
                      })
                      .catch((e) => showToast(`清空缓存失败：${String(e)}`, "error"))
                  }
                >
                  清空缓存
                </Button>
              </Card>

              {/* Collapsed-by-default Developer Diagnostics */}
              <Card className="gap-0 py-0">
                <Collapsible open={diagOpen} onOpenChange={setDiagOpen}>
                  <CollapsibleTrigger asChild>
                    <button
                      type="button"
                      className="flex w-full items-center justify-between px-5 py-3.5 text-left text-sm transition-colors hover:bg-muted/40 cursor-pointer"
                    >
                      <span className="inline-flex items-center gap-2 font-medium text-foreground">
                        {diagOpen ? (
                          <ChevronDown className="size-4 text-muted-foreground" />
                        ) : (
                          <ChevronRight className="size-4 text-muted-foreground" />
                        )}
                        <Activity className="size-4 text-muted-foreground" />
                        <span>开发者诊断（内存、多屏拓扑与划词 Trace）</span>
                      </span>
                      <span className="text-xs text-muted-foreground">
                        {diagOpen ? "已展开 · 实时刷新中" : "默认折叠"}
                      </span>
                    </button>
                  </CollapsibleTrigger>

                  <CollapsibleContent>
                    <Separator />
                    <div className="space-y-4 p-5">
                      <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border bg-muted/30 px-3.5 py-2.5 text-xs">
                        <span className="font-mono text-muted-foreground">
                          工作集内存 (WS)：
                          <strong className="text-foreground">
                            {memory ? `${formatMb(memory.workingSetBytes)} MB` : "--"}
                          </strong>
                          {" · "}私有提交：
                          <strong className="text-foreground">
                            {memory ? `${formatMb(memory.privateUsageBytes)} MB` : "--"}
                          </strong>
                        </span>
                        <div className="flex flex-wrap gap-2">
                          <Button
                            type="button"
                            size="sm"
                            onClick={() =>
                              invoke("start_screenshot_overlay", { mode: "normal" }).catch((e) =>
                                showToast(`截图失败：${String(e)}`, "error")
                              )
                            }
                          >
                            测试截图取景
                          </Button>
                          <Button
                            type="button"
                            variant="outline"
                            size="sm"
                            onClick={() =>
                              invoke("show_native_action_bar", { x: 640, y: 360 }).catch((e) =>
                                showToast(String(e), "error")
                              )
                            }
                          >
                            测试无焦点浮条
                          </Button>
                        </div>
                      </div>

                      <div className="grid grid-cols-1 gap-4 @lg:grid-cols-2">
                        <div className="space-y-2">
                          <h3 className="text-xs font-medium text-muted-foreground">
                            显示器物理拓扑
                          </h3>
                          <div className="space-y-1.5">
                            {displays.map((d) => (
                              <div
                                key={d.id}
                                className="rounded-md border border-border bg-muted/30 px-3 py-2 font-mono text-xs"
                              >
                                <div className="flex items-center justify-between gap-2 text-foreground">
                                  <span>
                                    {d.deviceName} · {d.width}×{d.height} @{" "}
                                    {Math.round(d.scaleFactor * 100)}%
                                  </span>
                                  <Badge
                                    variant={d.isVirtual ? "destructive" : "outline"}
                                    className="px-1.5 py-0 text-[10px] font-normal"
                                  >
                                    {d.isVirtual
                                      ? "VIRTUAL"
                                      : d.isPrimary
                                      ? "PRIMARY"
                                      : "EXT"}
                                  </Badge>
                                </div>
                                <div className="mt-0.5 truncate text-muted-foreground">
                                  {d.adapterName}
                                </div>
                              </div>
                            ))}
                          </div>
                        </div>

                        <div className="space-y-2">
                          <h3 className="text-xs font-medium text-muted-foreground">
                            近期划词事件观测
                          </h3>
                          <div className="max-h-44 space-y-1.5 overflow-y-auto">
                            {selections.length === 0 && selectionTraces.length === 0 ? (
                              <p className="text-xs text-muted-foreground">
                                在任意外部应用中拖选或双击文本即可在此观测取词路径与耗时。
                              </p>
                            ) : (
                              <>
                                {selections.map((s, idx) => (
                                  <div
                                    key={`sel-${idx}`}
                                    className="rounded-md border border-border bg-muted/30 p-2 font-mono text-xs"
                                  >
                                    <div className="flex justify-between text-emerald-600 dark:text-emerald-400">
                                      <span>
                                        {s.payload.sourceApp} · {s.method.toUpperCase()}
                                      </span>
                                      <span>{s.elapsedMs} ms</span>
                                    </div>
                                    <div className="mt-0.5 truncate text-foreground">
                                      {s.payload.text}
                                    </div>
                                  </div>
                                ))}
                                {selectionTraces.map((tr, idx) => (
                                  <div
                                    key={`tr-${idx}`}
                                    className="rounded-md border border-border bg-muted/20 px-2.5 py-1.5 font-mono text-xs"
                                  >
                                    <div className="flex justify-between text-foreground">
                                      <span>
                                        [{tr.outcome}] {tr.exeName || "system"} ({tr.trigger})
                                      </span>
                                      <span className="text-muted-foreground">{tr.elapsedMs} ms</span>
                                    </div>
                                    <div className="mt-0.5 truncate text-muted-foreground">
                                      {tr.detail}
                                    </div>
                                  </div>
                                ))}
                              </>
                            )}
                          </div>
                        </div>
                      </div>
                    </div>
                  </CollapsibleContent>
                </Collapsible>
              </Card>
            </div>
          )}
        </main>
      </div>

      <Toast toast={toast} />
    </div>
  );
};
