export const MAX_PENDING_IMAGES = 4;
export const MAX_IMAGE_FILE_BYTES = 20 * 1024 * 1024; // 20 MiB
export const MAX_IMAGE_EDGE = 2048;
export const MAX_PNG_DATA_URL_CHARS = 4 * 1024 * 1024; // ~3 MiB raw PNG

const SUPPORTED_IMAGE_MIMES = new Set([
  "image/png",
  "image/jpeg",
  "image/jpg",
  "image/webp",
  "image/gif",
  "image/bmp",
]);

const SUPPORTED_IMAGE_EXT_RE = /\.(png|jpe?g|webp|gif|bmp)$/i;

export interface ClipboardItemLike {
  kind?: string;
  type?: string;
  getAsFile?: () => File | null;
}

export interface ClipboardDataLike {
  items?: ArrayLike<ClipboardItemLike> | null;
  files?: ArrayLike<File> | null;
}

/** Return true if a file-like object has a supported image MIME type (or filename extension when MIME is empty). */
export function isSupportedImageFile(file: { type?: string; name?: string }): boolean {
  const mime = (file.type ?? "").trim().toLowerCase();
  if (mime) {
    return SUPPORTED_IMAGE_MIMES.has(mime);
  }
  const name = (file.name ?? "").trim();
  return name.length > 0 && SUPPORTED_IMAGE_EXT_RE.test(name);
}

/** Extract supported image `File` objects from a paste event's `clipboardData`. */
export function extractClipboardImageFiles(
  clipboardData: ClipboardDataLike | null | undefined
): File[] {
  if (!clipboardData) return [];
  const out: File[] = [];

  if (clipboardData.items) {
    for (let i = 0; i < clipboardData.items.length; i += 1) {
      const item = clipboardData.items[i];
      if (!item || item.kind !== "file") continue;
      if (typeof item.getAsFile !== "function") continue;
      const file = item.getAsFile();
      if (!file) continue;
      if (isSupportedImageFile({ type: item.type || file.type, name: file.name })) {
        out.push(file);
      }
    }
  }

  if (out.length === 0 && clipboardData.files) {
    for (let i = 0; i < clipboardData.files.length; i += 1) {
      const file = clipboardData.files[i];
      if (file && isSupportedImageFile(file)) {
        out.push(file);
      }
    }
  }

  return out;
}

/** Compute proportional dimensions so `max(width, height) <= maxEdge` while staying at least 1×1. */
export function computeScaledDimensions(
  width: number,
  height: number,
  maxEdge: number = MAX_IMAGE_EDGE
): { width: number; height: number; scaled: boolean } {
  const safeW = Math.max(1, Math.round(width));
  const safeH = Math.max(1, Math.round(height));
  const limit = Math.max(1, Math.round(maxEdge));
  const maxSide = Math.max(safeW, safeH);
  if (maxSide <= limit) {
    return { width: safeW, height: safeH, scaled: false };
  }
  const ratio = limit / maxSide;
  return {
    width: Math.max(1, Math.round(safeW * ratio)),
    height: Math.max(1, Math.round(safeH * ratio)),
    scaled: true,
  };
}

function loadImageElement(file: File): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const objectUrl = URL.createObjectURL(file);
    const img = new Image();
    img.onload = () => {
      URL.revokeObjectURL(objectUrl);
      resolve(img);
    };
    img.onerror = () => {
      URL.revokeObjectURL(objectUrl);
      reject(new Error("无法解析该图片文件"));
    };
    img.src = objectUrl;
  });
}

/**
 * Decode, optionally downscale, and encode a pasted/selected image file into a data URL
 * suitable for VLM APIs and disk offloading.
 */
export async function normalizeImageFileToDataUrl(
  file: File,
  maxEdge: number = MAX_IMAGE_EDGE
): Promise<string> {
  if (!isSupportedImageFile(file)) {
    throw new Error("不支持的图片格式（支持 PNG、JPG、WebP、GIF、BMP）");
  }
  if (file.size > MAX_IMAGE_FILE_BYTES) {
    throw new Error("图片过大（最大支持 20 MB）");
  }

  let width = 0;
  let height = 0;
  let bitmap: ImageBitmap | null = null;
  let imgEl: HTMLImageElement | null = null;

  try {
    if (typeof createImageBitmap === "function") {
      try {
        bitmap = await createImageBitmap(file);
        width = bitmap.width;
        height = bitmap.height;
      } catch {
        bitmap = null;
      }
    }

    if (!bitmap) {
      imgEl = await loadImageElement(file);
      width = imgEl.naturalWidth || imgEl.width;
      height = imgEl.naturalHeight || imgEl.height;
    }

    if (width <= 0 || height <= 0) {
      throw new Error("无法读取图片尺寸");
    }

    const scaled = computeScaledDimensions(width, height, maxEdge);
    const canvas = document.createElement("canvas");
    canvas.width = scaled.width;
    canvas.height = scaled.height;
    const ctx = canvas.getContext("2d");
    if (!ctx) {
      throw new Error("浏览器 Canvas 上下文不可用");
    }

    const mime = (file.type ?? "").trim().toLowerCase();
    const isJpeg = mime === "image/jpeg" || mime === "image/jpg" || /\.jpe?g$/i.test(file.name ?? "");
    if (isJpeg) {
      ctx.fillStyle = "#ffffff";
      ctx.fillRect(0, 0, scaled.width, scaled.height);
    }

    ctx.drawImage(bitmap ?? imgEl!, 0, 0, scaled.width, scaled.height);

    if (isJpeg) {
      return canvas.toDataURL("image/jpeg", 0.92);
    }

    const pngUrl = canvas.toDataURL("image/png");
    if (pngUrl.length > MAX_PNG_DATA_URL_CHARS) {
      // Composite a white backdrop behind any transparent pixels before JPEG encoding
      ctx.save();
      ctx.globalCompositeOperation = "destination-over";
      ctx.fillStyle = "#ffffff";
      ctx.fillRect(0, 0, scaled.width, scaled.height);
      ctx.restore();
      return canvas.toDataURL("image/jpeg", 0.9);
    }
    return pngUrl;
  } finally {
    bitmap?.close();
  }
}
