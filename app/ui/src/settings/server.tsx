import type { JSX } from "@solidjs/web";
import { For, Show } from "solid-js";
import { getLog, getServerState, signedIn, signOut } from "../api.ts";
import { size, speed } from "../format.ts";
import { lang } from "../i18n.ts";
import { createPoll } from "../state.ts";
import type { ServerState } from "../types.ts";
import { Button } from "../ui/button.tsx";
import { CopyButton } from "../ui/copy-button.tsx";
import { confirm } from "../ui/dialog.tsx";
import { Loaded } from "../ui/status.tsx";
import { discard, unsaved } from "./form.ts";
import { shown } from "./log.ts";
import { Line } from "./rows.tsx";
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

/** How the server is doing, asked while this is open. */
export function Server(props: { onSignOut: () => void }): JSX.Element {
  let log = { written: -1, text: "" };
  const load = async (): Promise<{ state: ServerState; log: string }> => {
    const state = await getServerState();
    if (state.log !== log.written) {
      log = {
        written: state.log,
        text: shown(await getLog(), new Intl.DateTimeFormat(lang(), { dateStyle: "short", timeStyle: "medium" })),
      };
    }
    return { state, log: log.text };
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
            <section class="log">
              <header class="long">
                <h3>{t().log}</h3>
                <CopyButton text={now().log}>{t().copy}</CopyButton>
              </header>
              <pre tabindex={0} aria-label={t().log} onKeyDown={readOn}>
                {now().log}
              </pre>
            </section>
          </>
        )}
      </Loaded>
    </>
  );
}
