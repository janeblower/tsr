import "./player.css";
import type { JSX } from "@solidjs/web";
import { createEffect, createSignal, flush, onSettled, Show, untrack } from "solid-js";
import { errorMessage, online, readBytes, readSound } from "../../shared/api.ts";
import { clock, speed } from "../../shared/format.ts";
import { lang } from "../../shared/i18n.ts";
import { keep as store, recall } from "../../shared/storage.ts";
import { t as common } from "../../shared/text.ts";
import { nameOf, stateOf, troubleOf } from "../../shared/torrent.ts";
import type { Torrent, TorrentFile } from "../../shared/types.ts";
import { Button, IconButton } from "../../shared/ui/button.tsx";
import { Slider } from "../../shared/ui/field.tsx";
import { focusable, isBack, topDialog } from "../../shared/ui/focus.ts";
import { Menu } from "../../shared/ui/menu.tsx";
import { kind } from "../../shared/files.ts";
import { callOf } from "../../shared/names.ts";
import { resumeAt } from "./media.ts";
import { openEmbedded } from "./embedded.ts";
import type { InsideOf } from "../details/inside.tsx";
import { labelOf } from "../details/inside.tsx";
import type { Read } from "./media-info.ts";
import type { Command } from "./playback.ts";
import { commandOf, loadedTo, nearEnd, otherSpeed, SPEEDS } from "./playback.ts";
import { canFull, enterFull, isFull, leaveFull } from "./full.ts";
import type { Film, Source } from "./sound.ts";
import { playSound } from "./sound.ts";
import type { Subtitles } from "./subtitles.ts";
import { loadSubtitles } from "./subtitles.ts";
import { t } from "../details/text.ts";

/** How often the place is kept while a film goes on, in seconds. */
const KEEP = 15;
const STEP = 10;
/** How long the controls stay after the last key or move. */
const AWAKE_MS = 4000;
/** Several steps in a row become one seek: each one makes the server look for other pieces. */
const SETTLE_MS = 250;
const DOUBLE_TAP_MS = 350;
/** As wide as in the styles. */
const THUMB = 16;
const VOLUME = "tsr-volume";

/** Holds for the next film too. */
const chosen = { speed: 1 };

const isSilent = ({ mozHasAudio, webkitAudioDecodedByteCount, audioTracks }: Film): boolean =>
  mozHasAudio === false || webkitAudioDecodedByteCount === 0 || audioTracks?.length === 0;

/** It has keys for the volume, as a remote has. */
const BY_TOUCH = matchMedia("(hover: none)").matches;
const onTv = (): boolean => document.documentElement.dataset.tv !== undefined;

export type Lack = "picture" | "sound";

type VideoProps = {
  torrent: Torrent;
  file: TorrentFile;
  src: string;
  inside: InsideOf;
  next?: TorrentFile;
  /** Where it was left. */
  time: number;
  onTime: (seconds: number, parting: boolean) => void;
  /** Tells where it broke off, or nothing if it never began. */
  onError: (seconds?: number) => void;
  /** This browser does not show or play a part of the film. */
  onLack: (lack: Lack) => void;
  onNext: () => void;
  onBelow: () => void;
};

