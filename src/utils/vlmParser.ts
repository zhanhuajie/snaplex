const PARTIAL_TAG_PREFIXES = [
  "<translation>",
  "</translation>",
  "<source>",
  "</source>",
];

/**
 * Strips any incomplete trailing XML delimiter fragment during streaming
 * (e.g. `<`, `<t`, `<trans`, `</trans`, `<sou`, `</sour`) so raw half-tags never flicker.
 */
function stripTrailingPartialTag(text: string): string {
  const lastLt = text.lastIndexOf("<");
  if (lastLt === -1) return text;
  const tail = text.slice(lastLt);
  if (tail.includes(">")) return text;
  const lowerTail = tail.toLowerCase();
  if (PARTIAL_TAG_PREFIXES.some((tag) => tag.startsWith(lowerTail))) {
    return text.slice(0, lastLt);
  }
  return text;
}

/**
 * Parses `<translation>...</translation>` and `<source>...</source>` blocks from VLM output,
 * gracefully hiding partial opening/closing XML tags while the response is still streaming.
 */
export function parseVlmTags(
  raw: string,
  isStreaming = false
): { translation: string; source: string | null } {
  const cleaned = isStreaming ? stripTrailingPartialTag(raw) : raw;
  const tOpen = cleaned.indexOf("<translation>");
  const sOpen = cleaned.indexOf("<source>");

  if (tOpen === -1 && sOpen === -1) {
    // While streaming, if only a leading partial tag like `<trans` arrived, hide it cleanly
    return { translation: cleaned.trim(), source: null };
  }

  let translation = "";
  if (tOpen !== -1) {
    const afterOpen = cleaned.slice(tOpen + "<translation>".length);
    const tClose = afterOpen.indexOf("</translation>");
    const slice = tClose !== -1 ? afterOpen.slice(0, tClose) : afterOpen;
    translation = (isStreaming ? stripTrailingPartialTag(slice) : slice).trim();
  } else if (sOpen > 0) {
    translation = cleaned.slice(0, sOpen).trim();
  }

  let source: string | null = null;
  if (sOpen !== -1) {
    const afterOpen = cleaned.slice(sOpen + "<source>".length);
    const sClose = afterOpen.indexOf("</source>");
    const slice = sClose !== -1 ? afterOpen.slice(0, sClose) : afterOpen;
    const trimmed = (isStreaming ? stripTrailingPartialTag(slice) : slice).trim();
    source = trimmed.length > 0 ? trimmed : null;
  }

  return { translation, source };
}
