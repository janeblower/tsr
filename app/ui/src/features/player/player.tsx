import type { JSX } from "@solidjs/web";
import { createEffect, createSignal, flush, onCleanup, onSettled, Show, untrack } from "solid-js";
import { launch } from "../../shared/nav.ts";
import { baseName, canProbe, errorMessage, playlistUrl, preloadFile, readBytes, streamUrl } from "../../shared/api.ts";
import { stateOf, troubleOf } from "../../shared/torrent.ts";
import type { Torrent, TorrentFile } from "../../shared/types.ts";
import { LinkButton } from "../../shared/ui/button.tsx";
import { copyAndTell } from "../../shared/ui/copy.ts";
import { Dialog } from "../../shared/ui/dialog.tsx";
import { focusable, focusIfLost } from "../../shared/ui/focus.ts";
import { Icon } from "../../shared/ui/icons.tsx";
import type { MenuItem } from "../../shared/ui/menu.tsx";
import { Menu } from "../../shared/ui/menu.tsx";
import { notify, notifyError } from "../../shared/ui/notice.tsx";
import { save } from "../../shared/ui/save.ts";
import { ErrorNote } from "../../shared/ui/status.tsx";
import { kind } from "../../shared/files.ts";
import { t as common } from "../../shared/text.ts";
import { callOf } from "../../shared/names.ts";
import { createInside, Inside } from "../details/inside.tsx";
import { TracksDialog } from "../details/tracks-dialog.tsx";
import { choice, listPlayers, offered, playsHere } from "./media.ts";
import { Players } from "./players.tsx";
import { t } from "../details/text.ts";
import type { Lack } from "./video.tsx";
import { Video } from "./video.tsx";

/** Whether the server has the file and its start: then a browser that fails does not know the format. */
async function isServed(hash: string, file: TorrentFile): Promise<boolean> {
  const abort = new AbortController();
  const timer = setTimeout(() => abort.abort(), 5000);
  try {
    return (await readBytes(hash, file, 0, 1, abort.signal)).length > 0;
  } catch {
    return false;
  } finally {
    clearTimeout(timer);
  }
}

type FileDialogProps = {
  torrent: Torrent;
  /** The one to begin with. */
  file: TorrentFile;
  /** All of the torrent. */
  files: ReadonlyArray<TorrentFile>;
  /** What to watch, in order. */
  episodes: ReadonlyArray<TorrentFile>;
  /** Whether to start at once. */
  play: boolean;
  /** Where the files were left, in seconds, by their ids. */
  times: ReadonlyMap<number, number>;
  onTime: (file: TorrentFile, seconds: number, parting: boolean) => void;
  /** The preload has begun, and the torrent tells how far it is. */
  onPreload: () => void;
  onClose: () => void;
};

