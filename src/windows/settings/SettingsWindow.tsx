import React, { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  Activity,
  ArrowDown,
  ArrowUp,
  Bot,
  Camera,
  CheckCircle2,
  Database,
  KeyRound,
  Keyboard,
  MousePointerClick,
  Plus,
  Save,
  ShieldAlert,
  Sparkles,
  Trash2,
} from "lucide-react";
import { Toast } from "../../components/Toast";
import type {
  AppConfig,
  CacheStats,
  ConnectionTestResult,
  DisplayInfo,
  HotkeyConflict,
  ProcessMemoryStats,
  ProviderConfig,
  ProxyMode,
  SaveConfigResult,
  SelectionEvent,
  SelectionTrace,
} from "../../types";

type SectionId = "providers" | "hotkeys" | "selection" | "screenshot" | "prompts" | "general";

const SECTIONS: { id: SectionId; label: string; icon: React.ReactNode }[] = [
  { id: "providers", label: "AI 供应商与模型", icon: <Bot className="h-4 w-4" /> },
  { id: "hotkeys", label: "全局快捷键", icon: <Keyboard className="h-4 w-4" /> },
  { id: "selection", label: "划词与黑名单", icon: <MousePointerClick className="h-4 w-4" /> },
  { id: "screenshot", label: "截图与 OCR", icon: <Camera className="h-4 w-4" /> },
  { id: "prompts", label: "问 AI 预设", icon: <Sparkles className="h-4 w-4" /> },
  { id: "general", label: "常规、缓存与诊断", icon: <Activity className="h-4 w-4" /> },
];

