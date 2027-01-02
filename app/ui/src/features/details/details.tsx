import "./details.css";
import type { JSX } from "@solidjs/web";
import { createEffect, createMemo, createSignal, Show, untrack } from "solid-js";
import {
  errorMessage,
  getCache,
  getTorrent,
  isApiError,
  listViewed,
  playlistUrl,
  setTime,
  setViewed,
  streamUrl,
} from "../../shared/api.ts";
import { clock, size } from "../../shared/format.ts";
import { go, launch, playHref, route, torrentHref, TORRENTS } from "../../shared/nav.ts";
import type { Poll } from "../../shared/state.ts";
import { createPoll } from "../../shared/state.ts";
import { t as common, told } from "../../shared/text.ts";
import { isDownload, isStored, nameOf, preloaded, stored, troubleOf } from "../../shared/torrent.ts";
import type { Cache, Torrent, TorrentFile } from "../../shared/types.ts";
import { LinkButton } from "../../shared/ui/button.tsx";
import { copyAndTell } from "../../shared/ui/copy.ts";
import type { MenuItem } from "../../shared/ui/menu.tsx";
import { notifyError } from "../../shared/ui/notice.tsx";
import { Poster } from "../../shared/ui/poster.tsx";
import { save } from "../../shared/ui/save.ts";
import { ErrorNote, Loaded, Progress, Spinner } from "../../shared/ui/status.tsx";
import { episodes, folders, upNext } from "../../shared/files.ts";
import { readNames, shared, titleOf } from "../../shared/names.ts";
import { EditDialog } from "../torrents/edit.tsx";
import { doing, lastList, setChanges } from "../torrents/listed.ts";
import { TorrentMenu } from "../torrents/menu.tsx";
import { shortTitle } from "../torrents/title.ts";
import { dancers } from "../dancers/choice.ts";
import { Stage } from "../dancers/stage.tsx";
import { NearMap } from "./cache.tsx";
import { FactsDialog } from "./facts.tsx";
import { Files } from "./files.tsx";
import type { Player } from "../player/media.ts";
import { canWatch, choice, chosenPlayer, listPlayers, offered, playsHere } from "../player/media.ts";
import { Now } from "./now.tsx";
import { FileDialog } from "../player/player.tsx";
import { Players } from "../player/players.tsx";
import { t } from "./text.ts";

/** In place of a file, as in TorrServer. */
const ALL = -1;

async function load(hash: string, brief: boolean): Promise<Torrent> {
  try {
    return await getTorrent(hash, brief);
  } catch (error) {
    throw isApiError(error) && error.status === 404 ? new Error(t().missing) : error;
  }
}

