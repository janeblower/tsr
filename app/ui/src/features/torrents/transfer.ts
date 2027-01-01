import { magnetUrl } from "../../shared/api.ts";
import { nameOf } from "../../shared/torrent.ts";
import type { Details, Torrent, Viewed } from "../../shared/types.ts";
import { isLink } from "./list.ts";

/** A torrent that comes from a file. */
export type Item = Details & {
  /** A magnet link, a hash or the address of a torrent file. */
  link: string;
  /** In small hexadecimal digits; what an address leads to only the server learns. */
  hash?: string;
  /** When it was added there, Unix time in seconds. */
  timestamp?: number;
  /** Where the files watched were left, in seconds, by their ids. */
  viewed: Array<[number, number]>;
};

/** The list as a file. TorrServer of lampac-nextgen reads it too, but for what was watched. */
export function write(torrents: ReadonlyArray<Torrent>, viewed: ReadonlyArray<Viewed>): string {
  const marks = new Map<string, Record<string, number>>();
  for (const { hash, file_index: file, timecode } of viewed) {
    marks.set(hash, { ...marks.get(hash), [file]: timecode });
  }
  const rows = torrents.map((torrent) => {
    const { hash, title, category, poster, timestamp } = torrent;
    return { hash, title, category, poster, timestamp, magnet: magnetUrl(hash, nameOf(torrent)), viewed: marks.get(hash) };
  });
  return JSON.stringify(rows, null, 2);
}

const BASE32 = "abcdefghijklmnopqrstuvwxyz234567";

export function hashOf(link: string): string | undefined {
  const found = /(?:^|btih(?::|%3a))([\da-f]{40}|[a-z2-7]{32})(?:&|$)/i.exec(link)?.[1]?.toLowerCase();
  if (found?.length !== 32) {
    return found;
  }
  const bits = found.replace(/./g, (digit) => BASE32.indexOf(digit).toString(2).padStart(5, "0"));
  return bits.replace(/.{4}/g, (four) => Number.parseInt(four, 2).toString(16));
}

/** Anybody may have written it. */
type Row = {
  magnet?: unknown;
  hash?: unknown;
  title?: unknown;
  name?: unknown;
  category?: unknown;
  poster?: unknown;
  timestamp?: unknown;
  viewed?: unknown;
};

const isObject = (value: unknown): value is object => typeof value === "object" && value !== null;
const textOf = (value: unknown): string => (typeof value === "string" ? value.trim() : "");

function readRow(row: unknown): Item | undefined {
  // In a list there may be a name before the link, or a page around it.
  const fields: Row = typeof row === "string" ? { magnet: /magnet:\?[^"<>]+/i.exec(row)?.[0] ?? row } : isObject(row) ? row : {};
  const link = [fields.magnet, fields.hash].map(textOf).find(isLink);
  if (link === undefined) {
    return undefined;
  }
  const { timestamp, viewed } = fields;
  const marks = Object.entries(isObject(viewed) ? viewed : {}).map(([file, time]): [number, number] => [Number(file), Number(time)]);
  return {
    link,
    hash: hashOf(link),
    title: textOf(fields.title) || textOf(fields.name),
    category: textOf(fields.category),
    poster: textOf(fields.poster),
    timestamp: Number.isSafeInteger(timestamp) && Number(timestamp) > 0 ? Number(timestamp) : undefined,
    viewed: marks.filter(([file, time]) => Number.isSafeInteger(file) && file > 0 && time >= 0),
  };
}

function rowsOf(text: string): Array<unknown> {
  try {
    const found: unknown = JSON.parse(text);
    // A hash alone may be a number.
    if (isObject(found)) {
      return Array.isArray(found) ? found : [found];
    }
  } catch {
    // Then it is a list of links.
  }
  return text
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line && !line.startsWith("#"));
}

/** Reads what `write` or TorrServer of lampac-nextgen wrote, or links and hashes line by line. Counts also what is none of that. */
export function read(text: string): { items: Array<Item>; bad: number } {
  const items = new Map<string, Item>();
  let bad = 0;
  for (const row of rowsOf(text)) {
    const item = readRow(row);
    const key = item?.hash ?? item?.link;
    if (!item || key === undefined) {
      bad += 1;
    } else if (!items.has(key)) {
      items.set(key, item);
    }
  }
  return { items: [...items.values()], bad };
}
