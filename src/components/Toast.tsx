import React from "react";
import { AlertCircle, AlertTriangle, CheckCircle2, Info } from "lucide-react";
import type { ToastState } from "../types";

interface ToastProps {
  toast: ToastState | string | null;
}

export const Toast: React.FC<ToastProps> = ({ toast }) => {
  if (!toast) return null;
  const resolved: ToastState =
    typeof toast === "string" ? { message: toast, tone: "info" } : toast;

  const icon = {
    info: <Info className="size-4 shrink-0 text-muted-foreground" />,
    success: (
      <CheckCircle2 className="size-4 shrink-0 text-emerald-600 dark:text-emerald-400" />
    ),
    warning: (
      <AlertTriangle className="size-4 shrink-0 text-amber-600 dark:text-amber-400" />
    ),
    error: <AlertCircle className="size-4 shrink-0 text-destructive" />,
  }[resolved.tone];

  return (
    <div
      role="status"
      aria-live="polite"
      className="pointer-events-none fixed bottom-4 left-1/2 z-50 flex max-w-[90vw] -translate-x-1/2 items-center gap-2 rounded-lg border border-border bg-popover px-3.5 py-2.5 text-[13px] font-medium text-popover-foreground shadow-lg"
    >
      {icon}
      <span className="truncate">{resolved.message}</span>
    </div>
  );
};
