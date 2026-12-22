export interface TargetLanguageOption {
  code: string;
  label: string;
}

export const DEFAULT_TARGET_LANGUAGE = "zh-CN";

export const TARGET_LANGUAGE_OPTIONS: readonly TargetLanguageOption[] = [
  { code: "zh-CN", label: "简体中文" },
  { code: "zh-TW", label: "繁體中文" },
  { code: "en", label: "English" },
  { code: "ja", label: "日本語" },
  { code: "ko", label: "한국어" },
  { code: "fr", label: "Français" },
  { code: "de", label: "Deutsch" },
  { code: "es", label: "Español" },
  { code: "ru", label: "Русский" },
];

const TARGET_LANGUAGE_ALIASES: Record<string, string> = {
  zh: "zh-CN",
  zh_cn: "zh-CN",
  "zh-cn": "zh-CN",
  简体中文: "zh-CN",
  zh_tw: "zh-TW",
  "zh-tw": "zh-TW",
  "zh-hk": "zh-TW",
  zh_hk: "zh-TW",
  繁體中文: "zh-TW",
  繁体中文: "zh-TW",
  en: "en",
  "en-us": "en",
  en_us: "en",
  "en-gb": "en",
  en_gb: "en",
  english: "en",
  ja: "ja",
  "ja-jp": "ja",
  ja_jp: "ja",
  日本語: "ja",
  日语: "ja",
  ko: "ko",
  "ko-kr": "ko",
  ko_kr: "ko",
  한국어: "ko",
  韩语: "ko",
  fr: "fr",
  "fr-fr": "fr",
  fr_fr: "fr",
  français: "fr",
  法语: "fr",
  de: "de",
  "de-de": "de",
  de_de: "de",
  deutsch: "de",
  德语: "de",
  es: "es",
  "es-es": "es",
  es_es: "es",
  español: "es",
  西班牙语: "es",
  ru: "ru",
  "ru-ru": "ru",
  ru_ru: "ru",
  русский: "ru",
  俄语: "ru",
};

export function normalizeTargetLanguageCode(raw?: string | null): string {
  const trimmed = raw?.trim() ?? "";
  if (!trimmed) return DEFAULT_TARGET_LANGUAGE;
  return TARGET_LANGUAGE_ALIASES[trimmed.toLowerCase()] ?? trimmed;
}

export function getTargetLanguageLabel(raw?: string | null): string {
  const trimmed = raw?.trim() ?? "";
  if (!trimmed) return "目标语言";
  const normalized = normalizeTargetLanguageCode(trimmed);
  const match = TARGET_LANGUAGE_OPTIONS.find((item) => item.code === normalized);
  return match ? match.label : trimmed;
}

const ALPHA_CHAR_RE = /^\p{L}$/u;

function isHanCodePoint(cp: number): boolean {
  return (
    (cp >= 0x4e00 && cp <= 0x9fff) ||
    (cp >= 0x3400 && cp <= 0x4dbf) ||
    (cp >= 0xf900 && cp <= 0xfaff) ||
    (cp >= 0x20000 && cp <= 0x2a6df) ||
    (cp >= 0x2a700 && cp <= 0x2ceaf)
  );
}

function isJapaneseKanaCodePoint(cp: number): boolean {
  return (
    (cp >= 0x3041 && cp <= 0x3096) ||
    (cp >= 0x309d && cp <= 0x309f) ||
    (cp >= 0x30a1 && cp <= 0x30fa) ||
    (cp >= 0x30fc && cp <= 0x30ff) ||
    (cp >= 0x31f0 && cp <= 0x31ff) ||
    (cp >= 0xff66 && cp <= 0xff9f)
  );
}

function isKoreanHangulCodePoint(cp: number): boolean {
  return (
    (cp >= 0xac00 && cp <= 0xd7af) ||
    (cp >= 0x1100 && cp <= 0x11ff) ||
    (cp >= 0x3130 && cp <= 0x318f) ||
    (cp >= 0xa960 && cp <= 0xa97f) ||
    (cp >= 0xd7b0 && cp <= 0xd7ff)
  );
}

/**
 * Mirrors Rust `is_primarily_chinese`: returns true when text contains Han characters,
 * no Japanese kana or Korean hangul, and Han accounts for >30% of alphabetic characters.
 */
export function isPrimarilyChinese(text: string): boolean {
  let han = 0;
  let alpha = 0;
  for (const ch of text) {
    const cp = ch.codePointAt(0);
    if (cp === undefined) continue;
    if (isJapaneseKanaCodePoint(cp) || isKoreanHangulCodePoint(cp)) {
      return false;
    }
    if (isHanCodePoint(cp)) {
      han += 1;
      alpha += 1;
    } else if (ALPHA_CHAR_RE.test(ch)) {
      alpha += 1;
    }
  }
  return han > 0 && han * 10 > alpha * 3;
}

/**
 * Mirrors Rust `resolve_quick_translate_target_lang`: when configured target is default `zh-CN`
 * and source text is primarily Chinese, flips to `"en"` so UI and prompt stay consistent.
 */
export function resolveQuickTranslateTargetLang(
  sourceText?: string | null,
  configuredTargetLang?: string | null
): string {
  const normalized = normalizeTargetLanguageCode(configuredTargetLang);
  if (normalized === "zh-CN" && sourceText && isPrimarilyChinese(sourceText)) {
    return "en";
  }
  return normalized;
}

/**
 * Infers the effective target language after a VLM auto-translate completes:
 * when requested target was default `zh-CN`, extracted source is primarily Chinese,
 * and translated output is non-empty and not primarily Chinese, returns `"en"`.
 */
export function inferVlmResolvedTargetLang(
  requestedTargetLang?: string | null,
  sourceText?: string | null,
  translationText?: string | null
): string {
  const normalized = normalizeTargetLanguageCode(requestedTargetLang);
  if (
    normalized === "zh-CN" &&
    sourceText &&
    translationText &&
    translationText.trim().length > 0 &&
    isPrimarilyChinese(sourceText) &&
    !isPrimarilyChinese(translationText)
  ) {
    return "en";
  }
  return normalized;
}

export function getTargetLanguageOptions(
  current?: string | null
): TargetLanguageOption[] {
  const normalized = normalizeTargetLanguageCode(current);
  if (
    !normalized ||
    TARGET_LANGUAGE_OPTIONS.some((item) => item.code === normalized)
  ) {
    return [...TARGET_LANGUAGE_OPTIONS];
  }
  return [...TARGET_LANGUAGE_OPTIONS, { code: normalized, label: normalized }];
}
