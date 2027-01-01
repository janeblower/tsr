import { baseName, readBytes } from "../../shared/api.ts";
import { lang } from "../../shared/i18n.ts";
import type { TorrentFile } from "../../shared/types.ts";
import { extension, folderOf, kind } from "../../shared/files.ts";
import { episodeIn, seasonOf, words } from "../../shared/names.ts";
import type { Track } from "./media-info.ts";
import { t } from "../details/text.ts";

export type Subtitles = {
  /** Set if they are inside the film. */
  track?: Track;
  file: TorrentFile;
  /** No two of a film are alike. */
  label: string;
  /** Two letters, or empty if nothing tells. */
  lang: string;
};

/** With fonts inside they are larger than any text. */
const LARGEST = 8 << 20;
/** Peers may have to send it first. */
const TIMEOUT_MS = 60_000;

const TYPES = new Set(["srt", "vtt", "ass", "ssa"]);
/** What a language calls itself, and what files call it. */
const LANGUAGES: Record<string, [name: string, words: string]> = {
  ru: ["Русский", "rus russian рус русские"],
  en: ["English", "eng англ английский английские"],
  uk: ["Українська", "ua ukr ukrainian укр украинский украинские"],
  de: ["Deutsch", "ger deu german немецкий"],
  fr: ["Français", "fre fra french французский"],
  es: ["Español", "spa spanish испанский"],
  it: ["Italiano", "ita italian итальянский"],
  pl: ["Polski", "pol polish польский"],
  ja: ["日本語", "jp jpn jap japanese японский"],
};
const CODES = new Map(
  Object.entries(LANGUAGES).flatMap(([code, [name, words]]) => [code, name.toLowerCase(), ...words.split(" ")].map((word) => [word, code])),
);
const NEUTRAL = new Set(["sub", "subs", "subtitle", "subtitles", "субтитры", "сабы"]);
const REMARKS = new Set(["forced", "full", "sdh", "cc", "hi"]);
/** They have only a part of what is said. */
const PARTIAL = /forced|форсир|signs|надпис|sound|audio|озвуч|звук/i;

const labels = new Intl.Collator("ru", { numeric: true });
const bare = (name: string): string => name.replace(/\.[^.]*$/, "");
const wordsOf = (name: string): Array<string> => name.split(/[\s._,;()[\]{}-]+/).filter(Boolean);

/** The nearest folder that holds both. */
function shared(a: string, b: string): string {
  let folder = folderOf(a);
  while (!b.startsWith(folder)) {
    folder = folderOf(folder.slice(0, -1));
  }
  return folder;
}

/** Its name and the folders on the way to it, the nearest first. */
const namesOf = (path: string): Array<string> => [bare(baseName(path)), ...folderOf(path).split("/").filter(Boolean).reverse()];

/** The last number that stands alone and is not of a codec or of channels: 2 in "Show 100 - 02 [H.264 5.1]". */
function likelyEpisode(name: string): number | undefined {
  const plain = name.replace(/[xh]\.?26[45]|(?:^|\D)\d\.\d(?!\d)/gi, " ");
  const found = [...plain.matchAll(/(?:^|[\s._[(-])(\d{1,3})(?:v\d)?(?=[\s._\])-]|$)/g)].pop()?.[1];
  return found === undefined ? undefined : Number(found);
}

const known = <T>(values: Array<T | undefined>): T | undefined => values.find((value) => value !== undefined);

function startsWith(name: string, start: string): boolean {
  const next = name.charAt(start.length);
  return name.toLowerCase().startsWith(start.toLowerCase()) && !/[\p{L}\d]/u.test(next);
}

const OTHER = -1;
const UNKNOWN = 0;

/** How surely subtitles belong to a film; not whole if only by a number that may mean something else. */
function match(film: TorrentFile, subtitles: TorrentFile): number {
  const near = shared(film.path, subtitles.path).length;
  const own = namesOf(film.path.slice(near));
  const names = namesOf(subtitles.path.slice(near));
  const [name = ""] = own;
  const told = names.map((part) => episodeIn(words(part)));
  const [wanted, given] = [episodeIn(words(name)), known(told)];
  const seasons = [
    wanted?.season ?? known(own.map((part) => seasonOf(words(part)))),
    given?.season ?? known(names.map((part) => seasonOf(words(part)))),
  ];
  if (seasons[0] !== seasons[1] && !seasons.includes(undefined)) {
    return OTHER;
  }
  const [number, other] = [wanted?.number ?? likelyEpisode(name), given?.number ?? likelyEpisode(names[0] ?? "")];
  if (given && number !== undefined && number !== other) {
    return OTHER;
  }
  // "Film 2.srt" also starts as "Film.mkv" does, so the longer name wins, then the nearer folder.
  if (names.some((part) => startsWith(part, name))) {
    return name.length * 10_000 + near + 1;
  }
  return number !== undefined && number === other ? near + (wanted ? 1 : 0.5) : UNKNOWN;
}

