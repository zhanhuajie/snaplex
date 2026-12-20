import type { AskAiSessionState, AskAiSessionSummary, AskAiTurn } from "../types.ts";

export interface MergeSameSessionOptions {
  isQuick: boolean;
  isStreaming: boolean;
  hasPendingLocalQuoteEdit: boolean;
}

export function truncatePreviewLine(raw: string, maxLen: number): string {
  const firstLine = raw
    .split(/\r?\n/)
    .map((l) => l.trim())
    .find((l) => l.length > 0);
  if (!firstLine) return "";
  const chars = Array.from(firstLine);
  if (chars.length <= maxLen) return firstLine;
  return `${chars.slice(0, maxLen).join("")}…`;
}

export function sessionHasContent(s: AskAiSessionState): boolean {
  return (
    Array.isArray(s.turns) &&
    s.turns.some(
      (t) =>
        t.content.trim().length > 0 ||
        (Array.isArray(t.images) &&
          t.images.some((u) => typeof u === "string" && u.trim().length > 0))
    )
  );
}

export function deriveSessionTitle(s: AskAiSessionState): string {
  if (s.title && s.title.trim()) {
    return truncatePreviewLine(s.title, 34);
  }
  const firstUser = s.turns.find(
    (t) => t.role === "user" && t.content.trim().length > 0
  );
  if (firstUser) {
    return truncatePreviewLine(firstUser.content, 34);
  }
  if (typeof s.selectedText === "string" && s.selectedText.trim()) {
    return `引用: ${truncatePreviewLine(s.selectedText, 28)}`;
  }
  const hasAnyImage =
    (typeof s.imageDataUrl === "string" && s.imageDataUrl.trim().length > 0) ||
    (Array.isArray(s.turns) &&
      s.turns.some(
        (t) =>
          Array.isArray(t.images) &&
          t.images.some((u) => typeof u === "string" && u.trim().length > 0)
      ));
  if (hasAnyImage) {
    return "截图提问";
  }
  return "新会话";
}

export function deriveSummaryTitle(s: AskAiSessionSummary): string {
  if (s.title && s.title.trim()) {
    return truncatePreviewLine(s.title, 34);
  }
  if (s.preview && s.preview.trim()) {
    return truncatePreviewLine(s.preview, 34);
  }
  return s.hasImage ? "截图提问" : "新会话";
}

export function summarizeAskAiSession(s: AskAiSessionState): AskAiSessionSummary {
  const hasImage =
    (typeof s.imageDataUrl === "string" && s.imageDataUrl.trim().length > 0) ||
    (Array.isArray(s.turns) &&
      s.turns.some(
        (t) =>
          Array.isArray(t.images) &&
          t.images.some((u) => typeof u === "string" && u.trim().length > 0)
      ));
  const firstUser = s.turns.find(
    (t) => t.role === "user" && t.content.trim().length > 0
  );
  let preview = "新会话";
  if (firstUser) {
    preview = truncatePreviewLine(firstUser.content, 34);
  } else if (typeof s.selectedText === "string" && s.selectedText.trim()) {
    preview = `引用: ${truncatePreviewLine(s.selectedText, 28)}`;
  } else if (hasImage) {
    preview = "截图提问";
  }

  return {
    sessionId: s.sessionId,
    title: typeof s.title === "string" && s.title.trim() ? s.title.trim() : undefined,
    preview,
    sourceApp:
      typeof s.sourceApp === "string" && s.sourceApp.trim()
        ? s.sourceApp.trim()
        : undefined,
    turnCount: Array.isArray(s.turns) ? s.turns.length : 0,
    hasImage,
    updatedAt: typeof s.updatedAt === "number" ? s.updatedAt : undefined,
  };
}

export function normalizeSessionSummary(
  raw: AskAiSessionSummary
): AskAiSessionSummary {
  return {
    sessionId: typeof raw.sessionId === "string" ? raw.sessionId : "",
    title:
      typeof raw.title === "string" && raw.title.trim()
        ? raw.title.trim()
        : undefined,
    preview: typeof raw.preview === "string" ? raw.preview : "",
    sourceApp:
      typeof raw.sourceApp === "string" && raw.sourceApp.trim()
        ? raw.sourceApp.trim()
        : undefined,
    turnCount:
      typeof raw.turnCount === "number" && Number.isFinite(raw.turnCount)
        ? Math.max(0, Math.floor(raw.turnCount))
        : 0,
    hasImage: Boolean(raw.hasImage),
    updatedAt: typeof raw.updatedAt === "number" ? raw.updatedAt : undefined,
  };
}

