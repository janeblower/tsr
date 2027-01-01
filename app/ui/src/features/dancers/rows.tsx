import type { JSX } from "@solidjs/web";
import { createSignal, For, Show } from "solid-js";
import { Button } from "../../shared/ui/button.tsx";
import { copyAndTell } from "../../shared/ui/copy.ts";
import { Choices, NumberField, Select, Slider } from "../../shared/ui/field.tsx";
import { Icon } from "../../shared/ui/icons.tsx";
import { Line } from "../settings/rows.tsx";
import { choose, dancers, LIMITS, TALLS, tune, usual } from "./choice.ts";
import type { Who } from "./dance.ts";
import { DANCERS, WHO } from "./dance.ts";
import { Stage } from "./stage.tsx";
import { t } from "./text.ts";

const SPEEDS = { calm: 0, dance: 15, wild: 100 } as const;
type Speed = keyof typeof SPEEDS;
const LEVELS: ReadonlyArray<{ name: Speed; speed: "slow" | "middle" | "fast" }> = [
  { name: "calm", speed: "slow" },
  { name: "dance", speed: "middle" },
  { name: "wild", speed: "fast" },
];

const moveOf = (who: Who, clip: string): string => new Map(Object.entries(t().moves[who])).get(clip) ?? clip;

/** What to send to somebody who shall have the same dances. */
const numbers = (): string => {
  const { tall, rounds, tunes } = dancers();
  return JSON.stringify({ tall, rounds, tunes });
};

/** A number that is taken as soon as it is a good one. */
function Amount(props: {
  label: string;
  value: number;
  limits: readonly [number, number];
  onValue: (value: number) => void;
  onWrong: (wrong: boolean) => void;
}): JSX.Element {
  /** What is typed while it is not good yet. */
  const [draft, setDraft] = createSignal<number | null | undefined>();
  const shown = (): number | null => {
    const typed = draft();
    return typed === undefined ? props.value : typed;
  };
  return (
    <NumberField
      label={props.label}
      value={shown()}
      placeholder={draft() === null ? "" : "0"}
      onValue={(value) => {
        const [least, most] = props.limits;
        const good = value !== null && value >= least && value <= most;
        setDraft(good ? undefined : value);
        props.onWrong(!good);
        if (good) {
          props.onValue(value);
        }
      }}
    />
  );
}

function AmountRow(props: {
  label: string;
  hint?: string;
  value: number;
  limits: readonly [number, number];
  onValue: (value: number) => void;
}): JSX.Element {
  const [wrong, setWrong] = createSignal(false);
  return (
    <Line label={props.label} hint={props.hint} error={wrong() ? t().between(...props.limits) : undefined}>
      <div class="count field">
        <Amount label={props.label} value={props.value} limits={props.limits} onValue={props.onValue} onWrong={setWrong} />
      </div>
    </Line>
  );
}

function TempoRow(props: { who: Who; level: number }): JSX.Element {
  const [wrong, setWrong] = createSignal(false);
  const range = (): readonly [number, number] => dancers().tunes[props.who].tempo[props.level] ?? LIMITS.tempo;
  const change = (low: number, high: number): void =>
    tune(props.who, { tempo: dancers().tunes[props.who].tempo.map((old, level) => (level === props.level ? [low, high] : old)) });
  return (
    <Line label={t().tempo} hint={t().tempoHint} error={wrong() ? t().between(...LIMITS.tempo) : undefined}>
      <div class="pair field">
        <Amount
          label={`${t().tempo}: ${t().from}`}
          value={range()[0]}
          limits={LIMITS.tempo}
          onValue={(low) => change(low, Math.max(low, range()[1]))}
          onWrong={setWrong}
        />
        <Amount
          label={`${t().tempo}: ${t().to}`}
          value={range()[1]}
          limits={LIMITS.tempo}
          onValue={(high) => change(Math.min(high, range()[0]), high)}
          onWrong={setWrong}
        />
      </div>
    </Line>
  );
}

function Moves(props: { who: Who }): JSX.Element {
  return (
    <details class="fold">
      <summary>
        <Icon name="down" />
        <h3>{t()[props.who]}</h3>
      </summary>
      <For each={LEVELS}>
        {(level, at) => (
          <>
            <h4>
              {t()[level.name]} <span class="muted">{t()[level.speed]}</span>
            </h4>
            <TempoRow who={props.who} level={at()} />
            <For each={DANCERS[props.who].levels[at()]?.clips ?? []}>
              {(clip) => (
                <>
                  <AmountRow
                    label={t().times(moveOf(props.who, clip))}
                    hint={t().timesHint}
                    value={dancers().tunes[props.who].times[clip] ?? 1}
                    limits={LIMITS.times}
                    onValue={(value) => tune(props.who, { times: { ...dancers().tunes[props.who].times, [clip]: value } })}
                  />
                  <Show when={dancers().tunes[props.who].most[clip]}>
                    {(most) => (
                      <AmountRow
                        label={t().most(moveOf(props.who, clip))}
                        value={most()}
                        limits={LIMITS.tempo}
                        onValue={(value) => tune(props.who, { most: { ...dancers().tunes[props.who].most, [clip]: value } })}
                      />
                    )}
                  </Show>
                </>
              )}
            </For>
          </>
        )}
      </For>
    </details>
  );
}

/** Not settings of the server: this browser remembers them, so they need no saving. */
export function DancerRows(): JSX.Element {
  const [speed, setSpeed] = createSignal<Speed>("dance");
  return (
    <>
      <Line label={t().show} hint={t().showHint}>
        <div class="field">
          <Choices
            label={t().show}
            options={[
              { value: false, label: t().off },
              { value: true, label: t().on },
            ]}
            value={dancers().on}
            onValue={(on) => choose({ on })}
          />
        </div>
      </Line>
      <Show when={dancers().on}>
        {/* The window covers the page where they dance. */}
        <div class="sample">
          <Stage speed={SPEEDS[speed()] * (1 << 20)} />
          <div class="field long">
            <span>{t().sample}</span>
            <Choices
              label={t().sample}
              options={LEVELS.map(({ name }) => ({ value: name, label: t()[name] }))}
              value={speed()}
              onValue={setSpeed}
            />
          </div>
        </div>
        <Line label={t().who}>
          <Select
            bare
            label={t().who}
            options={[{ value: "all" as const, label: t().all }, ...WHO.map((who) => ({ value: who, label: t()[who] }))]}
            value={dancers().who}
            onValue={(who) => choose({ who })}
          />
        </Line>
        <Line label={t().tall} hint={t().tallHint}>
          <div class="dots field">
            <Slider
              label={t().tall}
              value={TALLS.indexOf(dancers().tall)}
              last={TALLS.length - 1}
              text={String(dancers().tall)}
              onValue={(at) => choose({ tall: TALLS[at] ?? dancers().tall })}
            />
            <output>{dancers().tall}</output>
          </div>
        </Line>
        <AmountRow
          label={t().rounds}
          hint={t().roundsHint}
          value={dancers().rounds}
          limits={LIMITS.rounds}
          onValue={(rounds) => choose({ rounds })}
        />
        <For each={WHO}>{(who) => <Moves who={who} />}</For>
        <div class="leave bar">
          <Button onClick={() => void copyAndTell(numbers())}>{t().copy}</Button>
          <Button onClick={usual}>{t().usual}</Button>
        </div>
      </Show>
    </>
  );
}
