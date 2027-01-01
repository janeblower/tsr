import { createSignal } from "solid-js";
import { keep, recall } from "./storage.ts";

export type Theme = "system" | "light" | "dark";
export const THEMES: ReadonlyArray<Theme> = ["system", "light", "dark"];
const KEY = "tsr-theme";

const kept = recall(KEY);
const [theme, setSignal] = createSignal<Theme>(THEMES.find((known) => known === kept) ?? "system");
export { theme };

const systemDark = matchMedia("(prefers-color-scheme: dark)");

function apply(next: Theme): void {
  const dark = next === "dark" || (next === "system" && systemDark.matches);
  document.documentElement.dataset.theme = dark ? "dark" : "light";
  // An installed page has the bar of the system above it, which takes this colour.
  const background = getComputedStyle(document.documentElement).getPropertyValue("--bg").trim();
  document.querySelector("meta[name=theme-color]")?.setAttribute("content", background);
}

apply(theme());
systemDark.addEventListener("change", () => apply(theme()));

export function setTheme(next: Theme): void {
  setSignal(next);
  apply(next);
  keep(KEY, next);
}