/**
 * Safely merge an incoming `ask-ai-session-update` payload that shares the same `sessionId`
 * as the currently displayed session (e.g. promoting Quick Ask AI into an already-open Formal
 * Ask AI window), without clobbering active streaming or unsaved local quote edits, and without
 * reverting to an older snapshot.
 */
export function mergeSameSessionUpdate(
  prev: AskAiSessionState,
  incoming: AskAiSessionState,
  opts: MergeSameSessionOptions
): AskAiSessionState {
  const prevUpdatedAt = prev.updatedAt ?? 0;
  const incomingUpdatedAt = incoming.updatedAt ?? 0;
  const incomingHasNewerTurns = incoming.turns.length > prev.turns.length;
  const incomingHasNewerTimestamp = incomingUpdatedAt > prevUpdatedAt;
  const incomingSameSecondContextUpdate =
    incoming.turns.length === prev.turns.length &&
    incomingUpdatedAt >= prevUpdatedAt &&
    (incoming.selectedText !== prev.selectedText ||
      incoming.imageDataUrl !== prev.imageDataUrl);

  const shouldSyncContent =
    !opts.isStreaming &&
    !opts.hasPendingLocalQuoteEdit &&
    (incomingHasNewerTurns || incomingHasNewerTimestamp || incomingSameSecondContextUpdate);

  if (shouldSyncContent) {
    return {
      ...prev,
      ...incoming,
      title: incoming.title ?? prev.title,
      pinned: opts.isQuick ? incoming.pinned : false,
    };
  }

  return {
    ...prev,
    title: incoming.title ?? prev.title,
    pinned: opts.isQuick ? incoming.pinned : false,
  };
}

export interface RegenerateTurnPlan {
  baseTurns: AskAiTurn[];
  question: string;
  images: string[];
}

/**
 * Resolve effective image attachments for a submitted question.
 * When `imagesOverride` is explicitly passed (including an empty array `[]` for regenerating a
 * text-only turn), composer `pendingImages` are NEVER pulled in.
 */
export function resolveQuestionImages(
  imagesOverride: readonly string[] | undefined,
  pendingImages: readonly string[]
): string[] {
  const source = imagesOverride !== undefined ? imagesOverride : pendingImages;
  return source.filter((u) => typeof u === "string" && u.trim().length > 0);
}

/** True only when `turns[idx]` is the final assistant reply preceded by a user turn. */
export function canRegenerateAssistantTurn(
  turns: readonly AskAiTurn[],
  idx: number
): boolean {
  return (
    idx > 0 &&
    idx === turns.length - 1 &&
    turns[idx]?.role === "assistant" &&
    turns[idx - 1]?.role === "user"
  );
}

/** Build the replay plan for regenerating the last assistant reply without hijacking composer state. */
export function resolveRegenerateLastAction(
  turns: readonly AskAiTurn[]
): RegenerateTurnPlan | null {
  if (turns.length === 0) return null;
  const copy = [...turns];
  if (copy[copy.length - 1]?.role === "assistant") {
    copy.pop();
  }
  const lastUser = copy.pop();
  if (!lastUser || lastUser.role !== "user") return null;
  return {
    baseTurns: copy,
    question: lastUser.content,
    images: Array.isArray(lastUser.images) ? [...lastUser.images] : [],
  };
}

/** Build the replay plan for retrying a failed turn (trailing user turn or assistant turn). */
export function resolveRetryFailedAction(
  turns: readonly AskAiTurn[]
): RegenerateTurnPlan | null {
  if (turns.length === 0) return null;
  const copy = [...turns];
  const last = copy[copy.length - 1];
  if (last?.role === "user") {
    copy.pop();
    return {
      baseTurns: copy,
      question: last.content,
      images: Array.isArray(last.images) ? [...last.images] : [],
    };
  }
  return resolveRegenerateLastAction(turns);
}
