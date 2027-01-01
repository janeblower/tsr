import type { JSX } from "@solidjs/web";
import { createSignal, Show } from "solid-js";
import { IconButton } from "./button.tsx";
import { Lines } from "./lines.tsx";
import { t } from "./text.ts";

type Notice = { text: string; bad: boolean };

const SHOWN_MS = 5000;
const [notice, setNotice] = createSignal<Notice | undefined>();
let timer: ReturnType<typeof setTimeout> | undefined;

function show(next: Notice): void {
  clearTimeout(timer);
  setNotice(next);
  if (!next.bad) {
    timer = setTimeout(() => setNotice(undefined), SHOWN_MS);
  }
}

/** Tells in passing that something is done. */
export const notify = (text: string): void => show({ text, bad: false });

/** Tells what went wrong; stays until it is closed. An open dialog covers it, so show errors there. */
export const notifyError = (text: string): void => show({ text, bad: true });

export function NoticeHost(): JSX.Element {
  return (
    <div class="notices" role="status">
      <Show when={notice()}>
        {(shown) => (
          <div class={["notice", { bad: shown().bad }]}>
            <span>
              <Lines text={shown().text} />
            </span>
            <IconButton icon="close" label={t().close} onClick={() => setNotice(undefined)} />
          </div>
        )}
      </Show>
    </div>
  );
}
