import type { JSX } from "@solidjs/web";
import { createEffect, createSignal, For, onSettled, Show } from "solid-js";
import type { Keeping } from "../api.ts";
import { addTorrent, errorMessage, getSettings, locked, uploadTorrent } from "../api.ts";
import { size } from "../format.ts";
import type { Details as Description, Settings, Storage, Torrent } from "../types.ts";
import { Button, IconButton } from "../ui/button.tsx";
import { Dialog } from "../ui/dialog.tsx";
import { Select, Switch, TextArea } from "../ui/field.tsx";
import { notify, notifyError } from "../ui/notice.tsx";
import { Progress } from "../ui/status.tsx";
import { DescriptionFields, trimmed } from "./fields.tsx";
import { isLink, readLinks } from "./list.ts";
import { expect, isListed, setChanges } from "./listed.ts";
import { t } from "./text.ts";
import "./torrents.css";

/** How many requests to add are under way at most. */
export const AT_ONCE = 3;

export type Problem = { label: string; text: string };

// The form outlives its dialog: closed by accident, or by a server that wants a password, it opens again as it was left.
const BLANK: Description = { title: "", category: "", poster: "" };
const [adding, setAdding] = createSignal(false);
const [text, setText] = createSignal("");
const [files, setFiles] = createSignal<ReadonlyArray<File>>([]);
const [value, setValue] = createSignal(BLANK);
const [save, setSave] = createSignal(true);
const [download, setDownload] = createSignal(false);
const [place, setPlace] = createSignal<Storage>("folder");
/** Where the server can store torrents, once it has told. */
const [places, setPlaces] = createSignal<Pick<Settings, "downloads" | "s3_bucket"> | undefined>();
const [problems, setProblems] = createSignal<ReadonlyArray<Problem>>([]);
const [missing, setMissing] = createSignal(false);
const [progress, setProgress] = createSignal<{ done: number; all: number } | undefined>();
let running = false;

export const openAdd = (): void => void setAdding(true);

const sources = (): Array<string | File> => [...readLinks(text()), ...files()];
/** Whether closing the page would lose something: what is being added stays in the form until the server has it. */
export const drafted = (): boolean => sources().length > 0;
const busy = (): boolean => progress() !== undefined;

async function askPlaces(): Promise<void> {
  try {
    const { settings } = await getSettings();
    const { downloads, s3_endpoint: endpoint, s3_bucket: bucket } = settings;
    setPlaces({ downloads: downloads.value, s3_bucket: endpoint.value && bucket.value });
    if (!endpoint.value || !bucket.value) {
      setPlace("folder");
    }
  } catch {
    // The folder is there in any case.
  }
}

function send(source: string | File, details: Description, keeping: Keeping): Promise<Torrent> {
  if (typeof source === "string" && !isLink(source)) {
    throw new Error(/^magnet:/i.test(source) ? t().badMagnet : t().notLink);
  }
  // Not sent at all: it may be the film itself.
  if (typeof source !== "string" && !/\.torrent$/i.test(source.name)) {
    throw new Error(t().notFile);
  }
  return typeof source === "string" ? addTorrent(source, details, keeping) : uploadTorrent(source, details, keeping);
}

/** Adds links and files at once. What fails stays in the form with its reason, to be mended and tried again. */
async function add(): Promise<void> {
  const all = sources();
  if (running) {
    return;
  }
  setMissing(all.length === 0);
  if (all.length === 0) {
    // On a phone it may be scrolled away, and the reason with it.
    document.querySelector<HTMLElement>(".torrent-form textarea")?.focus();
    return;
  }
  running = true;
  setProblems([]);
  setProgress({ done: 0, all: all.length });
  const details = all.length === 1 ? trimmed(value()) : { ...BLANK, category: value().category };
  const keeping: Keeping = { save: save(), storage: download() ? place() : undefined };
  const failed = new Map<string | File, string>();
  let done = 0;
  let old = 0;
  const queue = [...all];
  const work = async (): Promise<void> => {
    for (let source = queue.shift(); source !== undefined; source = queue.shift()) {
      try {
        const { hash } = await send(source, details, keeping);
        old += isListed(hash) ? 1 : 0;
        expect(hash);
      } catch (error) {
        failed.set(source, errorMessage(error));
      }
      done += 1;
      setProgress({ done, all: all.length });
    }
  };
  await Promise.all(Array.from({ length: AT_ONCE }, work));
  running = false;
  setProgress(undefined);

  const added = all.length - failed.size;
  if (added > 0) {
    notify(all.length === 1 && old === 1 ? t().already : t().addedCount(added));
    setChanges((times) => times + 1);
  }
  const left = all.filter((source) => failed.has(source));
  const reasons = left.map((source) => ({ label: typeof source === "string" ? source : source.name, text: failed.get(source) ?? "" }));
  // Others may have been dropped meanwhile.
  const waiting = files().filter((file) => failed.has(file) || !all.includes(file));
  setProblems(reasons);
  setText(left.filter((source) => typeof source === "string").join("\n"));
  setFiles(waiting);
  if (reasons.length > 0 && (!adding() || locked())) {
    notifyError(reasons.map((reason) => `${reason.label}: ${reason.text}`).join("\n"));
  }
  if (left.length === 0 && waiting.length === 0) {
    setValue(BLANK);
    setSave(true);
    setDownload(false);
    setAdding(false);
  }
}

