/**
 * One language catalog for the launcher rail and the preferences surface.
 *
 * `source` accepts `auto` (let the pipeline detect it); a target is always a
 * concrete BCP-47 tag. The three quick entries are the product defaults; the
 * longer list feeds the dropdowns for any other target.
 */

export interface LanguageOption {
  readonly value: string;
  readonly label: string;
  readonly short: string;
}

export const QUICK_LANGUAGES: readonly LanguageOption[] = [
  { value: "zh-Hans", label: "简体中文", short: "中文" },
  { value: "ja", label: "日本語", short: "日语" },
  { value: "en", label: "English", short: "英语" },
];

export const AUTO_LANGUAGE: LanguageOption = {
  value: "auto",
  label: "自动检测",
  short: "自动",
};

export const TARGET_LANGUAGES: readonly LanguageOption[] = [
  ...QUICK_LANGUAGES,
  { value: "zh-Hant", label: "繁體中文", short: "繁体" },
  { value: "ko", label: "한국어", short: "韩语" },
  { value: "fr", label: "Français", short: "法语" },
  { value: "de", label: "Deutsch", short: "德语" },
  { value: "es", label: "Español", short: "西语" },
  { value: "pt", label: "Português", short: "葡语" },
  { value: "it", label: "Italiano", short: "意语" },
  { value: "ru", label: "Русский", short: "俄语" },
  { value: "ar", label: "العربية", short: "阿语" },
  { value: "hi", label: "हिन्दी", short: "印地" },
  { value: "th", label: "ไทย", short: "泰语" },
  { value: "vi", label: "Tiếng Việt", short: "越语" },
  { value: "tr", label: "Türkçe", short: "土语" },
];

export const SOURCE_LANGUAGES: readonly LanguageOption[] = [
  AUTO_LANGUAGE,
  ...TARGET_LANGUAGES,
];

export const UI_LANGUAGES: readonly LanguageOption[] = QUICK_LANGUAGES;

const BY_VALUE = new Map(TARGET_LANGUAGES.map((language) => [language.value, language]));

export function languageLabel(value: string): string {
  if (value === AUTO_LANGUAGE.value) return AUTO_LANGUAGE.label;
  return BY_VALUE.get(value)?.label ?? value;
}

export function shortLanguage(value: string): string {
  if (value === AUTO_LANGUAGE.value) return AUTO_LANGUAGE.short;
  return BY_VALUE.get(value)?.short ?? value;
}
