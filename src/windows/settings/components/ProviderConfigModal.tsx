import React, { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { AlertTriangle, CheckCircle2, Eye, EyeOff, KeyRound, RefreshCw, Trash2 } from "lucide-react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Separator } from "@/components/ui/separator";
import { Switch } from "@/components/ui/switch";
import { ModelMultiSelect } from "./ModelMultiSelect";
import { isMacOs } from "@/utils/platform";
import type {
  ConnectionTestResult,
  FetchModelsResult,
  ProviderConfig,
  ProxyConfig,
  RemoteModelInfo,
} from "../../../types";

interface ProviderConfigModalProps {
  mode: "add" | "edit";
  initialProvider: ProviderConfig;
  hasStoredKey: boolean;
  proxy: ProxyConfig;
  presetModels: string[];
  initialRemoteModels: RemoteModelInfo[];
  onRemoteModelsFetched: (providerId: string, models: RemoteModelInfo[]) => void;
  onClose: () => void;
  onSave: (result: {
    provider: ProviderConfig;
    apiKeyDraft: string;
    clearStoredKey: boolean;
  }) => void | Promise<void>;
  onDelete?: (providerId: string) => void | Promise<void>;
}

export const ProviderConfigModal: React.FC<ProviderConfigModalProps> = ({
  mode,
  initialProvider,
  hasStoredKey,
  proxy,
  presetModels,
  initialRemoteModels,
  onRemoteModelsFetched,
  onClose,
  onSave,
  onDelete,
}) => {
  const [draft, setDraft] = useState<ProviderConfig>({ ...initialProvider });
  const [apiKeyDraft, setApiKeyDraft] = useState("");
  const [clearStoredKey, setClearStoredKey] = useState(false);
  const [showApiKey, setShowApiKey] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [validationError, setValidationError] = useState<string | null>(null);

  const [remoteModels, setRemoteModels] = useState<RemoteModelInfo[]>(initialRemoteModels);
  const [modelDropdownOpen, setModelDropdownOpen] = useState(false);
  const [fetchingModels, setFetchingModels] = useState(false);
  const [fetchError, setFetchError] = useState<string | null>(null);

  const [testVision, setTestVision] = useState(false);
  const [testingConn, setTestingConn] = useState(false);
  const [testResult, setTestResult] = useState<ConnectionTestResult | null>(null);
  const [testError, setTestError] = useState<string | null>(null);

  const effectiveHasStoredKey = hasStoredKey && !clearStoredKey;

  const handleFetchModels = async () => {
    if (!draft.baseUrl.trim()) {
      setFetchError("请先填写 Base URL");
      return;
    }
    setFetchingModels(true);
    setFetchError(null);
    try {
      const effectiveOverride =
        clearStoredKey && !apiKeyDraft.trim() ? "" : apiKeyDraft.trim() || null;
      const res = await invoke<FetchModelsResult>("fetch_provider_models", {
        providerId: draft.id,
        apiKeyOverride: effectiveOverride,
        providerOverride: {
          ...draft,
          name: draft.name.trim() || draft.id,
          baseUrl: draft.baseUrl.trim(),
        },
        proxyOverride: proxy,
      });
      if (res.models.length === 0) {
        setFetchError("连接成功，但接口未返回可用模型");
      } else {
        setRemoteModels(res.models);
        onRemoteModelsFetched(draft.id, res.models);
        setModelDropdownOpen(true);
      }
    } catch (e) {
      const msg =
        typeof e === "object" && e !== null && "message" in e
          ? String((e as { message: unknown }).message)
          : String(e);
      setFetchError(msg);
    } finally {
      setFetchingModels(false);
    }
  };

  const handleTestConnection = async () => {
    if (!draft.baseUrl.trim()) {
      setTestError("请先填写 Base URL");
      return;
    }
    setTestingConn(true);
    setTestResult(null);
    setTestError(null);
    try {
      const model = draft.models[0] || "gpt-4o-mini";
      const effectiveOverride =
        clearStoredKey && !apiKeyDraft.trim() ? "" : apiKeyDraft.trim() || null;
      const res = await invoke<ConnectionTestResult>("test_provider_connection", {
        providerId: draft.id,
        apiKeyOverride: effectiveOverride,
        providerOverride: {
          ...draft,
          name: draft.name.trim() || draft.id,
          baseUrl: draft.baseUrl.trim(),
        },
        proxyOverride: proxy,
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

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (submitting) return;
    const trimmedName = draft.name.trim();
    const trimmedUrl = draft.baseUrl.trim();
    if (!trimmedName) {
      setValidationError("请填写供应商名称");
      return;
    }
    if (!trimmedUrl) {
      setValidationError("请填写 Base URL");
      return;
    }
    setValidationError(null);
    setSubmitting(true);
    try {
      await onSave({
        provider: {
          ...draft,
          name: trimmedName,
          baseUrl: trimmedUrl,
        },
        apiKeyDraft: apiKeyDraft.trim(),
        clearStoredKey,
      });
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <Dialog open onOpenChange={(open) => { if (!open) onClose(); }}>
      <DialogContent
        onEscapeKeyDown={(e) => {
          if (modelDropdownOpen) {
            e.preventDefault();
            setModelDropdownOpen(false);
          }
        }}
        className="gap-0 overflow-hidden p-0 sm:max-w-lg"
      >
        <DialogHeader className="border-b border-border px-5 py-4">
          <DialogTitle>{mode === "add" ? "添加供应商" : "编辑供应商配置"}</DialogTitle>
        </DialogHeader>

        <form onSubmit={handleSubmit} className="flex flex-col">
          <div className="max-h-[68vh] space-y-4 overflow-y-auto px-5 py-4 text-sm">
            {/* Name & Enabled */}
            <div className="flex flex-wrap items-end gap-3">
              <div className="min-w-[180px] flex-1 space-y-1.5">
                <Label htmlFor="modal-provider-name">供应商名称</Label>
                <Input
                  id="modal-provider-name"
                  type="text"
                  autoFocus
                  value={draft.name}
                  onChange={(e) => {
                    setDraft({ ...draft, name: e.target.value });
                    if (validationError) setValidationError(null);
                  }}
                  placeholder="例如：DeepSeek / 公司内网网关"
                />
              </div>
              <div className="flex h-9 items-center gap-2 rounded-md border border-border px-3">
                <Switch
                  id="modal-provider-enabled"
                  checked={draft.enabled}
                  onCheckedChange={(checked) => setDraft({ ...draft, enabled: checked })}
                />
                <Label htmlFor="modal-provider-enabled" className="cursor-pointer font-normal">
                  启用
                </Label>
              </div>
            </div>

            {/* Base URL */}
            <div className="space-y-1.5">
              <Label htmlFor="modal-provider-base-url">Base URL（OpenAI 兼容接口）</Label>
              <Input
                id="modal-provider-base-url"
                type="text"
                value={draft.baseUrl}
                onChange={(e) => {
                  setDraft({ ...draft, baseUrl: e.target.value });
                  if (validationError) setValidationError(null);
                }}
                placeholder="https://api.openai.com/v1"
                className="font-mono text-xs"
              />
            </div>

            {/* Capabilities */}
            <div className="flex flex-wrap gap-6 pt-0.5">
              <div className="flex items-center gap-2">
                <Checkbox
                  id="modal-provider-vision"
                  checked={draft.supportsVision}
                  onCheckedChange={(checked) =>
                    setDraft({ ...draft, supportsVision: checked === true })
                  }
                />
                <Label htmlFor="modal-provider-vision" className="cursor-pointer font-normal text-muted-foreground">
                  支持多模态视觉（VLM）
                </Label>
              </div>
              <div className="flex items-center gap-2">
                <Checkbox
                  id="modal-provider-require-key"
                  checked={draft.requiresApiKey}
                  onCheckedChange={(checked) =>
                    setDraft({ ...draft, requiresApiKey: checked === true })
                  }
                />
                <Label htmlFor="modal-provider-require-key" className="cursor-pointer font-normal text-muted-foreground">
                  需要 API Key
                </Label>
              </div>
            </div>

            {/* API Key Section */}
            {draft.requiresApiKey ? (
              <div className="space-y-2 rounded-lg border border-border bg-muted/30 p-3.5">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <Label htmlFor="modal-provider-api-key" className="text-xs">
                    <KeyRound className="size-3.5 text-muted-foreground" />
                    <span>
                      {isMacOs()
                        ? "API Key（macOS 钥匙串加密存储）"
                        : "API Key（Windows DPAPI 加密存储）"}
                    </span>
                  </Label>
                  {effectiveHasStoredKey && (
                    <span className="inline-flex items-center gap-1 text-xs font-medium text-emerald-600 dark:text-emerald-400">
                      <CheckCircle2 className="size-3.5" />
                      <span>已在本机安全保管</span>
                    </span>
                  )}
                </div>
                <div className="flex flex-wrap gap-2">
                  <div className="relative min-w-[200px] flex-1">
                    <Input
                      id="modal-provider-api-key"
                      type={showApiKey ? "text" : "password"}
                      value={apiKeyDraft}
                      onChange={(e) => {
                        setApiKeyDraft(e.target.value);
                        if (e.target.value.trim() && clearStoredKey) {
                          setClearStoredKey(false);
                        }
                      }}
                      placeholder={
                        effectiveHasStoredKey
                          ? "已配置密钥，输入新密钥可覆盖..."
                          : "输入 sk-..."
                      }
                      className="pr-9 font-mono text-xs"
                    />
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon-sm"
                      onClick={() => setShowApiKey((v) => !v)}
                      aria-label={showApiKey ? "隐藏 API Key" : "显示 API Key"}
                      className="absolute right-1 top-1/2 size-7 -translate-y-1/2 text-muted-foreground hover:text-foreground"
                    >
                      {showApiKey ? <EyeOff className="size-3.5" /> : <Eye className="size-3.5" />}
                    </Button>
                  </div>
                  {effectiveHasStoredKey && (
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      onClick={() => {
                        setClearStoredKey(true);
                        setApiKeyDraft("");
                      }}
                      className="h-9 text-xs text-muted-foreground hover:text-destructive"
                    >
                      清除密钥
                    </Button>
                  )}
                </div>
                {clearStoredKey && (
                  <p className="text-xs text-amber-600 dark:text-amber-400">
                    点击「确定」后将清除本机已保存的密钥。
                  </p>
                )}
              </div>
            ) : (
              <Alert className="py-2.5">
                <AlertDescription className="col-start-1">
                  当前供应商已配置为本地 / 免 API Key 模式，无需填写密钥即可直接调用。
                </AlertDescription>
              </Alert>
            )}

            {/* Available Models */}
            <div className="space-y-2">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <Label>可用模型</Label>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  disabled={fetchingModels || !draft.baseUrl.trim()}
                  onClick={() => void handleFetchModels()}
                >
                  <RefreshCw
                    className={`size-3.5 ${fetchingModels ? "animate-spin" : ""}`}
                  />
                  <span>{fetchingModels ? "拉取中..." : "拉取模型"}</span>
                </Button>
              </div>
              <ModelMultiSelect
                inline
                selectedModels={draft.models}
                remoteModels={remoteModels}
                presetModels={presetModels}
                open={modelDropdownOpen}
                onOpenChange={setModelDropdownOpen}
                onChange={(nextModels) => setDraft({ ...draft, models: nextModels })}
              />
              {fetchError && (
                <Alert variant="destructive" className="py-2.5">
                  <AlertTriangle className="size-4" />
                  <AlertDescription className="break-words">
                    拉取模型失败：{fetchError}
                  </AlertDescription>
                </Alert>
              )}
            </div>

            <Separator />

            {/* Test Connection */}
            <div className="space-y-2">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <Checkbox
                    id="modal-test-vision"
                    checked={testVision}
                    onCheckedChange={(checked) => setTestVision(checked === true)}
                  />
                  <Label htmlFor="modal-test-vision" className="cursor-pointer font-normal text-muted-foreground">
                    同时测试多模态视觉能力
                  </Label>
                </div>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  disabled={testingConn}
                  onClick={() => void handleTestConnection()}
                >
                  {testingConn ? "正在测试连接..." : "测试连接"}
                </Button>
              </div>
              {testResult && (
                <Alert className="py-2.5">
                  <CheckCircle2 className="size-4 text-emerald-600 dark:text-emerald-400" />
                  <AlertDescription className="space-y-1 text-foreground">
                    <div>
                      连接成功 · 延迟 {testResult.latencyMs} ms · 回复：
                      <code className="ml-1 rounded bg-muted px-1 py-0.5 font-mono text-xs">
                        {testResult.replyPreview}
                      </code>
                    </div>
                    {testResult.visionTested && (
                      <div className="text-muted-foreground">
                        视觉测试：{testResult.visionOk ? "通过" : "未通过"}（
                        {testResult.visionNote}）
                      </div>
                    )}
                  </AlertDescription>
                </Alert>
              )}
              {testError && (
                <Alert variant="destructive" className="py-2.5">
                  <AlertTriangle className="size-4" />
                  <AlertDescription>测试失败：{testError}</AlertDescription>
                </Alert>
              )}
            </div>

            {validationError && (
              <Alert variant="destructive" className="py-2.5">
                <AlertDescription className="col-start-1">{validationError}</AlertDescription>
              </Alert>
            )}
          </div>

          <DialogFooter className="items-center justify-between border-t border-border px-5 py-3.5 sm:justify-between">
            <div>
              {mode === "edit" && onDelete && (
                confirmDelete ? (
                  <div className="flex items-center gap-1.5 rounded-md border border-destructive/40 bg-destructive/5 px-2.5 py-1 text-xs">
                    <span className="font-medium text-destructive">确认删除？</span>
                    <Button
                      type="button"
                      variant="destructive"
                      size="sm"
                      disabled={submitting}
                      className="h-6 px-2 text-xs"
                      onClick={async () => {
                        if (submitting) return;
                        setSubmitting(true);
                        try {
                          await onDelete(draft.id);
                        } finally {
                          setSubmitting(false);
                        }
                      }}
                    >
                      删除
                    </Button>
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      disabled={submitting}
                      className="h-6 px-2 text-xs"
                      onClick={() => setConfirmDelete(false)}
                    >
                      取消
                    </Button>
                  </div>
                ) : (
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    disabled={submitting}
                    onClick={() => setConfirmDelete(true)}
                    className="text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
                  >
                    <Trash2 className="size-3.5" />
                    <span>删除供应商</span>
                  </Button>
                )
              )}
            </div>
            <div className="flex items-center gap-2">
              <Button type="button" variant="outline" size="sm" disabled={submitting} onClick={onClose}>
                取消
              </Button>
              <Button type="submit" size="sm" disabled={submitting}>
                {mode === "add" ? "确认添加" : "确定"}
              </Button>
            </div>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
};
