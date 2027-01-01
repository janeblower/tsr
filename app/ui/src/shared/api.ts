import { createSignal } from "solid-js";
import type { Peer, Stats, TorrentDetails } from "../features/stats/types.ts";
import { forget, keep, recall } from "./storage.ts";
import { t, told as inWords } from "./text.ts";
import type { Cache, Details, Probe, Result, ServerState, SettingsChange, SettingsDocument, Storage, Torrent, Viewed } from "./types.ts";

const KEY = "tsr-auth";
const TIMEOUT_MS = 15_000;
// For a link the server first asks another one, and files take a while to send.
const SLOW_MS = 120_000;

export type ApiError = Error & {
  /** Of HTTP; none when there was no answer. */
  readonly status?: number;
  /** The setting that was refused. */
  readonly key?: string;
};

export const isApiError = (error: unknown): error is ApiError => error instanceof Error && "status" in error;

export const errorMessage = (error: unknown): string =>
  (error instanceof Error ? error.message : String(error)).replace(/^\p{Ll}/u, (first) => first.toUpperCase());

/** Whether the last request got an answer. */
export const [online, setOnline] = createSignal(true);
/** Whether the server wants a password we do not have, and where to ask for it: over a page that was open before, not to lose it. */
export const [locked, setLocked] = createSignal<false | "page" | "over">(false);

let entered = false;
// The new password may be in force before we are told so.
let replacing = false;

// Not a signal: a request right after signing in must see the new one.
let authorization = recall(KEY);

/** Whether there is a password to forget. */
export const signedIn = (): boolean => authorization !== null;

type JsonBody = (SettingsChange & { reset: Array<string> }) | Record<string, string | number | boolean>;
type Options = {
  method?: "GET" | "PUT";
  json?: JsonBody;
  form?: FormData;
  slow?: boolean;
  /** Waits as long as it takes. */
  patient?: boolean;
  /** Ends it when nobody waits for the answer any more. */
  signal?: AbortSignal;
  /** Sent even if the page is closed meanwhile. */
  parting?: boolean;
  /** Told what else the answer says. */
  heads?: (headers: Headers) => void;
};

async function request(path: string, options: Options = {}): Promise<string> {
  const used = authorization;
  // Behind a proxy the server cannot tell our page by its address. Another site may not send `X-TSR`.
  const headers: Record<string, string> = { "X-Requested-With": "tsr", "X-TSR": "1" };
  if (used !== null) {
    headers.Authorization = used;
  }
  if (options.json) {
    headers["Content-Type"] = "application/json";
  }
  const abort = new AbortController();
  options.signal?.addEventListener("abort", () => abort.abort());
  const timer = options.patient ? undefined : setTimeout(() => abort.abort(), options.slow ? SLOW_MS : TIMEOUT_MS);
  let response: Response;
  let text: string;
  try {
    response = await fetch(path, {
      method: options.method ?? "POST",
      headers,
      body: options.form ?? (options.json && JSON.stringify(options.json)),
      signal: abort.signal,
      keepalive: options.parting,
    });
    text = await response.text();
  } catch {
    if (!options.signal?.aborted) {
      setOnline(false);
    }
    throw new Error(t().unreachable);
  } finally {
    clearTimeout(timer);
  }
  setOnline(true);
  // An answer to a password that was replaced meanwhile says nothing of the new one.
  if (used === authorization) {
    entered ||= response.ok;
    if (response.status === 401 && !replacing) {
      setLocked(entered ? "over" : "page");
    }
  }
  if (response.ok) {
    options.heads?.(response.headers);
    return text;
  }
  throw refusal(response.status, text);
}

function refusal(status: number, text: string): ApiError {
  let told: { error?: string; key?: string } = {};
  try {
    told = parse(text);
  } catch {
    // A proxy before the server answers with a page.
    told.error = text.trim().startsWith("<") ? "" : text.trim();
  }
  const fallback = status === 401 ? t().needSignIn : t().serverError(status);
  return Object.assign(new Error(inWords(told.error ?? "") || fallback), { status, key: told.key });
}

function parse<T>(text: string): T {
  // oxlint-disable-next-line typescript/no-unsafe-return
  return JSON.parse(text);
}

async function ask<T>(path: string, options?: Options): Promise<T> {
  const text = await request(path, options);
  try {
    return parse<T>(text);
  } catch {
    throw new Error(t().notServer);
  }
}

const command = (path: string, json: Record<string, string | number | boolean>): Promise<string> => request(path, { json });

// The server drops the spaces at the end of an account.
const basic = (account: string): string => `Basic ${btoa(String.fromCodePoint(...new TextEncoder().encode(account.trimEnd())))}`;

