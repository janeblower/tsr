import type { JSX } from "@solidjs/web";
import { createMemo, createSignal, flush, For, Show, untrack } from "solid-js";
import { clock, size } from "../../shared/format.ts";
import type { TorrentFile } from "../../shared/types.ts";
import { Button, IconButton } from "../../shared/ui/button.tsx";
import { cameByKeys, focusable } from "../../shared/ui/focus.ts";
import { Choices, TextField } from "../../shared/ui/field.tsx";
import { Icon } from "../../shared/ui/icons.tsx";
import { Empty } from "../../shared/ui/status.tsx";
import type { Folder } from "../../shared/files.ts";
import { kind } from "../../shared/files.ts";
import type { Group, Named, Names } from "../../shared/names.ts";
import { distinct, seasons, shared, titleOf, unfinished } from "../../shared/names.ts";
import { t as common } from "../../shared/text.ts";
import { t } from "./text.ts";

const STEP = 100;
/** Fewer files are all in sight. */
const SEARCHED_FROM = 10;

/** A torrent may have thousands of files, so they are shown in parts. */
function Parts<T>(props: {
  items: ReadonlyArray<T>;
  /** The place of the one that must be there from the start, or -1. */
  to: number;
  children: (item: T) => JSX.Element;
}): JSX.Element {
  const [asked, setAsked] = createSignal(STEP);
  const shown = (): number => Math.max(asked(), Math.ceil((props.to + 1) / STEP) * STEP);
  let list: HTMLUListElement | undefined;
  const more = (): void => {
    const first = shown();
    setAsked(first + STEP);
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
  /** What needs no telling. */
  known: ReadonlyArray<string>;
  /** Whether it goes away once it is watched. */
  passing: boolean;
};

function Row(props: RowProps): JSX.Element {
  const title = (): string => titleOf(props.file, props.named, false);
  const viewed = (): boolean => props.list.viewed.has(props.file.id);
  const about = (): string => {
    const time = props.list.viewed.get(props.file.id);
    const tags = props.named?.tags.filter((tag) => !props.known.includes(tag)) || [];
    return [...(time ? [t().leftAt(clock(time))] : []), ...tags, size(props.file.length || 0)].join(" · ");
  };
  let box: HTMLDivElement | undefined;
  const mark = (): void => {
    const row = box?.closest("li");
    const beside = row?.nextElementSibling ?? row?.previousElementSibling;
    // The focus would be gone with the row.
    if (props.passing && beside && cameByKeys()) {
      focusable(beside)[0]?.focus();
    }
    props.list.onMark(props.file, !viewed());
  };
  return (
    <div ref={box} class={["file", { seen: viewed(), next: props.list.next?.id === props.file.id }]}>
      <Show
        when={kind(props.file.path) !== "other"}
        fallback={
          <span class="kind">
            <Icon name="file" />
          </span>
        }
      >
        <IconButton icon={viewed() ? "check" : "circle"} label={`${t().viewed}: ${title()}`} pressed={viewed()} onClick={mark} />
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

/** The place of the file to go on with, or -1. */
const nextIn = (files: ReadonlyArray<TorrentFile>, list: FilesProps): number => files.findIndex((file) => file.id === list.next?.id);

type SectionProps = { title: string; files: ReadonlyArray<TorrentFile>; list: FilesProps; children: (file: TorrentFile) => JSX.Element };

function Section(props: SectionProps): JSX.Element {
  // Only how it starts: it must not close by itself when a season is over.
  const [open, setOpen] = createSignal(untrack(() => nextIn(props.files, props.list) >= 0));
  const viewed = (): number => props.files.filter((file) => props.list.viewed.has(file.id)).length;
  const about = (): string => {
    const parts = [t().count(props.files.length), size(props.files.reduce((sum, file) => sum + (file.length || 0), 0))];
    if (viewed() > 0) {
      parts.push(t().countViewed(viewed()));
    }
    return parts.join(" · ");
  };
  return (
    <details class="fold" open={open()} onToggle={(event) => setOpen(event.currentTarget.open)}>
      <summary>
        <Icon name="down" />
        <h3>{props.title}</h3>
        <span class="muted">{about()}</span>
      </summary>
      <Show when={open()}>
        <Parts items={props.files} to={nextIn(props.files, props.list)}>
          {(file) => props.children(file)}
        </Parts>
      </Show>
    </details>
  );
}

export function Files(props: FilesProps): JSX.Element {
  const [search, setSearch] = createSignal("");
  const [onlyNew, setOnlyNew] = createSignal(false);
  const all = createMemo(() => props.folders.flatMap((folder) => folder.files));
  // With no marks there is nothing to leave out, and no way to turn it off.
  const hiding = (): boolean => onlyNew() && props.viewed.size > 0;
  const left = (files: ReadonlyArray<TorrentFile>): ReadonlyArray<TorrentFile> =>
    hiding() ? files.filter((file) => !props.viewed.has(file.id)) : files;
  // Where nothing is to be watched, nothing goes apart.
  const main = createMemo(() => (props.watchable.length > 0 ? props.watchable : all()));
  const groups = createMemo(() => seasons(props.folders, main(), props.names));
  const others = createMemo(() => {
    const shown = new Set(main());
    return all().filter((file) => !shown.has(file));
  });
  const groupsLeft = createMemo(() => (hiding() ? unfinished(groups(), props.viewed) : groups()));
  const clear = createMemo(() => distinct(groups(), props.names));
  const known = createMemo(() => shared(props.names));
  const heading = ({ season, path }: Group): string => {
    if (season === undefined) {
      return path;
    }
    const alone = groups().filter((group) => group.season === season).length === 1;
    return alone || !path ? common().season(season) : `${common().season(season)} · ${path}`;
  };
  const row = (file: TorrentFile): JSX.Element => (
    <Row file={file} list={props} named={clear().get(file.id)} known={known()} passing={hiding()} />
  );
  const wanted = (): string => search().trim().toLowerCase();
  // By the path, so that a folder finds what is in it; shown by the name, as a number of an episode alone says little here.
  const found = createMemo(() => left(all()).filter((file) => file.path.toLowerCase().includes(wanted())));
  return (
    <>
      <div class="bar">
        <h2>{(groups().length === 1 && groups()[0] && heading(groups()[0])) || t().files}</h2>
        <Show when={main().length > 1}>
          <span class="muted">{main().length}</span>
        </Show>
        <Show when={props.viewed.size > 0 && all().length > 1}>
          <div class="field only">
            <Choices
              label={t().shownFiles}
              options={[
                { value: false, label: t().allFiles },
                { value: true, label: t().notViewed },
              ]}
              value={onlyNew()}
              onValue={setOnlyNew}
            />
          </div>
        </Show>
      </div>
      <Show when={all().length > SEARCHED_FROM}>
        <TextField label={t().findFile} bare type="search" placeholder={t().findFile} value={search()} onValue={setSearch} />
      </Show>
      <Show when={wanted()}>
        <div class="files">
          <Show when={found().length > 0} fallback={<Empty icon="search" title={t().noneFound} />}>
            <Parts items={found()} to={-1}>
              {(file) => <Row file={file} list={props} known={known()} passing={hiding()} />}
            </Parts>
          </Show>
        </div>
      </Show>
      <Show when={!wanted() && hiding() && groupsLeft().length === 0 && left(others()).length === 0}>
        <Empty icon="check" title={t().allViewed} />
      </Show>
      {/* Hidden, not gone: the seasons stay open as they were. */}
      <div class="files" hidden={wanted() !== ""}>
        <Parts items={groupsLeft()} to={groupsLeft().findIndex((group) => nextIn(group.files, props) >= 0)}>
          {(group) => (
            <Show
              when={groups().length > 1 && heading(group)}
              fallback={
                <Parts items={left(group.files)} to={nextIn(left(group.files), props)}>
                  {(file) => row(file)}
                </Parts>
              }
            >
              {(title) => (
                <Section title={title()} files={left(group.files)} list={props}>
                  {(file) => row(file)}
                </Section>
              )}
            </Show>
          )}
        </Parts>
        <Show when={left(others()).length > 0}>
          <Section title={t().others} files={left(others())} list={props}>
            {(file) => row(file)}
          </Section>
        </Show>
      </div>
    </>
  );
}
