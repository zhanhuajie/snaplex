# 更新记录

本文件记录 Snaplex 各版本的变更，格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)。

## [0.3.0] - 2026-12-22
### 新增
- 原生 macOS（13.0+）支持：
  - 基于 `ScreenCaptureKit` 的多屏 Retina 截图（支持 `screencapture` 降级）与原生 AppKit 多屏截图遮罩。
  - 集成 Apple Vision 系统 OCR 兜底与 `SCDynamicStore` 系统代理检测。
  - 基于 `CGEventTap` + `AXUIElement` 的全局划词监听与安全 `⌘C` 剪贴板备份/恢复（含多文件项快照）。
  - 基于 macOS Keychain + AES-256-CTR/HMAC 的本地密钥保险库。
  - 非激活 AppKit `NSPanel` 原生悬浮动作条与轻量 Toast 提示。
  - 设置中心新增 macOS 辅助功能（Accessibility）与屏幕录制（Screen Recording）权限状态及引导操作。
- 新增 GitHub Actions 多平台发布工作流（`.github/workflows/release.yml`），打 `v*` tag 自动构建 macOS Apple Silicon / Intel DMG 与 Windows NSIS 安装包并发布 Release。
### 修复与加固
- 加固 macOS 原生桥接并发安全与生命周期：为 Action Bar / Toast / Overlay 增加 `os_unfair_lock` 与销毁标志防护 UAF；`SelectionMonitor` 改用线程安全 `SnaplexMacEventTapHandle` 与 `Condvar` 实现即时退出。
- 修复 `mac_master_key()` 并发竞态与 Keychain 拒绝/已有密文时的静默降级密钥分裂；敏感文件改为 `0600` 原子创建，密钥清理改用 `memset_s`，HMAC 校验改用 `timingsafe_bcmp`。
- 修复混 DPI 多屏截图 `crop_local()` 缩放、Overlay 边缘放大镜畸变、跨屏十字线残留及取消/复制后焦点恢复；`ScreenCaptureKit` 超时防 `CGImageRef` 泄漏。
- 启用 Chromium/Electron `AXManualAccessibility`，放宽 `⌃⌥S` 手动划词修饰键释放等待；未固定浮窗打开文件选择器时不再误关。
- 移除 `macOSPrivateApi` / `macos-private-api` 依赖，新增 `src-tauri/Info.plist`（`LSUIElement` 及屏幕录制/辅助功能用途说明）；完善中文本地化应用名下的 Bundle ID 黑名单与托盘快捷键符号显示；改用高清分层 SF Symbol 绘制。

## [0.2.4] - 2026-12-22
### 修复
- 中译英自动翻译时，目标语言显示与实际翻译方向同步。

## [0.2.3] - 2026-12-20
### 修复
- 加固问 AI 的重新生成与会话操作。
- 设置页卸载时的保存队列处理。
- 核心逻辑多处边界情况。

## [0.2.2] - 2026-12-20
### 新增
- 翻译窗口头部增加目标语言切换器。
### 优化
- AI 网关、RGB PNG 编码、语言别名处理与 UI 并发。

## [0.2.1] - 2026-12-20
### 新增
- 精读（精翻）上下文可带入问 AI 继续追问。
### 修复
- 浮层按钮点击失效。

## [0.2.0] - 2026-12-20
### 新增
- 问 AI 支持图片附件。
### 修复
- 核心与 UI 稳定性加固。

## [0.1.x] - 2026-12-18 ~ 2026-12-19
### 新增
- 多会话问 AI 工作区、截图问 AI、以图搜图（Google Lens 走浏览器会话，空会话自动隐藏）。
- 问 AI 会话标题自动生成；截图快捷键流程简化。
- DeepSeek 自动联网搜索与 URL 阅读；处理泄漏的 DSML 工具调用与搜索重定向链接。
- 截图翻译延迟优化；OCR 结果弹窗与复制动作。
- 推理强度设置、models.dev 模型能力目录、流式输出防护。
- 设置界面统一并支持自动保存；图标、原生主题同步与浮层打磨。
- 前端迁移至 shadcn/ui，标题栏颜色与原生窗口匹配。
- Phase 1 MVP：DPAPI 密钥保险库、AI 网关、划词与悬浮动作条。
- Tauri v2 工程脚手架搭建，完成 Phase 0 核心技术 PoC 验证。
- NSIS 安装包内置 RapidOCR 模型（`tauri.ocr-bundle.conf.json`）。
