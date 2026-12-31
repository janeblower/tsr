import type { JSX } from "@solidjs/web";
import { createSignal, flush, For, onCleanup, onSettled, Show, untrack } from "solid-js";
import { baseName, errorMessage, playlistUrl, preloadFile, streamUrl } from "../api.ts";
import { clock } from "../format.ts";
import { handOver } from "../nav.ts";
import { stateOf, troubleOf } from "../torrent.ts";
import type { Torrent, TorrentFile } from "../types.ts";
import { Button, LinkButton } from "../ui/button.tsx";
import { CopyButton } from "../ui/copy-button.tsx";
import { Dialog } from "../ui/dialog.tsx";
import { focusable, focusIfLost } from "../ui/focus.ts";
import { notify, notifyError } from "../ui/notice.tsx";
import { ErrorNote } from "../ui/status.tsx";
import { createInside, Inside } from "./inside.tsx";
import { extension, kind, players, playsHere, resumeAt } from "./media.ts";
import { t } from "./text.ts";

/** How often the place is kept while a film goes on, in seconds. */
const KEEP = 15;

type VideoProps = {
  src: string;
  /** Where it was left. */
  time: number;
  onTime: (seconds: number, parting: boolean) => void;
  /** Tells where it broke off, or nothing if it never began. */
  onError: (seconds?: number) => void;
  onBelow: () => void;
};

function Video(props: VideoProps): JSX.Element {
  let video: HTMLVideoElement | undefined;
  // Where it was left when it was opened: `time` follows what is kept.
  const start = untrack(() => props.time);
  const [resumed, setResumed] = createSignal(0);
  /** The place kept last; none until the film is where it was left. */
  let kept: number | undefined;
  const keep = (parting = false): void => {
    if (video === undefined || kept === undefined) {
      return;
    }
    const place = resumeAt(video.currentTime, video.duration);
    // The server may have been away, and there is no next time.
    if (Math.abs(place - kept) >= 1 || (parting && kept !== start)) {
      kept = place;
      props.onTime(place, parting);
    }
  };
  const leave = (): void => keep(true);
  onSettled(() => {
    const shown = video;
    shown?.focus();
    window.addEventListener("pagehide", leave);
    return () => {
      window.removeEventListener("pagehide", leave);
      leave();
      // Without its film the player goes back to 0 and says so.
      kept = undefined;
      // Taken off the page it would go on loading, and the server would keep reading for it.
      shown?.removeAttribute("src");
      shown?.load();
    };
  });
  return (
    <>
      <video
        ref={video}
        class="player"
        src={props.src}
        controls
        autoplay
        playsinline
        onLoadedMetadata={() => {
          if (video && kept === undefined) {
            const place = resumeAt(start, video.duration);
            if (place > 0) {
              video.currentTime = place;
              setResumed(place);
            }
            kept = start;
          }
        }}
        onTimeUpdate={() => {
          if (video && kept !== undefined && Math.abs(video.currentTime - kept) >= KEEP) {
            keep();
          }
        }}
        onPause={() => keep()}
        onEnded={() => keep()}
        onError={() => {
          if (video?.hasAttribute("src")) {
            // If it has played, the format is known, and the server is to blame unless decoding failed.
            props.onError(kept !== undefined && video.error?.code !== MediaError.MEDIA_ERR_DECODE ? video.currentTime : undefined);
          }
        }}
        onKeyDown={(event) => {
          // The player keeps the arrows, and a remote has nothing else to leave it with.
          if (event.key === "ArrowDown" && document.documentElement.dataset.tv !== undefined) {
            event.preventDefault();
            props.onBelow();
          }
        }}
      />
      <Show when={resumed()}>
        {(place) => (
          <p class="note">
            {t().resumed(clock(place()))}{" "}
            <Button
              kind="quiet"
              onClick={() => {
                setResumed(0);
                if (video) {
                  video.currentTime = 0;
                  video.focus();
                }
              }}
            >
              {t().startOver}
            </Button>
          </p>
        )}
      </Show>
    </>
  );
}

type FileDialogProps = {
  torrent: Torrent;
  file: TorrentFile;
  /** Whether to start at once. */
  play: boolean;
  /** Where it was left, in seconds. */
  time: number;
  onTime: (seconds: number, parting: boolean) => void;
  /** The preload has begun, and the torrent tells how far it is. */
  onPreload: () => void;
  onClose: () => void;
};

