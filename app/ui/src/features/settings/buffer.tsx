import type { JSX } from "@solidjs/web";
import { createSignal, createUniqueId, For, Show } from "solid-js";
import type { SettingKey } from "../../shared/types.ts";
import { Choices, Slider } from "../../shared/ui/field.tsx";
import { Icon } from "../../shared/ui/icons.tsx";
import type { Form } from "./form.ts";
import { errors } from "./form.ts";
import type { Read } from "./rules.ts";
import { backText, canReset, fixedText, Line, originOf } from "./rows.tsx";
import { placeOf, readMib, readSeconds } from "./scale.ts";
import { t } from "./text.ts";

const steps = (from: number, to: number, step: number): Array<number> =>
  Array.from({ length: (to - from) / step + 1 }, (_, at) => from + at * step);

const SECONDS_AHEAD = [10, 15, 20, 30, 45, 60, 90, 120, 180, 240, 300, 420, 600];
const SECONDS_BEHIND = [0, 5, 10, 15, ...SECONDS_AHEAD.slice(2)];
const LEAST = 16;
const MIB_AHEAD = steps(LEAST, 1536, 16);
const MIB_BEHIND = steps(0, 512, 16);
/** The least share of the memory for what comes, in percent. */
const LEAST_SHARE = 5;

const FILMS = [
  { name: "1080p", mbit: 8 },
  { name: "4K", mbit: 25 },
  { name: "4K remux", mbit: 80 },
];

const inMib = (mib: number): string => `${mib}\u00a0${t().mib}`;

function inTime(seconds: number): string {
  const all = Math.round(seconds);
  if (all < 90 && all !== 60) {
    return `${all} ${t().seconds}`;
  }
  const rest = all % 60;
  return [Math.floor(all / 60), t().minutes, ...(rest ? [rest, t().seconds] : [])].join(" ");
}

type SideProps = {
  /** It is for what was watched. */
  back?: boolean;
  value: number;
  text: (value: number) => string;
  read: (text: string) => number | null;
  onValue: (value: number) => void;
  /** What the slider goes over, and the places that are named, the last one among them. */
  all: ReadonlyArray<number>;
  marks: ReadonlyArray<number>;
  /** Only the last of them says its unit. */
  bare?: boolean;
  /** Those of them there is no room for on a phone. */
  minor: ReadonlyArray<number>;
};

const nameOf = (side: SideProps): string => (side.back ? t().keepBehind : t().keepAhead);

function Amount(props: { side: SideProps }): JSX.Element {
  const id = createUniqueId();
  // As typed, until the field is left.
  const [typed, setTyped] = createSignal<string | null>(null);
  return (
    <div class={["amount", { next: !props.side.back }]}>
      <input
        id={id}
        value={typed() ?? props.side.text(props.side.value)}
        aria-label={nameOf(props.side)}
        autocomplete="off"
        spellcheck={false}
        onInput={(event) => {
          const text = event.currentTarget.value;
          setTyped(text);
          const value = props.side.read(text);
          if (value !== null) {
            props.side.onValue(value);
          }
        }}
        onBlur={() => setTyped(null)}
      />
      <label for={id}>
        <Show
          when={props.side.back}
          fallback={
            <>
              {t().ahead}
              <Icon name="forward" />
            </>
          }
        >
          <Icon name="rewind" />
          {t().behind}
        </Show>
      </label>
    </div>
  );
}

function Track(props: { side: SideProps }): JSX.Element {
  return (
    <Slider
      back={props.side.back}
      label={nameOf(props.side)}
      last={props.side.all.length - 1}
      value={placeOf(props.side.value, props.side.all)}
      text={props.side.text(props.side.value)}
      onValue={(at) => props.side.onValue(props.side.all[at] || 0)}
    />
  );
}

function Marks(props: { side: SideProps }): JSX.Element {
  return (
    <div class={["marks", { leftward: props.side.back }]} aria-hidden="true">
      <For each={props.side.marks}>
        {(mark) => (
          <span
            class={{ minor: props.side.minor.includes(mark) }}
            style={{ "--at": String(placeOf(mark, props.side.all) / (props.side.all.length - 1)) }}
          >
            {props.side.bare && mark !== props.side.marks[props.side.marks.length - 1] ? mark : props.side.text(mark)}
          </span>
        )}
      </For>
    </div>
  );
}

/** The film as a tape: what is kept of it on either side of the place that is watched. */
function Tape(props: { behind: SideProps; ahead: SideProps }): JSX.Element {
  return (
    <div class="tape">
      <Amount side={props.behind} />
      <Amount side={props.ahead} />
      <Track side={props.behind} />
      <div class="now" aria-hidden="true" />
      <Track side={props.ahead} />
      <Marks side={props.behind} />
      <span class="here" aria-hidden="true">
        {t().now}
      </span>
      <Marks side={props.ahead} />
    </div>
  );
}

function Films(props: { heads: [string, string]; children: (mibPerSecond: number) => JSX.Element }): JSX.Element {
  return (
    <table>
      <thead>
        <tr>
          <th scope="col">{t().film}</th>
          <th scope="col" class={{ takes: props.heads[0] === t().takes }}>
            {props.heads[0]}
          </th>
          <th scope="col">{props.heads[1]}</th>
        </tr>
      </thead>
      <tbody>
        <For each={FILMS}>
          {(film) => (
            <tr>
              <th scope="row">
                {film.name}{" "}
                <small>
                  {film.mbit} {t().mbit}
                </small>
              </th>
              {props.children((film.mbit * 1e6) / 8 / 2 ** 20)}
            </tr>
          )}
        </For>
      </tbody>
    </table>
  );
}

