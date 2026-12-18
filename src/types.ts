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

export interface ProviderPreset {
  id: string;
  name: string;
  baseUrl: string;
  sampleModels: string[];
  requiresApiKey: boolean;
  supportsVision: boolean;
}
