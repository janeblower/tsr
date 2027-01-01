import { baseName } from "../../shared/api.ts";
import type { TorrentFile } from "../../shared/types.ts";
import type { Folder } from "../player/media.ts";
import { extension, kind } from "../player/media.ts";
import { t } from "./text.ts";

/** What the name of a video tells. */
export type Named = {
  season?: number;
  episode?: number;
  /** Of the last one, where a file holds several. */
  until?: number;
  /** Of the episode if there is one, else of the film; empty if the name tells nothing. */
  title: string;
  /** The quality in short, such as 1080p and WEB-DL. */
  tags: Array<string>;
};

// Read after dots have become spaces.
const TAGS: ReadonlyArray<[RegExp, string]> = [
  [/\b(2160[pi]|4k|uhd|3840 ?x ?\d{4})\b/i, "2160p"],
  [/\b1440p\b/i, "1440p"],
  [/\b(1080[pi]|1920 ?x ?\d{3,4})\b/i, "1080p"],
  [/\b(720p|1280 ?x ?\d{3})\b/i, "720p"],
  [/\b(576[pi]|480[pi]|360p)\b/i, "SD"],
  [/\b(bd|uhd ?|dvd)?-?remux\b/i, "Remux"],
  [/\b(blu-?ray|bd-?rip|br-?rip)\b/i, "BluRay"],
  [/\bweb-?dl(rip)?\b/i, "WEB-DL"],
  [/\bweb-?rip\b/i, "WEBRip"],
  [/\bhd-?rip\b/i, "HDRip"],
  [/\bhdtv(rip)?\b/i, "HDTV"],
  [/\bdvd-?rip\b/i, "DVDRip"],
  [/\bcam-?rip\b/i, "CAMRip"],
  [/\b(dv|dovi|dolby ?vision)\b/i, "Dolby Vision"],
  [/\bhdr(10)?(\+|\b)/i, "HDR"],
  [/\b(hevc|[xh] ?265)\b/i, "HEVC"],
  [/\bav1\b/i, "AV1"],
];

