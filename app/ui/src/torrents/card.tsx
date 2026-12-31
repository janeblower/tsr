import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
import { clock, size, speed } from "../format.ts";
import { playHref, torrentHref } from "../nav.ts";
import { t as common, told } from "../text.ts";
import { isDownload, isStored, nameOf, stored } from "../torrent.ts";
import type { Torrent } from "../types.ts";
import { Icon } from "../ui/icons.tsx";
import { Poster } from "../ui/poster.tsx";
import { Count, Progress } from "../ui/status.tsx";
import { doing, isDeleting } from "./listed.ts";
import { TorrentMenu } from "./menu.tsx";
import { categoryName, t } from "./text.ts";
import type { Label } from "./title.ts";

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
  const place = (): number => (props.times.length === 1 ? props.times[0] || 0 : 0);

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
            onClick={() => props.onPick()}
          />
        }
      >
        <a class="cover" href={torrentHref(props.torrent.hash)} aria-label={name()} />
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
            <Count icon="check" label={t().watched}>
              {props.times.length}
            </Count>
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
              <Count icon="download" label={common().down}>
                {speed(rate())}
              </Count>
            )}
          </Show>
          <Show when={props.torrent.upload_speed}>
            {(rate) => (
              <Count icon="upload" label={common().up}>
                {speed(rate())}
              </Count>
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