export function Details(props: { hash: string }): JSX.Element {
  const poll: Poll<Torrent> = createPoll(() => load(props.hash, files() !== undefined), {
    // Known from the list, it is there at once.
    initial: untrack(() => lastList()?.find((torrent) => torrent.hash === props.hash)),
  });
  const marks = createPoll(() => listViewed(props.hash), { every: 5000 });
  const cache = createPoll(() => getCache(props.hash), { every: 1000 });
  const [opened, setOpened] = createSignal<{ file: TorrentFile; play: boolean } | undefined>();

  const [editing, setEditing] = createSignal<Torrent | undefined>();
  const [asking, setAsking] = createSignal(false);

  // They never change once known, so they are asked for only until then.
  const files = createMemo<Array<TorrentFile> | undefined>((before) => before ?? poll.data()?.file_stats);
  const tree = createMemo(() => folders(files() || []));
  const watchable = createMemo(() => episodes(tree()));
  const names = createMemo(() => readNames(files() || []));
  const viewed = createMemo(() => new Map(marks.data()?.map((mark) => [mark.file_index, mark.timecode])));
  const next = createMemo(() => upNext(watchable(), viewed()) ?? watchable()[0]);
  // The marks tell which folder to open first.
  const ready = (): boolean => files() !== undefined && (marks.data() !== undefined || marks.error() !== "");

  createEffect(
    () => {
      const torrent = poll.data();
      return torrent && nameOf(torrent);
    },
    (name) => {
      if (name) {
        document.title = `${shortTitle(name)} · TSR`;
      }
    },
  );

  const mark = async (file: number, seen: boolean): Promise<void> => {
    try {
      await setViewed(props.hash, file, seen);
    } catch (error) {
      notifyError(errorMessage(error));
    }
    await marks.refresh();
  };

  const left = async (file: number, seconds: number, parting: boolean): Promise<void> => {
    try {
      await setTime(props.hash, file, seconds, parting);
      await marks.refresh();
    } catch {
      // The next time comes soon, and there is nothing to do about one that was lost.
    }
  };

  /** Leaves the page: its requests would open the torrent again. */
  const gone = (): void => {
    const now = route();
    // It took a while, and another page may be open by now.
    if (now.page === "torrent" && now.hash === props.hash) {
      go(TORRENTS);
    } else {
      setChanges((times) => times + 1);
    }
  };

  /** None while there is nothing to see: of what is all on a disk, only who reads it. */
  const map = (torrent: Torrent): Cache | undefined => {
    const now = cache.data();
    return now?.PiecesCount && (!isStored(torrent) || now.Readers?.length) ? now : undefined;
  };

  const playerOf = (file: TorrentFile): Player | undefined => chosenPlayer(streamUrl(props.hash, file), file.path, viewed().get(file.id));
  const play = (file: TorrentFile): void => {
    const player = playerOf(file);
    if (choice() === "copy") {
      void copyAndTell(streamUrl(props.hash, file));
    } else if (player) {
      launch(player.href);
    } else {
      setOpened({ file, play: true });
    }
  };
  // Asked for by the address, which must not ask again when somebody comes back to it.
  let playing = location.hash === playHref(props.hash);
  if (playing) {
    history.replaceState(null, "", torrentHref(props.hash));
  }
  createEffect(
    () => (ready() ? next() : undefined),
    (file) => {
      if (file && playing) {
        playing = false;
        play(file);
      }
    },
  );

  /** What the main button goes on with: the episode, its place and the player, as far as there is something to tell. */
  const goingOn = (file: TorrentFile): string => {
    const time = viewed().get(file.id);
    const player = playerOf(file)?.name;
    return [
      ...(watchable().length > 1 ? [titleOf(file, names().get(file.id), true)] : []),
      ...(time ? [t().from(clock(time))] : []),
      ...(player && player !== "app" ? [player] : []),
      ...(choice() === "copy" ? [common().copyLink] : []),
    ].join(" · ");
  };

  const more = (torrent: Torrent): Array<MenuItem> => {
    const name = nameOf(torrent);
    const items: Array<MenuItem> = [{ label: t().facts, icon: "info", onSelect: () => setAsking(true) }];
    if (watchable().length > 0) {
      items.push(
        { label: t().playlist, icon: "list", onSelect: () => save(playlistUrl(props.hash, name), `${name}.m3u`) },
        { label: t().copyPlaylist, icon: "link", onSelect: () => void copyAndTell(playlistUrl(props.hash, name)) },
      );
    }
    if (watchable().length > 1) {
      const list = watchable().map((file) => ({ url: streamUrl(props.hash, file), path: file.path }));
      for (const player of offered(listPlayers(playlistUrl(props.hash, name), list, navigator.userAgent))) {
        items.push({ label: t().allIn(player.name), icon: "external", onSelect: () => launch(player.href) });
      }
    }
    if (viewed().size > 0) {
      if (watchable().length > 1) {
        items.push({ label: t().fromLast, icon: "list", onSelect: () => save(playlistUrl(props.hash, name, "last"), `${name}.m3u`) });
      }
      items.push({ label: t().clearViewed, icon: "reset", onSelect: () => void mark(ALL, false) });
    }
    return items;
  };

  return (
    <div class="page details">
      <LinkButton href={TORRENTS} icon="back">
        {t().toList}
      </LinkButton>
      <ErrorNote text={poll.error() ? "" : marks.error()} onRetry={() => void marks.refresh()} />
      <Loaded poll={poll}>
        {(torrent) => (
          <>
            <div class={["hall plate", { danced: dancers().on }]}>
              <header class="head">
                <Show when={torrent().poster}>{(src) => <Poster src={src()} category={torrent().category} />}</Show>
                <div class="about">
                  <h1 title={nameOf(torrent())}>{shortTitle(nameOf(torrent()))}</h1>
                  <p class="muted">
                    {[doing(torrent()), ...shared(names()), ...(torrent().torrent_size ? [size(torrent().torrent_size || 0)] : [])].join(
                      " · ",
                    )}
                  </p>
                  <Show when={torrent().stat === 2}>
                    <Progress value={preloaded(torrent())} label={doing(torrent())} />
                  </Show>
                  <Show when={torrent().torrent_size && isDownload(torrent())}>
                    <Progress value={stored(torrent())} label={doing(torrent())} />
                  </Show>
                  <ErrorNote text={told(torrent().storage_error || "")} />
                  <ErrorNote text={troubleOf(torrent())} />
                </div>
                <div class="actions">
                  <Show when={next()}>
                    {(file) => (
                      <Players
                        url={streamUrl(props.hash, file())}
                        path={file().path}
                        time={viewed().get(file().id) || 0}
                        here={playsHere(file().path)}
                        onHere={() => setOpened({ file: file(), play: true })}
                      >
                        <span class="what">
                          <span>{file() !== watchable()[0] || viewed().get(file().id) ? t().watchNext : t().watch}</span>
                          <Show when={goingOn(file())}>{(text) => <span class="going">{text()}</span>}</Show>
                        </span>
                      </Players>
                    )}
                  </Show>
                  <TorrentMenu torrent={torrent()} more={more(torrent())} onEdit={() => setEditing(torrent())} onGone={gone} />
                </div>
                <Now torrent={torrent()} cache={cache.data()} />
                <Show when={map(torrent())}>
                  {(shown) => <NearMap cache={shown()} stored={isStored(torrent())} tall={dancers().on} onOpen={() => setAsking(true)} />}
                </Show>
              </header>
              <Show when={dancers().on}>
                <Stage speed={torrent().download_speed ?? 0} paused={opened() !== undefined} />
              </Show>
            </div>
            <Show when={ready()} fallback={<Spinner label={files() ? undefined : t().asking} />}>
              <section class="plate">
                <Files
                  folders={tree()}
                  watchable={watchable()}
                  names={names()}
                  viewed={viewed()}
                  next={next()}
                  playable={(file) => canWatch(file.path)}
                  onOpen={(file) => setOpened({ file, play: false })}
                  onPlay={play}
                  onMark={(file, seen) => void mark(file.id, seen)}
                />
              </section>
            </Show>
            <Show when={asking()}>
              <FactsDialog torrent={torrent()} cache={map(torrent())} onClose={() => setAsking(false)} />
            </Show>
            <Show when={editing()} keyed>
              {(edited) => <EditDialog torrent={edited} onClose={() => setEditing(undefined)} onSaved={() => void poll.refresh()} />}
            </Show>
            <Show when={opened()} keyed>
              {(shown) => (
                <FileDialog
                  torrent={torrent()}
                  file={shown.file}
                  files={files() || []}
                  episodes={watchable()}
                  play={shown.play}
                  times={viewed()}
                  onTime={(file, seconds, parting) => void left(file.id, seconds, parting)}
                  onPreload={() => void poll.refresh()}
                  onClose={() => {
                    setOpened(undefined);
                    void marks.refresh();
                  }}
                />
              )}
            </Show>
          </>
        )}
      </Loaded>
    </div>
  );
}
