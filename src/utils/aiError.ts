import type { AiError } from "../types";

export interface FriendlyAiError {
  title: string;
  detail: string;
  actionLabel: string;
  settingsSection: "providers" | "general";
}

/**
 * Maps internal Rust `AiErrorKind` variants into clear, actionable Chinese copy.
 */
export function formatAiError(error: AiError): FriendlyAiError {
  switch (error.kind) {
    case "missing_config":
      return {
        title: "尚未配置可用的 AI 供应商",
        detail: error.message || "请先在设置中心选择供应商并填写 API Key（或切换至本地 Ollama）。",
        actionLabel: "去配置供应商",
        settingsSection: "providers",
      };
    case "unauthorized401":
      return {
        title: "API Key 无效或已过期",
        detail: "服务器拒绝了认证请求（HTTP 401）。请检查当前绑定供应商的 API Key 是否填写正确或仍有余额。",
        actionLabel: "检查 API Key",
        settingsSection: "providers",
      };
    case "forbidden403":
      return {
        title: "无权访问该模型或地区受限",
        detail: "接口返回 HTTP 403。请确认当前账号拥有该模型权限，或检查是否需要配置网络代理。",
        actionLabel: "检查模型与代理",
        settingsSection: "providers",
      };
    case "rate_limit429":
      return {
        title: "请求过于频繁或额度已达上限",
        detail: "API 触发限流或配额不足（HTTP 429）。请稍后重试，或切换至其他可用模型。",
        actionLabel: "切换绑定模型",
        settingsSection: "providers",
      };
    case "proxy_failed":
      return {
        title: "网络代理连接失败",
        detail: error.message || "无法通过当前配置的代理服务器建立连接，请检查代理端口与协议设置。",
        actionLabel: "检查代理设置",
        settingsSection: "providers",
      };
    case "timeout":
      return {
        title: "AI 响应超时",
        detail: "模型长时间未返回内容。可能是网络波动、代理延迟或当前模型负载较高，建议重试。",
        actionLabel: "检查网络设置",
        settingsSection: "providers",
      };
    case "network":
      return {
        title: "网络连接异常",
        detail: error.message || "无法连接到 AI 接口地址，请检查本机网络、Base URL 或代理配置。",
        actionLabel: "检查供应商配置",
        settingsSection: "providers",
      };
    case "invalid_response":
      return {
        title: "接口返回格式异常",
        detail: error.message || "目标接口未返回标准的 OpenAI 兼容响应，请核对 Base URL 与模型名称。",
        actionLabel: "核对接口与模型",
        settingsSection: "providers",
      };
    case "cancelled":
      return {
        title: "已中断生成",
        detail: "本次请求已被取消。",
        actionLabel: "打开设置",
        settingsSection: "providers",
      };
    default:
      return {
        title: "请求遇到问题",
        detail: error.message || "发生了未知错误，请稍后重试。",
        actionLabel: "打开设置",
        settingsSection: "providers",
      };
  }
}
