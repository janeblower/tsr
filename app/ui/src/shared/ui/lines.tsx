import type { JSX } from "@solidjs/web";
import { For } from "solid-js";

/** A text with every line of it on its own, so that one that wraps does not look like two. */
export function Lines(props: { text: string }): JSX.Element {
  return <For each={props.text.split("\n")}>{(line) => <span class="line">{line}</span>}</For>;
}
