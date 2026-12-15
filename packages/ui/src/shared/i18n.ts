import { createContext, useCallback, useContext } from "react";
import type { Language } from "@iwr/protocol";
import { appStrings } from "../app/strings";
import { viewerStrings } from "../viewer/strings";
import { sharedStrings } from "./strings";

/**
 * Tiny i18n. Each area owns its own dictionary file:
 *   src/shared/strings.ts  (common words: ok/cancel/...)
 *   src/app/strings.ts     (home, settings, approval, control bar)
 *   src/viewer/strings.ts  (viewer, toolbar, file panel, touch)
 * Keys are namespaced by area prefix ("common.", "app.", "viewer.") so dictionaries never collide.
 * Placeholders: "{name}".
 */
export type Dict = Record<string, string>;
export type Dictionaries = Record<Language, Dict>;

const dicts: Dictionaries = {
  "zh-CN": { ...sharedStrings["zh-CN"], ...appStrings["zh-CN"], ...viewerStrings["zh-CN"] },
  en: { ...sharedStrings.en, ...appStrings.en, ...viewerStrings.en },
};

export function translate(lang: Language, key: string, params?: Record<string, string | number>): string {
  const s = dicts[lang][key] ?? dicts["zh-CN"][key] ?? key;
  return params ? s.replace(/\{(\w+)\}/g, (_, k: string) => (params[k] !== undefined ? String(params[k]) : `{${k}}`)) : s;
}

export const LanguageContext = createContext<Language>("zh-CN");

export type TFunction = (key: string, params?: Record<string, string | number>) => string;

export function useT(): TFunction {
  const lang = useContext(LanguageContext);
  return useCallback((key: string, params?: Record<string, string | number>) => translate(lang, key, params), [lang]);
}
