import { getTargetLanguageLabel } from "./targetLanguages.ts";
import type {
  AskAiTurn,
  ResolvedIntensiveMode,
  ResultCardInitPayload,
  TextPayload,
} from "../types.ts";

export interface ResultCardAskAiHandoff {
  payload: TextPayload | null;
  imageDataUrl: string | null;
  initialTurns: AskAiTurn[];
  initialQuestion: string | null;
  openFormal: boolean;
}

const INTENSIVE_MODE_LABELS: Record<ResolvedIntensiveMode, string> = {
  word: "单词",
  phrase: "短语",
  sentence: "句子",
  zh_to_en: "中译英",
};

function clipSnippet(raw: string, maxChars: number): string {
  const firstLine = raw
    .split(/\r?\n/)
    .map((l) => l.trim())
    .find((l) => l.length > 0);
  if (!firstLine) return "";
  const chars = Array.from(firstLine);
  if (chars.length <= maxChars) return firstLine;
  return `${chars.slice(0, maxChars).join("")}…`;
}

/**
 * Build the IPC payload for handing off a Result Card (English Intensive Reading,
 * quick translate, VLM screenshot translate, or OCR result) into an Ask AI session,
 * preserving full generated output and surrounding sentence context.
 */
export function buildResultCardAskAiHandoff(params: {
  task: ResultCardInitPayload | null;
  sourceText: string | null;
  displayBody: string;
  resolvedMode: ResolvedIntensiveMode;
  followUpQuestion?: string;
  openFormal?: boolean;
}): ResultCardAskAiHandoff | null {
  const { task, sourceText, displayBody, resolvedMode, followUpQuestion, openFormal } = params;
  const trimmedSource = sourceText?.trim() || task?.payload?.text?.trim() || "";
  const trimmedBody = displayBody.trim();
  const surrounding = task?.payload?.surroundingSentence?.trim() || "";
  const hasDistinctSurrounding = Boolean(surrounding && surrounding !== trimmedSource);

  let initialTurns: AskAiTurn[] = [];
  if (task?.kind === "intensive" && trimmedBody) {
    const modeLabel = INTENSIVE_MODE_LABELS[resolvedMode] ?? "句子";
    const userLines = [
      `英语精翻（${modeLabel}）：${clipSnippet(trimmedSource || "选中内容", 36)}`,
    ];
    if (hasDistinctSurrounding) {
      userLines.push(`所在句语境：${surrounding}`);
    }
    initialTurns = [
      { role: "user", content: userLines.join("\n") },
      { role: "assistant", content: trimmedBody },
    ];
  } else if (
    (task?.kind === "translate" || task?.kind === "screenshot_translate") &&
    trimmedBody &&
    trimmedSource
  ) {
    const lang = getTargetLanguageLabel(task.targetLang);
    const userLines = [`翻译为${lang}：${clipSnippet(trimmedSource, 36)}`];
    if (hasDistinctSurrounding) {
      userLines.push(`所在句语境：${surrounding}`);
    }
    initialTurns = [
      { role: "user", content: userLines.join("\n") },
      { role: "assistant", content: trimmedBody },
    ];
  } else if (task?.kind === "screenshot_vlm_translate" && trimmedBody) {
    const lang = getTargetLanguageLabel(task.targetLang);
    initialTurns = [
      { role: "user", content: `截图翻译（${lang}）` },
      { role: "assistant", content: trimmedBody },
    ];
  }

  const imageDataUrl =
    task?.kind === "screenshot_vlm_translate" ? task.imageDataUrl?.trim() || null : null;
  const payloadText =
    trimmedSource || (task?.kind !== "screenshot_vlm_translate" ? trimmedBody : "");
  const payload: TextPayload | null = payloadText
    ? {
        text: payloadText,
        surroundingSentence: task?.payload?.surroundingSentence,
        sourceApp: task?.payload?.sourceApp ?? "Snaplex",
        sourceType: task?.payload?.sourceType ?? "selection",
      }
    : null;
  const initialQuestion = followUpQuestion?.trim() || null;

  if (!payload && !imageDataUrl && initialTurns.length === 0 && !initialQuestion) {
    return null;
  }

  return {
    payload,
    imageDataUrl,
    initialTurns,
    initialQuestion,
    openFormal: Boolean(openFormal),
  };
}