/** Everything to do with a file: play it here, or hand it to a player. */
export function FileDialog(props: FileDialogProps): JSX.Element {
  const [file, setFile] = createSignal(untrack(() => props.file));
  const name = (): string => baseName(file().path);
  const here = (): boolean => playsHere(file().path);
  const media = (): boolean => kind(file().path) !== "other";
  // Only how it starts.
  const [playing, setPlaying] = createSignal(untrack(() => props.play && here()));
  /** Why it could not be played. */
  const [failure, setFailure] = createSignal<"wrongFormat" | "noFile" | "broken" | undefined>();
  const inside = untrack(() => createInside(props.torrent, file, () => props.files));
  /** With the voice that was chosen as the only one: players of a device get it so too. */
  const url = (): string => streamUrl(props.torrent.hash, file()) + inside.hidden();
  /** What the player did not see or hear. */
  const [guess, setGuess] = createSignal<Lack | undefined>();
  /** A TV set may deny a sound that it plays, so what is known of the codecs is trusted more. */
  const lack = (): Lack | undefined => (guess() === "sound" && inside.sure() ? undefined : guess());
  /** Whether only another player will do. */
  const elsewhere = (): boolean => failure() === "wrongFormat" || inside.lacks() !== "" || (playing() && lack() !== undefined);
  /** Where the film broke off: the server may not know of it. */
  const [broken, setBroken] = createSignal<number | undefined>();
  /** What came of the last thing asked for here: a notice would be under the dialog. */
  const [answer, setAnswer] = createSignal<{ text: string; bad: boolean } | undefined>();
  const preloading = (): boolean => props.torrent.stat === 2;
  let actions: HTMLDivElement | undefined;
  /** The file whose tracks are asked about. */
  const [looking, setLooking] = createSignal<number | undefined>();
  /** Without `ffprobe` there is nothing to ask. */
  const [probes, setProbes] = createSignal(false);
  onSettled(() => {
    canProbe().then(setProbes, () => undefined);
  });

  // Another button takes the place of the one that had the focus.
  createEffect(elsewhere, () => focusIfLost(actions), { defer: true });

  let shown = true;
  onCleanup(() => {
    shown = false;
  });
  const preload = async (): Promise<void> => {
    const done = `${t().preloadedHere}: ${name()}`;
    setAnswer(undefined);
    try {
      const loading = preloadFile(props.torrent.hash, file().id);
      props.onPreload();
      await loading;
      if (shown) {
        setAnswer({ text: t().preloadedHere, bad: false });
      } else {
        notify(done);
      }
    } catch (error) {
      if (shown) {
        setAnswer({ text: errorMessage(error), bad: true });
      } else {
        notifyError(errorMessage(error));
      }
    }
  };
  const more = (): Array<MenuItem> => {
    const { hash } = props.torrent;
    const from = file();
    const items: Array<MenuItem> = [
      { label: t().openLink, icon: "external", onSelect: () => void window.open(url(), "_blank", "noopener") },
      { label: t().copyName, icon: "file", onSelect: () => void copyAndTell(name(), (said) => setAnswer({ text: said, bad: false })) },
    ];
    // The button itself does it then.
    if (choice() !== "copy" || !media()) {
      items.unshift({
        label: common().copyLink,
        icon: "link",
        onSelect: () => void copyAndTell(url(), (said) => setAnswer({ text: said, bad: false })),
      });
    }
    if (media()) {
      items.push({ label: t().fromHere, icon: "list", onSelect: () => save(playlistUrl(hash, name(), from.id), `${name()}.m3u`) });
      const rest = props.episodes.slice(props.episodes.findIndex((one) => one.id === from.id));
      if (rest.length > 1) {
        const list = rest.map((one) => ({ url: streamUrl(hash, one), path: one.path }));
        for (const player of offered(listPlayers(playlistUrl(hash, name(), from.id), list, navigator.userAgent))) {
          items.push({ label: t().fromHereIn(player.name), icon: "external", onSelect: () => launch(player.href) });
        }
      }
      if (!playing()) {
        items.push({ label: t().preload, icon: "download", disabled: preloading(), onSelect: () => void preload() });
      }
    }
    if (media() && probes()) {
      items.push({ label: t().tracks, icon: "info", onSelect: () => setLooking(from.id) });
    }
    return items;
  };

  /** What went wrong, in words, unless the codecs told it already. */
  const text = (): string => {
    const why = playing() ? lack() && (lack() === "picture" ? "wrongFormat" : "noSound") : media() && !here() ? "wrongFormat" : failure();
    return !why || (inside.lacks() && why !== "noFile" && why !== "broken") ? "" : t()[why];
  };
  const next = (): TorrentFile | undefined => {
    const after = props.episodes[props.episodes.findIndex((one) => one.id === file().id) + 1];
    return after && playsHere(after.path) ? after : undefined;
  };
  const goOn = (to: TorrentFile): void => {
    setFile(to);
    setBroken(undefined);
    setGuess(undefined);
    setAnswer(undefined);
  };
  const stop = async (seconds?: number): Promise<void> => {
    // A retry that fails at once has no time of its own: keep the one before.
    setBroken((before) => seconds ?? before);
    flush();
    const why = broken() !== undefined ? "broken" : (await isServed(props.torrent.hash, file())) ? "wrongFormat" : "noFile";
    if (!shown) {
      return;
    }
    setPlaying(false);
    setFailure(why);
    // The film had the focus.
    flush();
    focusIfLost(actions);
  };

  return (
    <Dialog title={callOf(file().path)} hint={name()} class={playing() ? "film" : undefined} onClose={() => props.onClose()}>
      <Show when={playing()}>
        <Video
          torrent={props.torrent}
          file={file()}
          src={streamUrl(props.torrent.hash, file()) + inside.hiddenHere()}
          inside={inside}
          next={next()}
          time={broken() ?? props.times.get(file().id) ?? 0}
          onTime={(seconds, parting) => {
            // `parting` also comes from a video removed after an error, and then the place is still needed.
            if (!parting) {
              setBroken(undefined);
            }
            props.onTime(file(), seconds, parting);
          }}
          onError={(seconds) => void stop(seconds)}
          onLack={setGuess}
          onNext={() => {
            const to = next();
            if (to) {
              goOn(to);
            }
          }}
          onBelow={() => actions && focusable(actions)[0]?.focus()}
        />
      </Show>
      <Show when={!playing()}>
        <ErrorNote text={troubleOf(props.torrent)} />
      </Show>
      <Show when={here() && inside.lacks()}>
        {(lacking) => (
          <div class="caution" role="alert">
            <Icon name="alert" />
            <span>{lacking()}</span>
          </div>
        )}
      </Show>
      <ErrorNote text={text()} />
      <ErrorNote text={answer()?.bad ? answer()?.text || "" : ""} />
      <p class="note" role="status">
        {preloading() && !playing() ? stateOf(props.torrent) : answer()?.bad ? "" : answer()?.text}
      </p>
      <div class="actions" ref={actions}>
        <Show
          when={media()}
          fallback={
            <LinkButton kind="primary" href={url()} icon="download" download={name()}>
              {t().save}
            </LinkButton>
          }
        >
          <Players
            url={url()}
            path={file().path}
            time={broken() ?? props.times.get(file().id) ?? 0}
            here={here() && failure() !== "wrongFormat"}
            playing={playing()}
            elsewhere={elsewhere()}
            onHere={() => {
              setFailure(undefined);
              setPlaying(true);
            }}
            onAway={() => setPlaying(false)}
            tell={(said) => setAnswer({ text: said, bad: false })}
          />
        </Show>
        <Menu label={t().other} items={more()} />
      </div>
      <Show when={looking()} keyed>
        {(id) => <TracksDialog hash={props.torrent.hash} file={id} onClose={() => setLooking(undefined)} />}
      </Show>
      <Inside inside={inside} here={here() && failure() !== "wrongFormat"} />
    </Dialog>
  );
}
