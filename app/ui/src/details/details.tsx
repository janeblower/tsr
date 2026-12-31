import "./details.css";
import type { JSX } from "@solidjs/web";
import { createEffect, createMemo, createSignal, flush, Show, untrack } from "solid-js";
import {
  baseName,
  errorMessage,
  getTorrent,
  isApiError,
  listViewed,
  magnetUrl,
  playlistUrl,
  setTime,
  setViewed,
  streamUrl,
} from "../api.ts";
import { date, size, speed } from "../format.ts";
import { go, launch, route, TORRENTS } from "../nav.ts";
import type { Poll } from "../state.ts";
import { createPoll } from "../state.ts";
import { t as common, told } from "../text.ts";
import { isDownload, nameOf, preloaded, stored, troubleOf } from "../torrent.ts";
import { EditDialog } from "../torrents/edit.tsx";
import { doing, lastList, setChanges } from "../torrents/listed.ts";
import { TorrentMenu } from "../torrents/menu.tsx";
import type { Torrent, TorrentFile } from "../types.ts";
import { Button, IconButton, LinkButton } from "../ui/button.tsx";
import { CopyButton } from "../ui/copy-button.tsx";
import { copyAndTell } from "../ui/copy.ts";
import { focusIfLost } from "../ui/focus.ts";
import { notifyError } from "../ui/notice.tsx";
import { Poster } from "../ui/poster.tsx";
import { ErrorNote, Loaded, Progress, Spinner } from "../ui/status.tsx";
import { CacheMap } from "./cache.tsx";
import { Files } from "./files.tsx";
import { chosenPlayer, episodes, folders, upNext } from "./media.ts";
import { FileDialog } from "./player.tsx";
import { t } from "./text.ts";

/** In place of a file, as in TorrServer. */
const ALL = -1;

function Fact(props: { name: string; children: string }): JSX.Element {
  return (
    <div>
      <dt>{props.name}</dt>
      <dd>{props.children}</dd>
    </div>
  );
}

