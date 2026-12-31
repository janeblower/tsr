import { createSignal } from "solid-js";
import { baseName } from "../api.ts";
import { forget, keep, recall } from "../storage.ts";
import type { TorrentFile } from "../types.ts";

// The types the server puts into playlists.
const VIDEO = new Set(
  "3g2 3gp aaf asf avchd avi drc dv flv iso m2ts m2v m4p m4v mkv mng mov mp2 mp4 mpe mpeg mpg mpv mts mxf nsv ogv qt rm rmvb roq svi ts vob webm wmv yuv".split(
    " ",
  ),
);
const AUDIO = new Set(
  "aac ac3 aiff ape au dff dsf flac gsm it m4a mid mka mod mp3 mpa mpga oga ogg opus ra s3m sid spx wav weba wma wv wvc xm".split(" "),
);
/** What to ask a browser about. Some play MKV and MOV, yet deny it when asked, so they are asked of the nearest kin. */
const TYPES: Record<string, string> = {
  mp4: "video/mp4",
  m4v: "video/mp4",
  mov: "video/mp4",
  webm: "video/webm",
  mkv: "video/webm",
  ogv: "video/ogg",
  ts: "video/mp2t",
  mp3: "audio/mpeg",
  m4a: "audio/mp4",
  aac: "audio/aac",
  flac: "audio/flac",
  oga: "audio/ogg",
  ogg: "audio/ogg",
  opus: "audio/ogg",
  wav: "audio/wav",
  weba: "audio/webm",
};

/** In small letters, without the dot. */
export const extension = (path: string): string => /\.([^./]+)$/.exec(path)?.[1]?.toLowerCase() ?? "";

export type Kind = "video" | "audio" | "other";

export function kind(path: string): Kind {
  const type = extension(path);
  return VIDEO.has(type) ? "video" : AUDIO.has(type) ? "audio" : "other";
}

let probe: HTMLVideoElement | undefined;

/** Whether this browser may play it. */
export function plays(type: string): boolean {
  probe ??= document.createElement("video");
  return probe.canPlayType(type) !== "";
}

/** Whether it is worth trying in this browser. The codecs inside may still be unknown to it. */
export function playsHere(path: string): boolean {
  const type = TYPES[extension(path)];
  return type !== undefined && plays(type);
}

export type Folder = {
  /** From the folder that holds everything; empty for that one. */
  path: string;
  files: Array<TorrentFile>;
};

const names = new Intl.Collator("ru", { numeric: true });
/** With the slash at its end; empty at the top. */
export const folderOf = (path: string): string => path.slice(0, path.lastIndexOf("/") + 1);

/** The files by folders, all as a person would sort them: 2 before 10. */
export function folders(files: ReadonlyArray<TorrentFile>): Array<Folder> {
  const found = new Map<string, Array<TorrentFile>>();
  for (const file of files) {
    const path = folderOf(file.path);
    const others = found.get(path);
    if (others) {
      others.push(file);
    } else {
      found.set(path, [file]);
    }
  }
  const paths = [...found.keys()];
  let common = paths[0] ?? "";
  while (!paths.every((path) => path.startsWith(common))) {
    common = folderOf(common.slice(0, -1));
  }
  return [...found]
    .map(([path, inside]) => ({
      path: path.slice(common.length, -1),
      files: inside.sort((a, b) => names.compare(baseName(a.path), baseName(b.path))),
    }))
    .sort((a, b) => names.compare(a.path, b.path));
}

/** What to watch, in order: sound beside a film only goes with it. */
export function episodes(all: ReadonlyArray<Folder>): Array<TorrentFile> {
  const files = all.flatMap((folder) => folder.files);
  const films = files.filter((file) => kind(file.path) === "video");
  return films.length > 0 ? films : files.filter((file) => kind(file.path) === "audio");
}

