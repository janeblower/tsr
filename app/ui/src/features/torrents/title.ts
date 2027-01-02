import { kind } from "../../shared/files.ts";
import { LONGEST, technicalAt } from "../../shared/names.ts";
import { nameOf } from "../../shared/torrent.ts";
import type { Torrent } from "../../shared/types.ts";

const word = (words: string, flags: string): RegExp => new RegExp(`(^|[^\\p{L}\\d])(${words})(?![\\p{L}\\d])`, flags);

/** Where a release begins to tell how it was made, past what `technicalAt` knows. */
const TECHNICAL = word(
  [
    String.raw`\d{3,4}[piр]|8k`,
    String.raw`(uhd|sat|dvb|tv|web)[- ]?rip|bdmv|hdcam|telesync|dvd[59]?|dvdscr`,
    String.raw`[xh][. ]?26[46]|avc|vp9|xvid|divx|sdr|(8|10|12)[- ]?bit`,
    String.raw`aac|e?ac-?3|ddp?[. ]?[257][. ]1|dts|truehd|atmos|flac|alac|lossless|mp3`,
  ].join("|"),
  "iu",
);
const VOICES = /(^|[/|,(+] ?)(ДБ|ПМ|ПД|ЛМ|ЛД|ЛО|АП|СТ|MVO|DVO|AVO|VO|Dub)(?=[ /|,)+]|$)/;

/** As words: files and scene releases have dots for spaces. */
const spaced = (name: string): string => (/\s/.test(name) ? name : name.replace(/[._]+/g, " ")).slice(0, LONGEST);

/** What a torrent is, without how it was made: the whole name is on its page. */
export function shortTitle(name: string): string {
  const all = spaced(kind(name) === "other" ? name : name.slice(0, name.lastIndexOf(".")))
    .replace(/^(\s*\[[^\]]*\])+/, "")
    .trim();
  const end = Math.min(
    technicalAt(all),
    ...[TECHNICAL, VOICES].map((known) => {
      const at = all.search(known);
      return at < 0 ? all.length : at;
    }),
  );
  const [first = "", ...others] = all
    .slice(0, end)
    // Of a bracket that was cut only the year stays.
    .replace(/\s*[([][^)\]]*$/, (rest) => {
      const year = /^\s*[([]\s*((19|20)\d\d)/.exec(rest)?.[1];
      return year ? ` (${year})` : "";
    })
    // Its director, in both languages.
    .replace(/\s*\([^()\d]* \/ [^()\d]*\)/g, "")
    .split(" / ");
  // The same title in the other language.
  const own = /[а-яё]/i.test(first) ? others.filter((part) => /[а-яё\d]/i.test(part)) : others;
  const title = [first, ...own]
    .join(" / ")
    .replace(/[\s/|,+:([–—-]+$/, "")
    .replace(/ \/ ((19|20)\d\d)$/, " ($1)");
  return /[\p{L}\d]/u.test(title) ? title : name;
}

export type Label = {
  title: string;
  /** What tells it from others that look the same, or an empty text. */
  mark: string;
};

/** As much of a title as a card shows for sure. */
const SEEN = 40;

const wordsOf = (name: string): Array<string> => spaced(name).match(/\d{1,2}\s+\p{L}+|[^\s/|,()[\]]+/gu) || [];

const RESOLUTION = /^(\d{3,4}[piр]|[48]k)$/i;
const resolutionFirst = (a: string, b: string): number => Number(RESOLUTION.test(b)) - Number(RESOLUTION.test(a));

/** The fewest first words that no other name has together; all of them if every one is in some other. */
function markOf(own: ReadonlyArray<string>, others: ReadonlyArray<ReadonlySet<string>>): string {
  let count = 0;
  while (count < own.length && others.some((other) => own.slice(0, count).every((known) => other.has(known)))) {
    count += 1;
  }
  return own.slice(0, count).join(" ");
}

/** Short titles by hash. Two different names never come out the same. */
export function labels(torrents: ReadonlyArray<Torrent>): Map<string, Label> {
  const alike = new Map<string, Array<{ hash: string; name: string; title: string; words: Set<string> }>>();
  for (const torrent of torrents) {
    const name = nameOf(torrent);
    const title = shortTitle(name);
    const key = title.slice(0, SEEN).toLowerCase();
    alike.set(key, [...(alike.get(key) || []), { hash: torrent.hash, name, title, words: new Set(wordsOf(name)) }]);
  }
  const found = new Map<string, Label>();
  for (const group of alike.values()) {
    const marks = group.map(({ name, words }) => {
      const own = [...words].filter((known) => !group.every((other) => other.words.has(known))).sort(resolutionFirst);
      return markOf(
        own,
        group.flatMap((other) => (other.name === name ? [] : [other.words])),
      );
    });
    for (const [at, { hash, name, title }] of group.entries()) {
      const clear = group.every((other, place) => other.name === name || marks[place] !== marks[at]);
      found.set(hash, { title, mark: clear ? marks[at] || "" : name });
    }
  }
  return found;
}

/** What TMDB may know a torrent by: its title up to the season or the year. */
export function searchTitle(name: string): string {
  const title = shortTitle(name);
  // Not at the very start: `1917` and `2012` are films.
  return title.replace(/(\S)\s+\(?(S\d+|(19|20)\d\d)\b.*$/i, "$1").trim();
}
