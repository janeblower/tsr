import { createSignal } from "solid-js";
import { keep, recall } from "./storage.ts";

export type Theme = "system" | "light" | "dark";
export const THEMES: ReadonlyArray<Theme> = ["system", "light", "dark"];
const KEY = "tsr-theme";

export type Accent = "orange" | "blue" | "green" | "violet";
export const ACCENTS: ReadonlyArray<Accent> = ["orange", "blue", "green", "violet"];
const ACCENT_KEY = "tsr-accent";
const keptAccent = recall(ACCENT_KEY);
const [accent, setAccentSignal] = createSignal<Accent>(ACCENTS.find((known) => known === keptAccent) ?? "orange");
export { accent };

const kept = recall(KEY);
const [theme, setSignal] = createSignal<Theme>(THEMES.find((known) => known === kept) ?? "system");
export { theme };

const systemDark = matchMedia("(prefers-color-scheme: dark)");

function apply(next: Theme): void {
  const dark = next === "dark" || (next === "system" && systemDark.matches);
  document.documentElement.dataset.theme = dark ? "dark" : "light";
  // An installed page has the bar of the system above it, which takes the colour of the header.
  const background = getComputedStyle(document.documentElement).getPropertyValue("--surface").trim();
  document.querySelector("meta[name=theme-color]")?.setAttribute("content", background);
}

apply(theme());
document.documentElement.dataset.accent = accent();
systemDark.addEventListener("change", () => apply(theme()));

export function setTheme(next: Theme): void {
  setSignal(next);
  apply(next);
  keep(KEY, next);
}

export function setAccent(next: Accent): void {
  setAccentSignal(next);
  document.documentElement.dataset.accent = next;
  keep(ACCENT_KEY, next);
}
