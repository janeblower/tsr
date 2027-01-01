import type { JSX } from "@solidjs/web";
import { createSignal } from "solid-js";
import { Button } from "./button.tsx";
import { copyText } from "./copy.ts";
import { t } from "./text.ts";

const SHOWN_MS = 2500;

/** Answers on itself, for a notice would be under a dialog. */
export function CopyButton(props: { text: string; children: string }): JSX.Element {
  const [answer, setAnswer] = createSignal<"copied" | "notCopied" | undefined>();
  let timer: ReturnType<typeof setTimeout> | undefined;
  let shown: HTMLSpanElement | undefined;
  const copy = async (): Promise<void> => {
    const copied = await copyText(props.text);
    clearTimeout(timer);
    // What stands next to it stays in place.
    if (shown) {
      shown.style.minWidth = `${shown.getBoundingClientRect().width}px`;
    }
    setAnswer(copied ? "copied" : "notCopied");
    timer = setTimeout(() => setAnswer(undefined), SHOWN_MS);
  };
  const label = (): string => {
    const now = answer();
    return now ? t()[now] : props.children;
  };
  return (
    <Button icon={answer() === "copied" ? "check" : "copy"} onClick={() => void copy()}>
      <span ref={shown} aria-live="polite">
        {label()}
      </span>
    </Button>
  );
}
