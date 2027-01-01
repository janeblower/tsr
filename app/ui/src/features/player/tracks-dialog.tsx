import type { JSX } from "@solidjs/web";
import { For, onCleanup } from "solid-js";
import { probeFile } from "../../shared/api.ts";
import { createPoll } from "../../shared/state.ts";
import type { Probe } from "../../shared/types.ts";
import { Dialog } from "../../shared/ui/dialog.tsx";
import { Loaded } from "../../shared/ui/status.tsx";
import { describe } from "./probe.ts";
import { t } from "./text.ts";

/** What `ffprobe` on the server finds in a file. */
export function TracksDialog(props: { hash: string; file: number; onClose: () => void }): JSX.Element {
  const abort = new AbortController();
  onCleanup(() => abort.abort());
  // A poll asks again whenever the tab is back in sight, but a file does not change, and reading it is hard work for the server.
  let answer: Promise<Probe> | undefined;
  const load = (): Promise<Probe> =>
    (answer ??= probeFile(props.hash, props.file, abort.signal).catch((error: unknown) => {
      answer = undefined;
      throw error;
    }));
  const poll = createPoll(load, { every: 3_600_000 });
  return (
    <Dialog class="facts-dialog" title={t().tracks} onClose={() => props.onClose()}>
      <Loaded poll={poll}>
        {(probe) => (
          <div class="probed" tabindex={-1} autofocus>
            <For each={describe(probe())}>
              {(part) => (
                <section>
                  <h3>{part.title}</h3>
                  <ul>
                    <For each={part.lines}>{(line) => <li>{line}</li>}</For>
                  </ul>
                </section>
              )}
            </For>
          </div>
        )}
      </Loaded>
    </Dialog>
  );
}
