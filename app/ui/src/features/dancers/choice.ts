import { createSignal } from "solid-js";
import { keep, recall } from "../../shared/storage.ts";
import type { Tune, Who } from "./dance.ts";
import { TUNES, WHO } from "./dance.ts";

type Choice = {
  on: boolean;
  /** One of them, or all in turn. */
  who: Who | "all";
  /** After how many rounds the next one comes. */
  rounds: number;
  tunes: Readonly<Record<Who, Tune>>;
};

export const LIMITS = { tempo: [30, 200], times: [0, 20], rounds: [1, 20] } as const;
const KEY = "tsr-dancers";
const USUAL: Choice = { on: true, who: "all", rounds: 1, tunes: TUNES };

const within = (value: number | undefined, [least, most]: readonly [number, number]): value is number =>
  value !== undefined && Number.isInteger(value) && value >= least && value <= most;
/** What was kept, as it should be; older pages and people may have written it too, so each value is looked at. */
type KeptTune = { tempo?: Array<Array<number> | undefined>; times?: Record<string, number>; most?: Record<string, number> };
type Kept = { on?: boolean; who?: string; rounds?: number; tunes?: Partial<Record<Who, KeptTune>> };

/** What is kept of these numbers, as far as it is still good; the rest as usual. */
const numbers = (
  usual: Readonly<Record<string, number>>,
  kept: Record<string, number> | undefined,
  limits: readonly [number, number],
): Record<string, number> =>
  Object.fromEntries(
    Object.entries(usual).map(([name, number]) => {
      const value = kept?.[name];
      return [name, within(value, limits) ? value : number];
    }),
  );

const tuneOf = (usual: Tune, kept: KeptTune | undefined): Tune => ({
  tempo: usual.tempo.map((range, level) => {
    const low = kept?.tempo?.[level]?.[0];
    const high = kept?.tempo?.[level]?.[1];
    return within(low, LIMITS.tempo) && within(high, LIMITS.tempo) && low <= high ? [low, high] : range;
  }),
  times: numbers(usual.times, kept?.times, LIMITS.times),
  most: numbers(usual.most, kept?.most, LIMITS.tempo),
});

function restored(): Choice {
  let kept: Kept | null = null;
  try {
    // oxlint-disable-next-line typescript/no-unsafe-assignment
    kept = JSON.parse(recall(KEY) ?? "{}");
  } catch {
    // Somebody else wrote it.
  }
  const rounds = kept?.rounds;
  return {
    on: kept?.on ?? USUAL.on,
    who: WHO.find((known) => known === kept?.who) ?? USUAL.who,
    rounds: within(rounds, LIMITS.rounds) ? rounds : USUAL.rounds,
    tunes: {
      cyber: tuneOf(TUNES.cyber, kept?.tunes?.cyber),
      goth: tuneOf(TUNES.goth, kept?.tunes?.goth),
      sport: tuneOf(TUNES.sport, kept?.tunes?.sport),
    },
  };
}

const [dancers, setSignal] = createSignal<Choice>(restored());
export { dancers };

// By hand: a signal is not written at once, and two changes may come in one go.
let latest = restored();

export function choose(change: Partial<Choice>): void {
  latest = { ...latest, ...change };
  setSignal(latest);
  keep(KEY, JSON.stringify(latest));
}

export const tune = (who: Who, change: Partial<Tune>): void =>
  choose({ tunes: { ...latest.tunes, [who]: { ...latest.tunes[who], ...change } } });

export const usual = (): void => choose({ rounds: USUAL.rounds, tunes: TUNES });