function ByTime(props: { form: Form }): JSX.Element {
  const ahead = (): number => props.form.now("seconds_ahead");
  const behind = (): number => props.form.now("seconds_behind");
  const limit = (): number => props.form.now("cache");
  const need = (rate: number): number => Math.round(rate * (ahead() + behind()));
  return (
    <>
      <Tape
        behind={{
          back: true,
          value: behind(),
          text: inTime,
          read: readSeconds,
          onValue: (value) => props.form.change("seconds_behind", Math.min(value, 3600)),
          all: SECONDS_BEHIND,
          marks: [30, 600],
          minor: [],
        }}
        ahead={{
          value: ahead(),
          text: inTime,
          read: readSeconds,
          onValue: (value) => props.form.change("seconds_ahead", Math.min(Math.max(value, 1), 3600)),
          all: SECONDS_AHEAD,
          marks: [30, 60, 180, 600],
          minor: [30, 180],
        }}
      />
      <Films heads={[t().takes, t().within]}>
        {(rate) => (
          <>
            <td class="takes">
              {inMib(need(rate))}
              <div class={["meter", { full: need(rate) > limit() }]} style={{ "--at": String(need(rate) / limit()) }} />
            </td>
            <td class={need(rate) > limit() ? "short" : "enough"}>
              {need(rate) > limit() ? t().onlyAhead(inTime(((limit() / rate) * ahead()) / (ahead() + behind()))) : t().enough}
            </td>
          </>
        )}
      </Films>
    </>
  );
}

function BySize(props: { form: Form }): JSX.Element {
  // The share is kept in whole percent: what was set here stays as it was set.
  const [exact, setExact] = createSignal({ cache: 0, share: 0, ahead: 0 });
  const cache = (): number => props.form.now("cache");
  const share = (): number => props.form.now("read_ahead");
  const ahead = (): number =>
    exact().cache === cache() && exact().share === share() ? exact().ahead : Math.round((cache() * share()) / 100);
  const behind = (): number => cache() - ahead();
  const split = (ahead: number, behind: number): void => {
    const all = ahead + behind;
    const share = Math.round((ahead / all) * 100);
    const part = Math.max(share, LEAST_SHARE);
    setExact({ cache: all, share: part, ahead: share === part ? ahead : Math.round((all * part) / 100) });
    props.form.change("cache", all);
    props.form.change("read_ahead", part);
  };
  return (
    <>
      <div class="total">
        <span>{t().cache}</span>
        <strong>{inMib(cache())}</strong>
      </div>
      <Tape
        behind={{
          back: true,
          value: behind(),
          text: inMib,
          read: readMib,
          onValue: (value) => split(ahead(), value),
          all: MIB_BEHIND,
          marks: [128, 256, 512],
          bare: true,
          minor: [128, 256],
        }}
        ahead={{
          value: ahead(),
          text: inMib,
          read: readMib,
          onValue: (value) => split(Math.max(value, LEAST), behind()),
          all: MIB_AHEAD,
          marks: [256, 512, 1024, 1536],
          bare: true,
          minor: [256, 1024],
        }}
      />
      <Films heads={[t().behind, t().ahead]}>
        {(rate) => (
          <>
            <td>{inTime(behind() / rate)}</td>
            <td>
              <strong>{inTime(ahead() / rate)}</strong>
            </td>
          </>
        )}
      </Films>
    </>
  );
}

export function Buffer(props: { form: Form }): JSX.Element {
  const byTime = (): boolean => props.form.now("by_time");
  const keys = (): Array<SettingKey> => (byTime() ? ["seconds_ahead", "seconds_behind"] : ["cache", "read_ahead"]);
  const all = (): Array<SettingKey> => ["by_time", ...keys()];
  const sides = (of: Read): string => {
    if (byTime()) {
      return t().aheadBehind(inTime(of("seconds_ahead")), inTime(of("seconds_behind")));
    }
    const ahead = Math.round((of("cache") * of("read_ahead")) / 100);
    return t().aheadBehind(inMib(ahead), inMib(of("cache") - ahead));
  };
  const passing = (): Array<SettingKey> => all().filter((name) => props.form.isPassing(name));
  const back = (): string => {
    const { configOf } = props.form;
    const kind = configOf("by_time") ? t().byTime : t().bySize;
    const origins = new Set(passing().map((name) => originOf(props.form, name)));
    return backText(configOf("by_time") === byTime() ? sides(configOf) : kind, [...origins].filter(Boolean).join(", "));
  };
  // Resetting the numbers leaves `by_time` alone, unless it is temporary.
  const resettable = (): Array<SettingKey> =>
    (props.form.isPassing("by_time") ? all() : keys()).filter((name) => canReset(props.form, name));
  return (
    <>
      <Line
        long
        label={t().buffer}
        hint={[...fixedText(props.form, all()), t().bufferHint].join("\n")}
        error={all()
          .map((name) => errors()[name])
          .find(Boolean)}
        back={passing().length > 0 ? back() : undefined}
        edited={all().some((name) => name in props.form.edits())}
        reset={resettable().length === 0 ? undefined : passing().length > 0 ? t().backTo(back()) : t().resetTo(sides(props.form.defaultOf))}
        onReset={() => {
          for (const name of resettable()) {
            props.form.change(name, props.form.isPassing(name) ? undefined : null);
          }
        }}
      >
        <div class="field">
          <Choices
            label={t().buffer}
            options={[
              { value: true, label: t().byTime },
              { value: false, label: t().bySize },
            ]}
            value={byTime()}
            onValue={(value) => props.form.change("by_time", value)}
          />
        </div>
      </Line>
      <div class="buffer">
        <Show when={byTime()} fallback={<BySize form={props.form} />}>
          <ByTime form={props.form} />
        </Show>
      </div>
    </>
  );
}
