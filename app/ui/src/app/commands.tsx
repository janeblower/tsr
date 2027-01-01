import type { JSX } from "@solidjs/web";
import { createMemo, createSignal, For } from "solid-js";
import { listTorrents } from "../shared/api.ts";
import { dictionary } from "../shared/i18n.ts";
import { createPoll } from "../shared/state.ts";
import { nameOf } from "../shared/torrent.ts";
import { Button } from "../shared/ui/button.tsx";
import { Dialog } from "../shared/ui/dialog.tsx";
import { TextField } from "../shared/ui/field.tsx";
import type { IconName } from "../shared/ui/icons.tsx";
import { lastList } from "../features/torrents/listed.ts";
import { shortTitle } from "../features/torrents/title.ts";
import { go, torrentHref } from "./nav.ts";

const t = dictionary(
  { title: "Быстрый переход", find: "Раздача или действие", nothing: "Ничего не нашлось" },
  { title: "Go to", find: "A torrent or an action", nothing: "Nothing found" },
);

/** More than this is not looked through by eye: the search is to be narrowed. */
const SHOWN = 20;

export type Command = { label: string; icon: IconName; run: () => void };

/** Opened by Ctrl+K: the actions, and any torrent by its name. */
export function Commands(props: { actions: ReadonlyArray<Command>; onClose: () => void }): JSX.Element {
  const [search, setSearch] = createSignal("");
  const torrents = createPoll(listTorrents, { initial: lastList(), every: 10_000 });
  const found = createMemo(() => {
    const wanted = search().trim().toLowerCase();
    const all: Array<Command & { also?: string }> = [
      ...props.actions,
      ...(torrents.data() || []).map((torrent) => ({
        label: shortTitle(nameOf(torrent)),
        also: nameOf(torrent),
        icon: "film" as const,
        run: () => go(torrentHref(torrent.hash)),
      })),
    ];
    return all.filter(({ label, also }) => `${label} ${also ?? ""}`.toLowerCase().includes(wanted)).slice(0, SHOWN);
  });
  const run = (command: Command): void => {
    props.onClose();
    command.run();
  };
  return (
    <Dialog title={t().title} class="commands" onClose={props.onClose}>
      <form
        onSubmit={(event) => {
          event.preventDefault();
          const first = found()[0];
          if (first) {
            run(first);
          }
        }}
      >
        <TextField label={t().find} bare autofocus type="search" placeholder={t().find} value={search()} onValue={setSearch} />
      </form>
      <ul>
        <For each={found()} fallback={<li class="muted">{t().nothing}</li>}>
          {(command) => (
            <li>
              <Button kind="quiet" icon={command.icon} onClick={() => run(command)}>
                {command.label}
              </Button>
            </li>
          )}
        </For>
      </ul>
    </Dialog>
  );
}
