import type { JSX } from "@solidjs/web";
import { createEffect, createMemo, createSignal, flush, For, Show } from "solid-js";
import { editTorrent, errorMessage, playlistOfAllUrl, removeTorrent } from "../../shared/api.ts";
import { size } from "../../shared/format.ts";
import { createPoll } from "../../shared/state.ts";
import { keep, recall } from "../../shared/storage.ts";
import { isHalfInS3, nameOf } from "../../shared/torrent.ts";
import type { Torrent } from "../../shared/types.ts";
import { Button, IconButton } from "../../shared/ui/button.tsx";
import { copyAndTell } from "../../shared/ui/copy.ts";
import { confirm } from "../../shared/ui/dialog.tsx";
import { Select, TextField } from "../../shared/ui/field.tsx";
import { cameByKeys, focusIfLost, isBack } from "../../shared/ui/focus.ts";
import { Menu } from "../../shared/ui/menu.tsx";
import { notify, notifyError } from "../../shared/ui/notice.tsx";
import { Empty, Loaded, Progress } from "../../shared/ui/status.tsx";
import { openAdd } from "./add.tsx";
import { bring, chooseList, exportList } from "./bring.ts";
import { Card } from "./card.tsx";
import { EditDialog } from "./edit.tsx";
import type { Sort, State } from "./list.ts";
import { pick, SORTS, STATES } from "./list.ts";
import { changes, dismiss, isDeleting, lastList, lastStarted, loadList, loadStarted, whileDeleting } from "./listed.ts";
import { RemoveFiles } from "./remove-files.tsx";
import { categoryName, categoryOptions, t } from "./text.ts";
import { labels } from "./title.ts";
import "./torrents.css";

const SORT_KEY = "tsr-sort";
const VIEW_KEY = "tsr-view";

// Outlive the section: back from a torrent, the list is as it was left.
const [search, setSearch] = createSignal("");
const [category, setCategory] = createSignal<string | undefined>();
const [state, setState] = createSignal<State>("all");
const [sort, setSort] = createSignal<Sort>(SORTS.find((known) => known === recall(SORT_KEY)) ?? "added");
const [rows, setRows] = createSignal(recall(VIEW_KEY) === "rows");

function chooseSort(next: Sort): void {
  setSort(next);
  keep(SORT_KEY, next);
}

function chooseView(next: "grid" | "rows"): void {
  setRows(next === "rows");
  keep(VIEW_KEY, next);
}