/** Tries a name and a password; keeps them if they fit, past the closing of the page if asked to. */
export async function signIn(name: string, password: string, remember: boolean): Promise<void> {
  const before = authorization;
  authorization = basic(`${name}:${password}`);
  try {
    await listTorrents();
  } catch (error) {
    authorization = before;
    throw isApiError(error) && error.status === 401 ? new Error(t().wrong) : error;
  }
  if (remember) {
    keep(KEY, authorization);
  } else {
    forget(KEY);
  }
  setLocked(false);
}

export function signOut(): void {
  authorization = null;
  forget(KEY);
  entered = false;
  setLocked("page");
}

// `brief` leaves out what this page does not read, and what it has already.
export const listTorrents = (): Promise<Array<Torrent>> => ask("/torrents", { json: { action: "list", brief: true } });

/** Everything about a torrent, with its files if not `brief`. Opens it, and keeps it open while asked again. */
export const getTorrent = (hash: string, brief: boolean): Promise<Torrent> => ask("/torrents", { json: { action: "get", hash, brief } });

/** What becomes of a torrent that is added. */
export type Keeping = {
  /** Else it is forgotten once it closes. */
  save: boolean;
  /** Where to store it, if not only in memory. */
  storage?: Storage;
};

/** Adds by a magnet link, the address of a torrent file or a hash; with a time as if it was added then. */
export const addTorrent = (link: string, details: Details, { save, storage }: Keeping, timestamp = 0): Promise<Torrent> =>
  ask("/torrents", {
    json: { action: "add", link, save_to_db: save, ...(storage && { storage }), ...(timestamp && { timestamp }), ...details },
    slow: true,
  });

export function uploadTorrent(file: File, details: Details, { save, storage }: Keeping): Promise<Torrent> {
  const form = new FormData();
  for (const [name, value] of Object.entries(details)) {
    form.append(name, value);
  }
  // The server looks only for the field, whatever is in it.
  if (save) {
    form.append("save", "true");
  }
  if (storage) {
    form.append("storage", storage);
  }
  form.append("file", file);
  return ask("/torrent/upload", { form, slow: true });
}

/** Replaces all the details: what is empty gets empty. */
export async function editTorrent(hash: string, details: Details): Promise<void> {
  await command("/torrents", { action: "set", hash, ...details });
}

/** With `files` also deletes what the server has stored of it. */
export async function removeTorrent(hash: string, files = false): Promise<void> {
  await request("/torrents", { json: { action: "rem", hash, delete_files: files }, slow: files });
}

/** Disconnects from the peers and frees the cache; the torrent stays in the list. */
export async function dropTorrent(hash: string): Promise<void> {
  await command("/torrents", { action: "drop", hash });
}

/** Fetches the start of a file ahead of playing. Answered when it is there; meanwhile the torrent tells how far it is. */
export async function preloadFile(hash: string, file: number): Promise<void> {
  await request(`/stream?link=${hash}&index=${file}&preload`, { method: "GET", patient: true });
}

export const getCache = (hash: string): Promise<Cache> => ask("/cache", { json: { action: "get", hash, brief: true } });

/** What was watched of a torrent, or of all. */
export const listViewed = (hash = ""): Promise<Array<Viewed>> => ask("/viewed", { json: { action: "list", hash } });

/** Whether the server has `ffprobe` to look into files with. */
export const canProbe = async (): Promise<boolean> => (await ask<{ available: boolean }>("/ffp/status", { method: "GET" })).available;

/** What `ffprobe` says of a file; reading it does not count as watching. */
export const probeFile = (hash: string, file: number, signal: AbortSignal): Promise<Probe> =>
  ask<Probe>(`/ffp/${hash}/${file}`, { method: "GET", slow: true, signal });

export async function setViewed(hash: string, file: number, viewed: boolean): Promise<void> {
  await command("/viewed", { action: viewed ? "set" : "rem", hash, file_index: file });
}

/** Tells where a file was left. */
export async function setTime(hash: string, file: number, seconds: number, parting: boolean): Promise<void> {
  await request("/viewed", { json: { action: "set", hash, file_index: file, timecode: Math.round(seconds) }, parting });
}

export const getSettings = (): Promise<SettingsDocument> => ask("/api/settings", { method: "GET" });

