import { baseName } from "./api.ts";
import type { TorrentFile } from "./types.ts";

// The types the server puts into playlists.
const VIDEO = new Set(
  "3g2 3gp aaf asf avchd avi drc dv flv iso m2ts m2v m4p m4v mkv mng mov mp2 mp4 mpe mpeg mpg mpv mts mxf nsv ogv qt rm rmvb roq svi ts vob webm wmv yuv".split(
    " ",
  ),
);
const AUDIO = new Set(
  "aac ac3 aiff ape au dff dsf flac gsm it m4a mid mka mod mp3 mpa mpga oga ogg opus ra s3m sid spx wav weba wma wv wvc xm".split(" "),
);

/** In small letters, without the dot. */
export const extension = (path: string): string => /\.([^./]+)$/.exec(path)?.[1]?.toLowerCase() || "";

export type Kind = "video" | "audio" | "other";

export function kind(path: string): Kind {
  const type = extension(path);
  return VIDEO.has(type) ? "video" : AUDIO.has(type) ? "audio" : "other";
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
