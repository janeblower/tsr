import type { JSX } from "@solidjs/web";
import { createMemo, createSignal, For, Show } from "solid-js";
import { getLog, getServerState } from "../api.ts";
import { size, speed } from "../format.ts";
import { lang } from "../i18n.ts";
import { createPoll } from "../state.ts";
import type { ServerState, SettingsDocument } from "../types.ts";
import { IconButton } from "../ui/button.tsx";
import { CopyButton } from "../ui/copy-button.tsx";
import { Choices } from "../ui/field.tsx";
import { Icon } from "../ui/icons.tsx";
import { saveText } from "../ui/save.ts";
import { Loaded } from "../ui/status.tsx";
import type { Level } from "./log.ts";
import { LEVELS, linesOf, masked, read, reportOf } from "./log.ts";
import "./server.css";
import { t } from "./text.ts";

/** How long the server has been running, in the two largest units. */
function lasting(seconds: number): string {
  const minutes = Math.floor(seconds / 60);
  const parts: Array<[number, string]> = [
    [Math.floor(minutes / 1440), t().days],
    [Math.floor(minutes / 60) % 24, t().hours],
    [minutes % 60, t().minutes],
  ];
  const from = parts.findIndex(([count]) => count > 0);
  const told = from < 0 ? [] : parts.slice(from, from + 2).filter(([count]) => count > 0);
  return told.map(([count, unit]) => `${count}\u00a0${unit}`).join(" ") || t().justNow;
}

const traffic = (now: number, all: number): string => [now && speed(now), all && t().inAll(size(all))].filter(Boolean).join(", ");

/** What the server does now. What there is none of is left out. */
function factsOf(state: ServerState): Array<{ name: string; value: string }> {
  return [
    { name: t().uptime, value: lasting(state.uptime) },
    { name: t().takenMemory, value: state.memory ? size(state.memory) : "" },
    { name: t().buffer, value: state.buffer ? t().outOf(size(state.buffer), size(state.buffer_limit)) : "" },
    { name: t().openTorrents, value: String(state.torrents || "") },
    { name: t().viewers, value: String(state.viewers || "") },
    { name: t().peers, value: String(state.peers || "") },
    { name: t().loading, value: traffic(state.download_speed, state.downloaded) },
    { name: t().giving, value: traffic(state.upload_speed, state.uploaded) },
  ].filter(({ value }) => value);
}

/** Scrolls over the log before the focus leaves it: a remote has nothing else to read on with. */
function readOn(event: KeyboardEvent & { currentTarget: HTMLElement }): void {
  const way = { ArrowUp: -1, ArrowDown: 1 }[event.key];
  const panel = event.currentTarget.closest(".panel");
  if (!way || !panel) {
    return;
  }
  // Up to its buttons: out of sight they are not the nearest ones.
  const [log, seen] = [event.currentTarget.parentElement, panel].map((element) => element?.getBoundingClientRect());
  if (log && seen && (way < 0 ? log.top < seen.top - 1 : log.bottom > seen.bottom + 1)) {
    event.preventDefault();
    panel.scrollBy({ top: way * panel.clientHeight * 0.5 });
  }
}

const named = (level: Level, at: number): string => (at === 0 ? t().allLines : level === "warn" ? t().problems : t().noDebug);

function Log(props: { text: string }): JSX.Element {
  const [chosen, setLeast] = createSignal<Level>("debug");
  const text = createMemo(() => props.text);
  const lines = createMemo(() => linesOf(text()).map((line) => ({ line, rank: LEVELS.indexOf(read(line).level) })));
  /** Those that make a difference: with each of them other lines are left. */
  const levels = createMemo(() => LEVELS.filter((_, rank) => lines().some((line) => line.rank === rank)));
  const least = (): Level => (levels().includes(chosen()) ? chosen() : (levels()[0] ?? "debug"));
  const shown = createMemo(() =>
    lines()
      .filter(({ rank }) => rank >= LEVELS.indexOf(least()))
      .map(({ line }) => line),
  );
  const newest = createMemo(() => [...shown()].reverse());
  const clock = createMemo(
    () =>
      new Intl.DateTimeFormat(lang(), {
        day: "2-digit",
        month: "2-digit",
        hour: "2-digit",
        minute: "2-digit",
        second: "2-digit",
        hourCycle: "h23",
      }),
  );
  return (
    <section class="log">
      <header class="long">
        <h3>{t().log}</h3>
        <span class="acts">
          <CopyButton text={shown().join("\n")}>{t().copy}</CopyButton>
          <IconButton icon="download" label={t().downloadLog} onClick={() => saveText(`${shown().join("\n")}\n`, "tsr.log")} />
        </span>
        <Show when={levels().length > 1}>
          <Choices
            label={t().show}
            value={least()}
            options={levels().map((level, at) => ({ value: level, label: named(level, at) }))}
            onValue={setLeast}
          />
        </Show>
      </header>
      <Show when={newest().length > 0} fallback={<p class="note">{t().noLines}</p>}>
        <ol tabindex={0} aria-label={t().log} onKeyDown={readOn}>
          <For each={newest()}>
            {(line) => {
              const { time, level, text: said } = read(line);
              return (
                <li class={level}>
                  <Show when={level === "warn"}>
                    <Icon name="alert" />
                    <span class="unseen">{t().problem}</span>
                  </Show>
                  <Show when={time}>{(at) => <time>{clock().format(at())}</time>}</Show> {said}
                </li>
              );
            }}
          </For>
        </ol>
      </Show>
    </section>
  );
}

/** How the server is doing, asked while this is open. */
export function Server(props: { document: SettingsDocument }): JSX.Element {
  let log = { written: -1, text: "" };
  const load = async (): Promise<{ state: ServerState; log: string }> => {
    const state = await getServerState();
    if (state.log !== log.written) {
      log = { written: state.log, text: masked(await getLog()) };
    }
    return { state, log: log.text };
  };
  const poll = createPoll(load, { every: 2000 });
  return (
    <Loaded poll={poll}>
      {(now) => (
        <>
          <dl class="facts">
            <For each={factsOf(now().state)} keyed={({ name }) => name}>
              {(fact) => (
                <div>
                  <dt>{fact().name}</dt>
                  <dd>{fact().value}</dd>
                </div>
              )}
            </For>
          </dl>
          <div class="report">
            <CopyButton text={reportOf(now().state, props.document.settings, now().log, navigator.userAgent)}>{t().copyReport}</CopyButton>
            <p class="note">{t().reportHint}</p>
          </div>
          <Log text={now().log} />
        </>
      )}
    </Loaded>
  );
}
