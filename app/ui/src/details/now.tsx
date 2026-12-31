import type { JSX } from "@solidjs/web";
import { createEffect, createSignal, Show } from "solid-js";
import { size, speed } from "../format.ts";
import { t as common } from "../text.ts";
import type { Cache, Torrent } from "../types.ts";
import type { IconName } from "../ui/icons.tsx";
import { Icon } from "../ui/icons.tsx";
import type { Sample } from "./chart.ts";
import { speedPath } from "./chart.ts";
import { t } from "./text.ts";

const MINUTES = 3;
const SPAN = MINUTES * 60_000;

function Count(props: { icon: IconName; label: string; children: string }): JSX.Element {
  return (
    <span class="count" title={props.label}>
      <Icon name={props.icon} />
      <span class="unseen">{props.label}</span>
      {props.children}
    </span>
  );
}

/** What goes on, in a line: nothing of what does not. */
export function Now(props: { torrent: Torrent; cache?: Cache }): JSX.Element {
  const [samples, setSamples] = createSignal<ReadonlyArray<Sample>>([]);
  createEffect(
    () => props.torrent,
    ({ download_speed: down = 0 }) => {
      const at = Date.now();
      setSamples((before) => [...before.filter((one) => at - one.at <= SPAN), { at, speed: down }]);
    },
  );
  const most = (): number => Math.max(0, ...samples().map((sample) => sample.speed));
  return (
    <>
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
        <Show when={props.torrent.total_peers}>
          {(known) => (
            <Count icon="peers" label={t().peers}>
              {t().ofKnown(String(props.torrent.active_peers ?? 0), String(known()))}
            </Count>
          )}
        </Show>
        <Show when={props.cache?.Filled}>
          {(filled) => (
            <span class="count">
              {t().cache} {t().filled(size(filled()), size(props.cache?.Capacity ?? 0))}
            </span>
          )}
        </Show>
      </div>
      <Show when={samples().length > 3 && most() > 0}>
        <div class="speed">
          <svg viewBox="0 0 100 100" preserveAspectRatio="none" role="img" aria-label={t().speedFor(MINUTES, speed(most()))}>
            <path d={speedPath(samples(), SPAN)} />
          </svg>
          <span class="note" aria-hidden="true">
            {t().upTo(speed(most()))}
          </span>
        </div>
      </Show>
    </>
  );
}
