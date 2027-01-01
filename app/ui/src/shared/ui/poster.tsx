import type { JSX } from "@solidjs/web";
import { createSignal, Show } from "solid-js";
import { Icon } from "./icons.tsx";

/** A picture from anywhere on the web, or an icon in its place. */
export function Poster(props: { src: string; category: string }): JSX.Element {
  const [broken, setBroken] = createSignal("");
  // Another scheme or a bare path would be a request to this server.
  const usable = (): boolean => /^(https?:\/\/|data:image\/)/i.test(props.src) && props.src !== broken();
  return (
    <div class="poster">
      <Show when={usable()} fallback={<Icon name={props.category === "music" ? "music" : "film"} />}>
        <img
          src={props.src}
          alt=""
          loading="lazy"
          decoding="async"
          referrerpolicy="no-referrer"
          onError={(event) => setBroken(event.currentTarget.getAttribute("src") || "")}
        />
      </Show>
    </div>
  );
}