function belongs(film: TorrentFile, subtitles: TorrentFile, others: ReadonlyArray<TorrentFile>): boolean {
  const sure = match(film, subtitles);
  if (sure === OTHER) {
    return false;
  }
  const films = [film, ...others];
  let folder = folderOf(subtitles.path);
  while (!films.some((one) => one.path.startsWith(folder))) {
    folder = folderOf(folder.slice(0, -1));
  }
  const [near, ...more] = films.filter((one) => one.path.startsWith(folder));
  // The only film there needs no likeness.
  if (near && more.length === 0 && match(near, subtitles) !== OTHER) {
    return near === film;
  }
  return (
    sure > UNKNOWN &&
    others.every((other) => {
      const rival = match(other, subtitles);
      // Two versions of an episode share them.
      return rival < sure || (rival === sure && Number.isInteger(sure));
    })
  );
}

/** Words that tell the language are taken out of `words`. */
function takeLanguage(words: Array<string>): string {
  let last = true;
  for (let at = words.length - 1; at >= 0; at -= 1) {
    const word = (words[at] || "").toLowerCase();
    const code = CODES.get(word);
    // "de", "es" and "it" are also words of titles.
    if (code !== undefined && (word.length > 2 || last || code === "ru" || code === "en")) {
      words.splice(at, 1);
      return code;
    }
    last &&= REMARKS.has(word);
  }
  return "";
}

function describe(film: TorrentFile, file: TorrentFile): Subtitles {
  const folder = shared(film.path, file.path);
  const own = new Set(wordsOf(bare(baseName(film.path)).toLowerCase()));
  const idle = (word: string): boolean => own.has(word) || NEUTRAL.has(word) || episodeIn(word) !== undefined;
  // What the film is called says nothing of the subtitles.
  const parts = namesOf(file.path.slice(folder.length)).map((name) => wordsOf(name).filter((word) => !idle(word.toLowerCase())));
  let code = "";
  for (const words of parts) {
    code ||= takeLanguage(words);
  }
  code ||= /[а-яё]/i.test(file.path) ? "ru" : "";
  const rest = [...new Set(parts.reverse().flat())].join(" ");
  const label = [LANGUAGES[code]?.[0], rest].filter(Boolean).join(" · ");
  return { file, label: label || baseName(file.path), lang: code };
}

/** The subtitles beside a film, those in the language of the page first. */
export function findSubtitles(files: ReadonlyArray<TorrentFile>, film: TorrentFile): Array<Subtitles> {
  if (kind(film.path) !== "video") {
    return [];
  }
  const others = files.filter(
    (file) => file.id !== film.id && kind(file.path) === "video" && !/(?:^|[^a-z])sample(?![a-z])/i.test(file.path),
  );
  const found = files.flatMap((file) =>
    TYPES.has(extension(file.path)) && (file.length ?? 0) <= LARGEST && belongs(film, file, others) ? [describe(film, file)] : [],
  );
  const order = [lang(), lang() === "ru" ? "en" : "ru"];
  const rank = (one: Subtitles): number => (one.lang ? (order.indexOf(one.lang) + 3) % 3 : 3);
  found.sort(
    (a, b) =>
      rank(a) - rank(b) ||
      labels.compare(a.lang, b.lang) ||
      Number(PARTIAL.test(a.label)) - Number(PARTIAL.test(b.label)) ||
      labels.compare(a.label, b.label) ||
      labels.compare(a.file.path, b.file.path),
  );
  return found.map((one, at) => {
    const before = found.slice(0, at).filter(({ label }) => label === one.label).length;
    return before > 0 ? { ...one, label: `${one.label} ${before + 1}` } : one;
  });
}

function decode(bytes: Uint8Array): string {
  const [first, second] = bytes;
  // Without a mark the first letter tells: it is Latin, or a number.
  if ((first === 0xff && second === 0xfe) || (first !== 0 && second === 0)) {
    return new TextDecoder("utf-16le").decode(bytes);
  }
  if ((first === 0xfe && second === 0xff) || first === 0) {
    return new TextDecoder("utf-16be").decode(bytes);
  }
  const text = new TextDecoder().decode(bytes);
  const broken = text.split("\uFFFD").length - 1;
  // A few broken letters are not another encoding.
  return broken > text.replace(/[^\u0080-\uFFFC]/g, "").length ? new TextDecoder("windows-1251").decode(bytes) : text;
}

/** Of "01:02:03,456", "02:03.456" or "1:02:03.45", in seconds. */
function seconds(time: string): number {
  const [, hours = 0, minutes, rest, part = 0] = /^(?:(\d+):)?(\d+):(\d+)(?:[.,:](\d+))?/.exec(time.replace(/\s/g, "")) || [];
  return Number(hours) * 3600 + Number(minutes) * 60 + Number(rest) + Number(`0.${part}`);
}

function stamp(time: number): string {
  const all = Math.max(0, Math.round(time * 1000));
  const [hours, minutes, whole] = [all / 3_600_000, (all / 60_000) % 60, (all / 1000) % 60].map((part) =>
    String(Math.floor(part)).padStart(2, "0"),
  );
  return `${hours}:${minutes}:${whole}.${String(all % 1000).padStart(3, "0")}`;
}

