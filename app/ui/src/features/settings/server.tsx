import type { JSX } from "@solidjs/web";
import { createMemo, createSignal, For, Show } from "solid-js";
import { getLog, getServerState, signedIn, signOut } from "../../shared/api.ts";
import { size, speed } from "../../shared/format.ts";
import { lang } from "../../shared/i18n.ts";
import { createPoll } from "../../shared/state.ts";
import type { LogLevel, ServerState } from "../../shared/types.ts";
import { Button, IconButton } from "../../shared/ui/button.tsx";
import { CopyButton } from "../../shared/ui/copy-button.tsx";
import { confirm } from "../../shared/ui/dialog.tsx";
import { Select, TextField } from "../../shared/ui/field.tsx";
import { saveText } from "../../shared/ui/save.ts";
import { Loaded } from "../../shared/ui/status.tsx";
import type { Form } from "./form.ts";
import { discard, unsaved } from "./form.ts";
import { linesOf, pick, shown } from "./log.ts";
import { LevelRow, Line } from "./rows.tsx";
import { isNear } from "./rules.ts";
import "./server.css";
import { t } from "./text.ts";

/** How long the server has been running. */
function lasting(seconds: number): string {
  const hours = Math.floor(seconds / 3600);
  return hours < 1
    ? `${Math.floor(seconds / 60)} ${t().minutes}`
    : hours < 48
      ? `${hours} ${t().hours}`
      : `${Math.floor(hours / 24)} ${t().days}`;
}

const traffic = (now: number, all: number): string => [now && speed(now), all && t().inAll(size(all))].filter(Boolean).join(", ");

/** What the server does now. What there is none of is left out. */
function factsOf(state: ServerState): Array<{ name: string; value: string }> {
  return [
    { name: t().version, value: state.version },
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

/** As many as the server keeps while it logs all, and what a TV can show of them. */
const MOST = 10_000;
const MOST_SHOWN = 1000;

const filters = (): ReadonlyArray<{ value: LogLevel; label: string }> => [
  { value: "debug", label: t().allLines },
  { value: "info", label: t().noDebug },
  { value: "warn", label: t().warnings },
  { value: "error", label: t().onlyErrors },
];

const time = (): Intl.DateTimeFormat => new Intl.DateTimeFormat(lang(), { dateStyle: "short", timeStyle: "medium" });

/** The log, and what helps to find something in it. */
function Log(props: { lines: ReadonlyArray<string>; paused: boolean; onPause: (paused: boolean) => void }): JSX.Element {
  const [level, setLevel] = createSignal<LogLevel>("debug");
  const [text, setText] = createSignal("");
  const found = createMemo(() => pick(props.lines, level(), text()));
  /** From the first line on and in the time of the server, for whoever is asked for help. */
  const taken = (): string => found().join("\n");
  return (
    <section class="log">
      <header class="long">
        <h3>{t().journal}</h3>
        <IconButton
          icon={props.paused ? "play" : "pause"}
          label={props.paused ? t().goOn : t().pauseLog}
          pressed={props.paused}
          onClick={() => props.onPause(!props.paused)}
        />
        <IconButton icon="download" label={t().saveLog} onClick={() => saveText(`${taken()}\n`, "tsr.log")} />
        <CopyButton text={taken()}>{t().copy}</CopyButton>
      </header>
      <div class="filter">
        <TextField bare type="search" label={t().findLines} placeholder={t().findLines} value={text()} onValue={setText} />
        <Select bare label={t().showLines} options={filters()} value={level()} onValue={setLevel} />
      </div>
      <Show when={found().length > MOST_SHOWN}>
        <p class="note">{t().lastLines(MOST_SHOWN, found().length)}</p>
      </Show>
      <pre tabindex={0} aria-label={t().journal} onKeyDown={readOn}>
        {shown(found().slice(-MOST_SHOWN), time()) || t().noLines}
      </pre>
    </section>
  );
}

/** How the server is doing, asked while this is open. */
export function Server(props: { form: Form; onSignOut: () => void }): JSX.Element {
  const [paused, setPaused] = createSignal(false);
  let log = { written: 0, uptime: 0, lines: [] as ReadonlyArray<string> };
  const load = async (): Promise<{ state: ServerState; lines: ReadonlyArray<string> }> => {
    const state = await getServerState();
    // Another run of the server has a log of its own.
    if (state.uptime < log.uptime || state.log < log.written) {
      log = { written: 0, uptime: 0, lines: [] };
    }
    log.uptime = state.uptime;
    const before = log;
    if (!paused() && state.log !== before.written) {
      const { written, text } = await getLog(before.written);
      // Two may have asked at once.
      if (log === before) {
        log = { ...log, written, lines: [...log.lines, ...linesOf(text)].slice(-MOST) };
      }
    }
    return { state, lines: log.lines };
  };
  const poll = createPoll(load, { every: 2000 });
  const leave = async (): Promise<void> => {
    if (unsaved() && !(await confirm({ title: t().leaveEdits, text: t().editsLost, action: t().signOut, danger: true }))) {
      return;
    }
    discard();
    props.onSignOut();
    signOut();
  };
  return (
    <>
      <Line label={t().address} hint={isNear(location) ? t().addressLocal : t().addressHint} long>
        <div class="field act">
          <code>{location.origin}</code>
          <CopyButton text={location.origin}>{t().copy}</CopyButton>
        </div>
      </Line>
      <Show when={signedIn()}>
        <div class="leave">
          <Button icon="signout" onClick={() => void leave()}>
            {t().signOut}
          </Button>
        </div>
      </Show>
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
            <LevelRow form={props.form} />
            <Log
              lines={now().lines}
              paused={paused()}
              onPause={(on) => {
                setPaused(on);
                void poll.refresh();
              }}
            />
          </>
        )}
      </Loaded>
    </>
  );
}