/** The film with controls of our own. It stays when the next one begins, or the full screen would close. */
export function Video(props: VideoProps): JSX.Element {
  let stage: HTMLDivElement | undefined;
  let video: HTMLVideoElement | undefined;
  let bar: HTMLDivElement | undefined;
  let offer: HTMLDivElement | undefined;
  let line: HTMLInputElement | undefined;

  const [time, setTime] = createSignal(0);
  const [length, setLength] = createSignal(0);
  const [loaded, setLoaded] = createSignal(0);
  const [paused, setPaused] = createSignal(true);
  const [waiting, setWaiting] = createSignal(true);
  /** The picture is here and waits for the sound. */
  const [late, setLate] = createSignal(false);
  const [volume, setVolume] = createSignal(1);
  const [rate, setRate] = createSignal(chosen.speed);
  const [full, setFull] = createSignal(false);
  const [awake, setAwake] = createSignal(true);
  /** Where a seek that is not over yet leads. */
  const [aim, setAim] = createSignal<number | undefined>();
  /** The time under the pointer. */
  const [pointed, setPointed] = createSignal<number | undefined>();
  const [resumed, setResumed] = createSignal(0);
  const [fault, setFault] = createSignal("");

  const place = (): number => aim() ?? time();
  const share = (at: number): number => (length() > 0 ? Math.min(1, at / length()) : 0);
  const ending = (): boolean => nearEnd(place(), length());
  const isSound = (): boolean => kind(props.file.path) === "audio";

  /** The place kept last; none until the film is where it was left. */
  let kept: number | undefined;
  let start = 0;
  /** The browser waits for a press before it plays, and may load nothing until then. */
  let blocked = false;
  let checked = false;
  /** Where to go on once the film has come with another sound. */
  let back: number | undefined;
  const keep = (parting = false): void => {
    if (video === undefined || kept === undefined || back !== undefined) {
      return;
    }
    const now = resumeAt(video.currentTime, video.duration);
    // The server may have been away, and there is no next time.
    if (Math.abs(now - kept) >= 1 || (parting && kept !== start)) {
      kept = now;
      props.onTime(now, parting);
    }
  };

  const part = (): void => keep(true);

  const sync = (): void => {
    if (!video) {
      return;
    }
    setTime(video.currentTime);
    setLength(Number.isFinite(video.duration) ? video.duration : 0);
    setLoaded(loadedTo(video.buffered, video.currentTime));
    setPaused(video.paused);
    setWaiting(video.readyState < HTMLMediaElement.HAVE_FUTURE_DATA && !video.ended && !blocked);
  };

  let dozing: ReturnType<typeof setTimeout> | undefined;
  let dragging = false;
  const doze = (): void => {
    const open = bar?.querySelector("[aria-expanded=true]");
    // A remote leaves the focus where it was, and would keep the controls forever.
    const held = !onTv() && bar?.querySelector(":focus-visible");
    if (video?.paused || waiting() || late() || dragging || isSound() || open || held) {
      wake();
      return;
    }
    setAwake(false);
    if (bar?.contains(document.activeElement)) {
      video?.focus({ preventScroll: true });
    }
  };
  const wake = (time = AWAKE_MS): void => {
    setAwake(true);
    clearTimeout(dozing);
    dozing = setTimeout(doze, time);
  };

  const play = async (): Promise<void> => {
    try {
      await video?.play();
    } catch (error) {
      if (error instanceof DOMException && error.name === "NotAllowedError") {
        blocked = true;
        sync();
      }
    }
  };
  const toggle = (): void => {
    if (video?.paused) {
      void play();
    } else {
      video?.pause();
    }
  };

  let settling: ReturnType<typeof setTimeout> | undefined;
  const seek = (seconds: number, delay = 0): void => {
    if (length() === 0) {
      return;
    }
    const to = Math.min(length(), Math.max(0, seconds));
    setAim(to);
    flush();
    clearTimeout(settling);
    settling = setTimeout(() => {
      if (video) {
        video.currentTime = to;
        sync();
      }
      setAim(undefined);
    }, delay);
  };
  const seekBy = (seconds: number): void => {
    wake();
    seek(place() + seconds, SETTLE_MS);
  };

  const setSpeed = (speed: number): void => {
    chosen.speed = speed;
    if (video) {
      // The first is for the next film: a new source starts at the default speed.
      video.defaultPlaybackRate = speed;
      video.playbackRate = speed;
    }
  };

  const mute = (): void => {
    if (!video) {
      return;
    }
    if (volume() > 0) {
      video.muted = true;
    } else {
      video.muted = false;
      video.volume ||= 0.5;
    }
  };
  const louder = (by: number): void => {
    if (video) {
      video.muted = false;
      video.volume = Math.min(1, Math.max(0, Math.round((volume() + by) * 100) / 100));
    }
  };

  const toggleFull = (): void => {
    if (full()) {
      leaveFull();
    } else if (stage && video && canFull()) {
      void enterFull(stage, video);
    }
  };

  const togglePicture = async (): Promise<void> => {
    try {
      await (document.pictureInPictureElement ? document.exitPictureInPicture() : video?.requestPictureInPicture());
    } catch {
      // There is no picture yet.
    }
  };

  const next = (): void => {
    if (!video || !props.next) {
      return;
    }
    keep();
    // Until the next film has its place, nothing of it is kept.
    kept = undefined;
    back = undefined;
    checked = false;
    clearTimeout(settling);
    setAim(undefined);
    setResumed(0);
    props.onNext();
    flush();
    video.focus({ preventScroll: true });
    wake();
    void play();
  };

  createEffect(
    () => ({ file: props.file.id, src: props.src }),
    (now, before) => {
      if (before && before.file === now.file && before.src !== now.src) {
        const from = untrack(place);
        const stood = untrack(paused);
        back = from;
        checked = false;
        if (!stood) {
          void play();
        }
      }
    },
  );

  const readFilm: Read = (from, to) =>
    untrack(() => readBytes(props.torrent.hash, props.file, from, to, AbortSignal.timeout?.(30_000) ?? new AbortController().signal));
  createEffect(
    () => props.inside.decoded(),
    (track) => {
      const about = untrack(props.inside.media);
      if (!video || !track || !about) {
        return undefined;
      }
      const { hash } = untrack(() => props.torrent);
      const { id, length: size = 0 } = untrack(() => props.file);
      const frames: Source["frames"] = (from, until, signal) => readSound(hash, id, track.number ?? 0, from, until, signal);
      return playSound(video, about, track, { read: readFilm, size, frames }, { onFault: () => props.inside.giveUp(), onLate: setLate });
    },
  );
  /** Reads on in subtitles that are inside the film. */
  let follow: (() => Promise<void>) | undefined;
  let track: HTMLTrackElement | undefined;
  /** Counts what was asked for: a slow answer must not replace a later one. */
  let turn = 0;
  const show = async (one: Subtitles | undefined): Promise<void> => {
    turn += 1;
    const mine = turn;
    if (track) {
      // Or the line on the screen stays there for good.
      track.track.mode = "disabled";
      track.remove();
      URL.revokeObjectURL(track.src);
      track = undefined;
    }
    follow = undefined;
    setFault("");
    if (!one) {
      return;
    }
    try {
      const media = untrack(props.inside.media);
      const lines = one.track && media ? await openEmbedded(readFilm, media, one.track) : undefined;
      const text = lines ? "WEBVTT\n" : await loadSubtitles(props.torrent.hash, one.file);
      if (mine !== turn || !video) {
        return;
      }
      track = document.createElement("track");
      track.kind = "subtitles";
      track.label = one.label;
      track.srclang = one.lang;
      track.src = URL.createObjectURL(new Blob([text], { type: "text/vtt" }));
      video.append(track);
      const list = track.track;
      list.mode = "showing";
      if (lines) {
        follow = async () => {
          for (const { start, end, text: words } of await lines(video.currentTime)) {
            if (mine === turn) {
              list.addCue(new VTTCue(start, end, words));
            }
          }
        };
        await follow();
      }
    } catch (error) {
      if (mine === turn) {
        props.inside.show(undefined);
        flush();
        setFault(one.track ? t().noIndex : errorMessage(error));
        wake();
      }
    }
  };
  const { subtitles: found, shown: subtitles, show: choose } = untrack(() => props.inside);
  let last: Subtitles | undefined;
  const toggleSubtitles = (): void => {
    const now = subtitles();
    last = now ?? last;
    choose(now ? undefined : (found().find((one) => one.label === last?.label) ?? found()[0]));
  };
  createEffect(subtitles, (one) => void show(one));

  const run = (command: Command): void => {
    wake();
    if (typeof command === "number") {
      seek((length() * command) / 10);
      return;
    }
    const all = {
      toggle,
      play: () => void play(),
      pause: () => video?.pause(),
      back: () => seekBy(-STEP),
      forward: () => seekBy(STEP),
      full: toggleFull,
      mute,
      subtitles: toggleSubtitles,
      next,
      slower: () => setSpeed(otherSpeed(rate(), -1)),
      faster: () => setSpeed(otherSpeed(rate(), 1)),
    };
    all[command]();
  };

  /** Goes through the film, what is offered, the line of time and the buttons as through rows. Tells whether the key had work here. */
  const walk = (key: string, from: Element | null): boolean => {
    if (!video || !offer || !line || !bar) {
      return false;
    }
    const rows = [[video], focusable(offer), [line], focusable(bar).filter((one) => one !== line)].filter((row) => row.length > 0);
    const at = rows.findIndex((row) => row.some((one) => one === from));
    const row = rows[at];
    const here = row?.find((one) => one === from);
    if (!row || !here) {
      return false;
    }
    const film = from === video;
    if (key === "ArrowLeft" || key === "ArrowRight") {
      const by = key === "ArrowLeft" ? -1 : 1;
      if (film || from === line) {
        seekBy(by * STEP);
      } else if (here.matches("input")) {
        return false;
      } else {
        row[row.indexOf(here) + by]?.focus();
      }
      return true;
    }
    if (key !== "ArrowUp" && key !== "ArrowDown") {
      return false;
    }
    if (film && !onTv()) {
      louder(key === "ArrowUp" ? 0.05 : -0.05);
      return true;
    }
    const to = rows[at + (key === "ArrowUp" ? -1 : 1)];
    if (to) {
      to[0]?.focus();
    } else if (key === "ArrowDown" && !full()) {
      props.onBelow();
    }
    return true;
  };

  /** A button that was clicked keeps the focus, but the keys then still mean the film. */
  let byPointer = false;
  const onKey = (event: KeyboardEvent): void => {
    const active = document.activeElement;
    if (
      !stage ||
      !video ||
      event.altKey ||
      event.ctrlKey ||
      event.metaKey ||
      topDialog() !== stage.closest("dialog") ||
      active?.closest("[role=menu]")
    ) {
      return;
    }
    if (full() && (isBack(event) || event.key === "Escape")) {
      event.preventDefault();
      leaveFull();
      return;
    }
    const command = commandOf(event);
    const arrow = event.key.startsWith("Arrow");
    const lost = !active || active.matches("body, dialog");
    const within = lost || stage.contains(active);
    if (within) {
      wake();
    }
    if (lost || (byPointer && within && (arrow || command !== undefined))) {
      byPointer = false;
      video.focus({ preventScroll: true });
    }
    const from = document.activeElement;
    if (arrow ? walk(event.key, from) : from === video && event.key === "Enter") {
      event.preventDefault();
      if (!arrow && !event.repeat) {
        toggle();
      }
      return;
    }
    if (command === undefined || (event.key === " " && from?.matches("button, a"))) {
      return;
    }
    event.preventDefault();
    // Held down, these go on.
    if (!event.repeat || command === "back" || command === "forward") {
      run(command);
    }
  };

  let touched = false;
  let tapped = { at: -Infinity, side: 0 };
  const press = (event: MouseEvent & { currentTarget: HTMLVideoElement }): void => {
    if (!touched) {
      toggle();
      return;
    }
    const box = event.currentTarget.getBoundingClientRect();
    const across = (event.clientX - box.left) / box.width;
    const side = across < 1 / 3 ? -1 : across > 2 / 3 ? 1 : 0;
    const again = side !== 0 && side === tapped.side && event.timeStamp - tapped.at < DOUBLE_TAP_MS;
    tapped = { at: event.timeStamp, side };
    if (again) {
      seekBy(side * STEP);
    } else if (awake() && !paused()) {
      setAwake(false);
    } else {
      wake();
    }
  };

  const timeAt = (event: PointerEvent & { currentTarget: HTMLDivElement }): number => {
    const box = event.currentTarget.getBoundingClientRect();
    const at = (event.clientX - box.left - THUMB / 2) / (box.width - THUMB);
    return Math.min(1, Math.max(0, at)) * length();
  };

  onSettled(() => {
    const shown = video;
    const turned = (): void => {
      setFull(isFull(stage));
      wake();
    };
    if (shown) {
      shown.volume = Number(recall(VOLUME) ?? 1);
      setSpeed(chosen.speed);
      shown.focus();
      void play();
    }
    wake();
    window.addEventListener("pagehide", part);
    // Before the arrows walk over the page.
    window.addEventListener("keydown", onKey, true);
    document.addEventListener("fullscreenchange", turned);
    document.addEventListener("webkitfullscreenchange", turned);
    return () => {
      window.removeEventListener("pagehide", part);
      window.removeEventListener("keydown", onKey, true);
      document.removeEventListener("fullscreenchange", turned);
      document.removeEventListener("webkitfullscreenchange", turned);
      clearTimeout(dozing);
      clearTimeout(settling);
      part();
      void untrack(() => show(undefined));
      // Without its film the player goes back to 0 and says so.
      kept = undefined;
      // Taken off the page it would go on loading, and the server would keep reading for it.
      shown?.removeAttribute("src");
      shown?.load();
    };
  });

  // For the lock screen and headphones. To play and to pause, the browser knows how itself.
  const media = "mediaSession" in navigator ? navigator.mediaSession : undefined;
  const handle = (action: MediaSessionAction, handler: MediaSessionActionHandler | null): void => {
    try {
      media?.setActionHandler(action, handler);
    } catch {
      // Older browsers know fewer of them.
    }
  };
  onSettled(() => {
    handle("seekbackward", () => seekBy(-STEP));
    handle("seekforward", () => seekBy(STEP));
    handle("seekto", (details) => details.seekTime !== undefined && seek(details.seekTime));
    return () => {
      for (const action of ["seekbackward", "seekforward", "seekto", "nexttrack"] as const) {
        handle(action, null);
      }
      if (media) {
        media.metadata = null;
      }
    };
  });
  createEffect(
    () => ({
      title: callOf(props.file.path),
      artist: nameOf(props.torrent),
      poster: props.torrent.poster,
      next: props.next !== undefined,
    }),
    (about, before) => {
      // The torrent is told anew all the time.
      if (!media || (before && before.title === about.title && before.artist === about.artist && before.next === about.next)) {
        return;
      }
      const { title, artist, poster } = about;
      media.metadata = new MediaMetadata({ title, artist, artwork: poster ? [{ src: poster }] : [] });
      handle("nexttrack", about.next ? next : null);
    },
  );

  // What was offered goes by itself, and the focus with it.
  createEffect(
    () => (ending() ? -1 : resumed()),
    () => {
      if (document.activeElement === document.body) {
        video?.focus({ preventScroll: true });
      }
    },
  );

  const ahead = (): number => loaded() - time();
  /** How the torrent does, in one line; what is zero is left out. */
  const status = (): string => {
    const { download_speed: down = 0, active_peers: peers = 0 } = props.torrent;
    return [down > 0 && speed(down), peers > 0 && t().peersNow(peers), ahead() >= 1 && t().ahead(clock(ahead()))]
      .filter(Boolean)
      .join(" · ");
  };
  /** Why the film does not go on. */
  const reason = (): string => {
    if (!online()) {
      return common().unreachable;
    }
    return troubleOf(props.torrent) || (props.torrent.stat === 1 || props.torrent.stat === 2 ? stateOf(props.torrent) : t().waiting);
  };

  return (
    // The film is dark in any theme.
    <div
      ref={stage}
      class={["player", { asleep: !awake(), sound: isSound(), touch: BY_TOUCH && !onTv() }]}
      data-theme="dark"
      onPointerDown={(event) => {
        touched = event.pointerType === "touch";
        byPointer = true;
      }}
      onPointerMove={(event) => {
        if (event.pointerType !== "touch") {
          wake();
        }
      }}
      onPointerLeave={(event) => {
        if (event.pointerType !== "touch") {
          wake(800);
        }
      }}
    >
      <video
        ref={video}
        src={props.src}
        tabindex={0}
        aria-label={t().film}
        playsinline
        onClick={press}
        onDblClick={() => {
          if (!touched) {
            toggleFull();
          }
        }}
        onLoadStart={sync}
        onLoadedMetadata={() => {
          if (video && back !== undefined) {
            video.currentTime = back;
            back = undefined;
          }
          if (video && kept === undefined) {
            start = props.time;
            const from = resumeAt(start, video.duration);
            if (from > 0) {
              video.currentTime = from;
              setResumed(from);
            }
            kept = start;
            if (!isSound() && video.videoWidth === 0) {
              props.onLack("picture");
              checked = true;
            }
          }
          sync();
        }}
        onDurationChange={sync}
        onProgress={sync}
        onWaiting={sync}
        onCanPlay={sync}
        onSeeking={sync}
        onSeeked={sync}
        onPlay={() => {
          blocked = false;
          sync();
          wake();
        }}
        onPlaying={sync}
        onTimeUpdate={() => {
          sync();
          void follow?.().catch(() => undefined);
          if (!video || kept === undefined || back !== undefined) {
            return;
          }
          if (Math.abs(video.currentTime - kept) >= KEEP) {
            keep();
          }
          if (Math.abs(video.currentTime - resumed()) > KEEP) {
            setResumed(0);
          }
          const { played } = video;
          if (!checked && !isSound() && !video.muted && played.length > 0 && played.end(0) - played.start(0) > 4) {
            checked = true;
            if (isSilent(video)) {
              props.onLack("sound");
            }
          }
        }}
        onPause={() => {
          sync();
          keep();
          wake();
        }}
        onEnded={() => {
          sync();
          keep();
          wake();
          flush();
          if (offer && stage && (stage.contains(document.activeElement) || document.activeElement === document.body)) {
            focusable(offer)[0]?.focus();
          }
        }}
        onRateChange={() => {
          // None at all is while it waits for the sound.
          if (video && video.playbackRate > 0) {
            setRate(video.playbackRate);
          }
        }}
        onVolumeChange={() => {
          if (video) {
            setVolume(video.muted ? 0 : video.volume);
            store(VOLUME, String(video.volume));
          }
        }}
        onError={() => {
          if (video?.hasAttribute("src")) {
            // If it has played, the format is known, and the server is to blame unless decoding failed.
            props.onError(kept !== undefined && video.error?.code !== MediaError.MEDIA_ERR_DECODE ? video.currentTime : undefined);
          }
        }}
      />
      <div class="about">
        <Show when={full()}>
          <p class="title">{callOf(props.file.path)}</p>
        </Show>
        <p>{fault() || status()}</p>
      </div>
      <div class="state" role="status">
        <Show when={waiting() || late()}>
          <span class="ring" />
          <span>{waiting() ? reason() : t().waitingSound}</span>
        </Show>
      </div>
      <div class="offer" ref={offer}>
        <Show when={ending() ? 0 : resumed()}>
          {(from) => (
            <>
              <span>{t().resumed(clock(from()))}</span>
              <Button
                kind="quiet"
                icon="reset"
                onClick={() => {
                  setResumed(0);
                  seek(0);
                  video?.focus({ preventScroll: true });
                }}
              >
                {t().startOver}
              </Button>
            </>
          )}
        </Show>
        <Show when={ending() ? props.next : undefined}>
          {(file) => (
            <Button kind="primary" icon="next" onClick={next}>
              <span class="cut">{t().next(callOf(file().path))}</span>
            </Button>
          )}
        </Show>
      </div>
      <div class="controls" ref={bar} onFocusIn={() => wake()}>
        <div
          class="seek"
          onPointerDown={(event) => {
            if (event.button === 0 && length() > 0) {
              event.currentTarget.setPointerCapture(event.pointerId);
              dragging = true;
              setPointed(timeAt(event));
              setAim(timeAt(event));
            }
          }}
          onPointerMove={(event) => {
            setPointed(timeAt(event));
            if (dragging) {
              wake();
              setAim(timeAt(event));
            }
          }}
          onPointerUp={(event) => {
            if (dragging) {
              dragging = false;
              seek(timeAt(event));
            }
            if (event.pointerType === "touch") {
              setPointed(undefined);
            }
          }}
          onPointerCancel={() => {
            dragging = false;
            setAim(undefined);
            setPointed(undefined);
          }}
          onPointerLeave={() => setPointed(undefined)}
        >
          <input
            ref={line}
            type="range"
            class="slider"
            style={{ "--at": String(share(place())), "--loaded": String(share(Math.max(loaded(), place()))) }}
            min={0}
            max={Math.max(1, Math.floor(length()))}
            value={Math.floor(place())}
            aria-label={t().seek}
            aria-valuetext={t().placeOf(clock(place()), clock(length()))}
            onInput={(event) => seek(event.currentTarget.valueAsNumber, SETTLE_MS)}
          />
          <Show when={length() > 0 && pointed() !== undefined}>
            <span class="pointed" style={{ left: `calc(${THUMB / 2}px + (100% - ${THUMB}px) * ${share(pointed() || 0)})` }}>
              {clock(pointed() || 0)}
            </span>
          </Show>
        </div>
        <div class="buttons">
          <div class="main">
            <IconButton icon={paused() ? "play" : "pause"} label={paused() ? t().play : t().pause} onClick={toggle} />
            <IconButton icon="rewind" label={t().back} onClick={() => seekBy(-STEP)} />
            <IconButton icon="forward" label={t().forward} onClick={() => seekBy(STEP)} />
          </div>
          <Show when={props.next}>{(file) => <IconButton icon="next" label={t().next(callOf(file().path))} onClick={next} />}</Show>
          <span class="time">
            <Show when={length() > 0}>
              {clock(place())} / {clock(length())}
            </Show>
          </span>
          <Show when={!BY_TOUCH && !onTv()}>
            <div class="volume">
              <IconButton icon={volume() > 0 ? "sound" : "mute"} label={t().mute} pressed={volume() === 0} onClick={mute} />
              <Slider
                label={t().volume}
                value={Math.round(volume() * 100)}
                last={100}
                text={`${Math.round(volume() * 100)}%`}
                onValue={(value) => louder(value / 100 - volume())}
              />
            </div>
          </Show>
          <Show when={props.inside.heard().length > 1}>
            <Menu
              label={t().voice}
              icon="music"
              items={props.inside.heard().map((one) => ({
                label: labelOf(one),
                checked: props.inside.voice() === one,
                onSelect: () => props.inside.chooseVoice(one),
              }))}
            />
          </Show>
          <Show when={found().length > 0}>
            <Menu
              label={t().subtitles}
              icon="subtitles"
              items={[
                { label: t().noSubtitles, checked: !subtitles(), onSelect: () => choose(undefined) },
                ...found().map((one) => ({ label: one.label, checked: subtitles() === one, onSelect: () => choose(one) })),
              ]}
            />
          </Show>
          <Menu
            label={document.pictureInPictureEnabled ? t().speedAndPicture : t().speed}
            items={[
              ...(document.pictureInPictureEnabled && !isSound()
                ? [{ label: t().pictureInPicture, icon: "picture" as const, onSelect: () => void togglePicture() }]
                : []),
              ...SPEEDS.map((speed) => ({
                label: `${speed.toLocaleString(lang())}×`,
                checked: rate() === speed,
                onSelect: () => setSpeed(speed),
              })),
            ]}
          />
          <Show when={canFull() && !isSound()}>
            <IconButton icon={full() ? "narrow" : "wide"} label={full() ? t().leaveFull : t().fullScreen} onClick={toggleFull} />
          </Show>
        </div>
      </div>
    </div>
  );
}
