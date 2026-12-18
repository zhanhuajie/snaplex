import React from "react";

export const ResultCardWindow: React.FC = () => {
  return (
    <div className="flex h-screen w-screen flex-col bg-zinc-950 p-4 text-zinc-100">
      <h2 className="text-sm font-semibold text-sky-300">Snaplex 翻译 / 精翻卡片（MVP 占位）</h2>
      <p className="mt-2 text-xs text-zinc-400">
        Phase 0 验证完成后接入 BYOK 流式翻译、英语三档精翻与本地 SQLite 缓存。
      </p>
    </div>
  );
};
