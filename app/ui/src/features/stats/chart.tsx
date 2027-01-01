import type { JSX } from "@solidjs/web";
import { createSignal, For, Show } from "solid-js";
import { clock, percent } from "../../shared/format.ts";
import { Progress } from "../../shared/ui/status.tsx";
import { area, line, SAMPLES, slices } from "./math.ts";
import type { Slice } from "./math.ts";
import { t } from "./text.ts";

export type Series = { name: string; values: ReadonlyArray<number> };

type ChartProps = {
  title: string;
  /** One or two, in the same units: there is one scale. */
  series: ReadonlyArray<Series>;
  format: (value: number) => string;
  /** Seconds between two values. */
  period: number;
};

/** The last quarter of an hour of a number, the newest at the right. */
export function Chart(props: ChartProps): JSX.Element {
  const [at, setAt] = createSignal<number | undefined>();
  const length = (): number => Math.max(0, ...props.series.map((one) => one.values.length));
  const peak = (): number => Math.max(0, ...props.series.flatMap((one) => [...one.values]));
  const top = (): number => peak() || 1;
  const shown = (one: Series): number => {
    const index = at();
    return one.values[index ?? one.values.length - 1] ?? 0;
  };
  const when = (): string => {
    const index = at();
    return index === undefined ? t().now : `−${clock((length() - 1 - index) * props.period)}`;
  };
  const point = (event: PointerEvent & { currentTarget: Element }): void => {
    const box = event.currentTarget.getBoundingClientRect();
    const index = Math.round(((event.clientX - box.left) / box.width) * (SAMPLES - 1)) - (SAMPLES - length());
    setAt(length() > 0 ? Math.min(length() - 1, Math.max(0, index)) : undefined);
  };
  const told = (): string =>
    `${props.title}: ${props.series.map((one) => `${one.name} ${props.format(one.values[one.values.length - 1] ?? 0)}`).join(", ")}. ${t().most} ${props.format(peak())}`;
  return (
    <figure class="chart">
      <figcaption>
        <h3>{props.title}</h3>
        <span class="muted">
          {t().most} {props.format(peak())}
        </span>
      </figcaption>
      <p class="keys">
        <For each={props.series} keyed={false}>
          {(one, index) => (
            <span class={`key s${index + 1}`}>
              <Show when={props.series.length > 1}>{one().name} </Show>
              <b>{props.format(shown(one()))}</b>
            </span>
          )}
        </For>
        <span class="muted">{when()}</span>
      </p>
      <svg
        viewBox={`0 0 ${SAMPLES - 1} 100`}
        preserveAspectRatio="none"
        role="img"
        aria-label={told()}
        onPointerMove={point}
        onPointerDown={point}
        onPointerLeave={() => setAt(undefined)}
      >
        <path class="grid" d={`M0 4H${SAMPLES - 1}M0 52H${SAMPLES - 1}M0 99.5H${SAMPLES - 1}`} />
        <For each={props.series} keyed={false}>
          {(one, index) => (
            <>
              <Show when={index === 0}>
                <path class="area" d={area(one().values, top())} />
              </Show>
              <path class={`line s${index + 1}`} d={line(one().values, top())} />
            </>
          )}
        </For>
        <Show when={at() !== undefined}>
          <path class="cross" d={`M${SAMPLES - length() + (at() ?? 0)} 0V100`} />
        </Show>
      </svg>
      <p class="axis muted">
        <span>{t().lastMinutes(Math.round((SAMPLES * props.period) / 60))}</span>
        <Show when={length() === 0}>
          <span>{t().noData}</span>
        </Show>
      </p>
    </figure>
  );
}

/** Shares of a whole as bars, the largest first. */
export function Bars(props: { title: string; counts: Record<string, number>; format?: (value: number) => string }): JSX.Element {
  const rows = (): Array<[string, number]> => Object.entries(props.counts).sort((a, b) => b[1] - a[1]);
  const top = (): number => Math.max(1, ...rows().map(([, count]) => count));
  return (
    <section class="card-box bars">
      <h3>{props.title}</h3>
      <Show when={rows().length > 0} fallback={<p class="muted">{t().empty}</p>}>
        <ul>
          <For each={rows()} keyed={([name]) => name}>
            {(row) => (
              <li>
                <span class="label" title={row()[0]}>
                  {row()[0]}
                </span>
                <span class="value">{props.format ? props.format(row()[1]) : row()[1]}</span>
                <span class="gauge" aria-hidden="true">
                  <span style={{ width: `${(row()[1] / top()) * 100}%` }} />
                </span>
              </li>
            )}
          </For>
        </ul>
      </Show>
    </section>
  );
}

