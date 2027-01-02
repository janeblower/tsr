import "./stats.css";
import type { JSX } from "@solidjs/web";
import { createEffect, For, Match, Switch } from "solid-js";
import { getStats } from "../../shared/api.ts";
import type { StatsTab } from "../../shared/nav.ts";
import { leave, STATS, STATS_TABS } from "../../shared/nav.ts";
import { createPoll } from "../../shared/state.ts";
import { IconButton } from "../../shared/ui/button.tsx";
import { Loaded } from "../../shared/ui/status.tsx";
import { Overview } from "./overview.tsx";
import { Peers } from "./peers.tsx";
import { Cache, Network, System } from "./system.tsx";
import { t } from "./text.ts";
import { OneTorrent, Torrents } from "./torrents.tsx";

/** The tabs that show one answer. It tells of everything, so it is asked for only while one of them is open. */
function Live(props: { tab: StatsTab }): JSX.Element {
  const poll = createPoll(getStats, { every: 2000 });
  return (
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
  );
}

export function Statistics(props: { tab: StatsTab; hash?: string }): JSX.Element {
  createEffect(
    () => t().title,
    (title) => {
      document.title = `${title} · TSR`;
    },
  );
  return (
    <div class="page stats">
      <header class="head plate">
        <h1>{t().title}</h1>
        {/* Before the cross, for a remote to come to them first. */}
        <nav class="stats-tabs">
          <For each={STATS_TABS}>
            {(tab) => (
              <a href={tab === "overview" ? STATS : `${STATS}/${tab}`} aria-current={props.tab === tab ? "page" : undefined}>
                {t()[tab]}
              </a>
            )}
          </For>
        </nav>
        <IconButton icon="close" label={t().close} onClick={leave} />
      </header>
      <Switch>
        <Match when={props.tab === "peers"}>
          <Peers />
        </Match>
        <Match when={props.hash} keyed>
          {(hash) => <OneTorrent hash={hash} />}
        </Match>
        <Match when={true}>
          <Live tab={props.tab} />
        </Match>
      </Switch>
    </div>
  );
}
