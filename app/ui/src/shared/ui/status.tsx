import type { JSX } from "@solidjs/web";
import type { Accessor } from "solid-js";
import { For, Show } from "solid-js";
import { speed } from "../format.ts";
import type { Poll } from "../state.ts";
import { t as common } from "../text.ts";
import type { Torrent } from "../types.ts";
import { Button } from "./button.tsx";
import type { IconName } from "./icons.tsx";
import { Icon } from "./icons.tsx";
import { Lines } from "./lines.tsx";
import { t } from "./text.ts";

/** What to show where there is nothing yet; children say or do what comes next. */
export function Empty(props: { icon?: IconName; title: string; children?: JSX.Element }): JSX.Element {
  return (
    <div class="empty">
      <Icon name={props.icon} />
      <h2>{props.title}</h2>
      {props.children}
    </div>
  );
}

export function Spinner(props: { label?: string }): JSX.Element {
  return (
    <div class="spinner" role="status">
      <span class="ring" />
      {props.label ?? t().loading}
    </div>
  );
}

/** A share from 0 to 1. */
export function Progress(props: { value: number; label: string }): JSX.Element {
  const share = (): number => Math.min(100, Math.max(0, Math.round(props.value * 100)));
  return (
    <div class="progress" role="progressbar" aria-label={props.label} aria-valuemin={0} aria-valuemax={100} aria-valuenow={share()}>
      <span style={{ width: `${share()}%` }} />
    </div>
  );
}

/** Nothing for an empty text. */
export function ErrorNote(props: { text: string; onRetry?: () => void }): JSX.Element {
  return (
    <Show when={props.text}>
      <div class="error" role="alert">
        <Icon name="alert" />
        <span>
          <Lines text={props.text} />
        </span>
        <Show when={props.onRetry}>
          <Button kind="quiet" onClick={() => props.onRetry?.()}>
            {t().retry}
          </Button>
        </Show>
      </div>
    </Show>
  );
}

/** What a poll brought, or that it is on its way. An error stands over the last answer. */
export function Loaded<T extends object>(props: { poll: Poll<T>; children: (data: Accessor<T>) => JSX.Element }): JSX.Element {
  return (
    <>
      <ErrorNote text={props.poll.error()} onRetry={() => void props.poll.refresh()} />
      <Show when={props.poll.data()} fallback={<Show when={!props.poll.error()}>{<Spinner />}</Show>}>
        {(data) => props.children(data)}
      </Show>
    </>
  );
}

export type Fact = readonly [name: string, value: string | number | undefined];

/** Names with their values; what has none is left out. */
export function FactList(props: { items: ReadonlyArray<Fact> }): JSX.Element {
  return (
    <dl class="facts">
      <For each={props.items.filter(([, value]) => value !== undefined && value !== "")} keyed={([name]) => name}>
        {(item) => (
          <div>
            <dt>{item()[0]}</dt>
            <dd>{item()[1]}</dd>
          </div>
        )}
      </For>
    </dl>
  );
}

/** A number, with a picture for what it counts. */
export function Count(props: { icon: IconName; label: string; children: string | number }): JSX.Element {
  return (
    <span class="count" title={props.label}>
      <Icon name={props.icon} />
      <span class="unseen">{props.label}</span>
      {props.children}
    </span>
  );
}

/** How fast a torrent comes and goes; nothing where it does not. */
export function Speeds(props: { torrent: Torrent }): JSX.Element {
  return (
    <>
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
    </>
  );
}
