import type { JSX } from "@solidjs/web";
import { createMemo, createSignal, flush, For, Show, untrack } from "solid-js";
import { baseName } from "../api.ts";
import { clock, size } from "../format.ts";
import type { TorrentFile } from "../types.ts";
import { Button, IconButton } from "../ui/button.tsx";
import { TextField } from "../ui/field.tsx";
import { focusable } from "../ui/focus.ts";
import { Icon } from "../ui/icons.tsx";
import type { Folder } from "./media.ts";
import { kind } from "./media.ts";
import type { Group, Named, Names } from "./names.ts";
import { distinct, search, seasons, shared } from "./names.ts";
import { t } from "./text.ts";

const STEP = 100;
/** Fewer files are found sooner by looking. */
const MANY = 20;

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

/** What a file is called for people: its episode and title, if its name tells them. */
export function titleOf(file: TorrentFile, named: Named | undefined, whole: boolean): string {
  if (named?.episode === undefined) {
    return named?.title || baseName(file.path);
  }
  const { season, episode, until, title } = named;
  const which = t().episode(episode, until);
  const place = whole && season !== undefined ? `${t().season(season)}, ${which.toLowerCase()}` : which;
  return title ? `${place} · ${title}` : place;
}

type FilesProps = {
  folders: ReadonlyArray<Folder>;
  /** Those to watch; the rest go apart. */
  watchable: ReadonlyArray<TorrentFile>;
  names: Names;
  /** Where the files watched were left, by their ids. */
  viewed: ReadonlyMap<number, number>;
  /** The file to go on with. */
  next?: TorrentFile;
  /** Whether there is a way to play a file at once. */
  playable: (file: TorrentFile) => boolean;
  onOpen: (file: TorrentFile) => void;
  onPlay: (file: TorrentFile) => void;
  onMark: (file: TorrentFile, viewed: boolean) => void;
};

type RowProps = {
  file: TorrentFile;
  list: FilesProps;
  /** None if the name of the file is better. */
  named?: Named;
  /** Whether the season is to be told too. */
  whole?: boolean;
  /** What needs no telling. */
  known: ReadonlyArray<string>;
};

function Row(props: RowProps): JSX.Element {
  const title = (): string => titleOf(props.file, props.named, props.whole ?? false);
  const viewed = (): boolean => props.list.viewed.has(props.file.id);
  const about = (): string => {
    const time = props.list.viewed.get(props.file.id);
    const tags = props.named?.tags.filter((tag) => !props.known.includes(tag)) ?? [];
    return [...(time ? [t().leftAt(clock(time))] : []), ...tags, size(props.file.length ?? 0)].join(" · ");
  };
  return (
    <div class={["file", { seen: viewed(), next: props.list.next?.id === props.file.id }]}>
      <Show
        when={kind(props.file.path) !== "other"}
        fallback={
          <span class="kind">
            <Icon name="file" />
          </span>
        }
      >
        <IconButton
          icon="check"
          label={`${t().viewed}: ${title()}`}
          pressed={viewed()}
          onClick={() => props.list.onMark(props.file, !viewed())}
        />
      </Show>
      <button type="button" class="name" title={props.file.path} onClick={() => props.list.onOpen(props.file)}>
        <span>{title()}</span>
        <span class="muted">{about()}</span>
      </button>
      <Show when={props.list.playable(props.file)}>
        <IconButton icon="play" label={`${t().watch}: ${title()}`} onClick={() => props.list.onPlay(props.file)} />
      </Show>
    </div>
  );
}

type SectionProps = { title: string; files: ReadonlyArray<TorrentFile>; list: FilesProps; children: (file: TorrentFile) => JSX.Element };

function Section(props: SectionProps): JSX.Element {
  // Only how it starts: it must not close by itself when a season is over.
  const [open, setOpen] = createSignal(untrack(() => props.files.some((file) => file.id === props.list.next?.id)));
  const viewed = (): number => props.files.filter((file) => props.list.viewed.has(file.id)).length;
  const about = (): string => {
    const parts = [t().count(props.files.length), size(props.files.reduce((sum, file) => sum + (file.length ?? 0), 0))];
    if (viewed() > 0) {
      parts.push(t().countViewed(viewed()));
    }
    return parts.join(" · ");
  };
  return (
    <details open={open()} onToggle={(event) => setOpen(event.currentTarget.open)}>
      <summary>
        <Icon name="down" />
        <h3>{props.title}</h3>
        <span class="muted">{about()}</span>
      </summary>
      <Show when={open()}>
        <Parts items={props.files}>{(file) => props.children(file)}</Parts>
      </Show>
    </details>
  );
}

export function Files(props: FilesProps): JSX.Element {
  const [wanted, setWanted] = createSignal("");
  const all = createMemo(() => props.folders.flatMap((folder) => folder.files));
  // Where nothing is to be watched, nothing goes apart.
  const main = createMemo(() => (props.watchable.length > 0 ? props.watchable : all()));
  const groups = createMemo(() => seasons(props.folders, main(), props.names));
  const others = createMemo(() => {
    const shown = new Set(main());
    return all().filter((file) => !shown.has(file));
  });
  const clear = createMemo(() => distinct(groups(), props.names));
  const known = createMemo(() => shared(props.names));
  const found = createMemo(() => search([...main(), ...others()], wanted(), (file) => titleOf(file, clear().get(file.id), true)));
  const heading = ({ season, path }: Group): string => {
    if (season === undefined) {
      return path;
    }
    const alone = groups().filter((group) => group.season === season).length === 1;
    return alone || !path ? t().season(season) : `${t().season(season)} · ${path}`;
  };
  const row = (file: TorrentFile, whole = false): JSX.Element => (
    <Row file={file} list={props} named={clear().get(file.id)} whole={whole} known={known()} />
  );
  return (
    <>
      <div class="bar">
        <h2>{(groups().length === 1 && groups()[0] && heading(groups()[0])) || t().files}</h2>
        <Show when={main().length > 1}>
          <span class="muted">{t().count(main().length)}</span>
        </Show>
        <Show when={all().length > MANY}>
          <TextField label={t().find} bare placeholder={t().find} type="search" value={wanted()} onValue={setWanted} />
        </Show>
      </div>
      <div class="files">
        <Show
          when={!wanted().trim()}
          fallback={
            <Show when={found().length > 0} fallback={<p class="muted">{t().nothingFound}</p>}>
              <Parts items={found()}>{(file) => row(file, true)}</Parts>
            </Show>
          }
        >
          <Parts items={groups()}>
            {(group) => (
              <Show when={groups().length > 1 && heading(group)} fallback={<Parts items={group.files}>{(file) => row(file)}</Parts>}>
                {(title) => (
                  <Section title={title()} files={group.files} list={props}>
                    {(file) => row(file)}
                  </Section>
                )}
              </Show>
            )}
          </Parts>
          <Show when={others().length > 0}>
            <Section title={t().others} files={others()} list={props}>
              {(file) => row(file)}
            </Section>
          </Show>
        </Show>
      </div>
    </>
  );
}