/** What could not be added, and why. */
export function Problems(props: { items: ReadonlyArray<Problem> }): JSX.Element {
  let report: HTMLDivElement | undefined;
  // It makes the form longer, and may end up below the window.
  createEffect(
    () => props.items,
    () => report?.scrollIntoView({ block: "nearest" }),
  );
  return (
    <Show when={props.items.length > 0}>
      <div class="problems" role="alert" ref={report}>
        <strong>{t().failedCount(props.items.length)}</strong>
        <ul>
          <For each={props.items}>
            {(problem) => (
              <li>
                <span class="source">{problem.label}</span>
                <span class="bad">{problem.text}</span>
              </li>
            )}
          </For>
        </ul>
      </div>
    </Show>
  );
}

function AddDialog(): JSX.Element {
  let picker: HTMLInputElement | undefined;
  onSettled(() => void askPlaces());

  return (
    <Dialog title={t().addTitle} onClose={() => setAdding(false)}>
      <form
        class="torrent-form"
        onSubmit={(event) => {
          event.preventDefault();
          void add();
        }}
      >
        <TextArea
          label={t().links}
          hint={t().linksHint}
          error={missing() && sources().length === 0 ? t().needSource : undefined}
          placeholder="magnet:?xt=urn:btih:…"
          value={text()}
          onValue={setText}
          disabled={busy()}
          autofocus
        />
        <div class="pick">
          <Button icon="file" disabled={busy()} onClick={() => picker?.click()}>
            {t().chooseFiles}
          </Button>
          <span class="muted drop">{t().orDrop}</span>
          <input
            ref={picker}
            type="file"
            hidden
            multiple
            accept=".torrent,application/x-bittorrent"
            aria-label={t().chooseFiles}
            onChange={(event) => {
              setFiles([...files(), ...(event.currentTarget.files ?? [])]);
              // Else the same file could not be chosen again.
              event.currentTarget.value = "";
            }}
          />
        </div>
        <Show when={files().length > 0}>
          <ul class="files" aria-label={t().files}>
            <For each={files()}>
              {(file) => (
                <li>
                  <span>{file.name}</span>
                  <span class="muted">{size(file.size)}</span>
                  <IconButton
                    icon="close"
                    label={t().removeFile(file.name)}
                    disabled={busy()}
                    onClick={() => setFiles(files().filter((other) => other !== file))}
                  />
                </li>
              )}
            </For>
          </ul>
        </Show>
        <DescriptionFields value={value()} onValue={setValue} many={sources().length > 1} disabled={busy()} />
        <Switch label={t().download} hint={t().downloadHint} checked={download()} onChange={setDownload} disabled={busy()} />
        <Show when={download() && places()}>
          {(known) => (
            <Show when={known().s3_bucket} fallback={<p class="note where">{known().downloads}</p>}>
              {(bucket) => (
                <Select
                  label={t().where}
                  hint={t().places(known().downloads, bucket())}
                  value={place()}
                  options={(["folder", "s3"] as const).map((value) => ({ value, label: t()[value] }))}
                  onValue={setPlace}
                  disabled={busy()}
                />
              )}
            </Show>
          )}
        </Show>
        <Show when={!download()}>
          <Switch label={t().save} hint={t().saveHint} checked={save()} onChange={setSave} disabled={busy()} />
        </Show>
        <Problems items={problems()} />
        <Show when={progress()}>
          {(now) => (
            <div class="adding">
              <span role="status">{t().adding(now().done, now().all)}</span>
              <Progress value={now().done / now().all} label={t().addTitle} />
            </div>
          )}
        </Show>
        <div class="buttons">
          <Button type="submit" kind="primary" busy={busy()}>
            {t().add}
          </Button>
        </div>
      </form>
    </Dialog>
  );
}

const hasFiles = (event: DragEvent): boolean => event.dataTransfer?.types.includes("Files") ?? false;

/** The form, and the files dropped on any page: left to the browser, they would open in place of it. */
export function AddHost(): JSX.Element {
  const [dragged, setDragged] = createSignal(false);
  // In another dialog a file has no place.
  const welcome = (): boolean => !locked() && (adding() || !document.querySelector("dialog[open]"));
  const over = (event: DragEvent): void => {
    if (hasFiles(event)) {
      event.preventDefault();
      setDragged(welcome());
    }
  };
  const leave = (event: DragEvent): void => {
    if (!event.relatedTarget) {
      setDragged(false);
    }
  };
  const drop = (event: DragEvent): void => {
    if (!hasFiles(event)) {
      return;
    }
    event.preventDefault();
    setDragged(false);
    if (welcome()) {
      const dropped = [...(event.dataTransfer?.files ?? [])];
      setFiles((before) => [...before, ...dropped]);
      setAdding(true);
    }
  };
  onSettled(() => {
    window.addEventListener("dragover", over);
    window.addEventListener("dragleave", leave);
    window.addEventListener("drop", drop);
    return () => {
      window.removeEventListener("dragover", over);
      window.removeEventListener("dragleave", leave);
      window.removeEventListener("drop", drop);
    };
  });
  return (
    <Show when={!locked()}>
      <Show when={adding()}>
        <AddDialog />
      </Show>
      <Show when={dragged() && !adding()}>
        <div class="drop-here">
          <p>{t().dropHere}</p>
        </div>
      </Show>
    </Show>
  );
}
