import type { JSX } from "@solidjs/web";
import type { Accessor } from "solid-js";
import { createEffect, createSignal, Show } from "solid-js";
import { readBytes } from "../api.ts";
import { clock } from "../format.ts";
import { lang } from "../i18n.ts";
import type { TorrentFile } from "../types.ts";
import { extension, plays } from "./media.ts";
import type { AudioTrack, MediaInfo, Track } from "./media-info.ts";
import { isKnown, missing, readMedia, resolution } from "./media-info.ts";
import { t } from "./text.ts";

const READABLE = /^(mk[v3a]d?|web[ma])$/;
const PATIENCE_MS = 30_000;

/** What was found out while the page is open. */
const known = new Map<string, MediaInfo>();

export type InsideOf = {
  media: Accessor<MediaInfo | undefined>;
  /** Why there may be no picture or no sound in this browser. */
  lacks: Accessor<string>;
  /** Whether the codecs are known, with those that are lacking. */
  sure: Accessor<boolean>;
};

/** Looks into each file that `file` gives, while the component lives. */
export function createInside(hash: string, file: Accessor<TorrentFile>): InsideOf {
  const keyOf = (one: TorrentFile): string => `${hash}/${one.id}`;
  const isWorth = (one: TorrentFile): boolean => !known.has(keyOf(one)) && (one.length ?? 0) > 0 && READABLE.test(extension(one.path));
  /** The last one that was looked into, or given up. */
  const [done, setDone] = createSignal<string | undefined>();
  const media = (): MediaInfo | undefined => {
    done();
    return known.get(keyOf(file()));
  };
  const look = async (one: TorrentFile, signal: AbortSignal): Promise<void> => {
    try {
      const found = await readMedia((from, to) => readBytes(hash, one, from, to, signal), one.length || 0);
      if (found) {
        known.set(keyOf(one), found);
      }
    } catch {
      // No peers yet, or a broken file. It plays or fails without this.
    }
    setDone(keyOf(one));
  };
  createEffect(file, (one) => {
    if (!isWorth(one)) {
      return undefined;
    }
    const abort = new AbortController();
    const timer = setTimeout(() => abort.abort(), PATIENCE_MS);
    void look(one, abort.signal);
    return () => {
      clearTimeout(timer);
      abort.abort();
    };
  });
  const lacks = (): string => {
    const found = media();
    const { picture, sound } = found ? missing(found, plays) : {};
    return picture || sound ? t().lacks(picture, sound) : "";
  };
  const sure = (): boolean => {
    const found = media();
    return found !== undefined && (isKnown(found) || lacks() !== "");
  };
  return { media, lacks, sure };
}

function languageName(code: string): string {
  let name: string | undefined;
  try {
    // TV sets of 2021 may lack it, and a file may say anything.
    name = new Intl.DisplayNames(lang(), { type: "language", fallback: "none" }).of(code);
  } catch {
    // Its code will do.
  }
  return (name ?? code).replace(/^\p{Ll}/u, (first) => first.toUpperCase());
}

/** `4K HDR · HEVC · 2:05:11`, or of what there is. */
function summary({ video, audio, duration }: MediaInfo): string {
  const picture = video && [resolution(video), video.range].filter(Boolean).join(" ");
  const time = duration >= 1 && duration < 1e6 ? clock(duration) : "";
  return [picture, video?.codec ?? audio[0]?.codec, time].filter(Boolean).join(" · ");
}

/** Each by its language, name and codec: `Русский Дубляж AC-3 5.1`. */
const told = (tracks: ReadonlyArray<Track | AudioTrack>): string =>
  tracks
    .map((track) =>
      [
        track.language && languageName(track.language),
        track.name,
        track.codec,
        "channels" in track && t().channels(track.channels),
        // If it is all of them, the warning says so.
        isUnheard(track) && !tracks.every(isUnheard) && `(${t().unheard})`,
      ]
        .filter(Boolean)
        .join(" "),
    )
    .join(", ");

const isUnheard = (track: Track): boolean => track.type !== undefined && !plays(track.type);

/** What is inside a file; nothing until it is known. */
export function Inside(props: { inside: InsideOf }): JSX.Element {
  return (
    <Show when={props.inside.media()}>
      {(media) => (
        <div class="note">
          <p>{summary(media())}</p>
          <Show when={told(media().audio)}>
            {(text) => (
              <p>
                {t().sound}: {text()}
              </p>
            )}
          </Show>
          <Show when={told(media().subtitles)}>
            {(text) => (
              <p>
                {t().subtitles}: {text()}
              </p>
            )}
          </Show>
        </div>
      )}
    </Show>
  );
}
