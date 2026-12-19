import React from "react";
import { invoke } from "@tauri-apps/api/core";
import { Copy, Globe, MessageSquare, Search, Sparkles } from "lucide-react";
import { Button } from "@/components/ui/button";
import { useTheme } from "@/hooks/useTheme";

const ACTIONS = [
  { id: "copy", label: "复制", icon: Copy },
  { id: "translate", label: "翻译", icon: Globe },
  { id: "intensive", label: "精翻", icon: Sparkles },
  { id: "ask_ai", label: "问AI", icon: MessageSquare },
  { id: "search", label: "搜索", icon: Search },
] as const;

export const ActionBarWindow: React.FC = () => {
  useTheme();

  return (
    <div className="flex h-screen w-screen items-center justify-center bg-transparent p-0.5 select-none">
      <div
        role="toolbar"
        aria-label="划词快捷动作条"
        className="flex items-center gap-0.5 rounded-lg border border-border bg-popover/95 p-1 shadow-md backdrop-blur-md"
      >
        {ACTIONS.map((a) => {
          const Icon = a.icon;
          return (
            <Button
              key={a.id}
              type="button"
              variant="ghost"
              size="sm"
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => void invoke("trigger_webview_action_bar_action", { action: a.id })}
              className="h-7 gap-1 px-2.5 text-xs font-medium text-foreground"
            >
              <Icon className="size-3.5 text-muted-foreground" aria-hidden="true" />
              <span>{a.label}</span>
            </Button>
          );
        })}
      </div>
    </div>
  );
};
