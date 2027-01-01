import { lang } from "../../shared/i18n.ts";
import type { AudioTrack, Track } from "./media-info.ts";

export function languageName(code: string): string {
  let name: string | undefined;
  try {
    // TV sets of 2021 may lack it, and a file may say anything.
    name = new Intl.DisplayNames(lang(), { type: "language", fallback: "none" }).of(code);
  } catch {
    // Its code will do.
  }
  return (name ?? code).replace(/^\p{Ll}/u, (first) => first.toUpperCase());
}

/** The same one, or the one most like it in the next episode. */
export const likest = <T extends Track>(tracks: ReadonlyArray<T>, wanted: Track | undefined): T | undefined =>
  wanted &&
  (tracks.find((track) => track === wanted) ??
    tracks.find((track) => track.name === wanted.name && track.language === wanted.language && track.codec === wanted.codec) ??
    tracks.find((track) => track.name === wanted.name && track.language === wanted.language));

/** What to add to the address of a film, so that this is its only sound. */
export function hiding(tracks: ReadonlyArray<AudioTrack>, voice: AudioTrack | undefined): string {
  const others = voice ? tracks.flatMap((track) => (track === voice || track.at === undefined ? [] : [track.at])) : [];
  return others.length > 0 ? `&hide=${others.join(",")}` : "";
}
