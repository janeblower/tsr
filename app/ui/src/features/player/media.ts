import { createSignal } from "solid-js";
import { baseName } from "../../shared/api.ts";
import { forget, keep, recall } from "../../shared/storage.ts";
import { extension, kind } from "../../shared/files.ts";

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
