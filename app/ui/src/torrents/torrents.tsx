import type { JSX } from "@solidjs/web";
import { createEffect, createMemo, createSignal, flush, For, Show } from "solid-js";
import { errorMessage, removeTorrent } from "../api.ts";
import { createPoll } from "../state.ts";
import { keep, recall } from "../storage.ts";
import { isHalfInS3 } from "../torrent.ts";
import type { Torrent } from "../types.ts";
import { Button, IconButton } from "../ui/button.tsx";
import { confirm } from "../ui/dialog.tsx";
import { Select, TextField } from "../ui/field.tsx";
import { cameByKeys, focusIfLost } from "../ui/focus.ts";
import { Menu } from "../ui/menu.tsx";
import { notify, notifyError } from "../ui/notice.tsx";
import { Empty, Loaded, Progress } from "../ui/status.tsx";
import { openAdd } from "./add.tsx";
import { Card, CardBones } from "./card.tsx";
import { EditDialog } from "./edit.tsx";
import type { Sort } from "./list.ts";
import { pick, SORTS } from "./list.ts";
import { changes, dismiss, isDeleting, lastList, loadList, whileDeleting } from "./listed.ts";
import { RemoveFiles } from "./remove-files.tsx";
import { categoryName, t } from "./text.ts";
import "./torrents.css";

const SORT_KEY = "tsr-sort";
const VIEW_KEY = "tsr-view";

// Outlive the section: back from a torrent, the list is as it was left.
const [search, setSearch] = createSignal("");
const [category, setCategory] = createSignal<string | undefined>();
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
  const [removed, setRemoved] = createSignal<number | undefined>();

  const all = (): Array<Torrent> => data() ?? [];
  const categories = createMemo(() => [...new Set(all().map((torrent) => torrent.category))].sort());
  // The last torrent of the category may be gone.
  const chosen = (): string | undefined => categories().find((known) => known === category());
  const found = createMemo(() => pick(all(), { search: search(), category: chosen(), sort: sort() }));

  createEffect(changes, () => void refresh(), { defer: true });

  let page: HTMLDivElement | undefined;

  const showAll = (): void => {
    // Only keys need the focus back: on a phone it would open the keyboard.
    const byKeys = cameByKeys();
    setSearch("");
    setCategory(undefined);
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

  const removeAll = async (): Promise<void> => {
    const hashes = all().map((torrent) => torrent.hash);
    const halves = new Set(
      all()
        .filter(isHalfInS3)
        .map((torrent) => torrent.hash),
    );
    const [files, setFiles] = createSignal(true);
    const more =
      halves.size > 0
        ? () => <RemoveFiles label={t().removeHalves(halves.size)} hint={t().removeHalvesHint} half checked={files()} onChange={setFiles} />
        : undefined;
    const question = {
      title: t().removeAllTitle(hashes.length),
      text: t().removeAllText(halves.size > 0),
      action: t().removeAll,
      danger: true,
      more,
    };
    if (!(await confirm(question))) {
      return;
    }
    await whileDeleting(hashes, async () => {
      try {
        for (const [at, hash] of hashes.entries()) {
          setRemoved(at / hashes.length);
          dismiss(hash);
          await removeTorrent(hash, files() && halves.has(hash));
        }
        notify(t().removedAll);
      } catch (error) {
        notifyError(errorMessage(error));
      }
      setRemoved(undefined);
      await refresh();
      flush();
      focusIfLost(page);
    });
  };

  return (
    <div class="page torrents" ref={page}>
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
            disabled={all().some((torrent) => isDeleting(torrent.hash))}
            items={[{ label: t().removeAll, icon: "trash", danger: true, onSelect: () => void removeAll() }]}
          />
        </Show>
      </header>
      <Show when={removed() !== undefined}>
        <Progress value={removed() ?? 0} label={t().removing} />
      </Show>
      <Loaded poll={poll} bones={<CardBones rows={rows()} />}>
        {() => (
          <Show
            when={all().length > 0}
            fallback={
              <Empty icon="film" title={t().emptyTitle}>
                <p>{t().emptyText}</p>
                <Button kind="primary" icon="add" onClick={openAdd}>
                  {t().emptyAction}
                </Button>
              </Empty>
            }
          >
            <div class="tools">
              <TextField label={t().search} bare type="search" placeholder={t().search} value={search()} onValue={setSearch} />
              <div class="views">
                <IconButton icon="film" label={t().grid} pressed={!rows()} onClick={() => chooseView("grid")} />
                <IconButton icon="list" label={t().rows} pressed={rows()} onClick={() => chooseView("rows")} />
              </div>
              <Select
                label={t().category}
                bare
                // Marked, since a category may have any name or none.
                value={chosen() === undefined ? "any" : `=${chosen()}`}
                options={[
                  { value: "any", label: t().anyCategory },
                  ...categories().map((known) => ({ value: `=${known}`, label: categoryName(known) })),
                ]}
                onValue={(value) => setCategory(value === "any" ? undefined : value.slice(1))}
              />
              <Select
                label={t().sort}
                bare
                value={sort()}
                options={SORTS.map((value) => ({ value, label: t()[value] }))}
                onValue={chooseSort}
              />
            </div>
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
                  {(torrent) => <Card torrent={torrent()} onEdit={() => setEditing(torrent())} onGone={() => gone(torrent().hash)} />}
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