/** A new password is used from then on, unless it is in a file of the server. */
export async function saveSettings(change: SettingsChange): Promise<SettingsDocument> {
  const reset = Object.entries(change).flatMap(([name, value]) => (value === undefined ? [name] : []));
  replacing = "auth" in change;
  try {
    const now = await ask<SettingsDocument>("/api/settings", { method: "PUT", json: { ...change, reset } });
    if (change.auth && !change.auth.startsWith("@")) {
      authorization = basic(change.auth);
      if (recall(KEY) !== null) {
        keep(KEY, authorization);
      }
    }
    return now;
  } finally {
    replacing = false;
  }
}

/** Addresses of posters TMDB has for what is looked for. The server asks, and has the key. */
export async function findPosters(query: string, language: string): Promise<Array<string>> {
  // TMDB's own, or the mirror the server is set to.
  let images = "https://image.tmdb.org";
  const { results } = await ask<{ results?: Array<{ poster_path?: string | null }> }>(
    `/api/posters?query=${encodeURIComponent(query)}&language=${language}`,
    { method: "GET", heads: (headers) => void (images = headers.get("X-Images") || images) },
  );
  return (results || []).flatMap(({ poster_path }) => (poster_path ? [`${images}/t/p/w342${poster_path}`] : []));
}

/** What indexer number `indexer` of the settings finds. */
export const searchIndexer = (indexer: number, query: string): Promise<Array<Result>> =>
  ask(`/api/search?indexer=${indexer}&query=${encodeURIComponent(query)}`, { method: "GET", slow: true });

export const getServerState = (): Promise<ServerState> => ask("/api/status", { method: "GET" });

export const getStats = (): Promise<Stats> => ask("/api/stats", { method: "GET" });
export const getPeerStats = (): Promise<Array<Peer>> => ask("/api/stats/peers", { method: "GET" });
export const getTorrentStats = (hash: string): Promise<TorrentDetails> => ask(`/api/stats/torrent/${hash}`, { method: "GET" });

/** The log after so many lines of it, and how many there are by now. */
export async function getLog(after: number): Promise<{ written: number; text: string }> {
  let written = after;
  const heads = (headers: Headers): void => {
    written = Number(headers.get("X-Log-Lines"));
  };
  const text = await request(`/api/log?after=${after}`, { method: "GET", heads });
  return { written, text };
}

const absolute = (path: string): string => new URL(path, location.origin).href;

/** The last part of a path. */
export const baseName = (path: string): string => path.slice(path.lastIndexOf("/") + 1);

/** The address of a file for a player; it needs no password. */
export const streamUrl = (hash: string, file: { id: number; path: string }): string =>
  absolute(`/stream/${encodeURIComponent(baseName(file.path))}?link=${hash}&index=${file.id}&play`);

/** Bytes of a file, from one place to before another. To the server this is not watching. */
export async function readBytes(
  hash: string,
  file: { id: number; path: string },
  from: number,
  to: number,
  signal: AbortSignal,
): Promise<Uint8Array> {
  // The cache of a browser would have it wait for a film that plays from the same address.
  const headers = { Range: `bytes=${from}-${to - 1}`, "X-TSR": "1" };
  const response = await fetch(streamUrl(hash, file), { headers, cache: "no-store", signal });
  if (response.status !== 206) {
    void response.body?.cancel();
    throw new Error(t().serverError(response.status));
  }
  return new Uint8Array(await response.arrayBuffer());
}

/** Frames of one track of a film, from an element of the file on and up to a time, in ticks. */
export async function readSound(
  hash: string,
  file: number,
  track: number,
  from: { at: number; cluster: number },
  until: number,
  signal: AbortSignal,
): Promise<Uint8Array> {
  const headers: Record<string, string> = authorization === null ? {} : { Authorization: authorization };
  const query = `hash=${hash}&index=${file}&track=${track}&at=${from.at}&cluster=${from.cluster}&until=${until}`;
  const response = await fetch(`/api/sound?${query}`, { headers, signal });
  if (!response.ok) {
    void response.body?.cancel();
    throw new Error(t().serverError(response.status));
  }
  return new Uint8Array(await response.arrayBuffer());
}

/** The address of a playlist of all files, or of those from one or from the last watched on; it needs no password. */
export const playlistUrl = (hash: string, name: string, from?: number | "last"): string =>
  absolute(
    `/playlist/${encodeURIComponent(name)}.m3u?hash=${hash}${from === undefined ? "" : from === "last" ? "&fromlast" : `&index=${from}`}`,
  );

/** The address of a playlist of all torrents. This one does need the password. */
export const playlistOfAllUrl = (): string => absolute("/playlistall/all.m3u");

export const magnetUrl = (hash: string, name: string): string => `magnet:?xt=urn:btih:${hash}&dn=${encodeURIComponent(name)}`;