/** Everything to do with a file: play it here, or hand it to a player. */
export function FileDialog(props: FileDialogProps): JSX.Element {
  const url = (): string => streamUrl(props.torrent.hash, props.file);
  const name = (): string => baseName(props.file.path);
  const here = (): boolean => playsHere(props.file.path);
  const media = (): boolean => kind(props.file.path) !== "other";
  // Only how it starts: a new file is a new dialog.
  const [playing, setPlaying] = createSignal(untrack(() => props.play && here()));
  const [failed, setFailed] = createSignal(false);
  /** Where the film broke off: the server may not know of it. */
  const [broken, setBroken] = createSignal<number | undefined>();
  /** Why the preload failed; empty when it is done. */
  const [answer, setAnswer] = createSignal<string | undefined>();
  const preloading = (): boolean => props.torrent.stat === 2;
  const inside = untrack(() => createInside(props.torrent.hash, props.file));
  let actions: HTMLDivElement | undefined;

  let shown = true;
  onCleanup(() => {
    shown = false;
  });
  // Answered here, for a notice would be under the dialog.
  const preload = async (): Promise<void> => {
    const done = t().preloaded(name());
    setAnswer(undefined);
    try {
      const loading = preloadFile(props.torrent.hash, props.file.id);
      props.onPreload();
      await loading;
      if (shown) {
        setAnswer("");
      } else {
        notify(done);
      }
    } catch (error) {
      if (shown) {
        setAnswer(errorMessage(error));
      } else {
        notifyError(errorMessage(error));
      }
    }
  };

  return (
    <Dialog title={name()} onClose={() => props.onClose()}>
      <Show when={playing()}>
        <Video
          src={url()}
          time={broken() ?? props.time}
          onTime={(seconds, parting) => {
            // `parting` also comes from a video removed after an error, and then the place is still needed.
            if (!parting) {
              setBroken(undefined);
            }
            props.onTime(seconds, parting);
          }}
          onError={(seconds) => {
            // A retry that fails at once has no time of its own: keep the one before.
            setBroken((before) => seconds ?? before);
            setPlaying(false);
            setFailed(true);
            // The film had the focus.
            flush();
            focusIfLost(actions);
          }}
          onBelow={() => actions && focusable(actions)[0]?.focus()}
        />
        <Show when={kind(props.file.path) === "video" && !props.torrent.trouble && !inside.sure()}>
          <p class="note">{t().codecs}</p>
        </Show>
      </Show>
      <Inside inside={inside} warn={here()} />
      <ErrorNote text={troubleOf(props.torrent) || (!failed() || inside.lacks() ? "" : broken() === undefined ? t().failed : t().broken)} />
      <ErrorNote text={answer() ?? ""} />
      <Show when={media() && !here()}>
        <p>{t().unplayable(extension(props.file.path).toUpperCase())}</p>
      </Show>
      <div class="actions" ref={actions}>
        <Show when={here() && !playing()}>
          <Button
            kind="primary"
            icon="play"
            autofocus
            onClick={() => {
              setFailed(false);
              setPlaying(true);
            }}
          >
            {t().watchHere}
          </Button>
        </Show>
        <For each={players(url(), props.file.path, navigator.userAgent)} keyed={(player) => player.name}>
          {(player) => (
            <LinkButton href={player().href} icon="external" onClick={handOver}>
              {player().name === "app" ? t().openInApp : t().openIn(player().name)}
            </LinkButton>
          )}
        </For>
        <CopyButton text={url()}>{t().copyLink}</CopyButton>
        <Show
          when={media()}
          fallback={
            <LinkButton href={url()} icon="download" download={name()}>
              {t().save}
            </LinkButton>
          }
        >
          <LinkButton href={playlistUrl(props.torrent.hash, name(), props.file.id)} icon="list" download={`${name()}.m3u`}>
            {t().fromHere}
          </LinkButton>
          <Button icon={!preloading() && answer() === "" ? "check" : "download"} busy={preloading()} onClick={() => void preload()}>
            {preloading() ? stateOf(props.torrent) : answer() === "" ? t().preloadedHere : t().preload}
          </Button>
          <span class="unseen" role="status">
            {!preloading() && answer() === "" ? t().preloadedHere : ""}
          </span>
        </Show>
      </div>
    </Dialog>
  );
}
