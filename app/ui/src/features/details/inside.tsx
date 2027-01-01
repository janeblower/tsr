import type { JSX } from "@solidjs/web";
import type { Accessor } from "solid-js";
import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import { readBytes } from "../../shared/api.ts";
import { clock } from "../../shared/format.ts";
import type { Torrent, TorrentFile } from "../../shared/types.ts";
import { Icon } from "../../shared/ui/icons.tsx";
import { extension } from "../../shared/files.ts";
import { isReadable } from "../player/embedded.ts";
import { plays } from "../player/media.ts";
import type { AudioTrack, MediaInfo, Track } from "../player/media-info.ts";
import { isKnown, missing, readMedia, resolution } from "../player/media-info.ts";
import { canDecode } from "../player/sound.ts";
import type { Subtitles } from "../player/subtitles.ts";
import { findSubtitles } from "../player/subtitles.ts";
import { t } from "./text.ts";
import { hiding, languageName, likest } from "../player/tracks.ts";

const READABLE = /^(mk[v3a]d?|web[ma])$/;
const PATIENCE_MS = 30_000;

/** What was found out while the page is open. */
const known = new Map<string, MediaInfo>();

/** What a person likes to hear and to read; holds for the next film too. */
const [liked, setLiked] = createSignal<{ voice?: AudioTrack; subtitles?: Subtitles }>({});

/** Whether the browser itself does not know it. */
const isForeign = (track: Track): boolean => track.type !== undefined && !plays(track.type);
const isSound = (track: Track): track is AudioTrack => "channels" in track;
const alike = (one: AudioTrack, track: AudioTrack): boolean => track.language === one.language && track.name === one.name;
/** The films whose sound our decoder could not play either. */
const [deaf, setDeaf] = createSignal<ReadonlyArray<MediaInfo>>([]);

export type InsideOf = {
  media: Accessor<MediaInfo | undefined>;
  /** Why there may be no picture or no sound in this browser. */
  lacks: Accessor<string>;
  /** Whether the codecs are known, with those that are lacking. */
  sure: Accessor<boolean>;
  /** The sounds that can be played here. */
  heard: Accessor<ReadonlyArray<AudioTrack>>;
  /** The one that sounds. */
  voice: Accessor<AudioTrack | undefined>;
  /** The one that was chosen though it cannot sound here; the same voice in another codec does. */
  replaced: Accessor<AudioTrack | undefined>;
  /** The same if the browser does not know its codec, and it is to be decoded here. */
  decoded: Accessor<AudioTrack | undefined>;
  /** It cannot be. */
  giveUp: () => void;
  isUnheard: (track: Track) => boolean;
  chooseVoice: (track: AudioTrack) => void;
  /** To the address of the film, for the voice that was chosen: in any player, */
  hidden: Accessor<string>;
  /** and in ours, which plays some voices beside the film. */
  hiddenHere: Accessor<string>;
  /** From files beside the film, and from inside of it. */
  subtitles: Accessor<ReadonlyArray<Subtitles>>;
  shown: Accessor<Subtitles | undefined>;
  show: (one: Subtitles | undefined) => void;
};

/** Looks into each file that `file` gives, while the component lives. */
export function createInside(
  { hash, storage }: Pick<Torrent, "hash" | "storage">,
  file: Accessor<TorrentFile>,
  files: Accessor<ReadonlyArray<TorrentFile>>,
): InsideOf {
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
  const audio = (): ReadonlyArray<AudioTrack> => media()?.audio ?? [];
  const isOurs = (track: AudioTrack): boolean => {
    const found = media();
    // From S3 the server would have to read the film once more for it.
    return found !== undefined && storage !== "s3" && !deaf().includes(found) && isForeign(track) && canDecode(track, found);
  };
  const isUnheard = (track: Track): boolean => isForeign(track) && !(isSound(track) && isOurs(track));
  const chosen = (): AudioTrack | undefined => likest(audio(), liked().voice);
  const heard = (): ReadonlyArray<AudioTrack> => audio().filter((track) => !isUnheard(track));
  /** What sounds here: of what was chosen, if it can; else what the browser plays itself goes before what we decode, in the first language. */
  const voice = (): AudioTrack | undefined => {
    const one = chosen();
    if (one) {
      return isUnheard(one) ? (heard().find((track) => alike(one, track)) ?? one) : one;
    }
    const [first] = heard();
    return heard().find((track) => !isOurs(track) && track.language === first?.language) ?? first;
  };
  const decoded = createMemo((): AudioTrack | undefined => {
    const one = voice();
    return one && isOurs(one) ? one : undefined;
  });
  const lacks = (): string => {
    const found = media();
    const one = chosen() && voice();
    const { picture, sound } = found ? missing(one ? { ...found, audio: [one] } : found, isUnheard) : {};
    return picture || sound ? t().lacks(picture, sound) : "";
  };
  const sure = (): boolean => {
    const found = media();
    return found !== undefined && (isKnown(found) || lacks() !== "");
  };
  const subtitles = createMemo((): Array<Subtitles> => {
    const found = media();
    const one = file();
    const inner = (found?.subtitles ?? []).filter((track) => found && isReadable(track, found));
    return [
      ...findSubtitles(files(), one),
      ...inner.map((track) => ({ track, file: one, lang: track.language ?? "", label: labelOf(track) })),
    ];
  });
  const shown = createMemo((): Subtitles | undefined => {
    const wanted = liked().subtitles;
    const list = subtitles();
    return (
      wanted &&
      (list.find((one) => one === wanted) ??
        list.find((one) => one.label === wanted.label) ??
        list.find((one) => one.lang !== "" && one.lang === wanted.lang))
    );
  });
  return {
    media,
    lacks,
    sure,
    heard,
    voice,
    replaced: () => {
      const one = chosen();
      return one === voice() ? undefined : one;
    },
    decoded,
    giveUp: () => {
      const found = media();
      if (found) {
        setDeaf((before) => [...before, found]);
      }
    },
    isUnheard,
    chooseVoice: (voice) => setLiked((before) => ({ ...before, voice })),
    hidden: () => hiding(audio(), chosen()),
    // Until a voice is chosen, the film goes on without a new address if the right one sounds as it is.
    hiddenHere: () => {
      const one = voice();
      const own = audio().filter((track) => !isForeign(track));
      const others = chosen() ? audio() : own.length > 0 && own[0] !== one ? [one, ...own] : [];
      return hiding(
        others.filter((track) => track !== undefined),
        one,
      );
    },
    subtitles,
    shown,
    show: (one) => setLiked((before) => ({ ...before, subtitles: one })),
  };
}

