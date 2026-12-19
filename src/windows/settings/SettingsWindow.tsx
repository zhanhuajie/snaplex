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
  Camera,
  ChevronDown,
  ChevronRight,
  Database,
  FileText,
  FolderOpen,
  Keyboard,
  Monitor,
  Moon,
  MousePointerClick,
  Pencil,
  Plus,
  RotateCcw,
  Save,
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
import {
  AlertDialog,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import { Checkbox } from "@/components/ui/checkbox";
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
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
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
import { HotkeyRecorder } from "./components/HotkeyRecorder";
import { NumericInput } from "./components/NumericInput";
import { ProviderConfigModal } from "./components/ProviderConfigModal";
import type {
  AppConfig,
  CacheStats,
  DisplayInfo,
  HotkeyConfig,
  HotkeyConflict,
  LogInfo,
  ModelBinding,
  ProcessMemoryStats,
  ProviderConfig,
  ProviderPreset,
  QuickPrompt,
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
  silentOcr: "Ctrl+Alt+O",
  screenshotTranslate: "Ctrl+Alt+T",
  manualSelection: "Ctrl+Alt+S",
  restoreAskAi: "Ctrl+Alt+I",
};

export const SettingsWindow: React.FC = () => {
  const initialSection = (new URLSearchParams(window.location.search).get("section") ||
    "providers") as SectionId;

  const [activeSection, setActiveSection] = useState<SectionId>(initialSection);
  const [config, setConfig] = useState<AppConfig | null>(null);
  const [savedSnapshot, setSavedSnapshot] = useState<string>("");
  const [presets, setPresets] = useState<ProviderPreset[]>([]);
  const [configuredKeyIds, setConfiguredKeyIds] = useState<string[]>([]);
  const [apiKeyDrafts, setApiKeyDrafts] = useState<Record<string, string>>({});
  const [pendingDeletedKeyIds, setPendingDeletedKeyIds] = useState<string[]>([]);
  const [providerModal, setProviderModal] = useState<{
    mode: "add" | "edit";
    provider: ProviderConfig;
  } | null>(null);
  const [remoteModelsByProvider, setRemoteModelsByProvider] = useState<
    Record<string, RemoteModelInfo[]>
  >({});
  const [saving, setSaving] = useState(false);
  const [hotkeyConflicts, setHotkeyConflicts] = useState<HotkeyConflict[]>([]);

  const [newBlacklistApp, setNewBlacklistApp] = useState("");
  const [recentApps, setRecentApps] = useState<string[]>([]);
  const [builtinBlacklist, setBuiltinBlacklist] = useState<string[]>([]);
  const [isAdmin, setIsAdmin] = useState(false);
  const [cacheStats, setCacheStats] = useState<CacheStats | null>(null);

  // Diagnostics & logs (collapsed by default)
  const [diagOpen, setDiagOpen] = useState(false);
  const [logsOpen, setLogsOpen] = useState(false);
  const [logInfo, setLogInfo] = useState<LogInfo | null>(null);
  const [displays, setDisplays] = useState<DisplayInfo[]>([]);
  const [memory, setMemory] = useState<ProcessMemoryStats | null>(null);
  const [selPaused, setSelPaused] = useState(false);
  const [selections, setSelections] = useState<SelectionEvent[]>([]);
  const [selectionTraces, setSelectionTraces] = useState<SelectionTrace[]>([]);

  // Unsaved-changes close guard modal
  const [closePromptOpen, setClosePromptOpen] = useState(false);

  const { toast, showToast } = useToast(3000);
  useTheme(config?.general.theme);

  const hasUnsavedKeyDrafts = useMemo(
    () => Object.values(apiKeyDrafts).some((v) => v.trim().length > 0),
    [apiKeyDrafts]
  );

  const isDirty = useMemo(() => {
    if (!config) return false;
    return (
      JSON.stringify(config) !== savedSnapshot ||
      hasUnsavedKeyDrafts ||
      pendingDeletedKeyIds.length > 0
    );
  }, [config, savedSnapshot, hasUnsavedKeyDrafts, pendingDeletedKeyIds.length]);

  const isDirtyRef = useRef(false);
  isDirtyRef.current = isDirty;

  const hasUsableProvider = useMemo(() => {
    if (!config) return true;
    return config.providers.some(
      (p) =>
        p.enabled &&
        (!p.requiresApiKey ||
          (configuredKeyIds.includes(p.id) && !pendingDeletedKeyIds.includes(p.id)) ||
          Boolean(apiKeyDrafts[p.id]?.trim()))
    );
  }, [config, configuredKeyIds, pendingDeletedKeyIds, apiKeyDrafts]);

  const loadAll = useCallback(async () => {
    try {
      const [cfg, keyIds, presetList, conflicts, paused, stats, recent, builtin, runningAsAdmin] =
        await Promise.all([
          invoke<AppConfig>("get_app_config"),
          invoke<string[]>("get_configured_api_key_ids"),
          invoke<ProviderPreset[]>("get_provider_presets"),
          invoke<HotkeyConflict[]>("get_hotkey_conflicts"),
          invoke<boolean>("get_selection_paused"),
          invoke<CacheStats>("get_cache_stats"),
          invoke<string[]>("get_recent_source_apps"),
          invoke<string[]>("get_builtin_blacklist"),
          invoke<boolean>("is_running_as_admin"),
        ]);
      setConfig(cfg);
      setSavedSnapshot(JSON.stringify(cfg));
      setConfiguredKeyIds(keyIds);
      setPresets(presetList);
      setHotkeyConflicts(conflicts);
      setSelPaused(paused);
      setCacheStats(stats);
      setRecentApps(recent);
      setBuiltinBlacklist(builtin);
      setIsAdmin(runningAsAdmin);
    } catch (e) {
      showToast(`加载配置失败：${String(e)}`, "error");
    }
  }, [showToast]);

  useEffect(() => {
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
    const unlistenNav = listen<SectionId>("settings-navigate", (ev) => {
      setActiveSection(ev.payload);
    });
    const unlistenPaused = listen<boolean>("selection-paused-changed", (ev) => {
      setSelPaused(ev.payload);
    });
    const unlistenConflicts = listen<HotkeyConflict[]>("hotkey-conflicts-updated", (ev) => {
      setHotkeyConflicts(ev.payload);
    });

    const unlistenClose = getCurrentWindow().onCloseRequested((event) => {
      if (isDirtyRef.current) {
        event.preventDefault();
        setClosePromptOpen(true);
      }
    });

    return () => {
      void unlistenSel.then((fn) => fn());
      void unlistenTrace.then((fn) => fn());
      void unlistenToast.then((fn) => fn());
      void unlistenNav.then((fn) => fn());
      void unlistenPaused.then((fn) => fn());
      void unlistenConflicts.then((fn) => fn());
      void unlistenClose.then((fn) => fn());
    };
  }, [loadAll, showToast]);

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

  const handleSaveConfig = useCallback(
    async (nextConfig?: AppConfig): Promise<boolean> => {
      const target = nextConfig ?? config;
      if (!target) return false;
      setSaving(true);
      try {
        const pendingKeys = Object.entries(apiKeyDrafts).filter(
          ([, val]) => val.trim().length > 0
        );
        for (const [providerId, keyVal] of pendingKeys) {
          await invoke("set_provider_api_key", {
            providerId,
            apiKey: keyVal.trim(),
          });
        }
        if (pendingKeys.length > 0) {
          setApiKeyDrafts({});
        }

        const res = await invoke<SaveConfigResult>("save_app_config", { config: target });
        if (pendingDeletedKeyIds.length > 0) {
          for (const deletedId of pendingDeletedKeyIds) {
            await invoke("delete_provider_api_key", { providerId: deletedId }).catch(() => {});
          }
          setPendingDeletedKeyIds([]);
        }
        const ids = await invoke<string[]>("get_configured_api_key_ids");
        setConfig(res.config);
        setSavedSnapshot(JSON.stringify(res.config));
        applyThemePreference(res.config.general.theme, true);
        setConfiguredKeyIds(ids);
        setHotkeyConflicts(res.hotkeyConflicts);

        if (res.hotkeyConflicts.length > 0) {
          showToast("配置已保存，但存在快捷键冲突，请前往快捷键页检查", "warning");
        } else if (pendingKeys.length > 0) {
          showToast("配置与 API Key 已通过 DPAPI 加密保存并生效", "success");
        } else {
          showToast("配置已保存并生效", "success");
        }
        return true;
      } catch (e) {
        showToast(`保存失败：${String(e)}`, "error");
        return false;
      } finally {
        setSaving(false);
      }
    },
    [apiKeyDrafts, config, pendingDeletedKeyIds, showToast]
  );

  // Global Ctrl+S shortcut
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "s") {
        e.preventDefault();
        if (isDirtyRef.current && !saving) {
          void handleSaveConfig();
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [handleSaveConfig, saving]);

  const handleDiscardChanges = () => {
    if (!savedSnapshot) return;
    try {
      const parsed = JSON.parse(savedSnapshot) as AppConfig;
      setConfig(parsed);
      setApiKeyDrafts({});
      setPendingDeletedKeyIds([]);
      applyThemePreference(parsed.general.theme, true);
      showToast("已放弃未保存的更改", "warning");
    } catch {
      void loadAll();
    }
  };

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

  const handleSaveProviderModal = ({
    provider,
    apiKeyDraft,
    clearStoredKey,
  }: {
    provider: ProviderConfig;
    apiKeyDraft: string;
    clearStoredKey: boolean;
  }) => {
    if (!config || !providerModal) return;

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

      setConfig({
        ...config,
        providers: nextProviders,
        bindings: {
          translate: nextTranslate,
          askAi: nextAskAi,
          intensive: { ...nextAskAi },
          vlm: nextVlm,
        },
      });
      if (apiKeyDraft) {
        setApiKeyDrafts((prev) => ({ ...prev, [provider.id]: apiKeyDraft }));
      }
      setPendingDeletedKeyIds((prev) => prev.filter((id) => id !== provider.id));
      showToast(`已添加供应商「${provider.name}」（保存后生效）`, "success");
    } else {
      setConfig({
        ...config,
        providers: config.providers.map((p) => (p.id === provider.id ? provider : p)),
      });
      if (apiKeyDraft) {
        setApiKeyDrafts((prev) => ({ ...prev, [provider.id]: apiKeyDraft }));
        setPendingDeletedKeyIds((prev) => prev.filter((id) => id !== provider.id));
      } else if (clearStoredKey) {
        setApiKeyDrafts((prev) => {
          if (!(provider.id in prev)) return prev;
          const next = { ...prev };
          delete next[provider.id];
          return next;
        });
        if (configuredKeyIds.includes(provider.id)) {
          setPendingDeletedKeyIds((prev) =>
            prev.includes(provider.id) ? prev : [...prev, provider.id]
          );
        }
      }
      showToast(`已更新供应商「${provider.name}」（保存后生效）`, "info");
    }

    setProviderModal(null);
  };

  const handleDeleteProviderFromModal = (id: string) => {
    if (!config) return;
    const target = config.providers.find((p) => p.id === id);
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

    setConfig({
      ...config,
      providers: remaining,
      bindings: {
        translate: nextTranslate,
        askAi: nextAskAi,
        intensive: { ...nextAskAi },
        vlm: nextVlm,
      },
    });
    setApiKeyDrafts((prev) => {
      if (!(id in prev)) return prev;
      const next = { ...prev };
      delete next[id];
      return next;
    });
    if (configuredKeyIds.includes(id)) {
      setPendingDeletedKeyIds((prev) => (prev.includes(id) ? prev : [...prev, id]));
    }
    setRemoteModelsByProvider((prev) => {
      if (!(id in prev)) return prev;
      const next = { ...prev };
      delete next[id];
      return next;
    });
    setProviderModal(null);
    showToast(`已移除供应商「${target?.name ?? id}」（保存后生效）`, "warning");
  };

  const handleRemoteModelsFetched = useCallback(
    (providerId: string, models: RemoteModelInfo[]) => {
      setRemoteModelsByProvider((prev) => ({ ...prev, [providerId]: models }));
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
    setConfig({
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
      setConfig({ ...config, quickPrompts: defaults });
      showToast("已恢复默认快捷预设（保存后生效）", "info");
    } catch (e) {
      showToast(`恢复失败：${String(e)}`, "error");
    }
  };

  const handleLoadLogs = async () => {
    try {
      const info = await invoke<LogInfo>("get_recent_logs", { maxLines: 180 });
      setLogInfo(info);
      setLogsOpen(true);
    } catch (e) {
      showToast(`读取日志失败：${String(e)}`, "error");
    }
  };

  const formatMb = (bytes: number) => (bytes / (1024 * 1024)).toFixed(1);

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
          <div className="min-w-0">
            <div className="truncate text-sm font-semibold tracking-tight text-foreground">
              Snaplex
            </div>
            <div className="truncate text-xs text-muted-foreground">截图 · 划词 · 英语精翻</div>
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

        <div className="mt-3 space-y-2.5">
          <Separator />
          {isDirty && (
            <div className="flex items-center gap-1.5 px-1 text-xs font-medium text-muted-foreground">
              <span className="size-1.5 rounded-full bg-amber-500" />
              <span>存在未保存更改</span>
            </div>
          )}
          <Button
            type="button"
            size="sm"
            disabled={saving || !isDirty}
            onClick={() => void handleSaveConfig()}
            className="w-full"
          >
            <Save className="size-3.5" />
            <span>{saving ? "保存中..." : "保存配置"}</span>
          </Button>
        </div>
      </aside>

      {/* Main Content Area */}
      <div className="relative flex min-w-0 flex-1 flex-col overflow-hidden bg-background">
        <main className="@container flex-1 min-w-0 overflow-y-auto px-8 py-6 pb-20">
          {/* ===================== SECTION: PROVIDERS ===================== */}
          {activeSection === "providers" && (
            <div className="space-y-6">
              {!hasUsableProvider && (
                <Alert>
                  <Sparkles className="size-4" />
                  <AlertTitle>欢迎使用 Snaplex — 3 步完成 BYOK AI 配置</AlertTitle>
                  <AlertDescription>
                    1. 点击右上角「添加供应商」选择主流供应商或自定义网关 → 2. 填写 API Key 并点击「拉取模型」勾选可用模型 → 3. 在下方绑定场景模型并点击「保存配置」。
                  </AlertDescription>
                </Alert>
              )}

              <div className="flex flex-wrap items-center justify-between gap-3">
                <div>
                  <h1 className="text-lg font-semibold tracking-tight text-foreground">
                    AI 供应商与模型绑定
                  </h1>
                  <p className="mt-0.5 text-sm text-muted-foreground">
                    API Key 仅使用 Windows DPAPI 加密存放在本机，绝不以明文写入配置文件。
                  </p>
                </div>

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
                    const hasStoredKey =
                      configuredKeyIds.includes(p.id) && !pendingDeletedKeyIds.includes(p.id);
                    const hasKeyDraft = Boolean(apiKeyDrafts[p.id]?.trim());
                    const hasKey = hasStoredKey || hasKeyDraft;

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
                            {hasKeyDraft && (
                              <span
                                title="有未保存的 API Key 草稿"
                                className="size-1.5 shrink-0 rounded-full bg-amber-500"
                              />
                            )}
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
                              p.models.map((m) => (
                                <Badge
                                  key={m}
                                  variant="outline"
                                  className="font-mono text-[11px] font-normal text-muted-foreground"
                                >
                                  {m}
                                </Badge>
                              ))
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
                  <div className="flex flex-wrap items-baseline justify-between gap-2">
                    <CardTitle className="text-sm">场景模型绑定</CardTitle>
                    <CardDescription className="text-xs">
                      温度与输出长度将根据所选模型和场景自动优化配置。
                    </CardDescription>
                  </div>
                </CardHeader>
                <CardContent className="grid grid-cols-1 gap-3 px-5 @lg:grid-cols-3">
                  {(
                    [
                      {
                        key: "fast",
                        title: "轻量快速",
                        desc: "快速翻译、截图文字翻译",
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
                      if (key === "fast") {
                        setConfig({
                          ...config,
                          bindings: {
                            ...config.bindings,
                            translate: {
                              ...config.bindings.translate,
                              providerId: nextProviderId,
                              model: nextModel,
                            },
                          },
                        });
                      } else if (key === "chat") {
                        const updated: ModelBinding = {
                          ...config.bindings.askAi,
                          providerId: nextProviderId,
                          model: nextModel,
                        };
                        setConfig({
                          ...config,
                          bindings: {
                            ...config.bindings,
                            askAi: updated,
                            intensive: { ...updated },
                          },
                        });
                      } else {
                        setConfig({
                          ...config,
                          bindings: {
                            ...config.bindings,
                            vlm: {
                              ...config.bindings.vlm,
                              providerId: nextProviderId,
                              model: nextModel,
                            },
                          },
                        });
                      }
                    };

                    return (
                      <div
                        key={key}
                        className="space-y-2.5 rounded-lg border border-border bg-muted/25 p-3.5"
                      >
                        <div>
                          <div className="text-sm font-medium text-foreground">{title}</div>
                          <div className="mt-0.5 text-xs text-muted-foreground">{desc}</div>
                        </div>
                        <Select value={selectValue} onValueChange={handleBindingChange}>
                          <SelectTrigger
                            size="sm"
                            aria-label={`${title} 绑定模型`}
                            className="w-full font-mono text-xs"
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
                        {eligibleProviders.length === 0 && (
                          <div className="text-xs text-muted-foreground">
                            {visionOnly
                              ? "请先添加支持视觉（VLM）的供应商并勾选模型"
                              : "请先在上方添加供应商并勾选模型"}
                          </div>
                        )}
                      </div>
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
                  <p className="text-xs text-muted-foreground">
                    使用系统代理（自动跟随 Windows 系统代理设置，关闭后将直连网络）
                  </p>
                </div>
                <Switch
                  id="system-proxy-switch"
                  checked={config.proxy.mode === "system"}
                  aria-label="使用系统代理"
                  onCheckedChange={(checked) =>
                    setConfig({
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
                  initialApiKeyDraft={apiKeyDrafts[providerModal.provider.id] ?? ""}
                  hasStoredKey={
                    configuredKeyIds.includes(providerModal.provider.id) &&
                    !pendingDeletedKeyIds.includes(providerModal.provider.id)
                  }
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
            <div className="max-w-2xl space-y-5">
              <div>
                <h1 className="text-lg font-semibold tracking-tight text-foreground">
                  全局快捷键
                </h1>
                <p className="mt-0.5 text-sm text-muted-foreground">
                  点击右侧按键框后直接按下组合键即可录制（如 Ctrl+Alt+A）。按 Backspace 可清除，保存后立即生效。
                </p>
              </div>
              <Card className="gap-0 py-0">
                {(
                  [
                    ["screenshot", "截图取景 / 复制"],
                    ["silentOcr", "静默截图识别文本（直接复制）"],
                    ["screenshotTranslate", "截图翻译"],
                    ["manualSelection", "手动呼出划词浮条（键盘选词）"],
                    ["restoreAskAi", "恢复上次 AI 对话"],
                  ] as const
                ).map(([key, label], idx) => (
                  <React.Fragment key={key}>
                    {idx > 0 && <Separator />}
                    <div className="flex flex-wrap items-center justify-between gap-3 px-5 py-3.5">
                      <Label htmlFor={`hotkey-${key}`} className="font-normal text-foreground">
                        {label}
                      </Label>
                      <HotkeyRecorder
                        id={`hotkey-${key}`}
                        label={label}
                        value={config.hotkeys[key]}
                        defaultValue={DEFAULT_HOTKEYS[key]}
                        onChange={(nextVal) =>
                          setConfig({
                            ...config,
                            hotkeys: { ...config.hotkeys, [key]: nextVal },
                          })
                        }
                      />
                    </div>
                  </React.Fragment>
                ))}
              </Card>

              {(() => {
                const entries: [string, string][] = [
                  ["截图取景 / 复制", config.hotkeys.screenshot.trim().toLowerCase()],
                  ["静默截图识别文本", config.hotkeys.silentOcr.trim().toLowerCase()],
                  ["截图翻译", config.hotkeys.screenshotTranslate.trim().toLowerCase()],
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
                <div>
                  <h1 className="text-lg font-semibold tracking-tight text-foreground">
                    全局划词与进程黑名单
                  </h1>
                  <p className="mt-0.5 text-sm text-muted-foreground">
                    无焦点悬浮动作条不会抢占当前应用焦点，全屏游戏/演示时自动静音。
                  </p>
                </div>
                <Button
                  type="button"
                  size="sm"
                  variant={selPaused ? "destructive" : "outline"}
                  onClick={() =>
                    invoke<boolean>("set_selection_paused", { paused: !selPaused }).then(
                      setSelPaused
                    )
                  }
                >
                  {selPaused ? "划词已暂停 · 点击恢复" : "监听中 · 点击暂停"}
                </Button>
              </div>

              <Card className="gap-3 px-5 py-4">
                <div className="flex items-center gap-2.5">
                  <Checkbox
                    id="auto-popup-bar"
                    checked={config.selection.autoPopupActionBar}
                    onCheckedChange={(checked) =>
                      setConfig({
                        ...config,
                        selection: {
                          ...config.selection,
                          autoPopupActionBar: checked === true,
                        },
                      })
                    }
                  />
                  <Label htmlFor="auto-popup-bar" className="cursor-pointer font-normal">
                    拖选 / 双击 / 三击释放后自动弹出无焦点悬浮动作条
                  </Label>
                </div>
                <div className="flex items-center gap-2.5">
                  <Checkbox
                    id="merge-pdf-linebreaks"
                    checked={config.selection.mergePdfLinebreaks}
                    onCheckedChange={(checked) =>
                      setConfig({
                        ...config,
                        selection: {
                          ...config.selection,
                          mergePdfLinebreaks: checked === true,
                        },
                      })
                    }
                  />
                  <Label htmlFor="merge-pdf-linebreaks" className="cursor-pointer font-normal">
                    划词复制与翻译时自动合并 PDF / 文档硬换行
                  </Label>
                </div>
              </Card>

              {isAdmin ? (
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

              <div className="grid grid-cols-1 gap-4 @lg:grid-cols-2">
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
                        placeholder="输入进程名（如 notion.exe）按 Enter 添加"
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
                                setConfig({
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

                <Card className="gap-3 py-5">
                  <CardHeader className="px-5">
                    <CardTitle className="text-sm">内置安全黑名单</CardTitle>
                    <CardDescription className="text-xs">
                      自动保护终端命令行（防 SIGINT 误杀）、密码管理器与专业 CAD 绘图软件
                    </CardDescription>
                  </CardHeader>
                  <CardContent className="px-5">
                    <div className="flex max-h-56 flex-wrap gap-1.5 overflow-y-auto">
                      {builtinBlacklist.map((exe) => (
                        <Badge
                          key={exe}
                          variant="secondary"
                          className="font-mono text-[11px] font-normal"
                        >
                          {exe}
                        </Badge>
                      ))}
                    </div>
                  </CardContent>
                </Card>
              </div>
            </div>
          )}

          {/* ===================== SECTION: SCREENSHOT & OCR ===================== */}
          {activeSection === "screenshot" && (
            <div className="max-w-2xl space-y-5">
              <div>
                <h1 className="text-lg font-semibold tracking-tight text-foreground">
                  截图、OCR 与截图翻译
                </h1>
                <p className="mt-0.5 text-sm text-muted-foreground">
                  支持 4K / Mixed DPI / HDR 物理像素取景，本地 RapidOCR 空闲后自动释放内存。
                </p>
              </div>

              <Card className="gap-5 px-5 py-5">
                <div className="space-y-2.5">
                  <Label className="text-sm font-medium">默认文字识别引擎（OCR）</Label>
                  <RadioGroup
                    value={config.screenshot.ocrEngine}
                    onValueChange={(val) =>
                      setConfig({
                        ...config,
                        screenshot: {
                          ...config.screenshot,
                          ocrEngine: val as AppConfig["screenshot"]["ocrEngine"],
                        },
                      })
                    }
                    className="gap-2.5"
                  >
                    <div className="flex items-center gap-2">
                      <RadioGroupItem value="rapid_ocr" id="ocr-rapid" />
                      <Label htmlFor="ocr-rapid" className="cursor-pointer font-normal text-muted-foreground">
                        本地离线 RapidOCR（默认，空闲自动释放）
                      </Label>
                    </div>
                    <div className="flex items-center gap-2">
                      <RadioGroupItem value="vlm" id="ocr-vlm" />
                      <Label htmlFor="ocr-vlm" className="cursor-pointer font-normal text-muted-foreground">
                        在线视觉大模型 VLM OCR（适合公式 / 复杂表格）
                      </Label>
                    </div>
                  </RadioGroup>
                </div>

                <Separator />

                <div className="space-y-2.5">
                  <Label className="text-sm font-medium">截图翻译默认路径</Label>
                  <RadioGroup
                    value={config.screenshot.translateEngine}
                    onValueChange={(val) =>
                      setConfig({
                        ...config,
                        screenshot: {
                          ...config.screenshot,
                          translateEngine: val as AppConfig["screenshot"]["translateEngine"],
                        },
                      })
                    }
                    className="gap-2.5"
                  >
                    <div className="flex items-center gap-2">
                      <RadioGroupItem value="ocr_llm" id="trans-ocr-llm" />
                      <Label htmlFor="trans-ocr-llm" className="cursor-pointer font-normal text-muted-foreground">
                        本地 OCR + 文本大模型翻译（默认，低延迟低成本）
                      </Label>
                    </div>
                    <div className="flex items-center gap-2">
                      <RadioGroupItem value="vlm_direct" id="trans-vlm-direct" />
                      <Label htmlFor="trans-vlm-direct" className="cursor-pointer font-normal text-muted-foreground">
                        在线视觉大模型直译（VLM Direct）
                      </Label>
                    </div>
                  </RadioGroup>
                </div>

                <Separator />

                <div className="flex items-center gap-2.5">
                  <Checkbox
                    id="merge-ocr-paragraphs"
                    checked={config.screenshot.mergeOcrParagraphs}
                    onCheckedChange={(checked) =>
                      setConfig({
                        ...config,
                        screenshot: {
                          ...config.screenshot,
                          mergeOcrParagraphs: checked === true,
                        },
                      })
                    }
                  />
                  <Label htmlFor="merge-ocr-paragraphs" className="cursor-pointer font-normal">
                    OCR 后处理智能合并自然段（英文折行补空格、保留列表与空行）
                  </Label>
                </div>

                <div className="space-y-1.5">
                  <Label htmlFor="ocr-idle-unload" className="text-muted-foreground">
                    本地 OCR Worker 空闲卸载时间（10–600 秒）
                  </Label>
                  <NumericInput
                    id="ocr-idle-unload"
                    value={config.screenshot.ocrIdleUnloadSecs}
                    min={10}
                    max={600}
                    integer
                    onChange={(val) =>
                      setConfig({
                        ...config,
                        screenshot: { ...config.screenshot, ocrIdleUnloadSecs: val },
                      })
                    }
                    className="w-32 font-mono text-sm"
                  />
                </div>
              </Card>
            </div>
          )}

          {/* ===================== SECTION: QUICK PROMPTS ===================== */}
          {activeSection === "prompts" && (
            <div className="max-w-2xl space-y-5">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div>
                  <h1 className="text-lg font-semibold tracking-tight text-foreground">
                    问 AI 快捷预设胶囊
                  </h1>
                  <p className="mt-0.5 text-sm text-muted-foreground">
                    配置展示在「问 AI」输入框上方的常用一键指令，保存后实时同步到对话窗口。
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
                      setConfig({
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
                            setConfig({ ...config, quickPrompts: list });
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
                              setConfig({ ...config, quickPrompts: list });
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
                              setConfig({ ...config, quickPrompts: list });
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
                              setConfig({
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
                          setConfig({ ...config, quickPrompts: list });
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
              <div>
                <h1 className="text-lg font-semibold tracking-tight text-foreground">
                  常规、外观与本地缓存
                </h1>
                <p className="mt-0.5 text-sm text-muted-foreground">
                  配置主题外观、默认翻译语言、开机自启、本地精翻缓存与日志文件。
                </p>
              </div>

              <div className="grid grid-cols-1 gap-4 @lg:grid-cols-2">
                {/* Appearance & Preferences */}
                <Card className="gap-4 py-5">
                  <CardHeader className="px-5">
                    <CardTitle className="text-sm">外观与常规偏好</CardTitle>
                  </CardHeader>
                  <CardContent className="space-y-4 px-5">
                    <div className="space-y-2">
                      <Label className="text-xs text-muted-foreground">界面主题</Label>
                      <Tabs
                        value={config.general.theme || "system"}
                        onValueChange={(mode) => {
                          setConfig({
                            ...config,
                            general: { ...config.general, theme: mode },
                          });
                          applyThemePreference(mode, false);
                        }}
                      >
                        <TabsList className="grid w-full grid-cols-3">
                          <TabsTrigger value="system">
                            <Monitor className="size-3.5" />
                            <span>跟随系统</span>
                          </TabsTrigger>
                          <TabsTrigger value="light">
                            <Sun className="size-3.5" />
                            <span>浅色</span>
                          </TabsTrigger>
                          <TabsTrigger value="dark">
                            <Moon className="size-3.5" />
                            <span>深色</span>
                          </TabsTrigger>
                        </TabsList>
                      </Tabs>
                    </div>

                    <div className="space-y-1.5">
                      <Label htmlFor="default-target-lang" className="text-xs text-muted-foreground">
                        默认翻译目标语言（划词翻译与截图翻译共用）
                      </Label>
                      <Select
                        value={config.screenshot.targetLanguage}
                        onValueChange={(val) =>
                          setConfig({
                            ...config,
                            screenshot: { ...config.screenshot, targetLanguage: val },
                          })
                        }
                      >
                        <SelectTrigger id="default-target-lang" size="sm" className="w-48">
                          <SelectValue />
                        </SelectTrigger>
                        <SelectContent>
                          <SelectItem value="zh-CN">简体中文</SelectItem>
                          <SelectItem value="en">English</SelectItem>
                          <SelectItem value="ja">日本語</SelectItem>
                        </SelectContent>
                      </Select>
                    </div>

                    <div className="space-y-2.5 pt-1">
                      <div className="flex items-center gap-2.5">
                        <Checkbox
                          id="launch-at-startup"
                          checked={config.general.launchAtStartup}
                          onCheckedChange={(checked) =>
                            setConfig({
                              ...config,
                              general: { ...config.general, launchAtStartup: checked === true },
                            })
                          }
                        />
                        <Label htmlFor="launch-at-startup" className="cursor-pointer font-normal">
                          开机自动启动并静默驻留系统托盘
                        </Label>
                      </div>
                      <div className="flex items-center gap-2.5">
                        <Checkbox
                          id="show-toast"
                          checked={config.general.showToast}
                          onCheckedChange={(checked) =>
                            setConfig({
                              ...config,
                              general: { ...config.general, showToast: checked === true },
                            })
                          }
                        />
                        <Label htmlFor="show-toast" className="cursor-pointer font-normal">
                          启用桌面轻量 Toast 反馈（复制 / OCR / 状态提示）
                        </Label>
                      </div>
                    </div>

                    <div className="space-y-1.5">
                      <Label htmlFor="search-url-tpl" className="text-xs text-muted-foreground">
                        搜索 URL 模板（使用 <code className="font-mono">{`{query}`}</code> 占位）
                      </Label>
                      <Input
                        id="search-url-tpl"
                        type="text"
                        value={config.general.searchUrlTemplate}
                        onChange={(e) =>
                          setConfig({
                            ...config,
                            general: { ...config.general, searchUrlTemplate: e.target.value },
                          })
                        }
                        className="font-mono text-xs"
                      />
                    </div>
                  </CardContent>
                </Card>

                {/* Cache & Data / Logs */}
                <Card className="gap-4 py-5">
                  <CardHeader className="px-5">
                    <div className="flex items-center justify-between gap-2">
                      <CardTitle className="inline-flex items-center gap-2 text-sm">
                        <Database className="size-4 text-muted-foreground" />
                        <span>SQLite 精翻本地缓存</span>
                      </CardTitle>
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        onClick={() =>
                          invoke<number>("clear_intensive_cache").then((n) => {
                            showToast(`已清空 ${n} 条精翻缓存`, "success");
                            return invoke<CacheStats>("get_cache_stats").then(setCacheStats);
                          })
                        }
                      >
                        清空缓存
                      </Button>
                    </div>
                    <CardDescription className="text-xs">
                      重复查询相同词汇或句子时直接命中本地缓存（0 Token 秒开）。
                    </CardDescription>
                  </CardHeader>
                  <CardContent className="space-y-4 px-5">
                    {cacheStats && (
                      <div className="rounded-md border border-border bg-muted/40 px-3 py-2 font-mono text-xs text-muted-foreground">
                        已缓存条目：{cacheStats.entryCount} 条 · 数据库大小：
                        {(cacheStats.dbSizeBytes / 1024).toFixed(1)} KB
                      </div>
                    )}

                    <Separator />

                    <div className="space-y-2.5">
                      <h3 className="text-sm font-medium text-foreground">数据目录与运行日志</h3>
                      <div className="flex flex-wrap gap-2">
                        <Button
                          type="button"
                          variant="outline"
                          size="sm"
                          onClick={() =>
                            void invoke("open_data_dir").catch((e) =>
                              showToast(`无法打开目录：${String(e)}`, "error")
                            )
                          }
                        >
                          <FolderOpen className="size-3.5" />
                          <span>打开配置数据目录</span>
                        </Button>
                        <Button
                          type="button"
                          variant="outline"
                          size="sm"
                          onClick={() => void handleLoadLogs()}
                        >
                          <FileText className="size-3.5" />
                          <span>查看运行日志</span>
                        </Button>
                      </div>
                    </div>
                  </CardContent>
                </Card>
              </div>

              {/* Log Viewer Card */}
              {logsOpen && logInfo && (
                <Card className="gap-3 py-4">
                  <CardHeader className="px-5">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="min-w-0">
                        <CardTitle className="text-sm">近期运行日志</CardTitle>
                        <CardDescription className="truncate font-mono text-xs">
                          {logInfo.logPath}
                        </CardDescription>
                      </div>
                      <div className="flex items-center gap-2">
                        <Button
                          type="button"
                          variant="outline"
                          size="sm"
                          onClick={() => void handleLoadLogs()}
                        >
                          刷新
                        </Button>
                        <Button
                          type="button"
                          variant="ghost"
                          size="sm"
                          onClick={() => setLogsOpen(false)}
                        >
                          收起
                        </Button>
                      </div>
                    </div>
                  </CardHeader>
                  <CardContent className="px-5">
                    <pre className="max-h-56 overflow-auto rounded-md border border-border bg-muted/40 p-3 font-mono text-xs leading-relaxed text-muted-foreground">
                      {logInfo.content}
                    </pre>
                  </CardContent>
                </Card>
              )}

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

        {/* Sticky Unsaved-Changes Floating Bar */}
        {isDirty && (
          <div className="absolute bottom-3 left-8 right-8 z-30 flex flex-wrap items-center justify-between gap-3 rounded-lg border border-border bg-background/95 px-4 py-2.5 shadow-lg backdrop-blur-sm">
            <div className="flex items-center gap-2 text-[13px] font-medium text-foreground">
              <span className="size-1.5 rounded-full bg-amber-500" />
              <span>
                有未保存的配置更改
                {hasUnsavedKeyDrafts ? "（含待加密保存的 API Key）" : ""}
              </span>
            </div>
            <div className="flex items-center gap-2">
              <Button type="button" variant="outline" size="sm" onClick={handleDiscardChanges}>
                放弃更改
              </Button>
              <Button
                type="button"
                size="sm"
                disabled={saving}
                onClick={() => void handleSaveConfig()}
              >
                <Save className="size-3.5" />
                <span>{saving ? "保存中..." : "保存配置 (Ctrl+S)"}</span>
              </Button>
            </div>
          </div>
        )}
      </div>

      {/* Close Confirmation AlertDialog when Dirty */}
      <AlertDialog open={closePromptOpen} onOpenChange={setClosePromptOpen}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>是否保存未提交的更改？</AlertDialogTitle>
            <AlertDialogDescription>
              你对设置中心进行了修改尚未保存。直接关闭窗口将丢失这些更改。
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={() => setClosePromptOpen(false)}
            >
              继续编辑
            </Button>
            <Button
              type="button"
              variant="destructive"
              size="sm"
              onClick={() => {
                try {
                  if (savedSnapshot) {
                    const saved = JSON.parse(savedSnapshot) as AppConfig;
                    applyThemePreference(saved.general.theme, true);
                  }
                } catch {
                  // ignore
                }
                setClosePromptOpen(false);
                isDirtyRef.current = false;
                void getCurrentWindow().destroy();
              }}
            >
              放弃并关闭
            </Button>
            <Button
              type="button"
              size="sm"
              disabled={saving}
              onClick={() => {
                void handleSaveConfig().then((ok) => {
                  if (ok) {
                    setClosePromptOpen(false);
                    isDirtyRef.current = false;
                    void getCurrentWindow().destroy();
                  }
                });
              }}
            >
              {saving ? "保存中..." : "保存并关闭"}
            </Button>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>

      <Toast toast={toast} />
    </div>
  );
};
