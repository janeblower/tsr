import type { Result } from "../../shared/types.ts";

/** Both lists, each torrent once, the best seeded first. */
export function merge(known: ReadonlyArray<Result>, more: ReadonlyArray<Result>): Array<Result> {
  const all = new Map([...known, ...more].map((result) => [result.link, result]));
  return Array.from(all.values()).sort((a, b) => (b.seeders ?? -1) - (a.seeders ?? -1));
}