/** Names with their numbers; what has no value is left out. */
export function Facts(props: { title: string; items: ReadonlyArray<readonly [string, string | number | undefined]> }): JSX.Element {
  return (
    <section class="card-box">
      <h3>{props.title}</h3>
      <dl class="facts">
        <For each={props.items.filter(([, value]) => value !== undefined && value !== "")} keyed={([name]) => name}>
          {(item) => (
            <div>
              <dt>{item()[0]}</dt>
              <dd>{item()[1]}</dd>
            </div>
          )}
        </For>
      </dl>
    </section>
  );
}

/** A large number; below it the way it has gone, or how much of its most it is. */
export function Tile(props: {
  name: string;
  value: string | number;
  sub?: string;
  trend?: ReadonlyArray<number>;
  /** From 0 to 1. */
  share?: number;
}): JSX.Element {
  const top = (): number => Math.max(0, ...(props.trend ?? []));
  return (
    <div class="tile">
      <span class="muted">{props.name}</span>
      <b>{props.value}</b>
      <span class="muted">{props.sub}</span>
      <Show when={props.trend}>
        {(trend) => (
          // Unlike a chart, it spans what there is: it has no time axis to keep.
          <svg
            class="spark"
            viewBox={`${SAMPLES - trend().length} 0 ${Math.max(1, trend().length - 1)} 100`}
            preserveAspectRatio="none"
            aria-hidden="true"
          >
            <path class="area" d={area(trend(), top())} />
            <path class="line s1" d={line(trend(), top())} />
          </svg>
        )}
      </Show>
      <Show when={props.share !== undefined}>
        <Progress value={props.share ?? 0} label={props.name} />
      </Show>
    </div>
  );
}

/** How much of its most each thing takes. */
export function Meters(props: { title: string; items: ReadonlyArray<{ name: string; value: string; share: number }> }): JSX.Element {
  return (
    <section class="card-box meters">
      <h3>{props.title}</h3>
      <For each={props.items} keyed={(item) => item.name}>
        {(item) => (
          <div>
            <span>{item().name}</span>
            <span>{item().value}</span>
            <Progress value={item().share} label={item().name} />
          </div>
        )}
      </For>
    </section>
  );
}

/** A slice alone is the whole circle: it needs no gap. */
const dashes = (share: number, of: number): string => {
  const drawn = of > 1 ? Math.max(0.5, share - 1) : share;
  return `${drawn} ${100 - drawn}`;
};

const colour = (slice: Slice, at: number): string => (slice.other ? "other" : `s${at + 1}`);

/** Shares of a whole as a ring, with each of them named and counted beside it. */
export function Ring(props: { title: string; counts: Record<string, number>; format?: (value: number) => string }): JSX.Element {
  const parts = (): Array<Slice> => slices(props.counts, t().others);
  const written = (value: number): string => (props.format ? props.format(value) : String(value));
  const total = (): number => parts().reduce((sum, slice) => sum + slice.value, 0);
  return (
    <section class="card-box donut">
      <h3>{props.title}</h3>
      <Show when={parts().length > 0} fallback={<p class="muted">{t().empty}</p>}>
        <div class="donut-body">
          <svg viewBox="0 0 42 42" aria-hidden="true">
            <For each={parts()} keyed={(slice) => slice.name}>
              {(slice, index) => (
                <circle
                  class={colour(slice(), index())}
                  cx="21"
                  cy="21"
                  r="15.915"
                  // The circle is 100 long, and so is a dash with its gap; a little is left between slices.
                  stroke-dasharray={dashes(slice().share, parts().length)}
                  stroke-dashoffset={25 - slice().from}
                />
              )}
            </For>
            <text x="21" y="21">
              {written(total())}
            </text>
          </svg>
          <ul>
            <For each={parts()} keyed={(slice) => slice.name}>
              {(slice, index) => (
                <li class={colour(slice(), index())}>
                  <span class="label" title={slice().name}>
                    {slice().name}
                  </span>
                  <span class="value">
                    {written(slice().value)} <span class="muted">{percent(Math.round(slice().share) / 100)}</span>
                  </span>
                </li>
              )}
            </For>
          </ul>
        </div>
      </Show>
    </section>
  );
}
