import { clock, size, speed } from "../../shared/format.ts";
import { lang } from "../../shared/i18n.ts";
import type { Trouble } from "../../shared/types.ts";
import { t } from "./text.ts";

/** Nothing for what is not known. */
export const bytes = (value?: number): string => (value === undefined ? "" : size(value));
export const rate = (value?: number): string => (value ? speed(value) : "");
export const millis = (value?: number): string => (value === undefined ? "" : clock(value / 1000));
export const yes = (value: boolean): string => (value ? t().yes : t().no);
export const fraction = (value: number, digits: number): string =>
  value.toLocaleString(lang(), { minimumFractionDigits: digits, maximumFractionDigits: digits });
export const ratio = (given: number, got: number): string => (got ? fraction(given / got, 2) : "");
const TROUBLES = {
  trackers: "troubleTrackers",
  nobody: "troubleNobody",
  unreachable: "troubleUnreachable",
  stalled: "troubleStalled",
} as const;
export const troubleName = (trouble?: Trouble): string => (trouble ? t()[TROUBLES[trouble]] : "");

/** Counts under the words people read. */
export const worded = (counts: Record<string, number>): Record<string, number> =>
  Object.fromEntries(Object.entries(counts).map(([name, count]) => [t().word(name), count]));

/** A page of statistics about one torrent. */
export const statsOf = (hash: string): string => `#/stats/torrents/${hash}`;
