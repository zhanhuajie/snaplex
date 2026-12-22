# Snaplex

轻量常驻系统托盘（菜单栏）的桌面截图、全局划词翻译与 AI 对话工具，支持 Windows 与 macOS（13.0+），聚焦**高效信息获取**与**英语深度学习**。

当前版本：**v0.3.0**（2026-12-22）· 更新记录见 [CHANGELOG.md](./CHANGELOG.md)

## 功能

### 截图
- **截图复制**：4K / Mixed DPI / HDR 兼容取景，写入 `CF_DIBV5` + `PNG` 高质量位图。
- **截图识别文本（复制）**：极简模式，识别后直接复制纯文本并轻量提示；默认离线 RapidOCR（懒加载、空闲内存卸载，模型随 NSIS 安装包分发），可选在线视觉大模型（VLM）OCR；识别结果弹窗支持复制等后续动作。
- **截图翻译**：支持「本地 OCR + 文本大模型」与「在线视觉大模型（VLM）直译」双路径，流式输出译文与可折叠原文；翻译窗口头部可切换目标语言。
- **截图问 AI**：截取画面直接带入问 AI 对话。
- **以图搜图**：截图一键调起 Google Lens（走浏览器会话）。

### 全局划词
- **默认自动弹出悬浮条**（同时支持全局快捷键触发），不抢占源窗口焦点。
- **复制**：纯文本提取（支持可选合并断行），兼容禁用网页复制的场景。
- **翻译**：BYOK 在线大模型流式互译。
- **精翻（英语深度精讲）**：智能识别**单词 / 短语 / 句子**三档（支持顶部手动切换与本地缓存秒开），结合所在原句上下文提供音标、语境释义、词族构词、句法主干拆解与地道搭配；精读上下文可带入问 AI 继续追问。
- **问 AI**：携带选中文本发起多轮流式对话，支持预设指令胶囊与防误关恢复。
- **搜索**：清洗编码后一键调起 Google 搜索。

### 问 AI 工作区
- 多会话管理，会话标题自动生成，空会话自动隐藏；支持重新生成与会话操作加固。
- 支持图片附件（截图或本地图片）。
- DeepSeek 自动联网搜索与 URL 阅读（搜索重定向链接自动展开）。

### BYOK AI 供应商
100% 自备密钥（Windows DPAPI / macOS Keychain 加密存储），统一 OpenAI-Compatible 接口，内置支持 **DeepSeek、OpenCode Go / Zen、OpenAI、Google Gemini、OpenRouter、本地 Ollama** 及任意自定义供应商，可按功能独立绑定模型；带 models.dev 能力目录与推理强度设置，流式输出有中断与异常防护。

### 设置
统一设置界面、自动保存；原生主题同步（标题栏与浮层跟随系统深浅色）。

## 技术栈
- **应用框架**：Tauri v2（Rust Core Workspace + React 19 / TypeScript / Tailwind CSS 4 / shadcn/ui）
- **系统底层（Windows）**：DXGI / WGC 抓帧、`WH_MOUSE_LL` + UIA + 安全剪贴板兜底、RapidOCR（ONNX Runtime）、Windows DPAPI、SQLite
- **系统底层（macOS 13.0+）**：`ScreenCaptureKit` 抓帧（`screencapture` 降级）、`CGEventTap` + `AXUIElement` + 安全 `⌘C` 兜底、Apple Vision 系统 OCR / RapidOCR、AppKit 原生浮层、macOS Keychain + AES-256-CTR/HMAC、SQLite
- **工程结构**：`crates/snaplex-core`（核心逻辑）+ `src-tauri`（Tauri 壳与系统集成）+ `src`（前端）

## 开发与构建

```powershell
npm install
npm run tauri dev        # 开发运行
npm run build:release    # 前端构建 + Rust release 构建
npm run build:installer:ocr   # 打包 Windows NSIS 安装包（含 RapidOCR 模型）
npm run build:mac             # 打包 macOS .app / .dmg
npm run build:mac:ocr         # 打包 macOS .app / .dmg（含 RapidOCR 模型）
```

## 文档索引
- [更新记录 (CHANGELOG.md)](./CHANGELOG.md)
- [产品需求文档 (docs/PRD.md)](./docs/PRD.md)
- [技术架构与 Phase 0 PoC 验证计划 (docs/ARCHITECTURE.md)](./docs/ARCHITECTURE.md)

## 当前状态
Phase 0 PoC 与 Phase 1 MVP 已于 2026-12-18 完成并落地；v0.2.x 持续完善问 AI 工作区、截图问 AI、以图搜图与联网搜索；v0.3.0 新增原生 macOS（13.0+）支持与 GitHub Actions 多平台自动打包发布工作流。PRD 路线图中的贴图置顶、基础标注与生词本尚未进入已发布版本。

## 许可证
MIT（见 `Cargo.toml` 声明）。
