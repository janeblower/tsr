import { createSignal } from "solid-js";
import { keep, recall } from "./storage.ts";

export type Lang = "ru" | "en";
export const LANGS: ReadonlyArray<Lang> = ["ru", "en"];
const KEY = "tsr-lang";

function initial(): Lang {
  const kept = recall(KEY);
  return LANGS.find((known) => known === kept) ?? (navigator.language.startsWith("ru") ? "ru" : "en");
}

const [lang, setSignal] = createSignal<Lang>(initial());
export { lang };

export function setLang(next: Lang): void {
  setSignal(next);
  keep(KEY, next);
}

type Text = string | ((...args: Array<never>) => string);

/** The texts of a section. Call the result where the text is shown, so it follows the language. */
export const dictionary =
  <T extends Record<string, Text>>(ru: T, en: NoInfer<T>): (() => T) =>
  () =>
    lang() === "ru" ? ru : en;

/** The form of a word for a number: one, few and many in Russian, one and many in English. */
export function plural(count: number, ...forms: ReadonlyArray<string>): string {
  const last = forms.length - 1;
  const at = { zero: last, one: 0, two: 1, few: 1, many: 2, other: last }[new Intl.PluralRules(lang()).select(count)];
  return forms[at] || "";
}