export const SettingsWindow: React.FC = () => {
  const initialSection = (new URLSearchParams(window.location.search).get("section") ||
    "providers") as SectionId;

  const [activeSection, setActiveSection] = useState<SectionId>(initialSection);
  const [config, setConfig] = useState<AppConfig | null>(null);
  const [configuredKeyIds, setConfiguredKeyIds] = useState<string[]>([]);
  const [selectedProviderId, setSelectedProviderId] = useState<string>("deepseek");
  const [apiKeyDraft, setApiKeyDraft] = useState("");
  const [testVision, setTestVision] = useState(false);
  const [testingConn, setTestingConn] = useState(false);
  const [testResult, setTestResult] = useState<ConnectionTestResult | null>(null);
  const [testError, setTestError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [hotkeyConflicts, setHotkeyConflicts] = useState<HotkeyConflict[]>([]);

  const [newBlacklistApp, setNewBlacklistApp] = useState("");
  const [recentApps, setRecentApps] = useState<string[]>([]);
  const [builtinBlacklist, setBuiltinBlacklist] = useState<string[]>([]);
  const [cacheStats, setCacheStats] = useState<CacheStats | null>(null);

  const [displays, setDisplays] = useState<DisplayInfo[]>([]);
  const [memory, setMemory] = useState<ProcessMemoryStats | null>(null);
  const [selPaused, setSelPaused] = useState(false);
  const [selections, setSelections] = useState<SelectionEvent[]>([]);
  const [selectionTraces, setSelectionTraces] = useState<SelectionTrace[]>([]);
  const [toast, setToast] = useState<string | null>(null);

  const showToast = useCallback((msg: string) => {
    setToast(msg);
    window.setTimeout(() => setToast(null), 3200);
  }, []);

  const loadAll = useCallback(async () => {
    try {
      const [cfg, keyIds, disp, mem, paused, stats, recent, builtin, traces] = await Promise.all([
        invoke<AppConfig>("get_app_config"),
        invoke<string[]>("get_configured_api_key_ids"),
        invoke<DisplayInfo[]>("get_displays"),
        invoke<ProcessMemoryStats>("get_memory_stats"),
        invoke<boolean>("get_selection_paused"),
        invoke<CacheStats>("get_cache_stats"),
        invoke<string[]>("get_recent_source_apps"),
        invoke<string[]>("get_builtin_blacklist"),
        invoke<SelectionTrace[]>("get_selection_traces"),
      ]);
      setConfig(cfg);
      setConfiguredKeyIds(keyIds);
      setDisplays(disp);
      setMemory(mem);
      setSelPaused(paused);
      setCacheStats(stats);
      setRecentApps(recent);
      setBuiltinBlacklist(builtin);
      setSelectionTraces(traces);
    } catch (e) {
      showToast(`加载配置失败: ${String(e)}`);
    }
  }, [showToast]);

  useEffect(() => {
    void loadAll();
    const timer = window.setInterval(() => {
      invoke<ProcessMemoryStats>("get_memory_stats").then(setMemory).catch(() => {});
      invoke<string[]>("get_recent_source_apps").then(setRecentApps).catch(() => {});
    }, 3000);

    const unlistenSel = listen<SelectionEvent>("selection-detected", (ev) => {
      setSelections((prev) => [ev.payload, ...prev].slice(0, 8));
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

    return () => {
      window.clearInterval(timer);
      void unlistenSel.then((fn) => fn());
      void unlistenTrace.then((fn) => fn());
      void unlistenToast.then((fn) => fn());
      void unlistenNav.then((fn) => fn());
    };
  }, [loadAll, showToast]);

  const handleSaveConfig = async (nextConfig?: AppConfig) => {
    const target = nextConfig ?? config;
    if (!target) return;
    setSaving(true);
    try {
      const res = await invoke<SaveConfigResult>("save_app_config", { config: target });
      setConfig(res.config);
      setHotkeyConflicts(res.hotkeyConflicts);
      if (res.hotkeyConflicts.length > 0) {
        showToast("配置已保存，但存在快捷键冲突，请检查提示");
      } else {
        showToast("配置已保存并生效");
      }
    } catch (e) {
      showToast(`保存失败: ${String(e)}`);
    } finally {
      setSaving(false);
    }
  };

  const selectedProvider: ProviderConfig | undefined = config?.providers.find(
    (p) => p.id === selectedProviderId
  );

  const updateProvider = (id: string, patch: Partial<ProviderConfig>) => {
    if (!config) return;
    setConfig({
      ...config,
      providers: config.providers.map((p) => (p.id === id ? { ...p, ...patch } : p)),
    });
  };

  const handleSaveApiKey = async () => {
    if (!selectedProvider || !apiKeyDraft.trim()) return;
    try {
      await invoke("set_provider_api_key", {
        providerId: selectedProvider.id,
        apiKey: apiKeyDraft.trim(),
      });
      setApiKeyDraft("");
      const ids = await invoke<string[]>("get_configured_api_key_ids");
      setConfiguredKeyIds(ids);
      showToast(`已通过 Windows DPAPI 加密保存「${selectedProvider.name}」API Key`);
    } catch (e) {
      showToast(`保存密钥失败: ${String(e)}`);
    }
  };

  const handleDeleteApiKey = async () => {
    if (!selectedProvider) return;
    try {
      await invoke("delete_provider_api_key", { providerId: selectedProvider.id });
      const ids = await invoke<string[]>("get_configured_api_key_ids");
      setConfiguredKeyIds(ids);
      showToast(`已清除「${selectedProvider.name}」API Key`);
    } catch (e) {
      showToast(`清除密钥失败: ${String(e)}`);
    }
  };

  const handleTestConnection = async () => {
    if (!config || !selectedProvider) return;
    setTestingConn(true);
    setTestResult(null);
    setTestError(null);
    try {
      await invoke<SaveConfigResult>("save_app_config", { config });
      const model = selectedProvider.models[0] || "gpt-4o-mini";
      const res = await invoke<ConnectionTestResult>("test_provider_connection", {
        providerId: selectedProvider.id,
        apiKeyOverride: apiKeyDraft.trim() ? apiKeyDraft.trim() : null,
        model,
        testVision,
      });
      setTestResult(res);
    } catch (e) {
      const msg =
        typeof e === "object" && e !== null && "message" in e
          ? String((e as { message: unknown }).message)
          : String(e);
      setTestError(msg);
    } finally {
      setTestingConn(false);
    }
  };

  const handleAddCustomProvider = () => {
    if (!config) return;
    const id = `custom-${Date.now().toString(36)}`;
    const nextProvider: ProviderConfig = {
      id,
      name: "自定义供应商",
      baseUrl: "https://api.example.com/v1",
      models: ["gpt-4o-mini"],
      requiresApiKey: true,
      supportsVision: false,
      enabled: true,
      isBuiltin: false,
      keyRef: id,
    };
    setConfig({ ...config, providers: [...config.providers, nextProvider] });
    setSelectedProviderId(id);
    setTestResult(null);
    setTestError(null);
  };

  const handleDeleteCustomProvider = (id: string) => {
    if (!config) return;
    const remaining = config.providers.filter((p) => p.id !== id);
    setConfig({ ...config, providers: remaining });
    if (remaining.length > 0) setSelectedProviderId(remaining[0].id);
  };

  const formatMb = (bytes: number) => (bytes / (1024 * 1024)).toFixed(1);

  if (!config) {
    return (
      <div className="flex h-screen w-screen items-center justify-center bg-zinc-950 text-xs text-zinc-400">
        正在加载 Snaplex 配置...
      </div>
    );
  }

  return (
    <div className="flex h-screen w-screen bg-zinc-950 text-zinc-100">
      {/* Sidebar */}
      <aside className="flex w-56 flex-col border-r border-zinc-800 bg-zinc-900/60 p-3">
        <div className="mb-4 px-2">
          <div className="text-base font-semibold tracking-tight text-white">Snaplex</div>
          <div className="text-[11px] text-zinc-400">截图 · 划词 · 英语精翻</div>
        </div>

        <nav className="flex-1 space-y-1">
          {SECTIONS.map((s) => {
            const active = activeSection === s.id;
            return (
              <button
                key={s.id}
                type="button"
                onClick={() => setActiveSection(s.id)}
                className={`flex w-full items-center gap-2.5 rounded-lg px-3 py-2 text-left text-xs transition ${
                  active
                    ? "bg-sky-600/20 font-medium text-sky-300 border border-sky-700/50"
                    : "text-zinc-300 hover:bg-zinc-800/70 hover:text-white"
                }`}
              >
                {s.icon}
                <span>{s.label}</span>
              </button>
            );
          })}
        </nav>

        <div className="mt-3 space-y-2 border-t border-zinc-800 pt-3 text-[11px] text-zinc-400">
          {memory && (
            <div className="rounded bg-zinc-950/70 px-2.5 py-1.5 font-mono">
              WS {formatMb(memory.workingSetBytes)} MB
            </div>
          )}
          <button
            type="button"
            disabled={saving}
            onClick={() => void handleSaveConfig()}
            className="flex w-full items-center justify-center gap-1.5 rounded-lg bg-sky-600 px-3 py-2 text-xs font-medium text-white hover:bg-sky-500 disabled:opacity-50"
          >
            <Save className="h-3.5 w-3.5" />
            <span>{saving ? "保存中..." : "保存配置"}</span>
          </button>
        </div>
      </aside>

      {/* Main Content */}
      <main className="flex-1 overflow-y-auto p-6">
        {activeSection === "providers" && (
          <div className="space-y-6">
            <div className="flex items-center justify-between">
              <div>
                <h1 className="text-lg font-semibold text-white">BYOK AI 供应商与功能绑定</h1>
                <p className="mt-0.5 text-xs text-zinc-400">
                  API Key 仅使用 Windows DPAPI 加密存放在本机，绝不以明文写入配置文件。
                </p>
              </div>
              <button
                type="button"
                onClick={handleAddCustomProvider}
                className="inline-flex items-center gap-1 rounded-md border border-zinc-700 bg-zinc-800 px-3 py-1.5 text-xs hover:bg-zinc-700"
              >
                <Plus className="h-3.5 w-3.5" />
                <span>添加自定义供应商</span>
              </button>
            </div>

            <div className="grid grid-cols-1 gap-4 lg:grid-cols-3">
              {/* Provider list */}
              <div className="space-y-1.5 rounded-xl border border-zinc-800 bg-zinc-900/50 p-3">
                {config.providers.map((p) => {
                  const active = p.id === selectedProviderId;
                  const hasKey = configuredKeyIds.includes(p.id);
                  return (
                    <button
                      key={p.id}
                      type="button"
                      onClick={() => {
                        setSelectedProviderId(p.id);
                        setApiKeyDraft("");
                        setTestResult(null);
                        setTestError(null);
                      }}
                      className={`flex w-full items-center justify-between rounded-lg px-3 py-2 text-left text-xs ${
                        active
                          ? "border border-sky-700/60 bg-sky-950/40 text-white"
                          : "border border-transparent hover:bg-zinc-800/70 text-zinc-300"
                      }`}
                    >
                      <div className="min-w-0">
                        <div className="truncate font-medium">{p.name}</div>
                        <div className="truncate font-mono text-[10px] text-zinc-500">
                          {p.baseUrl}
                        </div>
                      </div>
                      <span
                        className={`ml-2 shrink-0 rounded px-1.5 py-0.5 text-[10px] ${
                          !p.requiresApiKey || hasKey
                            ? "bg-emerald-950/70 text-emerald-300"
                            : "bg-zinc-800 text-zinc-400"
                        }`}
                      >
                        {!p.requiresApiKey ? "免Key" : hasKey ? "已配置" : "未设Key"}
                      </span>
                    </button>
                  );
                })}
              </div>

              {/* Selected provider details */}
              {selectedProvider && (
                <div className="space-y-4 rounded-xl border border-zinc-800 bg-zinc-900/50 p-4 lg:col-span-2">
                  <div className="flex items-center justify-between">
                    <div className="flex items-center gap-2">
                      <input
                        type="text"
                        value={selectedProvider.name}
                        onChange={(e) =>
                          updateProvider(selectedProvider.id, { name: e.target.value })
                        }
                        className="rounded border border-zinc-700 bg-zinc-950 px-2.5 py-1 text-sm font-semibold text-white"
                      />
                      <label className="flex items-center gap-1.5 text-xs text-zinc-300">
                        <input
                          type="checkbox"
                          checked={selectedProvider.enabled}
                          onChange={(e) =>
                            updateProvider(selectedProvider.id, { enabled: e.target.checked })
                          }
                        />
                        <span>启用</span>
                      </label>
                    </div>
                    {!selectedProvider.isBuiltin && (
                      <button
                        type="button"
                        onClick={() => handleDeleteCustomProvider(selectedProvider.id)}
                        className="inline-flex items-center gap-1 rounded px-2 py-1 text-xs text-red-300 hover:bg-red-950/50"
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                        <span>删除</span>
                      </button>
                    )}
                  </div>

                  <div className="space-y-3 text-xs">
                    <div>
                      <label className="mb-1 block text-zinc-400">Base URL (OpenAI 兼容)</label>
                      <input
                        type="text"
                        value={selectedProvider.baseUrl}
                        onChange={(e) =>
                          updateProvider(selectedProvider.id, { baseUrl: e.target.value })
                        }
                        className="w-full rounded-md border border-zinc-700 bg-zinc-950 px-3 py-1.5 font-mono text-zinc-100"
                      />
                    </div>

                    <div>
                      <label className="mb-1 block text-zinc-400">
                        模型列表（逗号分隔，首项将作为测试默认模型）
                      </label>
                      <input
                        type="text"
                        value={selectedProvider.models.join(", ")}
                        onChange={(e) =>
                          updateProvider(selectedProvider.id, {
                            models: e.target.value
                              .split(",")
                              .map((s) => s.trim())
                              .filter(Boolean),
                          })
                        }
                        className="w-full rounded-md border border-zinc-700 bg-zinc-950 px-3 py-1.5 font-mono text-zinc-100"
                      />
                    </div>

                    <div className="flex flex-wrap gap-4">
                      <label className="flex items-center gap-1.5 text-zinc-300">
                        <input
                          type="checkbox"
                          checked={selectedProvider.supportsVision}
                          onChange={(e) =>
                            updateProvider(selectedProvider.id, {
                              supportsVision: e.target.checked,
                            })
                          }
                        />
                        <span>支持多模态视觉（VLM）</span>
                      </label>
                      <label className="flex items-center gap-1.5 text-zinc-300">
                        <input
                          type="checkbox"
                          checked={selectedProvider.requiresApiKey}
                          onChange={(e) =>
                            updateProvider(selectedProvider.id, {
                              requiresApiKey: e.target.checked,
                            })
                          }
                        />
                        <span>需要 API Key</span>
                      </label>
                    </div>

                    {/* DPAPI Secret Input */}
                    <div className="rounded-lg border border-zinc-800 bg-zinc-950/70 p-3">
                      <div className="mb-2 flex items-center justify-between">
                        <span className="inline-flex items-center gap-1.5 font-medium text-zinc-200">
                          <KeyRound className="h-3.5 w-3.5 text-sky-400" />
                          <span>API Key（DPAPI 加密存储）</span>
                        </span>
                        {configuredKeyIds.includes(selectedProvider.id) && (
                          <span className="inline-flex items-center gap-1 text-[11px] text-emerald-400">
                            <CheckCircle2 className="h-3 w-3" />
                            <span>已在本机安全保管</span>
                          </span>
                        )}
                      </div>
                      <div className="flex gap-2">
                        <input
                          type="password"
                          value={apiKeyDraft}
                          onChange={(e) => setApiKeyDraft(e.target.value)}
                          placeholder={
                            configuredKeyIds.includes(selectedProvider.id)
                              ? "已配置密钥，输入新密钥可覆盖..."
                              : "输入 sk-..."
                          }
                          className="flex-1 rounded-md border border-zinc-700 bg-zinc-900 px-3 py-1.5 font-mono text-zinc-100"
                        />
                        <button
                          type="button"
                          disabled={!apiKeyDraft.trim()}
                          onClick={() => void handleSaveApiKey()}
                          className="rounded-md bg-emerald-600 px-3 py-1.5 font-medium text-white hover:bg-emerald-500 disabled:opacity-40"
                        >
                          保存密钥
                        </button>
                        {configuredKeyIds.includes(selectedProvider.id) && (
                          <button
                            type="button"
                            onClick={() => void handleDeleteApiKey()}
                            className="rounded-md border border-zinc-700 bg-zinc-800 px-2.5 py-1.5 text-zinc-300 hover:bg-zinc-700"
                          >
                            清除
                          </button>
                        )}
                      </div>
                    </div>

                    {/* Test Connection */}
                    <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
                      <label className="flex items-center gap-1.5 text-zinc-300">
                        <input
                          type="checkbox"
                          checked={testVision}
                          onChange={(e) => setTestVision(e.target.checked)}
                        />
                        <span>同时测试多模态视觉能力</span>
                      </label>
                      <button
                        type="button"
                        disabled={testingConn}
                        onClick={() => void handleTestConnection()}
                        className="rounded-md border border-sky-700 bg-sky-950/60 px-3.5 py-1.5 font-medium text-sky-200 hover:bg-sky-900/60 disabled:opacity-50"
                      >
                        {testingConn ? "正在测试..." : "测试连接"}
                      </button>
                    </div>

                    {testResult && (
                      <div className="rounded-lg border border-emerald-800/60 bg-emerald-950/30 p-2.5 text-emerald-200">
                        连接成功 · 延迟 {testResult.latencyMs} ms · 回复：
                        <code className="ml-1 text-white">{testResult.replyPreview}</code>
                        {testResult.visionTested && (
                          <div className="mt-1 text-[11px]">
                            视觉测试：{testResult.visionOk ? "通过" : "未通过"}（
                            {testResult.visionNote}）
                          </div>
                        )}
                      </div>
                    )}
                    {testError && (
                      <div className="rounded-lg border border-red-800/60 bg-red-950/30 p-2.5 text-red-200">
                        测试失败：{testError}
                      </div>
                    )}
                  </div>
                </div>
              )}
            </div>

            {/* Feature Bindings */}
            <section className="rounded-xl border border-zinc-800 bg-zinc-900/50 p-4">
              <h2 className="mb-3 text-sm font-semibold text-sky-300">分功能模型独立绑定</h2>
              <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
                {(
                  [
                    ["translate", "快速翻译 / 截图文字翻译"],
                    ["intensive", "英语精翻（词/短语/句）"],
                    ["askAi", "问 AI 多轮对话"],
                    ["vlm", "视觉大模型（VLM OCR / 直译）"],
                  ] as const
                ).map(([slot, label]) => {
                  const binding = config.bindings[slot];
                  const prov = config.providers.find((p) => p.id === binding.providerId);
                  return (
                    <div
                      key={slot}
                      className="space-y-2 rounded-lg border border-zinc-800 bg-zinc-950/70 p-3 text-xs"
                    >
                      <div className="font-medium text-zinc-200">{label}</div>
                      <div className="grid grid-cols-2 gap-2">
                        <select
                          value={binding.providerId}
                          onChange={(e) => {
                            const nextProv = config.providers.find(
                              (p) => p.id === e.target.value
                            );
                            setConfig({
                              ...config,
                              bindings: {
                                ...config.bindings,
                                [slot]: {
                                  ...binding,
                                  providerId: e.target.value,
                                  model: nextProv?.models[0] || binding.model,
                                },
                              },
                            });
                          }}
                          className="rounded border border-zinc-700 bg-zinc-900 px-2 py-1.5 text-zinc-100"
                        >
                          {config.providers.map((p) => (
                            <option key={p.id} value={p.id}>
                              {p.name}
                            </option>
                          ))}
                        </select>
                        <input
                          type="text"
                          list={`models-${slot}`}
                          value={binding.model}
                          onChange={(e) =>
                            setConfig({
                              ...config,
                              bindings: {
                                ...config.bindings,
                                [slot]: { ...binding, model: e.target.value },
                              },
                            })
                          }
                          className="rounded border border-zinc-700 bg-zinc-900 px-2 py-1.5 font-mono text-zinc-100"
                        />
                        <datalist id={`models-${slot}`}>
                          {(prov?.models || []).map((m) => (
                            <option key={m} value={m} />
                          ))}
                        </datalist>
                      </div>
                      <div className="grid grid-cols-2 gap-2 text-[11px] text-zinc-400">
                        <label className="flex items-center justify-between gap-2">
                          <span>Temp</span>
                          <input
                            type="number"
                            step="0.1"
                            min="0"
                            max="2"
                            value={binding.temperature}
                            onChange={(e) =>
                              setConfig({
                                ...config,
                                bindings: {
                                  ...config.bindings,
                                  [slot]: {
                                    ...binding,
                                    temperature: parseFloat(e.target.value) || 0,
                                  },
                                },
                              })
                            }
                            className="w-20 rounded border border-zinc-700 bg-zinc-900 px-2 py-1 font-mono text-zinc-100"
                          />
                        </label>
                        <label className="flex items-center justify-between gap-2">
                          <span>MaxTokens</span>
                          <input
                            type="number"
                            step="256"
                            min="128"
                            max="32768"
                            value={binding.maxTokens}
                            onChange={(e) =>
                              setConfig({
                                ...config,
                                bindings: {
                                  ...config.bindings,
                                  [slot]: {
                                    ...binding,
                                    maxTokens: parseInt(e.target.value, 10) || 2048,
                                  },
                                },
                              })
                            }
                            className="w-24 rounded border border-zinc-700 bg-zinc-900 px-2 py-1 font-mono text-zinc-100"
                          />
                        </label>
                      </div>
                    </div>
                  );
                })}
              </div>
            </section>

            {/* Proxy */}
            <section className="rounded-xl border border-zinc-800 bg-zinc-900/50 p-4 text-xs">
              <h2 className="mb-2 text-sm font-semibold text-sky-300">网络代理</h2>
              <div className="flex flex-wrap items-center gap-4">
                {(
                  [
                    ["system", "跟随系统代理"],
                    ["custom", "自定义 HTTP / SOCKS5 代理"],
                    ["none", "直连（禁用代理）"],
                  ] as [ProxyMode, string][]
                ).map(([mode, label]) => (
                  <label key={mode} className="flex items-center gap-1.5 text-zinc-200">
                    <input
                      type="radio"
                      name="proxy-mode"
                      checked={config.proxy.mode === mode}
                      onChange={() =>
                        setConfig({ ...config, proxy: { ...config.proxy, mode } })
                      }
                    />
                    <span>{label}</span>
                  </label>
                ))}
              </div>
              {config.proxy.mode === "custom" && (
                <input
                  type="text"
                  value={config.proxy.url}
                  onChange={(e) =>
                    setConfig({ ...config, proxy: { ...config.proxy, url: e.target.value } })
                  }
                  placeholder="http://127.0.0.1:7890 或 socks5h://127.0.0.1:1080"
                  className="mt-3 w-full max-w-md rounded-md border border-zinc-700 bg-zinc-950 px-3 py-1.5 font-mono text-zinc-100"
                />
              )}
            </section>
          </div>
        )}

        {activeSection === "hotkeys" && (
          <div className="max-w-xl space-y-4 text-xs">
            <h1 className="text-lg font-semibold text-white">全局快捷键</h1>
            <p className="text-zinc-400">
              使用标准组合键格式（如 <code className="text-zinc-200">Ctrl+Alt+A</code>），保存后立即重新注册并检测冲突。
            </p>
            <div className="space-y-3 rounded-xl border border-zinc-800 bg-zinc-900/50 p-4">
              {(
                [
                  ["screenshot", "截图取景 / 复制"],
                  ["silentOcr", "静默截图识别文本 (直接复制)"],
                  ["screenshotTranslate", "截图翻译"],
                  ["manualSelection", "手动呼出划词浮条 (键盘选词)"],
                  ["restoreAskAi", "恢复上次 AI 对话"],
                ] as const
              ).map(([key, label]) => (
                <div key={key} className="flex items-center justify-between gap-4">
                  <span className="text-zinc-200">{label}</span>
                  <input
                    type="text"
                    value={config.hotkeys[key]}
                    onChange={(e) =>
                      setConfig({
                        ...config,
                        hotkeys: { ...config.hotkeys, [key]: e.target.value },
                      })
                    }
                    className="w-48 rounded-md border border-zinc-700 bg-zinc-950 px-3 py-1.5 font-mono text-zinc-100"
                  />
                </div>
              ))}
            </div>
            {hotkeyConflicts.length > 0 && (
              <div className="rounded-xl border border-amber-700/60 bg-amber-950/30 p-3 text-amber-200">
                <div className="font-medium">检测到快捷键冲突：</div>
                <ul className="mt-1 list-disc pl-5">
                  {hotkeyConflicts.map((c, i) => (
                    <li key={i}>
                      {c.name} ({c.shortcut}): {c.error}
                    </li>
                  ))}
                </ul>
              </div>
            )}
          </div>
        )}

        {activeSection === "selection" && (
          <div className="space-y-5 text-xs">
            <div className="flex items-center justify-between">
              <h1 className="text-lg font-semibold text-white">全局划词与进程黑名单</h1>
              <button
                type="button"
                onClick={() =>
                  invoke<boolean>("set_selection_paused", { paused: !selPaused }).then(
                    setSelPaused
                  )
                }
                className={`rounded-md px-3 py-1.5 font-medium ${
                  selPaused
                    ? "bg-amber-600 text-white hover:bg-amber-500"
                    : "border border-zinc-700 bg-zinc-800 text-zinc-200 hover:bg-zinc-700"
                }`}
              >
                {selPaused ? "划词已暂停 · 点击恢复" : "监听中 · 点击暂停"}
              </button>
            </div>

            <div className="space-y-3 rounded-xl border border-zinc-800 bg-zinc-900/50 p-4">
              <label className="flex items-center gap-2 text-zinc-200">
                <input
                  type="checkbox"
                  checked={config.selection.autoPopupActionBar}
                  onChange={(e) =>
                    setConfig({
                      ...config,
                      selection: {
                        ...config.selection,
                        autoPopupActionBar: e.target.checked,
                      },
                    })
                  }
                />
                <span>拖选 / 双击 / 三击释放后自动弹出无焦点悬浮动作条</span>
              </label>
              <label className="flex items-center gap-2 text-zinc-200">
                <input
                  type="checkbox"
                  checked={config.selection.mergePdfLinebreaks}
                  onChange={(e) =>
                    setConfig({
                      ...config,
                      selection: {
                        ...config.selection,
                        mergePdfLinebreaks: e.target.checked,
                      },
                    })
                  }
                />
                <span>划词复制与翻译时自动合并 PDF / 文档硬换行</span>
              </label>
            </div>

            <div className="rounded-xl border border-amber-800/50 bg-amber-950/20 p-3.5 text-amber-200/90">
              <div className="flex items-center gap-1.5 font-medium text-amber-300">
                <ShieldAlert className="h-4 w-4" />
                <span>Windows UIPI 权限提示</span>
              </div>
              <p className="mt-1">
                受 Windows UIPI 隔离限制，普通权限运行的 Snaplex 无法读取以「管理员身份」运行的窗口中的划词内容。如需对管理员进程取词，请右键以管理员身份启动 Snaplex。
              </p>
            </div>

            <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
              <div className="rounded-xl border border-zinc-800 bg-zinc-900/50 p-4">
                <h2 className="mb-2 text-sm font-semibold text-sky-300">自定义进程黑名单</h2>
                <div className="flex gap-2">
                  <input
                    type="text"
                    value={newBlacklistApp}
                    onChange={(e) => setNewBlacklistApp(e.target.value)}
                    placeholder="例如 notion.exe"
                    className="flex-1 rounded border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 font-mono text-zinc-100"
                  />
                  <button
                    type="button"
                    onClick={() => {
                      const trimmed = newBlacklistApp.trim();
                      if (!trimmed) return;
                      if (!config.selection.customBlacklist.includes(trimmed)) {
                        setConfig({
                          ...config,
                          selection: {
                            ...config.selection,
                            customBlacklist: [...config.selection.customBlacklist, trimmed],
                          },
                        });
                      }
                      setNewBlacklistApp("");
                    }}
                    className="rounded bg-sky-600 px-3 py-1.5 font-medium text-white hover:bg-sky-500"
                  >
                    添加
                  </button>
                </div>

                {recentApps.length > 0 && (
                  <div className="mt-3">
                    <div className="mb-1 text-[11px] text-zinc-400">最近划词应用（点击拉黑）：</div>
                    <div className="flex flex-wrap gap-1.5">
                      {recentApps.map((exe) => (
                        <button
                          key={exe}
                          type="button"
                          onClick={() => {
                            if (!config.selection.customBlacklist.includes(exe)) {
                              setConfig({
                                ...config,
                                selection: {
                                  ...config.selection,
                                  customBlacklist: [...config.selection.customBlacklist, exe],
                                },
                              });
                            }
                          }}
                          className="rounded border border-zinc-700 bg-zinc-800 px-2 py-0.5 font-mono text-[11px] text-zinc-300 hover:border-amber-500"
                        >
                          + {exe}
                        </button>
                      ))}
                    </div>
                  </div>
                )}

                <div className="mt-3 space-y-1">
                  {config.selection.customBlacklist.length === 0 ? (
                    <div className="text-zinc-500">暂无自定义黑名单进程</div>
                  ) : (
                    config.selection.customBlacklist.map((exe) => (
                      <div
                        key={exe}
                        className="flex items-center justify-between rounded border border-zinc-800 bg-zinc-950/70 px-2.5 py-1 font-mono"
                      >
                        <span>{exe}</span>
                        <button
                          type="button"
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
                          className="text-zinc-400 hover:text-red-300"
                        >
                          移除
                        </button>
                      </div>
                    ))
                  )}
                </div>
              </div>

              <div className="rounded-xl border border-zinc-800 bg-zinc-900/50 p-4">
                <h2 className="mb-2 text-sm font-semibold text-sky-300">
                  内置安全黑名单（终端 / 密码管理器 / CAD）
                </h2>
                <div className="flex max-h-56 flex-wrap gap-1.5 overflow-y-auto">
                  {builtinBlacklist.map((exe) => (
                    <span
                      key={exe}
                      className="rounded border border-zinc-800 bg-zinc-950/70 px-2 py-0.5 font-mono text-[11px] text-zinc-400"
                    >
                      {exe}
                    </span>
                  ))}
                </div>
              </div>
            </div>
          </div>
        )}

        {activeSection === "screenshot" && (
          <div className="max-w-2xl space-y-4 text-xs">
            <h1 className="text-lg font-semibold text-white">截图、OCR 与截图翻译</h1>
            <div className="space-y-4 rounded-xl border border-zinc-800 bg-zinc-900/50 p-4">
              <div>
                <div className="mb-1.5 font-medium text-zinc-200">默认文字识别引擎（OCR）</div>
                <div className="flex gap-4">
                  <label className="flex items-center gap-1.5">
                    <input
                      type="radio"
                      name="ocr-engine"
                      checked={config.screenshot.ocrEngine === "rapid_ocr"}
                      onChange={() =>
                        setConfig({
                          ...config,
                          screenshot: { ...config.screenshot, ocrEngine: "rapid_ocr" },
                        })
                      }
                    />
                    <span>本地离线 RapidOCR（默认，60s 空闲释放）</span>
                  </label>
                  <label className="flex items-center gap-1.5">
                    <input
                      type="radio"
                      name="ocr-engine"
                      checked={config.screenshot.ocrEngine === "vlm"}
                      onChange={() =>
                        setConfig({
                          ...config,
                          screenshot: { ...config.screenshot, ocrEngine: "vlm" },
                        })
                      }
                    />
                    <span>在线视觉大模型 VLM OCR（适合公式/复杂表格）</span>
                  </label>
                </div>
              </div>

              <div>
                <div className="mb-1.5 font-medium text-zinc-200">截图翻译默认路径</div>
                <div className="flex gap-4">
                  <label className="flex items-center gap-1.5">
                    <input
                      type="radio"
                      name="shot-translate-engine"
                      checked={config.screenshot.translateEngine === "ocr_llm"}
                      onChange={() =>
                        setConfig({
                          ...config,
                          screenshot: { ...config.screenshot, translateEngine: "ocr_llm" },
                        })
                      }
                    />
                    <span>本地 OCR + 文本大模型翻译（默认，低延迟低 Token）</span>
                  </label>
                  <label className="flex items-center gap-1.5">
                    <input
                      type="radio"
                      name="shot-translate-engine"
                      checked={config.screenshot.translateEngine === "vlm_direct"}
                      onChange={() =>
                        setConfig({
                          ...config,
                          screenshot: { ...config.screenshot, translateEngine: "vlm_direct" },
                        })
                      }
                    />
                    <span>在线视觉大模型直译（VLM Direct）</span>
                  </label>
                </div>
              </div>

              <label className="flex items-center gap-2 text-zinc-200">
                <input
                  type="checkbox"
                  checked={config.screenshot.mergeOcrParagraphs}
                  onChange={(e) =>
                    setConfig({
                      ...config,
                      screenshot: {
                        ...config.screenshot,
                        mergeOcrParagraphs: e.target.checked,
                      },
                    })
                  }
                />
                <span>OCR 后处理智能合并自然段（英文折行加空格、保留列表与空行）</span>
              </label>

              <div className="grid grid-cols-2 gap-4">
                <label className="block">
                  <span className="mb-1 block text-zinc-400">OCR 空闲卸载时间（秒）</span>
                  <input
                    type="number"
                    min={10}
                    max={600}
                    value={config.screenshot.ocrIdleUnloadSecs}
                    onChange={(e) =>
                      setConfig({
                        ...config,
                        screenshot: {
                          ...config.screenshot,
                          ocrIdleUnloadSecs: parseInt(e.target.value, 10) || 60,
                        },
                      })
                    }
                    className="w-32 rounded border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 font-mono text-zinc-100"
                  />
                </label>

                <label className="block">
                  <span className="mb-1 block text-zinc-400">默认翻译目标语言</span>
                  <select
                    value={config.screenshot.targetLanguage}
                    onChange={(e) =>
                      setConfig({
                        ...config,
                        screenshot: {
                          ...config.screenshot,
                          targetLanguage: e.target.value,
                        },
                      })
                    }
                    className="w-40 rounded border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 text-zinc-100"
                  >
                    <option value="zh-CN">简体中文</option>
                    <option value="en">English</option>
                    <option value="ja">日本語</option>
                  </select>
                </label>
              </div>
            </div>
          </div>
        )}

        {activeSection === "prompts" && (
          <div className="max-w-2xl space-y-4 text-xs">
            <div className="flex items-center justify-between">
              <div>
                <h1 className="text-lg font-semibold text-white">问 AI 快捷预设胶囊</h1>
                <p className="mt-0.5 text-zinc-400">配置展示在「问 AI」输入框上方的常用一键指令。</p>
              </div>
              <button
                type="button"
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
                className="inline-flex items-center gap-1 rounded-md bg-sky-600 px-3 py-1.5 font-medium text-white hover:bg-sky-500"
              >
                <Plus className="h-3.5 w-3.5" />
                <span>新增预设</span>
              </button>
            </div>

            <div className="space-y-2.5">
              {config.quickPrompts.map((qp, idx) => (
                <div
                  key={qp.id}
                  className="space-y-2 rounded-xl border border-zinc-800 bg-zinc-900/50 p-3"
                >
                  <div className="flex items-center justify-between gap-2">
                    <input
                      type="text"
                      value={qp.label}
                      onChange={(e) => {
                        const list = [...config.quickPrompts];
                        list[idx] = { ...qp, label: e.target.value };
                        setConfig({ ...config, quickPrompts: list });
                      }}
                      className="w-48 rounded border border-zinc-700 bg-zinc-950 px-2.5 py-1 font-medium text-white"
                    />
                    <div className="flex items-center gap-1">
                      <button
                        type="button"
                        disabled={idx === 0}
                        onClick={() => {
                          const list = [...config.quickPrompts];
                          [list[idx - 1], list[idx]] = [list[idx], list[idx - 1]];
                          setConfig({ ...config, quickPrompts: list });
                        }}
                        className="rounded p-1 text-zinc-400 hover:bg-zinc-800 disabled:opacity-30"
                      >
                        <ArrowUp className="h-3.5 w-3.5" />
                      </button>
                      <button
                        type="button"
                        disabled={idx === config.quickPrompts.length - 1}
                        onClick={() => {
                          const list = [...config.quickPrompts];
                          [list[idx + 1], list[idx]] = [list[idx], list[idx + 1]];
                          setConfig({ ...config, quickPrompts: list });
                        }}
                        className="rounded p-1 text-zinc-400 hover:bg-zinc-800 disabled:opacity-30"
                      >
                        <ArrowDown className="h-3.5 w-3.5" />
                      </button>
                      <button
                        type="button"
                        onClick={() =>
                          setConfig({
                            ...config,
                            quickPrompts: config.quickPrompts.filter((_, i) => i !== idx),
                          })
                        }
                        className="rounded p-1 text-zinc-400 hover:bg-zinc-800 hover:text-red-300"
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </button>
                    </div>
                  </div>
                  <textarea
                    rows={2}
                    value={qp.prompt}
                    onChange={(e) => {
                      const list = [...config.quickPrompts];
                      list[idx] = { ...qp, prompt: e.target.value };
                      setConfig({ ...config, quickPrompts: list });
                    }}
                    className="w-full rounded border border-zinc-700 bg-zinc-950 p-2 text-zinc-200"
                  />
                </div>
              ))}
            </div>
          </div>
        )}

        {activeSection === "general" && (
          <div className="space-y-5 text-xs">
            <h1 className="text-lg font-semibold text-white">常规设置、精翻缓存与系统诊断</h1>

            <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
              <section className="space-y-3 rounded-xl border border-zinc-800 bg-zinc-900/50 p-4">
                <h2 className="text-sm font-semibold text-sky-300">常规偏好</h2>
                <label className="flex items-center gap-2 text-zinc-200">
                  <input
                    type="checkbox"
                    checked={config.general.showToast}
                    onChange={(e) =>
                      setConfig({
                        ...config,
                        general: { ...config.general, showToast: e.target.checked },
                      })
                    }
                  />
                  <span>启用桌面轻量 Toast 反馈（复制 / OCR / 错误提示）</span>
                </label>
                <div>
                  <span className="mb-1 block text-zinc-400">搜索 URL 模板</span>
                  <input
                    type="text"
                    value={config.general.searchUrlTemplate}
                    onChange={(e) =>
                      setConfig({
                        ...config,
                        general: { ...config.general, searchUrlTemplate: e.target.value },
                      })
                    }
                    className="w-full rounded border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 font-mono text-zinc-100"
                  />
                </div>
              </section>

              <section className="space-y-3 rounded-xl border border-zinc-800 bg-zinc-900/50 p-4">
                <div className="flex items-center justify-between">
                  <h2 className="inline-flex items-center gap-1.5 text-sm font-semibold text-sky-300">
                    <Database className="h-4 w-4" />
                    <span>SQLite 精翻本地缓存</span>
                  </h2>
                  <button
                    type="button"
                    onClick={() =>
                      invoke<number>("clear_intensive_cache").then((n) => {
                        showToast(`已清空 ${n} 条精翻缓存`);
                        return invoke<CacheStats>("get_cache_stats").then(setCacheStats);
                      })
                    }
                    className="rounded border border-zinc-700 bg-zinc-800 px-2.5 py-1 text-zinc-200 hover:bg-zinc-700"
                  >
                    清空缓存
                  </button>
                </div>
                {cacheStats && (
                  <div className="font-mono text-zinc-300">
                    已缓存条目：{cacheStats.entryCount} 条 · 数据库大小：
                    {(cacheStats.dbSizeBytes / 1024).toFixed(1)} KB
                  </div>
                )}
              </section>
            </div>

            {/* Live Diagnostics & PoC Launchpad */}
            <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
              <section className="rounded-xl border border-zinc-800 bg-zinc-900/50 p-4">
                <div className="mb-2 flex items-center justify-between">
                  <h2 className="text-sm font-semibold text-sky-300">显示器与截图取景</h2>
                  <button
                    type="button"
                    onClick={() =>
                      invoke("start_screenshot_overlay", { mode: "normal" }).catch((e) =>
                        showToast(`截图失败: ${e}`)
                      )
                    }
                    className="rounded bg-sky-600 px-2.5 py-1 font-medium text-white hover:bg-sky-500"
                  >
                    立即截图
                  </button>
                </div>
                <div className="space-y-1.5">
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
                          {d.deviceName} · {d.width}×{d.height} @{" "}
                          {Math.round(d.scaleFactor * 100)}%
                        </span>
                        <span>
                          {d.isVirtual ? "VIRTUAL (已过滤)" : d.isPrimary ? "PRIMARY" : "EXT"}
                        </span>
                      </div>
                      <div className="truncate text-[10px] text-zinc-500">{d.adapterName}</div>
                    </div>
                  ))}
                </div>
              </section>

              <section className="rounded-xl border border-zinc-800 bg-zinc-900/50 p-4">
                <div className="mb-2 flex items-center justify-between">
                  <h2 className="text-sm font-semibold text-sky-300">近期划词事件观测</h2>
                  <button
                    type="button"
                    onClick={() =>
                      invoke("show_native_action_bar", { x: 640, y: 360 }).catch((e) =>
                        showToast(String(e))
                      )
                    }
                    className="rounded border border-zinc-700 bg-zinc-800 px-2.5 py-1 text-zinc-200 hover:bg-zinc-700"
                  >
                    测试无焦点浮条
                  </button>
                </div>
                <div className="max-h-40 space-y-1.5 overflow-y-auto">
                  {selections.length === 0 && selectionTraces.length === 0 ? (
                    <p className="text-zinc-500">
                      在任意外部应用中拖选或双击文本即可在此实时观测取词来源、方法与耗时。
                    </p>
                  ) : (
                    <>
                      {selections.map((s, idx) => (
                        <div
                          key={`sel-${idx}`}
                          className="rounded border border-emerald-900/50 bg-zinc-950/70 p-2 font-mono"
                        >
                          <div className="flex justify-between text-[10px] text-emerald-400">
                            <span>
                              {s.payload.sourceApp} · {s.method.toUpperCase()}
                            </span>
                            <span>{s.elapsedMs} ms</span>
                          </div>
                          <div className="mt-0.5 truncate text-zinc-200">{s.payload.text}</div>
                        </div>
                      ))}
                      {selectionTraces.map((tr, idx) => (
                        <div
                          key={`tr-${idx}`}
                          className="rounded border border-zinc-800 bg-zinc-950/70 px-2 py-1.5 font-mono text-[10px]"
                        >
                          <div className="flex justify-between text-zinc-400">
                            <span>
                              [{tr.outcome}] {tr.exeName || "system"} ({tr.trigger})
                            </span>
                            <span>{tr.elapsedMs} ms</span>
                          </div>
                          <div className="mt-0.5 truncate text-zinc-500">{tr.detail}</div>
                        </div>
                      ))}
                    </>
                  )}
                </div>
              </section>
            </div>
          </div>
        )}
      </main>

      <Toast message={toast} />
    </div>
  );
};
