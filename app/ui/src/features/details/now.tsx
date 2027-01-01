import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
import { size } from "../../shared/format.ts";
import { isStored } from "../../shared/torrent.ts";
import type { Cache, Torrent } from "../../shared/types.ts";
import { Count, Speeds } from "../../shared/ui/status.tsx";
import { t } from "./text.ts";

/** What goes on, in a line: nothing of what does not. */
export function Now(props: { torrent: Torrent; cache?: Cache }): JSX.Element {
  return (
    <div class="now">
      <Speeds torrent={props.torrent} />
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
