import { baseName, readBytes } from "../api.ts";
import { lang } from "../i18n.ts";
import type { TorrentFile } from "../types.ts";
import { extension, folderOf, kind } from "./media.ts";
import { t } from "./text.ts";

export type Subtitles = {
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
  uk: ["Українська", "ua ukr ukrainian укр украинский украинские українські"],
  de: ["Deutsch", "ger deu german немецкий немецкие"],
  fr: ["Français", "fre fra french французский французские"],
  es: ["Español", "spa spanish испанский испанские"],
  it: ["Italiano", "ita italian итальянский итальянские"],
  pt: ["Português", "por portuguese португальский португальские"],
  pl: ["Polski", "pol polish польский польские"],
  tr: ["Türkçe", "tur turkish турецкий турецкие"],
  ja: ["日本語", "jp jpn jap japanese японский японские"],
  zh: ["中文", "chi zho chs cht chinese китайский китайские"],
  ko: ["한국어", "kor korean корейский корейские"],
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

type Episode = { season?: number; number: number; /** Said in so many words, not just some number. */ sure: boolean };

function sureEpisode(name: string): Episode | undefined {
  const [, season, number] =
    /(?:^|[^a-z\d])s(\d{1,2})[ ._-]*e(?:p[ ._]?)?(\d{1,4})/i.exec(name) ?? /(?:^|[^a-z\d])(\d{1,2})x(\d{1,3})(?![a-z\d])/i.exec(name) ?? [];
  const alone = /(?:^|[^a-zа-яё\d])(?:e|(?:ep|episode|серия|эпизод)[ ._-]*)(\d{1,4})(?!\d)/i.exec(name)?.[1];
  const found = number ?? alone;
  return found === undefined ? undefined : { season: season === undefined ? undefined : Number(season), number: Number(found), sure: true };
}

/** The last number that stands alone and is not of a codec or of channels: 2 in "Show 100 - 02 [H.264 5.1]". */
function likelyEpisode(name: string): Episode | undefined {
  const plain = name.replace(/[xh]\.?26[45]|(?:^|\D)\d\.\d(?!\d)/gi, " ");
  const found = [...plain.matchAll(/(?:^|[\s._[(-])(\d{1,3})(?:v\d)?(?=[\s._\])-]|$)/g)].pop()?.[1];
  return found === undefined ? undefined : { number: Number(found), sure: false };
}

function seasonOf(names: ReadonlyArray<string>): number | undefined {
  for (const name of names) {
    const found = /(?:^|[^a-zа-яё])(?:s|(?:season|сезон)[ ._-]*)(\d{1,2})(?!\d)|(?:^|\D)(\d{1,2})(?:-?й)?[ ._-]*(?:season|сезон)/i.exec(
      name,
    );
    if (found) {
      return Number(found[1] ?? found[2]);
    }
  }
  return undefined;
}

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
  const wanted = sureEpisode(name) ?? likelyEpisode(name);
  const given = names.map(sureEpisode).find(Boolean) ?? likelyEpisode(names[0] ?? "");
  const seasons = [wanted?.season ?? seasonOf(own), given?.season ?? seasonOf(names)];
  if (seasons[0] !== seasons[1] && !seasons.includes(undefined)) {
    return OTHER;
  }
  if (wanted && given?.sure && wanted.number !== given.number) {
    return OTHER;
  }
  // "Film 2.srt" also starts as "Film.mkv" does, so the longer name wins, then the nearer folder.
  if (names.some((part) => startsWith(part, name))) {
    return name.length * 10_000 + near + 1;
  }
  return wanted && wanted.number === given?.number ? near + (wanted.sure ? 1 : 0.5) : UNKNOWN;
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
    const word = (words[at] ?? "").toLowerCase();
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
  const known = new Set(wordsOf(bare(baseName(film.path)).toLowerCase()));
  const idle = (word: string): boolean => known.has(word) || NEUTRAL.has(word) || sureEpisode(word) !== undefined;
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
  const alike = (label: string): boolean => found.filter((one) => one.label === label).length > 1;
  const typed = found.map((one) =>
    alike(one.label) ? { ...one, label: `${one.label} · ${extension(one.file.path).toUpperCase()}` } : one,
  );
  return typed.map((one, at) => {
    const before = typed.slice(0, at).filter(({ label }) => label === one.label).length;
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
  const [, hours = 0, minutes, rest, part = 0] = /^(?:(\d+):)?(\d+):(\d+)(?:[.,:](\d+))?/.exec(time.replace(/\s/g, "")) ?? [];
  return Number(hours) * 3600 + Number(minutes) * 60 + Number(rest) + Number(`0.${part}`);
}

function stamp(time: number): string {
  const all = Math.max(0, Math.round(time * 1000));
  const [hours, minutes, whole] = [all / 3_600_000, (all / 60_000) % 60, (all / 1000) % 60].map((part) =>
    String(Math.floor(part)).padStart(2, "0"),
  );
  return `${hours}:${minutes}:${whole}.${String(all % 1000).padStart(3, "0")}`;
}

type Look = { italic: boolean; top: boolean };
type Cue = { start: number; text: string };

// Private letters stand for tags until the text is escaped.
const ITALIC = "\uE000";
const UPRIGHT = "\uE001";

/** `modern` numbers go as on a keypad, those of SSA have 4 added at the top. */
const isTop = (alignment: number, modern: boolean): boolean => (modern ? alignment >= 7 : alignment >= 5 && alignment <= 7);

/** Nothing of the file gets into the result but escaped text. */
function cue(from: string, to: string, raw: string, ass: boolean, look: Look): Array<Cue> {
  const start = seconds(from);
  const end = seconds(to);
  // `\p1` begins a drawing.
  if (!(end > start) || (ass && /\\p[1-9]/.test(raw))) {
    return [];
  }
  let { top } = look;
  let text = raw.replace(/\{[^{}]*\}/g, (block) => {
    if (!ass && block[1] !== "\\") {
      return block;
    }
    const place = /\\a(n?)(\d+)/.exec(block);
    if (place) {
      top = isTop(Number(place[2]), place[1] === "n");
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
    return [];
  }
  let { italic } = look;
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
  const lines = `${look.italic ? "<i>" : ""}${body}${italic ? "</i>" : ""}`;
  return [{ start, text: `${stamp(start)} --> ${stamp(end)}${top ? " line:0" : ""}\n${lines}` }];
}

/** SRT and WebVTT. */
function fromTimed(text: string): Array<Cue> {
  const web = text.startsWith("WEBVTT");
  const times = [...text.matchAll(/^[ \t]*(-?\d[\d:., ]*)-{1,2} ?>[ \t]*(-?\d[\d:., ]*)(.*)$/gm)];
  return times.flatMap((time, at) => {
    const next = times[at + 1];
    const all = text.slice(time.index + time[0].length + 1, next?.index);
    // Notes may follow in WebVTT. In SRT only the number of the next one does, and empty lines may be a part of the text.
    const own = web ? all.split(/(?:^|\n)[ \t]*\n/)[0] : next ? all.replace(/(?:^|\n)\d+[ \t]*\n$/, "") : all;
    const [, line, percent] = /\bline:(\d+)(?:\.\d+)?(%?)/.exec(web ? (time[3] ?? "") : "") ?? [];
    const top = line !== undefined && Number(line) < (percent ? 50 : 5);
    return cue(time[1] ?? "", time[2] ?? "", own ?? "", false, { italic: false, top });
  });
}

const EVENTS = "layer,start,end,style,name,marginl,marginr,marginv,effect,text".split(",");

/** ASS and SSA. */
function fromScript(text: string): Array<Cue> {
  const styles = new Map<string, Look>();
  let modern = true;
  let format = EVENTS;
  return text.split("\n").flatMap((line) => {
    if (/^\s*\[/.test(line)) {
      modern = !/\[v4 /i.test(line);
      format = EVENTS;
      return [];
    }
    const [, key = "", rest = ""] = /^\s*(\w+):(.*)$/.exec(line) ?? [];
    const values = rest.split(",").map((value) => value.trim());
    const value = (name: string): string => values[format.indexOf(name)] ?? "";
    switch (key.toLowerCase()) {
      case "format":
        format = values.map((name) => name.toLowerCase());
        return [];
      case "style":
        styles.set(value("name").replace("*", ""), {
          italic: Number(value("italic")) !== 0,
          top: isTop(Number(value("alignment")), modern),
        });
        return [];
      case "dialogue": {
        // The only one with commas of its own, and the last.
        const words = rest.split(",").slice(format.indexOf("text")).join(",");
        const look = styles.get(value("style").replace("*", "")) ?? { italic: false, top: false };
        return cue(value("start"), value("end"), words, true, look);
      }
      default:
        return [];
    }
  });
}

function toWebVtt(bytes: Uint8Array): string {
  const text = decode(bytes).replace(/\r+\n|\r/g, "\n");
  const cues = /^\s*\[(?:script info|events)\]/im.test(text) ? fromScript(text) : fromTimed(text);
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

/** Shows WebVTT later by so many seconds, or earlier. Give it the text as it was loaded: times before the start are lost. */
export const shiftSubtitles = (text: string, by: number): string =>
  text.replace(
    /^([\d:.]+) --> ([\d:.]+)/gm,
    (_, start: string, end: string) => `${stamp(seconds(start) + by)} --> ${stamp(seconds(end) + by)}`,
  );
