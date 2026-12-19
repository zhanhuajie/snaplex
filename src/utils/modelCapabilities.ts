import type { ModelCapabilities, ReasoningEffort } from "../types";

export const REASONING_EFFORT_LABELS: Record<ReasoningEffort, string> = {
  auto: "默认",
  off: "关闭",
  minimal: "极低",
  low: "低",
  medium: "中",
  high: "高",
  xhigh: "极高",
  max: "最大",
};

const KNOWN_EFFORTS = new Set<ReasoningEffort>([
  "minimal",
  "low",
  "medium",
  "high",
  "xhigh",
  "max",
]);

export function formatTokenCount(n?: number): string | null {
  if (!n || n <= 0) return null;
  if (n >= 1_000_000) {
    // Round standard 1,048,576 (1 MiB) and 1,000,000 cleanly to "1M"
    const m = n / 1_000_000;
    return m >= 1 && m <= 1.06 ? "1M" : `${Number(m.toFixed(1))}M`;
  }
  if (n >= 1_000) {
    // Handle binary-scaled limits like 131072 -> 128K, 65536 -> 64K, 393216 -> 384K
    // while keeping decimal limits like 384000 -> 384K (384000 is divisible by 1024).
    const roundedBin = Math.round(n / 1024);
    if (n % 4096 === 0 && n % 1_000 !== 0 && roundedBin >= 4) {
      return `${roundedBin}K`;
    }
    const k = Math.round(n / 1_000);
    return `${k}K`;
  }
  return String(n);
}

export function formatCapabilitiesSummary(caps?: ModelCapabilities): string | null {
  if (!caps) return null;
  const parts: string[] = [];
  const ctx = formatTokenCount(caps.contextWindow);
  const out = formatTokenCount(caps.maxOutputTokens);
  if (ctx) parts.push(`上下文 ${ctx}`);
  if (out) parts.push(`最大输出 ${out}`);
  if (caps.reasoning === true) {
    parts.push("支持思考");
  } else if (caps.reasoning === false) {
    parts.push("非思考模型");
  }
  return parts.length > 0 ? parts.join(" · ") : null;
}

export function getReasoningEffortOptions(caps?: ModelCapabilities): {
  supported: boolean;
  options: { value: ReasoningEffort; label: string }[];
} {
  if (caps?.reasoning === false) {
    return {
      supported: false,
      options: [{ value: "auto", label: "不支持" }],
    };
  }

  if (caps?.reasoning === true) {
    const options: { value: ReasoningEffort; label: string }[] = [
      { value: "auto", label: REASONING_EFFORT_LABELS.auto },
    ];
    const hasOff =
      caps.reasoningToggle ||
      caps.reasoningEfforts.some((e) => e.toLowerCase() === "none");
    if (hasOff) {
      options.push({ value: "off", label: REASONING_EFFORT_LABELS.off });
    }
    const seen = new Set<ReasoningEffort>(["auto", "off"]);
    for (const raw of caps.reasoningEfforts) {
      const lower = raw.toLowerCase() as ReasoningEffort;
      if (KNOWN_EFFORTS.has(lower) && !seen.has(lower)) {
        seen.add(lower);
        options.push({ value: lower, label: REASONING_EFFORT_LABELS[lower] });
      }
    }
    if (options.length === 1) {
      for (const val of ["off", "low", "medium", "high", "max"] as ReasoningEffort[]) {
        options.push({ value: val, label: REASONING_EFFORT_LABELS[val] });
      }
    }
    return { supported: true, options };
  }

  // Unknown custom model: expose standard options so users can still tune it.
  return {
    supported: true,
    options: (["auto", "off", "low", "medium", "high", "max"] as ReasoningEffort[]).map(
      (val) => ({
        value: val,
        label: REASONING_EFFORT_LABELS[val],
      })
    ),
  };
}

export function normalizeReasoningEffort(
  current: ReasoningEffort | undefined,
  caps?: ModelCapabilities
): ReasoningEffort {
  const val: ReasoningEffort = current ?? "auto";
  const { options } = getReasoningEffortOptions(caps);
  return options.some((o) => o.value === val) ? val : "auto";
}