const EPISODE: ReadonlyArray<RegExp> = [
  /\bs(\d{1,2}) ?-? ?e(\d{1,4})(?:(?:-| ?-?e)(\d{1,4}))?\b/i,
  /\b(\d{1,2})x(\d{2,3})(?:-(\d{2,3}))?\b/i,
];
/** Said in so many words, without a season. */
const EPISODE_SAID: ReadonlyArray<RegExp> = [
  /\b(?:e|ep ?|episode ?)(\d{1,3})\b/i,
  /(?:серия|эпизод) ?(\d{1,4})/i,
  /(\d{1,4})(?:-?я)? ?(?:серия|эпизод)/i,
];
const EPISODE_ALONE: ReadonlyArray<RegExp> = [...EPISODE_SAID, /^(\d{1,3})$/, / - (\d{2,3})(?:v\d)?(?= |$|\[|\()/, /\[(\d{2,3})\]/];
const SEASON: ReadonlyArray<RegExp> = [
  /(?:season|сезон) ?(\d{1,2})/i,
  /(\d{1,2})(?:-?й|st|nd|rd|th)? ?(?:season|сезон)/i,
  /\bs(\d{1,2})\b/i,
];

/** Anybody may add a torrent with a name without end, and to read it takes time in square. */
export const LONGEST = 500;
export const words = (text: string): string => text.replace(/[._]+/g, " ").trim();
const first = (text: string, patterns: ReadonlyArray<RegExp>): RegExpExecArray | undefined => {
  for (const pattern of patterns) {
    const found = pattern.exec(text);
    if (found) {
      return found;
    }
  }
  return undefined;
};
// A folder of several tells nothing of a file in it.
const SEVERAL = /(?:season|сезон|\bs) ?\d{1,2} ?- ?s?\d{1,2}(?!\d)|\d{1,2} ?- ?\d{1,2} ?(?:season|сезон)/i;
export const seasonOf = (text: string): number | undefined => {
  const found = SEVERAL.test(text) ? undefined : first(text, SEASON)?.[1];
  return found === undefined ? undefined : Number(found);
};
/** The episode that a text names for sure, with its season if that is there too. */
export function episodeIn(text: string): { season?: number; number: number } | undefined {
  const full = first(text, EPISODE);
  const number = full ? full[2] : first(text, EPISODE_SAID)?.[1];
  return number === undefined ? undefined : { season: full && Number(full[1]), number: Number(number) };
}
/** Where a name begins to tell how it was made; its end if it does not. */
export const technicalAt = (text: string): number =>
  Math.min(text.length, ...TAGS.map(([pattern]) => pattern.exec(text)?.index ?? text.length));

/** Without the brackets and dashes that are left at the ends. */
const trimmed = (text: string): string => text.replace(/^[\s\-–—,)\]]+|[\s\-–—,([]+$/g, "");

/** Reads the name of a video as those who share them write it. */
export function nameParts(path: string): Named {
  const base = baseName(path);
  const text = words(base.slice(0, base.length - extension(path).length - 1))
    .replace(/^\[(?!\d+\])[^\]]*\] ?/, "")
    .slice(0, LONGEST);
  const tags = TAGS.flatMap(([pattern, tag]) => (pattern.test(text) ? [tag] : []));
  const end = technicalAt(text);
  const folder = seasonOf(
    words(path.slice(0, -base.length))
      .split("/")
      .reverse()
      .find((part) => seasonOf(part) !== undefined) || "",
  );
  const full = first(text, EPISODE);
  // In a folder of a season a number at the start can only be that of an episode.
  const found = full ?? first(text, folder === undefined ? EPISODE_ALONE : [...EPISODE_ALONE, /^(\d{1,3})(?= |-)/]);
  const season = full ? Number(full[1]) : (seasonOf(text) ?? folder);
  if (found) {
    const after = found.index + found[0].length;
    const episode = Number(full ? full[2] : found[1]);
    const until = Number(full?.[3]);
    const title = after < end ? trimmed(text.slice(after, end)) : "";
    // A group or a language in brackets is no title.
    return {
      season,
      episode,
      until: until > episode ? until : undefined,
      title: /^[[(]/.test(title) ? "" : title,
      tags,
    };
  }
  // The last year before the tags: a film may be named after another one.
  const year = [...text.slice(0, end).matchAll(/\b(19|20)\d\d\b/g)].filter((one) => one.index > 0).pop();
  if (year) {
    return { season, title: `${trimmed(text.slice(0, year.index))} (${year[0]})`, tags };
  }
  return { season, title: tags.length > 0 ? trimmed(text.slice(0, end)) : "", tags };
}

/** Of the videos, by their ids. The names of other files are left as they are. */
export const readNames = (files: ReadonlyArray<TorrentFile>): Map<number, Named> =>
  new Map(files.flatMap((file) => (kind(file.path) === "video" ? [[file.id, nameParts(file.path)]] : [])));

export type Names = ReadonlyMap<number, Named>;

export type Group = {
  /** 0 for what is out of seasons; none if names tell of none. */
  season?: number;
  /** The folder. */
  path: string;
  files: Array<TorrentFile>;
};

/** The files wanted by seasons, or by folders where names tell of none. */
export function seasons(tree: ReadonlyArray<Folder>, wanted: ReadonlyArray<TorrentFile>, names: Names): Array<Group> {
  const all = new Set(wanted);
  const groups: Array<Group> = [];
  for (const folder of tree) {
    const found = new Map<number | undefined, Group>();
    for (const file of folder.files.filter((one) => all.has(one))) {
      const season = names.get(file.id)?.season;
      let group = found.get(season);
      if (!group) {
        group = { season, path: folder.path, files: [] };
        found.set(season, group);
        groups.push(group);
      }
      group.files.push(file);
    }
  }
  return groups;
}

/** The groups with files not watched yet. The very same ones: a section of the page made anew would close. */
export const unfinished = (groups: ReadonlyArray<Group>, viewed: ReadonlyMap<number, number>): Array<Group> =>
  groups.filter(({ files }) => files.some((file) => !viewed.has(file.id)));

/** The names that tell a file from the others in its group; the rest are better shown as they are. */
export function distinct(groups: ReadonlyArray<Group>, names: Names): Map<number, Named> {
  const clear = new Map<number, Named>();
  for (const { files } of groups) {
    const keys = files.map((file) => JSON.stringify(names.get(file.id)));
    const twice = new Set(keys.filter((key, at) => keys.indexOf(key) !== at));
    for (const [at, file] of files.entries()) {
      const named = names.get(file.id);
      if (named && (named.episode !== undefined || named.title) && !twice.has(keys[at] ?? "")) {
        clear.set(file.id, named);
      }
    }
  }
  return clear;
}

/** The tags of all videos, not to be repeated beside every one. */
export const shared = (names: Names): Array<string> => {
  const [one, ...others] = [...names.values()].map((named) => named.tags);
  return (one || []).filter((tag) => others.every((tags) => tags.includes(tag)));
};

/** What a file is called for people: its episode and title, if its name tells them. */
export function titleOf(file: Pick<TorrentFile, "path">, named: Named | undefined, whole: boolean): string {
  if (named?.episode === undefined) {
    return named?.title || baseName(file.path);
  }
  const { season, episode, until, title } = named;
  const which = t().episode(episode, until);
  const place = whole && season !== undefined ? `${t().season(season)}, ${which.toLowerCase()}` : which;
  return title ? `${place} · ${title}` : place;
}

/** The same by its path alone. */
export const callOf = (path: string): string => titleOf({ path }, kind(path) === "video" ? nameParts(path) : undefined, true);
