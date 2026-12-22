export interface DisplayInfo {
  id: string;
  deviceName: string;
  adapterName: string;
  x: number;
  y: number;
  width: number;
  height: number;
  workX: number;
  workY: number;
  workWidth: number;
  workHeight: number;
  dpiX: number;
  dpiY: number;
  scaleFactor: number;
  isPrimary: boolean;
  isVirtual: boolean;
  virtualReason?: string;
}

export interface VirtualDesktopBounds {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface FrameMetadata {
  id: string;
  bounds: VirtualDesktopBounds;
  width: number;
  height: number;
  primaryScale: number;
  captureBackend: string;
  captureMs: number;
  byteLen: number;
  displays: DisplayInfo[];
}

export interface PhysicalRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface ProcessMemoryStats {
  workingSetBytes: number;
  privateUsageBytes: number;
}

export interface PlatformInfo {
  os: "macos" | "windows" | "linux" | string;
  accessibilityGranted: boolean;
  screenRecordingGranted: boolean;
}

export interface TextPayload {
  text: string;
  surroundingSentence?: string;
  sourceApp: string;
  sourceType: "selection" | "screenshot_ocr";
}

export interface SelectionEvent {
  payload: TextPayload;
  method: "uia" | "clipboard_fallback";
  cursorX: number;
  cursorY: number;
  elapsedMs: number;
  clipboardKept: boolean;
}

export interface SelectionTrace {
  exeName: string;
  trigger: string;
  outcome: string;
  detail: string;
  elapsedMs: number;
}

export interface ProviderPreset {
  id: string;
  name: string;
  baseUrl: string;
  sampleModels: string[];
  requiresApiKey: boolean;
  supportsVision: boolean;
}

export interface ProviderConfig {
  id: string;
  name: string;
  baseUrl: string;
  models: string[];
  requiresApiKey: boolean;
  supportsVision: boolean;
  enabled: boolean;
  isBuiltin: boolean;
  keyRef: string;
}

export type ReasoningEffort =
  | "auto"
  | "off"
  | "minimal"
  | "low"
  | "medium"
  | "high"
  | "xhigh"
  | "max";

export interface ModelCapabilities {
  contextWindow?: number;
  maxOutputTokens?: number;
  reasoning?: boolean;
  reasoningEfforts: string[];
  reasoningToggle: boolean;
  supportsTemperature?: boolean;
  supportsVision?: boolean;
  source?: string;
}

export interface ModelBinding {
  providerId: string;
  model: string;
  temperature: number;
  maxTokens: number;
  reasoningEffort?: ReasoningEffort;
}

export interface FeatureBindings {
  translate: ModelBinding;
  intensive: ModelBinding;
  askAi: ModelBinding;
  vlm: ModelBinding;
}

export type ProxyMode = "system" | "custom" | "none";

export interface ProxyConfig {
  mode: ProxyMode;
  url: string;
}

export interface HotkeyConfig {
  screenshot: string;
  silentOcr: string;
  screenshotTranslate: string;
  manualSelection: string;
  restoreAskAi: string;
}

export interface SelectionConfig {
  autoPopupActionBar: boolean;
  useNativeActionBar: boolean;
  mergePdfLinebreaks: boolean;
  customBlacklist: string[];
}

export type OcrEngineMode = "rapid_ocr" | "vlm";
export type ScreenshotTranslateEngine = "ocr_llm" | "vlm_direct";
export type ImageSearchEngine =
  | "google_lens"
  | "bing"
  | "baidu"
  | "yandex"
  | "saucenao"
  | "tineye"
  | "custom";

export interface ScreenshotConfig {
  ocrEngine: OcrEngineMode;
  mergeOcrParagraphs: boolean;
  ocrIdleUnloadSecs: number;
  translateEngine: ScreenshotTranslateEngine;
  targetLanguage: string;
  imageSearchEngine: ImageSearchEngine;
  imageSearchCustomUrl: string;
}

export interface GeneralConfig {
  theme: string;
  launchAtStartup: boolean;
  showToast: boolean;
  searchUrlTemplate: string;
}

export interface QuickPrompt {
  id: string;
  label: string;
  prompt: string;
}

export interface AppConfig {
  version: number;
  providers: ProviderConfig[];
  bindings: FeatureBindings;
  proxy: ProxyConfig;
  hotkeys: HotkeyConfig;
  selection: SelectionConfig;
  screenshot: ScreenshotConfig;
  general: GeneralConfig;
  quickPrompts: QuickPrompt[];
}

export interface HotkeyConflict {
  name: string;
  shortcut: string;
  error: string;
}

export interface SaveConfigResult {
  config: AppConfig;
  hotkeyConflicts: HotkeyConflict[];
}

export interface ConnectionTestResult {
  ok: boolean;
  latencyMs: number;
  replyPreview: string;
  visionTested: boolean;
  visionOk?: boolean;
  visionNote?: string;
}

export interface RemoteModelInfo {
  id: string;
  ownedBy?: string;
  capabilities?: ModelCapabilities;
}

export interface FetchModelsResult {
  models: RemoteModelInfo[];
  latencyMs: number;
  endpoint: string;
}

export interface CacheStats {
  entryCount: number;
  dbSizeBytes: number;
}

export type IntensiveMode = "auto" | "word" | "phrase" | "sentence" | "zh_to_en";
export type ResolvedIntensiveMode = "word" | "phrase" | "sentence" | "zh_to_en";

export type ResultCardKind =
  | "translate"
  | "intensive"
  | "screenshot_translate"
  | "screenshot_vlm_translate"
  | "screenshot_ocr_empty"
  | "screenshot_recognizing"
  | "screenshot_ocr_recognizing"
  | "screenshot_ocr_result";

export interface ResultCardInitPayload {
  taskId: string;
  kind: ResultCardKind;
  payload?: TextPayload;
  imageDataUrl?: string;
  targetLang: string;
  requestedMode: IntensiveMode;
  statusMessage?: string;
}

export type AiErrorKind =
  | "unauthorized401"
  | "forbidden403"
  | "rate_limit429"
  | "proxy_failed"
  | "timeout"
  | "network"
  | "invalid_response"
  | "missing_config"
  | "cancelled";

export interface AiError {
  kind: AiErrorKind;
  message: string;
  statusCode?: number;
}

export interface WebSearchSource {
  title: string;
  url: string;
  snippet?: string;
}

export type AiStreamEvent =
  | {
      event: "started";
      requestId: string;
      modelId: string;
      resolvedMode?: ResolvedIntensiveMode;
      fromCache: boolean;
    }
  | {
      event: "delta";
      requestId: string;
      delta: string;
    }
  | {
      event: "reasoning_delta";
      requestId: string;
      delta: string;
    }
  | {
      event: "tool_status";
      requestId: string;
      message: string;
    }
  | {
      event: "done";
      requestId: string;
      fullText: string;
      elapsedMs: number;
      fromCache: boolean;
      finishReason?: string | null;
      sources?: WebSearchSource[];
    }
  | {
      event: "error";
      requestId: string;
      error: AiError;
    };

export interface AskAiTurn {
  role: "user" | "assistant";
  content: string;
  images?: string[];
  sources?: WebSearchSource[];
}

export interface AskAiSessionState {
  sessionId: string;
  selectedText?: string;
  imageDataUrl?: string;
  sourceApp?: string;
  title?: string;
  turns: AskAiTurn[];
  pinned: boolean;
  updatedAt?: number;
}

export interface AskAiSessionSummary {
  sessionId: string;
  title?: string;
  preview: string;
  sourceApp?: string;
  turnCount: number;
  hasImage: boolean;
  updatedAt?: number;
}

export interface LogInfo {
  dataDir: string;
  logPath: string;
  content: string;
}

export type ToastTone = "info" | "success" | "warning" | "error";

export interface ToastState {
  message: string;
  tone: ToastTone;
}
