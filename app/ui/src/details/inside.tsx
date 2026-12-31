import type { JSX } from "@solidjs/web";
import type { Accessor } from "solid-js";
import { createSignal, For, onSettled, Show } from "solid-js";
import { readBytes } from "../api.ts";
import { clock } from "../format.ts";
import { lang } from "../i18n.ts";
import type { TorrentFile } from "../types.ts";
import { Icon } from "../ui/icons.tsx";
import { extension, plays } from "./media.ts";
import type { AudioTrack, MediaInfo, Track } from "./media-info.ts";
import { isKnown, missing, readMedia, resolution } from "./media-info.ts";
import { t } from "./text.ts";

const READABLE = /^(mkv|mk3d|mka|webm|weba|mp4|m4v|m4a|m4b|mov|3gp)$/;
const PATIENCE_MS = 30_000;

/** What was found out while the page is open. */
const known = new Map<string, MediaInfo>();

export type InsideOf = {
  media: Accessor<MediaInfo | undefined>;
  asking: Accessor<boolean>;
  /** Why there may be no picture or no sound in this browser. */
  lacks: Accessor<string>;
  /** Whether the codecs are known, with those that are lacking. */
  sure: Accessor<boolean>;
};

/** Looks into a file while the component lives. */
export function createInside(hash: string, file: TorrentFile): InsideOf {
  const key = `${hash}/${file.id}`;
  const size = file.length ?? 0;
  const [media, setMedia] = createSignal(known.get(key));
  const [asking, setAsking] = createSignal(!known.has(key) && size > 0 && READABLE.test(extension(file.path)));
  const look = async (signal: AbortSignal): Promise<void> => {
    let found: MediaInfo | undefined;
    try {
      found = await readMedia((from, to) => readBytes(hash, file, from, to, signal), size);
    } catch {
      // No peers yet, or a broken file. It plays or fails without this.
    }
    if (found) {
      known.set(key, found);
      setMedia(found);
    }
    setAsking(false);
  };
  onSettled(() => {
    if (!asking()) {
      return undefined;
    }
    const abort = new AbortController();
    const timer = setTimeout(() => abort.abort(), PATIENCE_MS);
    void look(abort.signal);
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
  return { media, asking, lacks, sure };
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

function about(track: Track | AudioTrack, at: number): string {
  const names = [track.language && languageName(track.language), track.name].filter(Boolean);
  const sound = "channels" in track ? `${track.codec} ${t().channels(track.channels)}` : track.codec;
  return [...(names.length > 0 ? names : [t().track(at + 1)]), sound].join(" · ");
}

const isUnheard = (track: Track): boolean => track.type !== undefined && !plays(track.type);

function Tracks(props: { title: string; tracks: ReadonlyArray<Track | AudioTrack> }): JSX.Element {
  return (
    <Show when={props.tracks.length > 0}>
      <h3>{props.title}</h3>
      <ul>
        <For each={props.tracks}>
          {(track, at) => (
            <li>
              {about(track, at())}
              {/* If it is all of them, the warning says so. */}
              <Show when={isUnheard(track) && !props.tracks.every(isUnheard)}>
                <span class="muted"> · {t().unheard}</span>
              </Show>
            </li>
          )}
        </For>
      </ul>
    </Show>
  );
}

/** What is inside a file in one line, with its tracks on demand, and a word of warning if this browser cannot play it. */
export function Inside(props: { inside: InsideOf; warn: boolean }): JSX.Element {
  return (
    <>
      <div class="inside">
        <Show when={props.inside.asking()}>
          <p class="muted">{t().inside}</p>
        </Show>
        <Show when={props.inside.media()}>
          {(media) => (
            <Show when={media().audio.length + media().subtitles.length > 0} fallback={<p>{summary(media())}</p>}>
              <details>
                <summary>
                  {summary(media())}
                  <Icon name="down" />
                </summary>
                <Tracks title={t().sound} tracks={media().audio} />
                <Tracks title={t().subtitles} tracks={media().subtitles} />
              </details>
            </Show>
          )}
        </Show>
      </div>
      <Show when={props.warn && props.inside.lacks()}>
        {(text) => (
          <div class="caution" role="alert">
            <Icon name="alert" />
            <span>{text()}</span>
          </div>
        )}
      </Show>
    </>
  );
}
