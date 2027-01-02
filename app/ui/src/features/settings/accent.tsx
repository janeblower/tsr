import type { JSX } from "@solidjs/web";
import { For } from "solid-js";
import { accent, ACCENTS, setAccent } from "../../shared/theme.ts";
import { Icon } from "../../shared/ui/icons.tsx";
import { Line } from "./rows.tsx";
import { t } from "./text.ts";

/** Not a setting of the server: this browser remembers it, so it needs no saving. */
export function AccentRow(): JSX.Element {
  return (
    <Line label={t().accent} hint={t().accentHint}>
      <div class="field swatches" role="radiogroup" aria-label={t().accent}>
        <For each={ACCENTS}>
          {(value) => (
            <button
              type="button"
              role="radio"
              data-accent={value}
              title={t()[value]}
              aria-label={t()[value]}
              aria-checked={value === accent() ? "true" : "false"}
              onClick={() => setAccent(value)}
            >
              <Icon name="check" />
            </button>
          )}
        </For>
      </div>
    </Line>
  );
}
