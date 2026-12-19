import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { AppConfig, ToastState, ToastTone } from "../types";

function inferTone(msg: string): ToastTone {
  if (msg.includes("失败") || msg.includes("错误") || msg.includes("无法")) return "error";
  if (msg.includes("冲突") || msg.includes("未") || msg.includes("暂停") || msg.includes("放弃"))
    return "warning";
  if (
    msg.includes("已复制") ||
    msg.includes("已保存") ||
    msg.includes("已清空") ||
    msg.includes("已恢复") ||
    msg.includes("成功") ||
    msg.includes("已通过")
  )
    return "success";
  return "info";
}

/**
 * Debounced, timer-safe in-window Toast hook that respects `config.general.showToast`
 * and always clears previous timers before scheduling a new dismissal.
 */
export function useToast(defaultDurationMs = 2600) {
  const [toast, setToast] = useState<ToastState | null>(null);
  const timerRef = useRef<number | null>(null);
  const enabledRef = useRef<boolean>(true);

  useEffect(() => {
    invoke<AppConfig>("get_app_config")
      .then((cfg) => {
        enabledRef.current = cfg.general.showToast;
      })
      .catch(() => {});

    const unlisten = listen<AppConfig>("config-updated", (ev) => {
      enabledRef.current = ev.payload.general.showToast;
    });

    return () => {
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
      }
      void unlisten.then((fn) => fn());
    };
  }, []);

  const showToast = useCallback(
    (message: string, tone?: ToastTone, durationMs?: number) => {
      const resolvedTone = tone ?? inferTone(message);
      // Always allow explicit error/warning toasts in interactive windows, otherwise respect showToast
      if (!enabledRef.current && resolvedTone !== "error") {
        return;
      }
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
      }
      setToast({ message, tone: resolvedTone });
      const ms = durationMs ?? (resolvedTone === "error" ? 3600 : defaultDurationMs);
      timerRef.current = window.setTimeout(() => {
        setToast(null);
        timerRef.current = null;
      }, ms);
    },
    [defaultDurationMs]
  );

  const clearToast = useCallback(() => {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current);
      timerRef.current = null;
    }
    setToast(null);
  }, []);

  return { toast, showToast, clearToast };
}
