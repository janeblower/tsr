import { lang } from "./i18n.ts";

const UNITS = { ru: ["Б", "КБ", "МБ", "ГБ", "ТБ"], en: ["B", "KB", "MB", "GB", "TB"] };
const SECOND = { ru: "с", en: "s" };

/** A fraction as the language writes it, with so many digits at most. */
export const number = (value: number, digits: number): string => value.toLocaleString(lang(), { maximumFractionDigits: digits });

/** Bytes, in units of 1024. */
export function size(bytes: number): string {
  let unit = 0;
  let value = bytes;
  // What rounds to 1024 goes to the next unit.
  while (value >= 1023.5 && unit < 4) {
    value /= 1024;
    unit += 1;
  }
  return `${number(value, unit > 0 && value < 99.95 ? 1 : 0)}\u00a0${UNITS[lang()][unit]}`;
}

/** Bytes per second. */
export const speed = (bytes: number): string => `${size(bytes)}/${SECOND[lang()]}`;

/** A place in a film, as players show it. */
export function clock(seconds: number): string {
  const whole = Math.max(0, Math.floor(seconds));
  const parts = [Math.floor(whole / 60) % 60, whole % 60].map((part) => String(part).padStart(2, "0"));
  return whole >= 3600 ? `${Math.floor(whole / 3600)}:${parts.join(":")}` : parts.join(":").replace(/^0/, "");
}

/** The day of a Unix time in seconds. */
export const date = (seconds: number): string =>
  new Date(seconds * 1000).toLocaleDateString(lang(), { dateStyle: "medium" }).replace(/ /g, "\u00a0");

/** A share from 0 to 1. */
export const percent = (share: number): string => share.toLocaleString(lang(), { style: "percent" });
