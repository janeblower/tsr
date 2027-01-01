import type { JSX } from "@solidjs/web";
import { createMemo, createSignal, For, Show } from "solid-js";
import { t } from "./text.ts";

export type Column<T> = {
  name: string;
  cell: (row: T) => JSX.Element;
  /** What it is ordered by; without it the column cannot order. */
  by?: (row: T) => string | number;
  text?: boolean;
};

type TableProps<T> = {
  title: string;
  columns: ReadonlyArray<Column<T>>;
  rows: ReadonlyArray<T>;
  id: (row: T) => string;
  /** What to say when there are no rows. */
  empty?: string;
};

/** A table that orders by the column pressed; wider than the screen, it scrolls. */
export function Table<T>(props: TableProps<T>): JSX.Element {
  const [order, setOrder] = createSignal<{ name: string; down: boolean } | undefined>();
  const rows = createMemo((): ReadonlyArray<T> => {
    const chosen = order();
    const by = props.columns.find((column) => column.name === chosen?.name)?.by;
    if (!chosen || !by) {
      return props.rows;
    }
    const sign = chosen.down ? -1 : 1;
    return [...props.rows].sort((a, b) => {
      const [one, two] = [by(a), by(b)];
      return sign * (typeof one === "number" && typeof two === "number" ? one - two : String(one).localeCompare(String(two)));
    });
  });
  const press = (name: string): void => void setOrder((before) => ({ name, down: before?.name === name ? !before.down : true }));
  const sorted = (name: string): "ascending" | "descending" | undefined => {
    const chosen = order();
    return chosen?.name === name ? (chosen.down ? "descending" : "ascending") : undefined;
  };
  return (
    <section class="card-box wide">
      <h3>
        {props.title} <span class="muted">{props.rows.length}</span>
      </h3>
      <Show when={props.rows.length > 0} fallback={<p class="muted">{props.empty ?? t().empty}</p>}>
        <div class="scroll" tabindex={0}>
          <table>
            <thead>
              <tr>
                <For each={props.columns}>
                  {(column) => (
                    <th class={column.text ? "text" : ""} aria-sort={sorted(column.name)}>
                      <Show when={column.by} fallback={column.name}>
                        <button type="button" onClick={() => press(column.name)}>
                          {column.name}
                        </button>
                      </Show>
                    </th>
                  )}
                </For>
              </tr>
            </thead>
            <tbody>
              <For each={rows()} keyed={(row) => props.id(row)}>
                {(row) => (
                  <tr>
                    <For each={props.columns}>{(column) => <td class={column.text ? "text" : ""}>{column.cell(row())}</td>}</For>
                  </tr>
                )}
              </For>
            </tbody>
          </table>
        </div>
      </Show>
    </section>
  );
}
