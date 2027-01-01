import "./stats.css";
import type { JSX } from "@solidjs/web";
import { createEffect, For, Match, Switch } from "solid-js";
import { getStats } from "../../shared/api.ts";
import type { StatsTab } from "../../app/nav.ts";
import { STATS_TABS } from "../../app/nav.ts";
import { createPoll } from "../../shared/state.ts";
import { Loaded } from "../../shared/ui/status.tsx";
import { Overview } from "./overview.tsx";
import { Peers } from "./peers.tsx";
import { Cache, Network, System } from "./system.tsx";
import { t } from "./text.ts";
import { OneTorrent, Torrents } from "./torrents.tsx";

export function Statistics(props: { tab: StatsTab; hash?: string }): JSX.Element {
  // The list of peers asks for itself.
  const poll = createPoll(getStats, { every: 2000 });
  createEffect(
    () => t().title,
    (title) => {
      document.title = `${title} · TSR`;
    },
  );
  return (
    <div class="page stats">
      <h1>{t().title}</h1>
      <nav class="stats-tabs">
        <For each={STATS_TABS}>
          {(tab) => (
            <a href={tab === "overview" ? "#/stats" : `#/stats/${tab}`} aria-current={props.tab === tab ? "page" : undefined}>
              {t()[tab]}
            </a>
          )}
        </For>
      </nav>
      <Switch>
        <Match when={props.tab === "peers"}>
          <Peers />
        </Match>
        <Match when={props.hash} keyed>
          {(hash) => <OneTorrent hash={hash} period={poll.data()?.period ?? 5} />}
        </Match>
        <Match when={true}>
          <Loaded poll={poll}>
            {(stats) => (
              <Switch>
                <Match when={props.tab === "overview"}>
                  <Overview stats={stats()} />
                </Match>
                <Match when={props.tab === "torrents"}>
                  <Torrents stats={stats()} />
                </Match>
                <Match when={props.tab === "network"}>
                  <Network stats={stats()} />
                </Match>
                <Match when={props.tab === "cache"}>
                  <Cache stats={stats()} />
                </Match>
                <Match when={props.tab === "server"}>
                  <System stats={stats()} />
                </Match>
              </Switch>
            )}
          </Loaded>
        </Match>
      </Switch>
    </div>
  );
}
