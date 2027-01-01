import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";

// Drawn on a 24 by 24 grid with a line of 2.
const PATHS = {
  add: "M12 5v14M5 12h14",
  alert: "M12 4 2.8 20h18.4zM12 10v4M12 17h.01",
  back: "M19 12H5M11 6l-6 6 6 6",
  check: "M5 12.5l4.5 4.5L19 7.5",
  circle: "M12 4a8 8 0 1 0 0 16 8 8 0 0 0 0-16z",
  close: "M6 6l12 12M18 6 6 18",
  copy: "M9 9h11v11H9zM5 15H4V4h11v1",
  down: "M6 9l6 6 6-6",
  download: "M12 4v11M7 10.5l5 5 5-5M5 20h14",
  edit: "M4 20h4L19 9l-4-4L4 16zM13 7l4 4",
  expand: "M14 4h6v6M20 4l-7 7M10 20H4v-6M4 20l7-7",
  external: "M14 4h6v6M20 4l-9 9M18 14v6H4V6h6",
  forward: "M5 6l6 6-6 6M13 6l6 6-6 6",
  file: "M6 3h8l4 4v14H6zM14 3v4h4",
  dark: "M20 14.5A8.5 8.5 0 1 1 9.5 4 7 7 0 0 0 20 14.5z",
  film: "M4 5h16v14H4zM8 5v14M16 5v14M4 9.5h4M4 14.5h4M16 9.5h4M16 14.5h4",
  globe: "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18zM3 12h18M12 3c2.5 2.6 3.8 5.6 3.8 9s-1.3 6.4-3.8 9c-2.5-2.6-3.8-5.6-3.8-9S9.5 5.6 12 3z",
  info: "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18zM12 11v5M12 8h.01",
  left: "M15 6l-6 6 6 6",
  light:
    "M12 8a4 4 0 1 0 0 8 4 4 0 0 0 0-8zM12 2.5v2M12 19.5v2M2.5 12h2M19.5 12h2M5.3 5.3l1.4 1.4M17.3 17.3l1.4 1.4M5.3 18.7l1.4-1.4M17.3 6.7l1.4-1.4",
  link: "M10 14a4 4 0 0 0 6 .4l3-3a4 4 0 0 0-5.7-5.7L12 7M14 10a4 4 0 0 0-6-.4l-3 3a4 4 0 0 0 5.7 5.7L12 17",
  list: "M4 6h16M4 12h16M4 18h16",
  lock: "M5 11h14v9H5zM8 11V8a4 4 0 0 1 8 0v3",
  more: "M12 4.5a.5.5 0 1 0 0 1 .5.5 0 0 0 0-1zM12 11.5a.5.5 0 1 0 0 1 .5.5 0 0 0 0-1zM12 18.5a.5.5 0 1 0 0 1 .5.5 0 0 0 0-1z",
  music: "M9 18V6l10-2v12M9 18a2.5 2.5 0 1 1-5 0 2.5 2.5 0 0 1 5 0zM19 16a2.5 2.5 0 1 1-5 0 2.5 2.5 0 0 1 5 0z",
  peers: "M9 4.5a3.5 3.5 0 1 0 0 7 3.5 3.5 0 0 0 0-7zM2.5 20a6.5 6.5 0 0 1 13 0M16 5a3.5 3.5 0 0 1 0 6.5M18 14.5a6.5 6.5 0 0 1 3.5 5.5",
  mute: "M3.5 9.5v5H7l5 4.5V5L7 9.5zM16 9.5l5 5M21 9.5l-5 5",
  narrow: "M9 4v5H4M20 9h-5V4M15 20v-5h5M4 15h5v5",
  next: "M6 5v14l9-7zM18.5 5v14",
  pause: "M8 5v14M16 5v14",
  picture: "M3 5h18v14H3zM12.5 12h5v3.5h-5z",
  play: "M7 4.5v15l12-7.5z",
  pulse: "M3 12h4l3-8 4 16 3-8h4",
  reset: "M4 12a8 8 0 1 0 2.4-5.7M4 3v5h5",
  rewind: "M11 6l-6 6 6 6M19 6l-6 6 6 6",
  right: "M9 6l6 6-6 6",
  search: "M10.5 4a6.5 6.5 0 1 0 0 13 6.5 6.5 0 0 0 0-13zM15.5 15.5 20 20",
  settings: "M4 7h9M17 7h3M4 17h3M11 17h9M15 5v4M9 15v4",
  signout: "M10 4H4v16h6M9 12h11M16 8l4 4-4 4",
  sound: "M3.5 9.5v5H7l5 4.5V5L7 9.5zM15.5 9a4 4 0 0 1 0 6M18 6.5a8 8 0 0 1 0 11",
  sort: "M4 6h16M4 12h11M4 18h6",
  stop: "M12 3v9M6.5 6.5a8 8 0 1 0 11 0",
  subtitles: "M3 5h18v14H3zM6.5 11h3.5M13.5 11h4M6.5 15h6M16 15h1.5",
  system: "M3 5h18v11H3zM8 20h8M12 16v4",
  tag: "M4 4h8l8.5 8.5-8 8L4 12zM8.5 8.5h.01",
  trash: "M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13M10 11v5M14 11v5",
  upload: "M12 16V5M7 9.5l5-5 5 5M5 20h14",
  wide: "M4 9V4h5M15 4h5v5M20 15v5h-5M9 20H4v-5",
};

export type IconName = keyof typeof PATHS;

/** Nothing without a name. */
export function Icon(props: { name?: IconName }): JSX.Element {
  return (
    <Show when={props.name}>
      {(name) => (
        <svg class="icon" viewBox="0 0 24 24" aria-hidden="true">
          <path d={PATHS[name()]} />
        </svg>
      )}
    </Show>
  );
}
