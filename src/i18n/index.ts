import type { Locale } from "@/types/ipc";
import { en, type TranslationDict, type TranslationKey } from "./en";
import { th } from "./th";

export type { TranslationDict, TranslationKey };
export { en, th };

const DICTIONARIES: Record<Locale, TranslationDict> = {
  en,
  th,
};

export function translate(
  locale: Locale,
  key: TranslationKey,
  params?: Record<string, string | number>,
): string {
  const dict = DICTIONARIES[locale] ?? en;
  let value = dict[key] ?? en[key] ?? key;

  if (params) {
    for (const [paramKey, paramValue] of Object.entries(params)) {
      value = value.split(`{${paramKey}}`).join(String(paramValue));
    }
  }

  return value;
}

export function createTranslator(locale: Locale) {
  return (key: TranslationKey, params?: Record<string, string | number>) =>
    translate(locale, key, params);
}
