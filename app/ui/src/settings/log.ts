import type { ServerState, Setting } from "../types.ts";

export type Level = "debug" | "info" | "warn";
export const LEVELS: ReadonlyArray<Level> = ["debug", "info", "warn"];

/** The lines of the log, the newest at the end. What a site says may take several, but only the first has a time. */
export const linesOf = (log: string): Array<string> =>
  log
    .trimEnd()
    .split(/\n(?=[\d-]+T[\d:]+Z )/)
    .filter(Boolean);

export function read(line: string): { time?: Date; level: Level; text: string } {
  const [, time, name, text = line] = /^(\S+Z) (\w+) +(.*)$/s.exec(line) ?? [];
  return { time: time === undefined ? undefined : new Date(time), level: LEVELS.find((level) => level === name) ?? "info", text };
}

/** The log without what may let others in: a tracker that refuses may name the key of a user. The start tells one torrent from another. */
export const masked = (log: string): string => log.replace(/([0-9a-z]{8})[0-9a-z]{12,}/gi, "$1…");

const PLAIN = /^(off|auto|on|warn|info|debug|(\d+\.){3}\d+:\d+|\[[\da-f:]+\]:\d+)$/;

/** A value as others may see it. Of a text it is told only that there is one: it may be a password, a path or an address with a key in it. */
const shown = (value: unknown): string =>
  Array.isArray(value) ? `${value.length} set` : typeof value === "string" && !PLAIN.test(value) ? "set" : String(value);

/** All that helps to find a mistake, for a letter to those who can. In English, whatever the page speaks. */
export function reportOf(state: ServerState, settings: Record<string, Setting<unknown>>, log: string, browser: string): string {
  const { version, system, log: _, ...counts } = state;
  return [
    `TSR ${version}, ${system}`,
    browser,
    "",
    ...Object.entries(counts).map(([name, count]) => `${name}: ${count}`),
    "",
    ...Object.entries(settings)
      .filter(([, { source }]) => source !== "default")
      .map(([name, { value, source }]) => `${name}: ${shown(value)} (${source})`),
    "",
    log,
  ].join("\n");
}
