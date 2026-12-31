import type { JSX } from "@solidjs/web";
import { For, onCleanup, Show } from "solid-js";
import { clock, size, speed } from "../format.ts";
import { playHref, torrentHref } from "../nav.ts";
import { t as common, told } from "../text.ts";
import { isDownload, isStored, nameOf, stored } from "../torrent.ts";
import type { Torrent } from "../types.ts";
import { Icon } from "../ui/icons.tsx";
import { Poster } from "../ui/poster.tsx";
import { Progress } from "../ui/status.tsx";
import { doing, isDeleting } from "./listed.ts";
import { TorrentMenu } from "./menu.tsx";
import { categoryName, t } from "./text.ts";
import type { Label } from "./title.ts";

const HOLD_MS = 500;
/** How far a finger may slip meanwhile, in pixels. */
const SLIP = 10;

type CardProps = {
  torrent: Torrent;
  label: Label;
  /** Where the files watched were left. */
  times: ReadonlyArray<number>;
  /** Whether it is among those to act on; `undefined` while none are picked. */
  picked?: boolean;
  onPick: () => void;
  onEdit: () => void;
  onGone: () => void | Promise<void>;
};

export function Card(props: CardProps): JSX.Element {
  const name = (): string => nameOf(props.torrent);
  const open = (): boolean => props.torrent.stat !== 5;
  /** Whether there is more to say of it than that it is in the list. */
  const busy = (): boolean => open() || !props.torrent.torrent_size || isDownload(props.torrent) || isDeleting(props.torrent.hash);
  // Of several files nobody knows here which comes next.
  const place = (): number => (props.times.length === 1 ? (props.times[0] ?? 0) : 0);

  let timer: ReturnType<typeof setTimeout> | undefined;
  let from: { x: number; y: number } | undefined;
  let held = false;
  const release = (): void => {
    clearTimeout(timer);
    from = undefined;
  };
  const hold = (): void => {
    release();
    held = true;
    props.onPick();
  };
  onCleanup(release);

  return (
    <li class={["card", { open: open(), picked: props.picked }]}>
      {/* Over the whole card, so that its frame is the frame of the focus. */}
      <Show
        when={props.picked === undefined}
        fallback={
          <button
            type="button"
            class="cover"
            role="checkbox"
            aria-checked={props.picked ? "true" : "false"}
            aria-label={name()}
            onPointerDown={() => {
              held = false;
            }}
            onClick={() => {
              // The end of the long press that has picked it.
              if (!held) {
                props.onPick();
              }
              held = false;
            }}
          />
        }
      >
        <a
          class="cover"
          href={torrentHref(props.torrent.hash)}
          aria-label={name()}
          draggable="false"
          onPointerDown={(event) => {
            release();
            if (event.pointerType === "touch") {
              from = { x: event.clientX, y: event.clientY };
              timer = setTimeout(hold, HOLD_MS);
            }
          }}
          onPointerMove={(event) => {
            if (from && Math.hypot(event.clientX - from.x, event.clientY - from.y) > SLIP) {
              release();
            }
          }}
          onPointerUp={release}
          onPointerCancel={release}
          onContextMenu={(event) => {
            // The menu of a link that Android opens for a long press.
            if (from) {
              event.preventDefault();
              hold();
            }
          }}
        />
      </Show>
      <Poster src={props.torrent.poster} category={props.torrent.category} />
      <div class="about">
        <h2 title={name()}>{props.label.title}</h2>
        <p class="muted facts">
          <Show when={props.label.mark}>
            <span class="mark">{props.label.mark}</span>
          </Show>
          <Show when={props.torrent.torrent_size}>{(bytes) => <span>{size(bytes())}</span>}</Show>
          <Show when={props.torrent.category}>{(category) => <span>{categoryName(category())}</span>}</Show>
          <Show when={!busy() && isStored(props.torrent)}>
            <span>{common().stored}</span>
          </Show>
          <Show when={props.times.length > 0 && !place()}>
            <span class="count" title={t().watched}>
              <Icon name="check" />
              <span class="unseen">{t().watched}</span>
              {props.times.length}
            </span>
          </Show>
        </p>
        <Show when={props.torrent.torrent_size && isDownload(props.torrent)}>
          <Progress value={stored(props.torrent)} label={doing(props.torrent)} />
        </Show>
        <Show when={props.torrent.storage_error}>{(text) => <p class="note bad">{told(text()).replace(/^\/.*: /, "")}</p>}</Show>
      </div>
      <Show when={busy()}>
        <div class="now">
          <span class="state">{doing(props.torrent)}</span>
          <Show when={props.torrent.download_speed}>
            {(rate) => (
              <span class="count" title={common().down}>
                <Icon name="download" />
                <span class="unseen">{common().down}</span>
                {speed(rate())}
              </span>
            )}
          </Show>
          <Show when={props.torrent.upload_speed}>
            {(rate) => (
              <span class="count" title={common().up}>
                <Icon name="upload" />
                <span class="unseen">{common().up}</span>
                {speed(rate())}
              </span>
            )}
          </Show>
        </div>
      </Show>
      <Show
        when={props.picked === undefined}
        fallback={
          <span class="tick">
            <Icon name="check" />
          </span>
        }
      >
        <a
          class="button play"
          href={playHref(props.torrent.hash)}
          title={props.times.length > 0 ? t().goOn : t().play}
          aria-label={`${props.times.length > 0 ? t().goOn : t().play}: ${name()}`}
        >
          <Icon name="play" />
          <Show when={place()}>{(seconds) => <span>{clock(seconds())}</span>}</Show>
        </a>
        <TorrentMenu torrent={props.torrent} onPick={props.onPick} onEdit={props.onEdit} onGone={props.onGone} />
      </Show>
    </li>
  );
}

/** The list before it has come. */
export function CardBones(props: { rows: boolean }): JSX.Element {
  return (
    <>
      <span class="bone input" />
      <ul class={props.rows ? "cards rows" : "cards grid"} aria-hidden="true">
        <For each={Array.from({ length: 6 })}>
          {() => (
            <li class="card">
              <div class="poster" />
              <div class="about">
                <span class="bone" />
                <span class="bone short" />
              </div>
            </li>
          )}
        </For>
      </ul>
    </>
  );
}