function Facts(props: { torrent: Torrent }): JSX.Element {
  const peers = (): string => t().ofKnown(String(props.torrent.active_peers ?? 0), String(props.torrent.total_peers ?? 0));
  // Peers that have everything take nothing, and a zero next to them looks like a fault.
  const onlySeeds = (): boolean => {
    const { active_peers: active = 0, connected_seeders: seeds = 0, bytes_written: given = 0 } = props.torrent;
    // Not the speed: it comes and goes, and the buttons below would go up and down with it.
    return given === 0 && seeds > 0 && seeds >= active * 0.8;
  };
  return (
    <>
      <dl class="facts">
        <Fact name={common().down}>{speed(props.torrent.download_speed ?? 0)}</Fact>
        <Fact name={common().up}>{speed(props.torrent.upload_speed ?? 0)}</Fact>
        <Fact name={t().peers}>{peers()}</Fact>
        <Fact name={t().seeds}>{String(props.torrent.connected_seeders ?? 0)}</Fact>
        <Fact name={t().loaded}>{size(props.torrent.bytes_read ?? 0)}</Fact>
        <Fact name={t().given}>{size(props.torrent.bytes_written ?? 0)}</Fact>
      </dl>
      <Show when={onlySeeds()}>
        <p class="muted">{t().onlySeeds}</p>
      </Show>
    </>
  );
}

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
  const [opened, setOpened] = createSignal<{ file: TorrentFile; play: boolean } | undefined>();

  const [editing, setEditing] = createSignal<Torrent | undefined>();
  let list: HTMLElement | undefined;

  // They never change once known, so they are asked for only until then.
  const files = createMemo<Array<TorrentFile> | undefined>((before) => before ?? poll.data()?.file_stats);
  const tree = createMemo(() => folders(files() ?? []));
  const watchable = createMemo(() => episodes(tree()));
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
        document.title = `${name} · TSR`;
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
    // The button that clears all marks goes with them.
    flush();
    focusIfLost(list?.querySelector(".files"));
  };

  const left = async (file: number, seconds: number, parting: boolean): Promise<void> => {
    try {
      await setTime(props.hash, file, seconds, parting);
      await marks.refresh();
    } catch {
      // The next time comes soon, and there is nothing to do about one that was lost.
    }
  };

  const open = (file: TorrentFile, play: boolean): void => {
    const player = play ? chosenPlayer(streamUrl(props.hash, file), file.path, viewed().get(file.id)) : undefined;
    if (player) {
      launch(player.href);
    } else {
      setOpened({ file, play });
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

  return (
    <div class="page details">
      <LinkButton href={TORRENTS} kind="quiet" icon="back">
        {t().toList}
      </LinkButton>
      <ErrorNote text={poll.error() ? "" : marks.error()} onRetry={() => void marks.refresh()} />
      <Loaded poll={poll}>
        {(torrent) => (
          <>
            <header class="head">
              <Show when={torrent().poster}>{(src) => <Poster src={src()} category={torrent().category} />}</Show>
              <div class="about">
                <h1>{nameOf(torrent())}</h1>
                <Show when={torrent().name && torrent().name !== nameOf(torrent()) && torrent().name !== props.hash}>
                  <p class="note">{torrent().name}</p>
                </Show>
                <p class="muted">{doing(torrent())}</p>
                <Show when={torrent().stat === 2}>
                  <Progress value={preloaded(torrent())} label={doing(torrent())} />
                </Show>
                <Show when={torrent().torrent_size && isDownload(torrent())}>
                  <Progress value={stored(torrent())} label={doing(torrent())} />
                </Show>
                <Show when={torrent().torrent_size && torrent().storage_path}>
                  {(path) => (
                    <p class="muted where">
                      {t().storedOf(size(torrent().stored_size ?? 0), size(torrent().torrent_size ?? 0))} <code>{path()}</code>
                    </p>
                  )}
                </Show>
                <ErrorNote text={told(torrent().storage_error ?? "")} />
                <ErrorNote text={troubleOf(torrent())} />
                <p class="muted">
                  <Show when={torrent().torrent_size}>
                    {(bytes) => (
                      <>
                        {t().size} {size(bytes())} ·{" "}
                      </>
                    )}
                  </Show>
                  {t().added} {date(torrent().timestamp)}
                </p>
              </div>
              <Facts torrent={torrent()} />
              <div class="actions">
                <Show when={next()}>
                  {(file) => (
                    <Button kind="primary" icon="play" onClick={() => open(file(), true)}>
                      <span class="cut">
                        {file() === watchable()[0] && !viewed().get(file().id) ? t().watch : t().watchNext}
                        <Show when={watchable().length > 1}>: {baseName(file().path)}</Show>
                      </span>
                    </Button>
                  )}
                </Show>
                <Show when={watchable().length > 0}>
                  <LinkButton href={playlistUrl(props.hash, nameOf(torrent()))} icon="list" download={`${nameOf(torrent())}.m3u`}>
                    {t().playlist}
                  </LinkButton>
                </Show>
                <Show when={watchable().length > 1 && viewed().size > 0}>
                  <LinkButton href={playlistUrl(props.hash, nameOf(torrent()), "last")} icon="list" download={`${nameOf(torrent())}.m3u`}>
                    {t().fromLast}
                  </LinkButton>
                </Show>
                <CopyButton text={magnetUrl(props.hash, nameOf(torrent()))}>{common().copyMagnet}</CopyButton>
                <TorrentMenu torrent={torrent()} onEdit={() => setEditing(torrent())} onGone={gone} />
              </div>
              <p class="hash">
                <span class="muted">{t().hash}</span>
                <code>{props.hash}</code>
                <IconButton icon="copy" label={t().copyHash} onClick={() => void copyAndTell(props.hash)} />
              </p>
            </header>
            <Show when={ready()} fallback={<Spinner label={files() ? undefined : t().asking} />}>
              <section ref={list}>
                <div class="bar">
                  <h2>{t().files}</h2>
                  <span class="muted">{t().count(files()?.length ?? 0)}</span>
                  <Show when={viewed().size > 0}>
                    <Button kind="quiet" onClick={() => void mark(ALL, false)}>
                      {t().clearViewed}
                    </Button>
                  </Show>
                </div>
                <Files
                  hash={props.hash}
                  folders={tree()}
                  viewed={viewed()}
                  next={next()}
                  onOpen={open}
                  onMark={(file, seen) => void mark(file.id, seen)}
                />
              </section>
              <CacheMap hash={props.hash} />
            </Show>
            <Show when={editing()} keyed>
              {(edited) => <EditDialog torrent={edited} onClose={() => setEditing(undefined)} onSaved={() => void poll.refresh()} />}
            </Show>
            <Show when={opened()} keyed>
              {(shown) => (
                <FileDialog
                  torrent={torrent()}
                  file={shown.file}
                  files={files() ?? []}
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