type Cue = { start: number; text: string };

// Private letters stand for tags until the text is escaped.
const ITALIC = "\uE000";
const UPRIGHT = "\uE001";

/** As WebVTT has it: nothing of the file gets into the result but escaped text. Empty if there is nothing to read. */
export function said(raw: string, ass: boolean): string {
  // `\p1` begins a drawing.
  if (ass && /\\p[1-9]/.test(raw)) {
    return "";
  }
  let text = raw.replace(/\{[^{}]*\}/g, (block) => {
    if (!ass && block[1] !== "\\") {
      return block;
    }
    const slant = /\\i([01])/.exec(block)?.[1];
    return slant === undefined ? "" : slant === "1" ? ITALIC : UPRIGHT;
  });
  text = ass
    ? text.replace(/\\n/gi, "\n").replace(/\\h/g, " ")
    : text
        .replace(/<br\s*\/?>/gi, "\n")
        .replace(/<(\/?)i\b[^<>]*>/gi, (_, closing: string) => (closing ? UPRIGHT : ITALIC))
        .replace(/<\/?[a-z][^<>]*>|<[\d:.]+>/gi, "");
  if (!/[^\s\uE000\uE001]/.test(text)) {
    return "";
  }
  let italic = false;
  const body = text
    .trim()
    .replace(/&(?!(?:\w+|#\d+|#x[\da-f]+);)/gi, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/[\uE000\uE001]/g, (tag) => {
      if (italic === (tag === ITALIC)) {
        return "";
      }
      italic = !italic;
      return italic ? "<i>" : "</i>";
    })
    // An empty line would end it.
    .replace(/\n\s*\n/g, "\n");
  return `${body}${italic ? "</i>" : ""}`;
}

function cue(from: string, to: string, raw: string, ass: boolean): Array<Cue> {
  const start = seconds(from);
  const end = seconds(to);
  const text = end > start ? said(raw, ass) : "";
  return text ? [{ start, text: `${stamp(start)} --> ${stamp(end)}\n${text}` }] : [];
}

/** SRT and WebVTT. */
function fromTimed(text: string): Array<Cue> {
  const web = text.startsWith("WEBVTT");
  const times = [...text.matchAll(/^[ \t]*(-?\d[\d:., ]*)-{1,2} ?>[ \t]*(-?\d[\d:., ]*).*$/gm)];
  return times.flatMap((time, at) => {
    const next = times[at + 1];
    const all = text.slice(time.index + time[0].length + 1, next?.index);
    // Notes may follow in WebVTT. In SRT only the number of the next one does, and empty lines may be a part of the text.
    const own = web ? all.split(/(?:^|\n)[ \t]*\n/)[0] : next ? all.replace(/(?:^|\n)\d+[ \t]*\n$/, "") : all;
    return cue(time[1] ?? "", time[2] ?? "", own ?? "", false);
  });
}

const EVENTS = "layer,start,end,style,name,marginl,marginr,marginv,effect,text".split(",");

/** ASS and SSA. */
function fromScript(text: string): Array<Cue> {
  let format = EVENTS;
  return text.split("\n").flatMap((line) => {
    const [, key = "", rest = ""] = /^\s*(\w+):(.*)$/.exec(line) || [];
    const values = rest.split(",").map((value) => value.trim());
    const value = (name: string): string => values[format.indexOf(name)] || "";
    // Styles have a format too, but no text in it. It is looked through at every line, so not one without end.
    if (/^format$/i.test(key) && /text/i.test(rest) && values.length < 99) {
      format = values.map((name) => name.toLowerCase());
    }
    // The text is the only one with commas of its own, and the last.
    const last = rest.split(",").slice(format.indexOf("text")).join(",");
    return /^dialogue$/i.test(key) ? cue(value("start"), value("end"), last, true) : [];
  });
}

function toWebVtt(bytes: Uint8Array): string {
  // A file may be nothing but empty lines, so no pattern may begin anew at each of them.
  const text = decode(bytes).replace(/\r+(\n?)/g, (ends, end: string) => end || "\n".repeat(ends.length));
  const cues = /^[ \t]*\[(?:script info|events)\]/im.test(text) ? fromScript(text) : fromTimed(text);
  if (cues.length === 0) {
    throw new Error("no subtitles");
  }
  cues.sort((a, b) => a.start - b.start);
  // Scripts draw a line in layers, one over another.
  return `WEBVTT\n\n${[...new Set(cues.map((one) => one.text))].join("\n\n")}\n`;
}

/** Reads subtitles by their address from `streamUrl`, as WebVTT. */
export async function loadSubtitles(hash: string, file: TorrentFile): Promise<string> {
  const abort = new AbortController();
  const timer = setTimeout(() => abort.abort(), TIMEOUT_MS);
  try {
    return toWebVtt(await readBytes(hash, file, 0, LARGEST, abort.signal));
  } catch {
    throw new Error(t().badSubtitles);
  } finally {
    clearTimeout(timer);
  }
}
