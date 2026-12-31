import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
import { size, speed } from "../format.ts";
import { t as common } from "../text.ts";
import { isStored } from "../torrent.ts";
import type { Cache, Torrent } from "../types.ts";
import { Count } from "../ui/status.tsx";
import { t } from "./text.ts";

/** What goes on, in a line: nothing of what does not. */
export function Now(props: { torrent: Torrent; cache?: Cache }): JSX.Element {
  return (
    <div class="now">
      <Show when={props.torrent.download_speed}>
        {(down) => (
          <Count icon="download" label={common().down}>
            {speed(down())}
          </Count>
        )}
      </Show>
      <Show when={props.torrent.upload_speed}>
        {(up) => (
          <Count icon="upload" label={common().up}>
            {speed(up())}
          </Count>
        )}
      </Show>
      {/* What is all here needs nobody. */}
      <Show when={props.torrent.active_peers || !isStored(props.torrent) ? props.torrent.total_peers : 0}>
        {(known) => (
          <Count icon="peers" label={t().peers}>
            {t().ofKnown(String(props.torrent.active_peers || 0), String(known()))}
          </Count>
        )}
      </Show>
      <Show when={props.cache?.Filled}>
        {(filled) => (
          <span class="count">
            {t().cache} {t().filled(size(filled()), size(props.cache?.Capacity || 0))}
          </span>
        )}
      </Show>
    </div>
  );
}
