import type { JSX } from "@solidjs/web";
import { createSignal, onCleanup, Show } from "solid-js";
import { addTorrent, errorMessage, isApiError, listTorrents, listViewed, playlistOfAllUrl, setTime, signedIn } from "../api.ts";
import { createAction } from "../state.ts";
import { Button } from "../ui/button.tsx";
import { CopyButton } from "../ui/copy-button.tsx";
import { Dialog } from "../ui/dialog.tsx";
import { notify, notifyError } from "../ui/notice.tsx";
import { saveText } from "../ui/save.ts";
import { ErrorNote, Progress } from "../ui/status.tsx";
import type { Problem } from "./add.tsx";
import { AT_ONCE, Problems } from "./add.tsx";
import { expect, isListed, setChanges } from "./listed.ts";
import { t } from "./text.ts";
import type { Item } from "./transfer.ts";
import { read, write } from "./transfer.ts";

/** A larger file is a film chosen by mistake. */
const MAX_SIZE = 32 << 20;

async function saveList(): Promise<void> {
  const [torrents, viewed] = await Promise.all([listTorrents(), listViewed()]);
  saveText(write(torrents, viewed), `tsr-${new Date().toISOString().slice(0, 10)}.json`, "application/json");
}

export function ExportDialog(props: { onClose: () => void }): JSX.Element {
  const { busy, error, run } = createAction();
  const save = async (): Promise<void> => {
    if (await run(saveList)) {
      props.onClose();
    }
  };
  return (
    <Dialog title={t().export} onClose={() => props.onClose()}>
      <p>{t().exportText}</p>
      <ErrorNote text={error()} />
      <Button kind="primary" icon="download" busy={busy()} onClick={() => void save()}>
        {t().exportFile}
      </Button>
      <h3>{t().playlist}</h3>
      <p class="note">
        {t().playlistHint} {signedIn() ? t().playlistPassword : ""}
      </p>
      <code>{playlistOfAllUrl()}</code>
      <CopyButton text={playlistOfAllUrl()}>{t().copyLink}</CopyButton>
    </Dialog>
  );
}

type Plan = {
  items: ReadonlyArray<Item>;
  /** How many of the file are in the list already, and how many lines are no torrents. */
  old: number;
  bad: number;
};

async function bring(item: Item, timestamp: number): Promise<void> {
  const { title, category, poster } = item;
  const { hash } = await addTorrent(item.link, { title, category, poster }, { save: true }, item.timestamp ?? timestamp);
  expect(hash);
  for (const [file, seconds] of item.viewed) {
    await setTime(hash, file, seconds, false);
  }
}

/** Asks what to add before it does. Closed meanwhile, it adds no more: the file can be chosen again for the rest. */
function ImportDialog(props: { plan: Plan; onClose: () => void }): JSX.Element {
  const [plan, setPlan] = createSignal(() => props.plan);
  const [progress, setProgress] = createSignal<{ done: number; all: number } | undefined>();
  const [problems, setProblems] = createSignal<ReadonlyArray<Problem>>([]);
  const [lost, setLost] = createSignal("");
  /** How many the last try has added, once there was one. */
  const [brought, setBrought] = createSignal<number | undefined>();
  let running = false;
  let over = false;
  onCleanup(() => {
    over = true;
  });

  const add = async (items: ReadonlyArray<Item>): Promise<void> => {
    if (running) {
      return;
    }
    running = true;
    setProblems([]);
    setLost("");
    setProgress({ done: 0, all: items.length });
    // The first line is the newest, as in the list.
    const now = Math.floor(Date.now() / 1000);
    const queue = [...items.entries()];
    const added = new Set<Item>();
    const failed: Array<Problem> = [];
    let stopped = "";
    const work = async (): Promise<void> => {
      for (let next = queue.shift(); next && !over && !stopped; next = queue.shift()) {
        const [at, item] = next;
        try {
          await bring(item, now - at);
          added.add(item);
        } catch (error) {
          if (isApiError(error) && error.status !== 401) {
            failed.push({ label: item.title || item.link, text: errorMessage(error) });
          } else {
            // The rest would fail alike.
            stopped = errorMessage(error);
          }
        }
        setProgress({ done: added.size + failed.length, all: items.length });
      }
    };
    await Promise.all(Array.from({ length: AT_ONCE }, work));
    running = false;
    setProgress(undefined);
    if (added.size > 0) {
      setChanges((times) => times + 1);
    }
    if (over || added.size === items.length) {
      if (added.size > 0) {
        notify(t().addedCount(added.size));
      }
      if (!over) {
        props.onClose();
      }
      return;
    }
    setBrought(added.size);
    setPlan({ items: items.filter((item) => !added.has(item)), old: 0, bad: 0 });
    setProblems(failed);
    setLost(stopped);
  };

  return (
    <Dialog
      title={t().importTitle}
      onClose={() => props.onClose()}
      actions={
        <Button autofocus kind="primary" busy={progress() !== undefined} onClick={() => void add(plan().items)}>
          {t().importAdd(plan().items.length)}
        </Button>
      }
    >
      <div class="torrent-form">
        <Show
          when={progress()}
          fallback={
            <div>
              <p>{brought() === undefined ? t().importNew(plan().items.length) : t().addedCount(brought() ?? 0)}</p>
              <Show when={plan().old > 0}>
                <p class="muted">{t().importOld(plan().old)}</p>
              </Show>
              <Show when={plan().bad > 0}>
                <p class="muted">{t().importBad(plan().bad)}</p>
              </Show>
            </div>
          }
        >
          {(now) => (
            <div class="adding">
              <span role="status">{t().adding(now().done, now().all)}</span>
              <Progress value={now().done / now().all} label={t().importTitle} />
            </div>
          )}
        </Show>
        <ErrorNote text={lost()} />
        <Problems items={problems()} />
      </div>
    </Dialog>
  );
}

let picker: HTMLInputElement | undefined;

/** Lets a file be chosen; for a page with `ImportHost`. */
export const openImport = (): void => picker?.click();

export function ImportHost(): JSX.Element {
  const [plan, setPlan] = createSignal<Plan | undefined>();
  const choose = async (file: File): Promise<void> => {
    const text = file.size > MAX_SIZE ? "" : await file.text().catch(() => "");
    const { items, bad } = read(text);
    const fresh = items.filter((item) => item.hash === undefined || !isListed(item.hash));
    if (items.length === 0) {
      notifyError(t().importNothing);
    } else if (fresh.length === 0) {
      notify(t().importNoNew);
    } else {
      setPlan({ items: fresh, old: items.length - fresh.length, bad });
    }
  };
  return (
    <>
      <input
        ref={picker}
        type="file"
        hidden
        accept=".json,.txt,application/json,text/plain"
        aria-label={t().import}
        onChange={(event) => {
          const file = event.currentTarget.files?.[0];
          // Else the same file could not be chosen again.
          event.currentTarget.value = "";
          if (file) {
            void choose(file);
          }
        }}
      />
      <Show when={plan()} keyed>
        {(chosen) => <ImportDialog plan={chosen} onClose={() => setPlan(undefined)} />}
      </Show>
    </>
  );
}
