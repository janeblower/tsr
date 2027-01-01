import type { JSX } from "@solidjs/web";
import { For, Show } from "solid-js";
import { Choices, Select } from "../../shared/ui/field.tsx";
import type { PlayerName } from "../player/media.ts";
import { choice, choosePlayer, devicePlayers, isOffered, offer } from "../player/media.ts";
import { Line } from "./rows.tsx";
import { t } from "./text.ts";

const called = (name: PlayerName): string => (name === "app" ? t().anApp : name);

/** Not settings of the server: this browser remembers them, so they need no saving. */
export function PlayerRows(): JSX.Element {
  const known = devicePlayers(navigator.userAgent);
  const ways = (): Array<{ value: PlayerName | "copy" | "here"; label: string }> => [
    { value: "here", label: t().inBrowser },
    { value: "copy", label: t().copiesLink },
    ...known.filter(isOffered).map((name) => ({ value: name, label: called(name) })),
  ];
  return (
    <>
      <h3>{t().players}</h3>
      <p class="note">{t().playersHint}</p>
      <Line label={t().onPlay} hint={t().onPlayHint}>
        <Select
          bare
          label={t().onPlay}
          options={ways()}
          value={choice() ?? "here"}
          onValue={(value) => choosePlayer(value === "here" ? undefined : value)}
        />
      </Line>
      {/* Android asks which app by itself. */}
      <Show when={known[0] !== "app"}>
        <For each={known}>
          {(name) => (
            <Line label={t().offers(name)} hint={t().offersHint(name)}>
              <div class="field">
                <Choices
                  label={t().offers(name)}
                  options={[
                    { value: false, label: t().off },
                    { value: true, label: t().on },
                  ]}
                  value={isOffered(name)}
                  onValue={(on) => offer(name, on)}
                />
              </div>
            </Line>
          )}
        </For>
      </Show>
    </>
  );
}
