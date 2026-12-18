# Snaplex

轻量常驻系统托盘的桌面截图与全局划词工具，聚焦**高效信息获取**与**英语深度学习**。

## 核心功能规划

### 截图（Screenshot）
- **截图复制**：4K / Mixed DPI / HDR 兼容取景，写入 `CF_DIBV5` + `PNG` 高质量位图。
- **截图识别文本（复制）**：极简模式，识别后直接复制纯文本并轻量提示；默认离线 RapidOCR（支持懒加载与空闲内存卸载），可选在线视觉大模型（VLM）OCR。
- **截图翻译**：支持「本地 OCR + 文本大模型」与「在线视觉大模型（VLM）直译」双路径，流式输出译文与可折叠原文。

### 划词（Global Selection）
- **默认自动弹出悬浮条**（同时支持全局快捷键触发），不抢占源窗口焦点。
- **复制**：纯文本提取（支持可选合并断行），兼容禁用网页复制的场景。
- **翻译**：BYOK 在线大模型流式互译。
- **精翻（英语深度精讲）**：智能识别 **单词 / 短语 / 句子** 三档（支持顶部手动切换与本地缓存秒开），结合所在原句上下文提供音标、语境释义、词族构词、句法主干拆解与地道搭配。
- **问 AI**：携带选中文本发起多轮流式对话，支持预设指令胶囊与防误关恢复。
- **搜索**：清洗编码后一键调起 Google 搜索。

### BYOK AI 供应商
100% 自备密钥（Windows DPAPI 加密存储），统一 OpenAI-Compatible 接口，内置支持 **DeepSeek、OpenCode Go / Zen、OpenAI、Google Gemini、OpenRouter、本地 Ollama** 及任意自定义供应商，可按功能独立绑定模型。

---

## 技术栈
- **应用框架**：Tauri v2（Rust Core Workspace + React / TypeScript / Tailwind CSS）
- **系统底层（Windows 首发）**：DXGI / WGC 抓帧、`WH_MOUSE_LL` + UIA + 安全剪贴板兜底、RapidOCR (ONNX Runtime)、Windows DPAPI、SQLite

## 文档索引
- [产品需求文档 (docs/PRD.md)](./docs/PRD.md)
- [技术架构与 Phase 0 PoC 验证计划 (docs/ARCHITECTURE.md)](./docs/ARCHITECTURE.md)

## 当前状态
已完成需求锁定与架构设计，下一步进入 **Tauri v2 工程脚手架搭建与 Phase 0 核心技术 PoC 验证**。
