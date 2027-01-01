import type { LogLevel } from "../../shared/types.ts";

const LEVELS: ReadonlyArray<LogLevel> = ["error", "warn", "info", "debug"];
/** Where a line has its level: `2026-12-31T08:00:00Z info  text`. */
const LEVEL = [21, 26] as const;

export const linesOf = (log: string): Array<string> => log.split("\n").filter(Boolean);

/** The lines of a level and those more important, with a text in them. */
export function pick(lines: ReadonlyArray<string>, level: LogLevel, text: string): Array<string> {
  const wanted = text.trim().toLowerCase();
  const levels = LEVELS.slice(0, LEVELS.indexOf(level) + 1);
  return lines.filter((line) => levels.some((name) => name === line.slice(...LEVEL).trim()) && line.toLowerCase().includes(wanted));
}

/** The log for people: the newest line first, in the time of this device. */
export const shown = (lines: ReadonlyArray<string>, time: Intl.DateTimeFormat): string =>
  lines
    .map((line) => line.replace(/^\d\S+Z/, (at) => time.format(new Date(at))))
    .reverse()
    .join("\n");