/** The last that was watched if it was left halfway, else the one after it; none when that was the end. */
export function upNext(list: ReadonlyArray<TorrentFile>, times: ReadonlyMap<number, number>): TorrentFile | undefined {
  const last = list.map((file) => times.has(file.id)).lastIndexOf(true);
  const file = list[last];
  return file && times.get(file.id) ? file : list[last + 1];
}

/** Where to go on in a film that was left at `time`: not in its last minutes, which are credits. */
export const resumeAt = (time: number, length: number): number => (time < 10 || time > length * 0.95 ? 0 : time);

export type Player = { name: "Infuse" | "VLC" | "Outplayer" | "IINA" | "PotPlayer" | "app"; href: string };

/** Links that open an address in a player of this device, at `time` where the player takes it; `app` lets Android ask which. */
export function players(url: string, path: string, agent: string, time = 0, touches = navigator.maxTouchPoints): Array<Player> {
  const type = kind(path);
  if (type === "other" || /Tizen|Web0S/.test(agent)) {
    return [];
  }
  const place = Math.floor(time);
  const title = encodeURIComponent(baseName(path));
  if (agent.includes("Android")) {
    const { protocol, host, pathname, search } = new URL(url);
    const start = place > 0 ? `i.position=${place * 1000};` : "";
    const intent = `scheme=${protocol.slice(0, -1)};action=android.intent.action.VIEW;type=${type}/*;S.title=${title};${start}end`;
    return [{ name: "app", href: `intent://${host}${pathname}${search}#Intent;${intent}` }];
  }
  const query = `url=${encodeURIComponent(url)}`;
  const start = place > 0 ? `&position=${place}` : "";
  const infuse: Player = { name: "Infuse", href: `infuse://x-callback-url/play?${query}${start}&filename=${title}` };
  // An iPad says that it is a Mac, which has no touch screen.
  if (/iPhone|iPad|iPod/.test(agent) || (agent.includes("Macintosh") && touches > 1)) {
    return [
      infuse,
      { name: "VLC", href: `vlc-x-callback://x-callback-url/stream?${query}` },
      { name: "Outplayer", href: `outplayer://x-callback-url/play?${query}${start}` },
    ];
  }
  if (agent.includes("Macintosh")) {
    return [{ name: "IINA", href: `iina://weblink?${query}` }, infuse];
  }
  const vlc: Player = { name: "VLC", href: `vlc://${url}` };
  // After `potplayer://` Chrome takes `http:` for a host with an empty port, and drops the colon.
  return agent.includes("Windows") ? [{ name: "PotPlayer", href: `potplayer:${url}` }, vlc] : [vlc];
}

const CHOSEN = "tsr-player";
const [chosen, setChosen] = createSignal(recall(CHOSEN));

/** Opens this file in the player that was chosen in this browser; none if that is the browser itself. */
export const chosenPlayer = (url: string, path: string, time?: number): Player | undefined =>
  players(url, path, navigator.userAgent, time).find((player) => player.name === chosen());

/** Makes a player the one for all files; without a name, the browser. */
export function choosePlayer(name?: Player["name"]): void {
  setChosen(name ?? null);
  if (name) {
    keep(CHOSEN, name);
  } else {
    forget(CHOSEN);
  }
}

export type Grid = { cell: number; columns: number; rows: number; /** Pieces in a cell. */ share: number };

const SMALLEST = 4;
const LARGEST = 16;

/** Cells for all pieces, as large as fit in the width and the height; too many pieces share cells. */
export function grid(width: number, pieces: number, tallest: number): Grid {
  for (let cell = LARGEST; ; cell -= 1) {
    const columns = Math.max(1, Math.floor(width / cell));
    const share = cell > SMALLEST ? 1 : Math.max(1, Math.ceil(pieces / (columns * Math.floor(tallest / cell))));
    const rows = Math.ceil(pieces / share / columns);
    if (cell === SMALLEST || rows * cell <= tallest) {
      return { cell, columns, rows, share };
    }
  }
}
