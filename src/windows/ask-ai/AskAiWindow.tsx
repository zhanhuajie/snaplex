import React from "react";

export const AskAiWindow: React.FC = () => {
  return (
    <div className="flex h-screen w-screen flex-col bg-zinc-950 p-4 text-zinc-100">
      <h2 className="text-sm font-semibold text-sky-300">Snaplex 问 AI 对话浮窗（MVP 占位）</h2>
      <p className="mt-2 text-xs text-zinc-400">
        Phase 0 验证完成后接入 &lt;selected_text&gt; 隔离引用区、预设胶囊与多轮流式对话。
      </p>
    </div>
  );
};