/** `AC-3 5.1` */
const format = (track: Track | AudioTrack): string =>
  [track.codec, "channels" in track && t().channels(track.channels)].filter(Boolean).join(" ");

/** `Русский · Дубляж · AC-3 5.1` */
export const labelOf = (track: Track | AudioTrack): string =>
  [track.language && languageName(track.language), track.name, format(track)].filter(Boolean).join(" · ");

/** `4K HDR · HEVC · 2:05:11`, or of what there is. */
function summary({ video, audio, duration }: MediaInfo): string {
  const picture = video && [resolution(video), video.range].filter(Boolean).join(" ");
  const time = duration >= 1 && duration < 1e6 ? clock(duration) : "";
  return [picture, video?.codec ?? audio[0]?.codec, time].filter(Boolean).join(" · ");
}

type TracksProps<T> = {
  title: string;
  tracks: ReadonlyArray<T>;
  chosen?: Track;
  isUnheard: (track: T) => boolean;
  /** None for those that cannot be chosen here. */
  choose: (track: T) => (() => void) | undefined;
};

/** A film may have dozens, so they are folded, and stand by language. */
function Tracks<T extends Track>(props: TracksProps<T>): JSX.Element {
  const languages = (): Array<[string, Array<T>]> => {
    const found = new Map<string, Array<T>>();
    for (const track of props.tracks) {
      const name = track.language ? languageName(track.language) : "";
      found.set(name, [...(found.get(name) ?? []), track]);
    }
    return [...found];
  };
  // If it is all of them, the warning says so.
  const some = (): boolean => !props.tracks.every(props.isUnheard);
  const about = (track: T): JSX.Element => (
    <>
      {/* A name may turn the direction of what follows it. */}
      <bdi>{track.name || t().unnamed}</bdi>
      <span class="muted">{format(track)}</span>
      <Show when={some() && props.isUnheard(track)}>
        <span class="unheard">{t().unheard}</span>
      </Show>
    </>
  );
  return (
    <details class="fold tracks">
      <summary>
        <Icon name="down" />
        <h3>
          {props.title} <span class="muted">{props.tracks.length}</span>
        </h3>
        <span class="muted">
          {props.chosen
            ? [props.chosen.language && languageName(props.chosen.language), props.chosen.name].filter(Boolean).join(" · ")
            : languages()
                .map(([name]) => name)
                .filter(Boolean)
                .join(", ")}
        </span>
      </summary>
      <For each={languages()}>
        {([language, tracks]) => (
          <>
            <Show when={language}>
              <h4>{language}</h4>
            </Show>
            <ul>
              <For each={tracks}>
                {(track) => (
                  <li>
                    <Show when={props.choose(track)} fallback={<div class="track">{about(track)}</div>}>
                      {(choose) => (
                        <button
                          type="button"
                          class="track"
                          aria-pressed={props.chosen === track ? "true" : "false"}
                          onClick={() => choose()()}
                        >
                          <Icon name="check" />
                          {about(track)}
                        </button>
                      )}
                    </Show>
                  </li>
                )}
              </For>
            </ul>
          </>
        )}
      </For>
    </details>
  );
}

/** What is inside a file, to choose from; nothing until it is known. */
export function Inside(props: { inside: InsideOf; /** Whether this browser plays the file. */ here: boolean }): JSX.Element {
  const chooseText = (track: Track): (() => void) | undefined => {
    const { shown, show, subtitles } = props.inside;
    const one = props.here ? subtitles().find((other) => other.track === track) : undefined;
    return one && (() => show(shown() === one ? undefined : one));
  };
  return (
    <Show when={props.inside.media()}>
      {(media) => (
        <div class="inside">
          <p class="note">{summary(media())}</p>
          <Show when={media().audio.length > 0}>
            <Tracks
              title={t().sound}
              tracks={media().audio}
              chosen={props.inside.replaced() ?? props.inside.voice()}
              isUnheard={props.inside.isUnheard}
              choose={(track) => (media().audio.length > 1 && track.at !== undefined ? () => props.inside.chooseVoice(track) : undefined)}
            />
          </Show>
          <Show when={props.inside.replaced()}>
            {(one) => <p class="note">{t().instead(one().codec, format(props.inside.voice() ?? one()))}</p>}
          </Show>
          <Show when={media().subtitles.length > 0}>
            <Tracks
              title={t().subtitles}
              tracks={media().subtitles}
              chosen={props.inside.shown()?.track}
              isUnheard={() => false}
              choose={chooseText}
            />
          </Show>
        </div>
      )}
    </Show>
  );
}
