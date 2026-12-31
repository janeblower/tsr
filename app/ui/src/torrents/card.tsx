import type { JSX } from "@solidjs/web";
import { For, Show } from "solid-js";
import { size, speed } from "../format.ts";
import { torrentHref } from "../nav.ts";
import { t as common, told } from "../text.ts";
import { isDownload, nameOf, stored } from "../torrent.ts";
import type { Torrent } from "../types.ts";
import { Icon } from "../ui/icons.tsx";
import { Poster } from "../ui/poster.tsx";
import { Progress } from "../ui/status.tsx";
import { doing } from "./listed.ts";
import { TorrentMenu } from "./menu.tsx";
import { categoryName, t } from "./text.ts";

type CardProps = { torrent: Torrent; onEdit: () => void; onGone: () => void | Promise<void> };

export function Card(props: CardProps): JSX.Element {
  const name = (): string => nameOf(props.torrent);
  const open = (): boolean => props.torrent.stat !== 5;
  return (
    <li class={["card", { open: open() }]}>
      {/* Over the whole card, so that its frame is the frame of the focus. */}
      <a class="cover" href={torrentHref(props.torrent.hash)} aria-label={name()} />
      <Poster src={props.torrent.poster} category={props.torrent.category} />
      <div class="about">
        <h2 title={name()}>{name()}</h2>
        <p class="muted facts">
          <Show when={props.torrent.torrent_size}>{(bytes) => <span>{size(bytes())}</span>}</Show>
          <Show when={props.torrent.category}>{(category) => <span>{categoryName(category())}</span>}</Show>
        </p>
        <Show when={props.torrent.torrent_size && isDownload(props.torrent)}>
          <Progress value={stored(props.torrent)} label={doing(props.torrent)} />
        </Show>
        <Show when={props.torrent.storage_error}>{(text) => <p class="note bad">{told(text()).replace(/^\/.*: /, "")}</p>}</Show>
      </div>
      <div class="now">
        <span class="state">{doing(props.torrent)}</span>
        <Show when={open()}>
          <span class="count" title={t().peers}>
            <Icon name="peers" />
            <span class="unseen">{t().peers}</span>
            {props.torrent.active_peers ?? 0}/{props.torrent.total_peers ?? 0}
          </span>
          <span class="count" title={common().down}>
            <Icon name="download" />
            <span class="unseen">{common().down}</span>
            {speed(props.torrent.download_speed ?? 0)}
          </span>
          <span class="count" title={common().up}>
            <Icon name="upload" />
            <span class="unseen">{common().up}</span>
            {speed(props.torrent.upload_speed ?? 0)}
          </span>
        </Show>
      </div>
      <TorrentMenu torrent={props.torrent} onEdit={props.onEdit} onGone={props.onGone} />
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
