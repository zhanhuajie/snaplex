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
