import React from "react";
import { invoke } from "@tauri-apps/api/core";

const ACTIONS = [
  { id: "copy", label: "复制" },
  { id: "translate", label: "翻译" },
  { id: "intensive", label: "精翻", accent: true },
  { id: "ask_ai", label: "问AI" },
  { id: "search", label: "搜索" },
] as const;

export const ActionBarWindow: React.FC = () => {
  return (
    <div className="flex h-screen w-screen items-center justify-center bg-transparent p-0.5 select-none">
      <div className="flex items-center gap-0.5 rounded-lg border border-zinc-700 bg-zinc-900/95 px-1.5 py-1 shadow-xl">
        {ACTIONS.map((a) => (
          <button
            key={a.id}
            type="button"
            onMouseDown={(e) => e.preventDefault()}
            onClick={() => void invoke("trigger_webview_action_bar_action", { action: a.id })}
            className={`rounded-md px-2.5 py-1 text-xs font-medium transition-colors hover:bg-zinc-700/80 ${
              "accent" in a && a.accent ? "text-sky-300" : "text-zinc-100"
            }`}
          >
            {a.label}
          </button>
        ))}
      </div>
    </div>
  );
};
