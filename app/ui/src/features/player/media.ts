import { createSignal } from "solid-js";
import { baseName } from "../../shared/api.ts";
import { forget, keep, recall } from "../../shared/storage.ts";
import type { TorrentFile } from "../../shared/types.ts";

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
export const extension = (path: string): string => /\.([^./]+)$/.exec(path)?.[1]?.toLowerCase() || "";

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
  let common = paths[0] || "";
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

export type PlayerName = "Infuse" | "VLC" | "IINA" | "PotPlayer" | "SenPlayer" | "VidHub" | "app";
export type Player = { name: PlayerName; href: string };

/** The players this kind of device may have; `app` lets Android ask which. None on a TV. */
export function devicePlayers(agent: string, touches = navigator.maxTouchPoints): Array<PlayerName> {
  if (/Tizen|Web0S/.test(agent)) {
    return [];
  }
  if (agent.includes("Android")) {
    return ["app"];
  }
  // An iPad says that it is a Mac, which has no touch screen.
  if (/iPhone|iPad|iPod/.test(agent) || (agent.includes("Macintosh") && touches > 1)) {
    return ["Infuse", "VLC", "SenPlayer", "VidHub"];
  }
  if (agent.includes("Macintosh")) {
    return ["IINA", "Infuse", "VLC", "SenPlayer", "VidHub"];
  }
  return agent.includes("Windows") ? ["PotPlayer", "VLC"] : ["VLC"];
}

/** Those a person has to ask for: fewer have them, and VLC on a Mac only gets a playlist to open. */
export const isExtra = (name: PlayerName, agent: string, touches = navigator.maxTouchPoints): boolean =>
  name === "SenPlayer" || name === "VidHub" || (name === "VLC" && agent.includes("Macintosh") && touches <= 1);

const isTouchApple = (agent: string, touches: number): boolean => devicePlayers(agent, touches)[0] === "Infuse";
const callback = (scheme: string, action: string, url: string): string =>
  `${scheme}://x-callback-url/${action}?url=${encodeURIComponent(url)}`;

/** Links that open an address in a player of this device, at `time` where the player takes it. */
export function players(url: string, path: string, agent: string, time = 0, touches = navigator.maxTouchPoints): Array<Player> {
  const type = kind(path);
  if (type === "other") {
    return [];
  }
  const place = Math.floor(time);
  const title = encodeURIComponent(baseName(path));
  const link = (name: PlayerName): string => {
    switch (name) {
      case "app": {
        const { protocol, host, pathname, search } = new URL(url);
        const start = place > 0 ? `i.position=${place * 1000};` : "";
        const intent = `scheme=${protocol.slice(0, -1)};action=android.intent.action.VIEW;type=${type}/*;S.title=${title};${start}end`;
        return `intent://${host}${pathname}${search}#Intent;${intent}`;
      }
      case "Infuse":
        return `${callback("infuse", "play", url)}${place > 0 ? `&position=${place}` : ""}&filename=${title}`;
      case "SenPlayer":
        return callback("senplayer", "play", url);
      case "VidHub":
        return callback("open-vidhub", "play", url);
      case "IINA":
        return `iina://weblink?url=${encodeURIComponent(url)}`;
      case "PotPlayer":
        // After `potplayer://` Chrome takes `http:` for a host with an empty port, and drops the colon.
        return `potplayer:${url}`;
      case "VLC":
        // Elsewhere it takes no links, but opens playlists: this one goes from the file on.
        return isTouchApple(agent, touches) ? callback("vlc-x-callback", "stream", url) : `${url}&m3u`;
    }
  };
  return devicePlayers(agent, touches).map((name) => ({ name, href: link(name) }));
}

/** More makes a link some systems refuse. */
const LONGEST = 65_536;

/**
 * Links that open several files at once in the players that can: those of a list take the address of
 * the playlist; Infuse takes no playlist, but the addresses one after another.
 */
export function listPlayers(
  playlist: string,
  files: ReadonlyArray<{ url: string; path: string }>,
  agent: string,
  touches = navigator.maxTouchPoints,
): Array<Player> {
  return devicePlayers(agent, touches).flatMap((name): Array<Player> => {
    if (name === "IINA") {
      return [{ name, href: `iina://weblink?url=${encodeURIComponent(playlist)}` }];
    }
    if (name === "VLC" && isTouchApple(agent, touches)) {
      return [{ name, href: callback("vlc-x-callback", "stream", playlist) }];
    }
    if (name !== "Infuse" || files.length === 0) {
      return [];
    }
    let href = "infuse://x-callback-url/play?";
    for (const [at, file] of files.entries()) {
      const part = `${at > 0 ? "&" : ""}url=${encodeURIComponent(file.url)}&filename=${encodeURIComponent(baseName(file.path))}`;
      if (at > 0 && href.length + part.length > LONGEST) {
        break;
      }
      href += part;
    }
    return [{ name, href }];
  });
}

const TOGGLED = "tsr-players";
const [toggled, setToggled] = createSignal(recall(TOGGLED)?.split(",") || []);

/** Whether this browser was told to offer it. */
export const isOffered = (name: PlayerName): boolean => isExtra(name, navigator.userAgent) === toggled().includes(name);

export function offer(name: PlayerName, on: boolean): void {
  if (on === isOffered(name)) {
    return;
  }
  const next = toggled().includes(name) ? toggled().filter((one) => one !== name) : [...toggled(), name];
  setToggled(next);
  keep(TOGGLED, next.join(","));
}

export const offered = (all: ReadonlyArray<Player>): Array<Player> => all.filter((player) => isOffered(player.name));

/** What the button to watch does: here, hands over to a player, or only copies the address. */
export type Choice = PlayerName | "copy" | undefined;

const CHOSEN = "tsr-player";
const [chosen, setChosen] = createSignal(recall(CHOSEN));

export const choice = (): Choice => {
  const name = chosen();
  return name === "copy" ? name : devicePlayers(navigator.userAgent).find((known) => known === name && isOffered(known));
};

/** Opens this file in the player that was chosen in this browser; none if that is no player. */
export const chosenPlayer = (url: string, path: string, time?: number): Player | undefined =>
  players(url, path, navigator.userAgent, time).find((player) => player.name === choice());

/** Whether there is a way to watch a file at once: none for what is no film or music, even where watching only copies. */
export const canWatch = (path: string): boolean => kind(path) !== "other" && (choice() !== undefined || playsHere(path));

/** Makes it the one for all files; without a name, the browser. */
export function choosePlayer(name?: Choice): void {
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