export function Torrents(): JSX.Element {
  const poll = createPoll(loadList, { initial: lastList() });
  const { data, refresh } = poll;
  const [editing, setEditing] = createSignal<Torrent | undefined>();
  /** Those to act on at once; `undefined` while there is no picking. */
  const [picked, setPicked] = createSignal<ReadonlySet<string> | undefined>();
  const [progress, setProgress] = createSignal<{ label: string; value: number } | undefined>();
  const started = createPoll(loadStarted, { every: 15_000, initial: lastStarted() });

  const all = (): Array<Torrent> => data() || [];
  const categories = createMemo(() => [...new Set(all().map((torrent) => torrent.category))].sort());
  // The last torrent of the category may be gone.
  const chosen = (): string | undefined => categories().find((known) => known === category());
  const found = createMemo(() =>
    pick(all(), { search: search(), category: chosen(), sort: sort(), state: state(), started: started.data() ?? new Map() }),
  );
  const shown = createMemo(() => labels(all()));
  // What the search hides is not acted on.
  const marked = createMemo(() => found().filter((torrent) => picked()?.has(torrent.hash)));

  const busy = (): boolean => progress() !== undefined || all().some((torrent) => isDeleting(torrent.hash));

  createEffect(changes, () => void refresh(), { defer: true });

  let page: HTMLDivElement | undefined;

  const showAll = (): void => {
    // Only keys need the focus back: on a phone it would open the keyboard.
    const byKeys = cameByKeys();
    setSearch("");
    setCategory(undefined);
    setState("all");
    flush();
    if (byKeys) {
      page?.querySelector<HTMLElement>("input")?.focus();
    }
  };
  /** Shows the list without a torrent, and gives the focus of its card to the one in its place. */
  const gone = async (hash: string): Promise<void> => {
    const at = found().findIndex((torrent) => torrent.hash === hash);
    await refresh();
    flush();
    const cards = page?.querySelectorAll(".card");
    focusIfLost(cards?.[Math.min(at, cards.length - 1)] ?? page);
  };

  /** Picks a torrent or puts it back; without one it only begins. */
  const pickOne = (hash?: string): void => {
    const at = found().findIndex((torrent) => torrent.hash === hash);
    setPicked((before) => {
      const next = new Set(before);
      if (hash !== undefined && !next.delete(hash)) {
        next.add(hash);
      }
      return next;
    });
    flush();
    if (cameByKeys()) {
      focusIfLost(page?.querySelectorAll(".card")[Math.max(0, at)]);
    }
  };
  const pickAll = (): void => void setPicked(new Set(marked().length < found().length ? found().map((torrent) => torrent.hash) : []));
  const stopPicking = (): void => {
    setPicked(undefined);
    flush();
    if (cameByKeys()) {
      focusIfLost(page?.querySelector(".cards"));
    }
  };

  /** One after another, up to the first that fails; tells whether none did. */
  const forEach = async (label: string, torrents: ReadonlyArray<Torrent>, act: (torrent: Torrent) => Promise<void>): Promise<boolean> => {
    let done = false;
    try {
      for (const [at, torrent] of torrents.entries()) {
        setProgress({ label, value: at / torrents.length });
        await act(torrent);
      }
      done = true;
      stopPicking();
    } catch (error) {
      notifyError(errorMessage(error));
    }
    setProgress(undefined);
    await refresh();
    flush();
    if (cameByKeys()) {
      focusIfLost(page);
    }
    return done;
  };
  const changeCategory = (next: string): Promise<boolean> =>
    forEach(t().changing, marked(), ({ hash, title, poster }) => editTorrent(hash, { title, poster, category: next }));

  const remove = async (torrents: ReadonlyArray<Torrent>, title: string, text?: string): Promise<void> => {
    const halves = new Set(torrents.flatMap((torrent) => (isHalfInS3(torrent) ? [torrent.hash] : [])));
    const kept = torrents.reduce((sum, torrent) => sum + (halves.has(torrent.hash) ? 0 : torrent.stored_size || 0), 0);
    const [files, setFiles] = createSignal(false);
    const [parts, setParts] = createSignal(true);
    const more = (): JSX.Element => (
      <>
        <Show when={kept > 0}>
          <RemoveFiles label={t().removeFiles} hint={size(kept)} half={false} checked={files()} onChange={setFiles} />
        </Show>
        <Show when={halves.size > 0}>
          <RemoveFiles label={t().removeHalves(halves.size)} hint={t().removeHalvesHint} half checked={parts()} onChange={setParts} />
        </Show>
      </>
    );
    if (!(await confirm({ title, text, action: t().remove, danger: true, more }))) {
      return;
    }
    const hashes = torrents.map((torrent) => torrent.hash);
    await whileDeleting(hashes, async () => {
      const done = await forEach(t().removing, torrents, async ({ hash }) => {
        dismiss(hash);
        await removeTorrent(hash, halves.has(hash) ? parts() : files());
      });
      if (done) {
        notify(t().removedCount(hashes.length));
      }
    });
  };

  const importAll = async (): Promise<void> => {
    try {
      const items = await chooseList();
      if (items.length === 0) {
        return;
      }
      const failed = await bring(items, (value) => setProgress({ label: t().importing, value }));
      if (failed.length > 0) {
        notifyError([t().failedCount(failed.length), ...failed.slice(0, 5)].join("\n"));
      } else {
        notify(t().addedCount(items.length));
      }
    } catch (error) {
      notifyError(errorMessage(error));
    }
    setProgress(undefined);
    await refresh();
  };

  return (
    <div
      class="page torrents"
      ref={page}
      onKeyDown={(event) => {
        if (picked() && !event.defaultPrevented && (event.key === "Escape" || isBack(event))) {
          event.preventDefault();
          stopPicking();
        }
      }}
    >
      <div class={["deck", picked() ? "parted" : data()?.length === 0 ? "unseen" : "plate"]}>
        <Show
          when={picked()}
          fallback={
            <header class="head">
              <h1>
                {t().title}
                <Show when={all().length > 0}>
                  <span class="muted">{all().length}</span>
                </Show>
              </h1>
              <Show when={all().length > 0}>
                <Button kind="primary" icon="add" onClick={openAdd}>
                  {t().add}
                </Button>
                <Menu
                  label={t().listActions}
                  items={[
                    {
                      label: rows() ? t().grid : t().rows,
                      icon: rows() ? "film" : "list",
                      onSelect: () => chooseView(rows() ? "grid" : "rows"),
                    },
                    { label: t().pickMany, icon: "check", disabled: busy() || found().length === 0, onSelect: () => pickOne() },
                    { label: t().export, icon: "download", onSelect: () => void exportList() },
                    { label: t().playlist, icon: "link", onSelect: () => void copyAndTell(playlistOfAllUrl()) },
                    { label: t().import, icon: "upload", disabled: busy(), onSelect: () => void importAll() },
                  ]}
                />
              </Show>
            </header>
          }
        >
          <header class="head picking plate">
            <IconButton icon="close" label={t().stopPicking} onClick={stopPicking} />
            <h1>
              <span role="status">{t().pickedCount(marked().length)}</span>
            </h1>
            <Button kind="quiet" onClick={pickAll}>
              {t().pickAll}
            </Button>
            <Menu
              icon="tag"
              label={t().category}
              disabled={busy() || marked().length === 0}
              items={categoryOptions(...categories()).map(({ value, label }) => ({ label, onSelect: () => void changeCategory(value) }))}
            />
            <IconButton
              icon="trash"
              label={t().remove}
              disabled={busy() || marked().length === 0}
              onClick={() => void remove(marked(), t().removePickedTitle(marked().length))}
            />
          </header>
        </Show>
        <Show when={progress()}>{(now) => <Progress value={now().value} label={now().label} />}</Show>
        <Show when={all().length > 0}>
          <div class={["tools", { plate: picked() !== undefined }]}>
            <TextField label={t().search} bare type="search" placeholder={t().search} value={search()} onValue={setSearch} />
            <div class="filters">
              <Show when={categories().length > 1}>
                <div class={{ chosen: chosen() !== undefined }}>
                  <Select
                    label={t().category}
                    icon="tag"
                    bare
                    // Marked, since a category may have any name or none.
                    value={chosen() === undefined ? "any" : `=${chosen()}`}
                    options={[
                      { value: "any", label: t().anyCategory },
                      ...categories().map((known) => ({ value: `=${known}`, label: categoryName(known) })),
                    ]}
                    onValue={(value) => setCategory(value === "any" ? undefined : value.slice(1))}
                  />
                </div>
              </Show>
              <div class={{ chosen: state() !== "all" }}>
                <Select
                  label={t().show}
                  icon="check"
                  bare
                  value={state()}
                  options={STATES.map((value) => ({ value, label: t()[value] }))}
                  onValue={setState}
                />
              </div>
              <Select
                label={t().sort}
                icon="sort"
                bare
                value={sort()}
                options={SORTS.map((value) => ({ value, label: t()[value] }))}
                onValue={chooseSort}
              />
            </div>
          </div>
        </Show>
      </div>
      <Loaded poll={poll}>
        {() => (
          <Show
            when={all().length > 0}
            fallback={
              <Empty icon="film" title={t().emptyTitle}>
                <p>{t().emptyText}</p>
                <Button kind="primary" icon="add" onClick={openAdd}>
                  {t().emptyAction}
                </Button>
                <Button kind="quiet" icon="upload" onClick={() => void importAll()}>
                  {t().import}
                </Button>
              </Empty>
            }
          >
            <Show
              when={found().length > 0}
              fallback={
                <Empty icon="search" title={t().nothingTitle}>
                  <Button onClick={showAll}>{t().showAll}</Button>
                </Empty>
              }
            >
              <ul class={rows() ? "cards rows" : "cards grid"}>
                <For each={found()} keyed={(torrent) => torrent.hash}>
                  {(torrent) => (
                    <Card
                      torrent={torrent()}
                      label={shown().get(torrent().hash) ?? { title: nameOf(torrent()), mark: "" }}
                      times={started.data()?.get(torrent().hash) || []}
                      picked={picked()?.has(torrent().hash)}
                      onPick={() => pickOne(torrent().hash)}
                      onEdit={() => setEditing(torrent())}
                      onGone={() => gone(torrent().hash)}
                    />
                  )}
                </For>
              </ul>
            </Show>
          </Show>
        )}
      </Loaded>
      <Show when={editing()} keyed>
        {(torrent) => <EditDialog torrent={torrent} onClose={() => setEditing(undefined)} onSaved={() => void refresh()} />}
      </Show>
    </div>
  );
}
