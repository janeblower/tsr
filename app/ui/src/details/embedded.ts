import type { MediaInfo, Read, Track } from "./media-info.ts";
import { element, elements, uint } from "./media-info.ts";
import { said } from "./subtitles.ts";

/** What is said, and when, in seconds; the text is as in WebVTT. */
export type Line = { start: number; end: number; text: string };
type Entry = { start: number; length: number; at: number };

/** The index of a film of four hours with ten subtitles takes less than 2 MB. */
const LARGEST = 16 << 20;
/** Most lines are in this much. */
const BLOCK = 2 << 10;
const LONGEST_BLOCK = 64 << 10;
/** How far ahead lines are read: a player has that much of the film already. */
const AHEAD = 20;
const BEHIND = 10;
/** Of a line that does not tell. */
const USUAL = 4;

/** Whether it is a text that can be read from the film; the rest are pictures. */
export const isReadable = ({ codec, packed }: Track, { cues }: MediaInfo): boolean =>
  cues !== undefined && (codec === "SRT" || codec === "ASS") && (packed !== "zlib" || "DecompressionStream" in globalThis);

/** Where the lines of a track are, by the index of the film. */
export function entriesOf(index: Uint8Array, number: number, { segment = 0, tick = 0 }: MediaInfo): Array<Entry> {
  const found: Array<Entry> = [];
  for (const [id, point] of elements(index)) {
    if (id !== 0xbb) {
      continue;
    }
    let time = 0;
    for (const [part, content] of elements(point)) {
      if (part === 0xb3) {
        time = uint(content);
      } else if (part === 0xb7) {
        const fields = new Map(elements(content));
        const inside = fields.get(0xf0);
        if (uint(fields.get(0xf7)) === number && inside) {
          // After the name of the cluster and at least a byte of its size.
          const at = segment + uint(fields.get(0xf1)) + 5 + uint(inside);
          found.push({ start: time * tick, length: uint(fields.get(0xb2)) * tick, at });
        }
      }
    }
  }
  return found.sort((a, b) => a.start - b.start);
}

/** The block of a track near the start of these bytes, or how many bytes it takes to have it. */
export function blockIn(bytes: Uint8Array, number: number): { body: Uint8Array; length?: number } | number | undefined {
  // The size of the cluster takes up to 8 bytes, and the index does not tell how many.
  for (let skip = 0; skip < 8; skip += 1) {
    const head = element(bytes.subarray(skip, skip + 12));
    if (head?.id !== 0xa0 && head?.id !== 0xa3) {
      continue;
    }
    const start = skip + head.skip;
    const content = bytes.subarray(start, start + head.length);
    const fields = head.id === 0xa0 ? new Map(elements(content)) : undefined;
    const block = fields ? fields.get(0xa1) : content;
    const own = block && element(new Uint8Array([0x81, ...block.subarray(0, 8)]));
    // Its number is written as a size is, then come the time and the flags.
    if (!block || !own || own.length !== number) {
      continue;
    }
    if (start + head.length > bytes.length) {
      return start + head.length;
    }
    const length = fields?.get(0x9b);
    return { body: block.subarray(own.skip - 1 + 3), length: length && uint(length) };
  }
  return undefined;
}

async function unpack(body: Uint8Array, packed: Track["packed"]): Promise<Uint8Array> {
  if (packed === "zlib") {
    const stream = new Blob([new Uint8Array(body)]).stream().pipeThrough(new DecompressionStream("deflate"));
    return new Uint8Array(await new Response(stream).arrayBuffer());
  }
  return packed ? new Uint8Array([...packed, ...body]) : body;
}

/** Reads the subtitles inside a film as it goes on. Fails if the film has no index of them. */
export async function openEmbedded(read: Read, media: MediaInfo, track: Track): Promise<(time: number) => Promise<Array<Line>>> {
  const { cues = 0, tick = 0 } = media;
  const { number = 0, codec, packed } = track;
  const head = element(await read(cues, cues + 12));
  const from = cues + (head?.skip ?? 0);
  const entries = head && head.length <= LARGEST ? entriesOf(await read(from, from + head.length), number, media) : [];
  if (entries.length === 0) {
    throw new Error("no index");
  }
  const done = new Set<Entry>();
  let busy = false;

  const lineOf = async (entry: Entry): Promise<Line | undefined> => {
    let found = blockIn(await read(entry.at, entry.at + BLOCK), number);
    if (typeof found === "number") {
      found = found <= LONGEST_BLOCK ? blockIn(await read(entry.at, entry.at + found), number) : undefined;
    }
    if (typeof found !== "object") {
      return undefined;
    }
    // One that is broken is not worth another try.
    const text = new TextDecoder().decode(await unpack(found.body, packed).catch(() => undefined)).replace(/\0+$/, "");
    // In MKV a line of ASS has eight fields before its text, and no times.
    const own = codec === "ASS" ? text.split(",").slice(8).join(",") : text.replace(/\r/g, "");
    const length = (found.length ?? 0) * tick || entry.length || USUAL;
    const body = said(own, codec === "ASS");
    return body ? { start: entry.start, end: entry.start + length, text: body } : undefined;
  };

  /** The lines around this time that were not read yet. */
  return async (time) => {
    if (busy) {
      return [];
    }
    busy = true;
    try {
      const wanted = entries.filter((entry) => !done.has(entry) && entry.start > time - BEHIND && entry.start < time + AHEAD).slice(0, 8);
      const lines = await Promise.all(
        wanted.map(async (entry) => {
          const line = await lineOf(entry);
          done.add(entry);
          return line;
        }),
      );
      return lines.filter((line) => line !== undefined);
    } finally {
      busy = false;
    }
  };
}
