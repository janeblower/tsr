import type { JSX } from "@solidjs/web";
import { createSignal, flush, For, Show, untrack } from "solid-js";
import { baseName, streamUrl } from "../api.ts";
import { clock, size } from "../format.ts";
import type { TorrentFile } from "../types.ts";
import { Button, IconButton } from "../ui/button.tsx";
import { copyAndTell } from "../ui/copy.ts";
import { focusable } from "../ui/focus.ts";
import { Icon } from "../ui/icons.tsx";
import type { Folder } from "./media.ts";
import { chosenPlayer, kind, playsHere } from "./media.ts";
import { t } from "./text.ts";

const STEP = 100;

/** A torrent may have thousands of files, so they are shown in parts. */
function Parts<T>(props: { items: ReadonlyArray<T>; children: (item: T) => JSX.Element }): JSX.Element {
  const [shown, setShown] = createSignal(STEP);
  let list: HTMLUListElement | undefined;
  const more = (): void => {
    const first = shown();
    setShown(first + STEP);
    flush();
    // The button may be gone, and the focus with it.
    const row = list?.children[first];
    if (row) {
      focusable(row)[0]?.focus();
    }
  };
  return (
    <>
      <ul ref={list}>
        <For each={props.items.slice(0, shown())}>{(item) => <li>{props.children(item)}</li>}</For>
      </ul>
      <Show when={props.items.length > shown()}>
        <Button icon="down" onClick={more}>
          {t().more(props.items.length - shown())}
        </Button>
      </Show>
    </>
  );
}

type FilesProps = {
  hash: string;
  folders: ReadonlyArray<Folder>;
  /** Where the files watched were left, by their ids. */
  viewed: ReadonlyMap<number, number>;
  /** The file to go on with. */
  next?: TorrentFile;
  onOpen: (file: TorrentFile, play: boolean) => void;
  onMark: (file: TorrentFile, viewed: boolean) => void;
};

function Row(props: { file: TorrentFile; list: FilesProps }): JSX.Element {
  const type = (): string => kind(props.file.path);
  const about = (what: string): string => `${what}: ${baseName(props.file.path)}`;
  const viewed = (): boolean => props.list.viewed.has(props.file.id);
  const url = (): string => streamUrl(props.list.hash, props.file);
  const watchable = (): boolean => playsHere(props.file.path) || chosenPlayer(url(), props.file.path) !== undefined;
  return (
    <div class={["file", { seen: viewed(), next: props.list.next?.id === props.file.id }]}>
      <Show
        when={type() !== "other"}
        fallback={
          <span class="kind">
            <Icon name="file" />
          </span>
        }
      >
        <IconButton icon="check" label={about(t().viewed)} pressed={viewed()} onClick={() => props.list.onMark(props.file, !viewed())} />
      </Show>
      <button type="button" class="name" onClick={() => props.list.onOpen(props.file, false)}>
        <span>{baseName(props.file.path)}</span>
        <span class="muted">
          <Show when={props.list.viewed.get(props.file.id)}>{(time) => <>{t().leftAt(clock(time()))} · </>}</Show>
          {size(props.file.length ?? 0)}
        </span>
      </button>
      <Show when={watchable()} fallback={<span class="kind" />}>
        <IconButton icon="play" label={about(t().watch)} onClick={() => props.list.onOpen(props.file, true)} />
      </Show>
      <span class="copy">
        <IconButton icon="copy" label={about(t().copyLink)} onClick={() => void copyAndTell(url())} />
      </span>
    </div>
  );
}

function FolderView(props: { folder: Folder; list: FilesProps }): JSX.Element {
  // Only how it starts: it must not close by itself when a season is over.
  const [open, setOpen] = createSignal(untrack(() => props.folder.files.some((file) => file.id === props.list.next?.id)));
  const viewed = (): number => props.folder.files.filter((file) => props.list.viewed.has(file.id)).length;
  const about = (): string => {
    const { files } = props.folder;
    const parts = [t().count(files.length), size(files.reduce((sum, file) => sum + (file.length ?? 0), 0))];
    if (viewed() > 0) {
      parts.push(t().countViewed(viewed()));
    }
    return parts.join(" · ");
  };
  return (
    <details open={open()} onToggle={(event) => setOpen(event.currentTarget.open)}>
      <summary>
        <Icon name="down" />
        <h3>{props.folder.path}</h3>
        <span class="muted">{about()}</span>
      </summary>
      <Show when={open()}>
        <Parts items={props.folder.files}>{(file) => <Row file={file} list={props.list} />}</Parts>
      </Show>
    </details>
  );
}

export function Files(props: FilesProps): JSX.Element {
  return (
    <div class="files">
      <Parts items={props.folders}>
        {(folder) => (
          <Show when={folder.path} fallback={<Parts items={folder.files}>{(file) => <Row file={file} list={props} />}</Parts>}>
            <FolderView folder={folder} list={props} />
          </Show>
        )}
      </Parts>
    </div>
  );
}
