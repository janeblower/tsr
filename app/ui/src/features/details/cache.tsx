import type { JSX } from "@solidjs/web";
import type { Accessor } from "solid-js";
import { createEffect, createSignal, For, onSettled } from "solid-js";
import { lang } from "../../shared/i18n.ts";
import type { Cache } from "../../shared/types.ts";
import { Icon } from "../../shared/ui/icons.tsx";
import { firstShown } from "./pieces.ts";
import { grid } from "../player/media.ts";
import { t } from "./text.ts";

/** Which pieces to show, and how. */
type View = { from: number; columns: number; rows: number; share: number; cell: number; gap: number };

function draw(canvas: HTMLCanvasElement, cache: Cache, view: View, stored: boolean): void {
  const context = canvas.getContext("2d");
  if (!context) {
    return;
  }
  const { from, columns, rows, share, cell, gap } = view;
  const scale = window.devicePixelRatio;
  const whole = (value: number): number => Math.round(value * scale);
  canvas.style.height = `${rows * cell}px`;
  canvas.width = whole(canvas.clientWidth);
  canvas.height = whole(rows * cell);
  const style = getComputedStyle(canvas);
  const cells = Math.min(columns * rows, Math.ceil(((cache.PiecesCount || 0) - from) / share));
  const paint = (color: string, first: number, last = first, filled = 1): void => {
    context.fillStyle = style.getPropertyValue(color);
    const end = Math.min(Math.floor((last - from) / share), cells - 1);
    for (let at = Math.max(0, Math.floor((first - from) / share)); at <= end; at += 1) {
      const bottom = whole(Math.floor(at / columns) * cell + cell - gap);
      const left = whole((at % columns) * cell);
      const height = Math.ceil(whole(cell - gap) * filled);
      context.fillRect(left, bottom - height, whole(((at % columns) + 1) * cell - gap) - left, height);
    }
  };
  paint(stored ? "--whole" : "--line", from, from + cells * share - 1);
  const readers = cache.Readers || [];
  if (!stored) {
    for (const reader of readers) {
      paint("--window", reader.Start, reader.End - 1);
    }
    const pieces = Object.values(cache.Pieces ?? {});
    for (const piece of pieces.filter((one) => !one.Completed)) {
      // Less would not be seen.
      paint("--part", piece.Id, piece.Id, share > 1 ? 1 : Math.max(0.25, Math.min(1, (piece.Size ?? 1) / (piece.Length ?? 1))));
    }
    for (const piece of pieces.filter((one) => one.Completed)) {
      paint("--whole", piece.Id);
    }
  }
  for (const reader of readers) {
    paint("--reader", reader.Reader);
  }
}

/** Draws again when the cache or the width is another. */
function redrawn(
  canvas: () => HTMLCanvasElement | undefined,
  cache: Accessor<Cache>,
  view: (width: number) => View,
  stored: () => boolean,
): void {
  let frame = 0;
  const redraw = (): void => {
    cancelAnimationFrame(frame);
    frame = requestAnimationFrame(() => {
      const shown = canvas();
      if (shown?.clientWidth) {
        draw(shown, cache(), view(shown.clientWidth), stored());
      }
    });
  };
  createEffect(cache, redraw);
  onSettled(() => {
    const observer = new ResizeObserver(redraw);
    const shown = canvas();
    if (shown) {
      observer.observe(shown);
    }
    return () => {
      observer.disconnect();
      cancelAnimationFrame(frame);
    };
  });
}

/** `stored` is for a torrent that is all on a disk: nothing of it is in the buffer, yet nothing is missing. */
type MapProps = { cache: Cache; stored: boolean };

const number = (value: number): string => value.toLocaleString(lang());

/** The pieces around the viewer, large enough to tell one from another. */
export function NearMap(
  props: MapProps & { /** Beside a dancer it is narrower, and has more rows. */ tall: boolean; onOpen: () => void },
): JSX.Element {
  let canvas: HTMLCanvasElement | undefined;
  let first: number | undefined;
  const [range, setRange] = createSignal("");
  const count = (): number => props.cache.PiecesCount || 0;
  redrawn(
    () => canvas,
    () => props.cache,
    (width) => {
      // By the size of letters, for they are larger on a TV set.
      const columns = Math.max(1, Math.floor(width / (1.3 * Number.parseFloat(getComputedStyle(document.documentElement).fontSize))));
      const rows = Math.min(props.tall ? 7 : width < 640 ? 4 : 3, Math.ceil(count() / columns));
      first = firstShown(props.cache, columns, rows, first);
      setRange(t().range(number(first + 1), number(Math.min(count(), first + columns * rows)), number(count())));
      return { from: first, columns, rows, share: 1, cell: width / columns, gap: 2 };
    },
    () => props.stored,
  );
  return (
    <button type="button" class="near" title={t().facts} onClick={() => props.onOpen()}>
      <canvas ref={canvas} />
      <span class="range note">
        {range()}
        <Icon name="expand" />
      </span>
    </button>
  );
}

/** Every piece of the torrent. */
export function WholeMap(props: MapProps): JSX.Element {
  let canvas: HTMLCanvasElement | undefined;
  redrawn(
    () => canvas,
    () => props.cache,
    (width) => ({ ...grid(width, props.cache.PiecesCount || 0, Math.max(160, window.innerHeight * 0.4)), from: 0, gap: 1 }),
    () => props.stored,
  );
  const readers = (): string => (props.cache.Readers || []).map((reader) => reader.Reader + 1).join(", ");
  return (
    <>
      <canvas ref={canvas} role="img" aria-label={`${t().cache}${readers() && `, ${t().readersAt(readers())}`}`} />
      <p class="legend note">
        <For each={props.stored ? (["whole", "reader"] as const) : (["whole", "part", "window", "reader"] as const)}>
          {(name) => <span style={{ "--swatch": `var(--${name})` }}>{t()[name]}</span>}
        </For>
      </p>
    </>
  );
}
