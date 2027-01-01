/**
 * Which drawing of which clip a dancer shows. Every clip begins and ends in the same pose, so one may follow any other,
 * and a change waits for a moment when she is in it.
 */

export const WHO = ["cyber", "goth", "sport"] as const;
export type Who = (typeof WHO)[number];

/** Drawings in a beat. */
export const PER = 8;

type Level = { /** From this speed on, in MB/s. */ from: number; clips: ReadonlyArray<string> };

type Dancer = {
  levels: ReadonlyArray<Level>;
  /** A clip that is in the common pose every so many beats, not only at its end. */
  exits: Readonly<Record<string, number>>;
};

export const DANCERS: Readonly<Record<Who, Dancer>> = {
  cyber: {
    levels: [
      { from: 0, clips: ["calm"] },
      { from: 2, clips: ["dance"] },
      { from: 30, clips: ["hands", "steps"] },
    ],
    exits: { dance: 2 },
  },
  goth: {
    levels: [
      { from: 0, clips: ["calm"] },
      { from: 2, clips: ["dance", "vogue"] },
      { from: 30, clips: ["hands", "lean"] },
    ],
    exits: {},
  },
  sport: {
    levels: [
      { from: 0, clips: ["calm"] },
      { from: 2, clips: ["dance", "bounce"] },
      { from: 30, clips: ["jump", "turn"] },
    ],
    exits: { calm: 2 },
  },
};

export type Tune = {
  /** Beats a minute of each level, at its lowest speed and at its highest. */
  tempo: ReadonlyArray<readonly [number, number]>;
  /** How many times a clip is danced before the next one; 0 leaves it out. */
  times: Readonly<Record<string, number>>;
  /** Holds back a clip with more movement in a beat than the others. */
  most: Readonly<Record<string, number>>;
};

/** The tempo stays near the one the clips were drawn for: slower looks like slow motion, 1.6 times faster looks jerky. */
export const TUNES: Readonly<Record<Who, Tune>> = {
  cyber: {
    tempo: [
      [68, 78],
      [92, 108],
      [108, 118],
    ],
    times: { calm: 4, dance: 4, hands: 2, steps: 2 },
    most: { steps: 104 },
  },
  goth: {
    tempo: [
      [68, 78],
      [88, 104],
      [118, 126],
    ],
    times: { calm: 4, dance: 3, vogue: 2, hands: 2, lean: 2 },
    most: {},
  },
  sport: {
    tempo: [
      [68, 78],
      [98, 114],
      [128, 138],
    ],
    times: { calm: 4, dance: 2, bounce: 2, jump: 2, turn: 2 },
    most: { turn: 126 },
  },
};

/** The speed that is the fastest dance, in MB/s. */
const TOP = 100;
/** "calm" is in the common pose again from this beat on, if `exits` does not say otherwise. */
const CALM_AGAIN = 2.5;
/** Leaving "calm" she hurries a little. */
const HURRY = 108;

function levelOf(levels: ReadonlyArray<Level>, speed: number, now: number): number {
  const level = Math.max(0, levels.filter((one) => speed >= one.from).length - 1);
  // A speed that trembles at a border does not make her change all the time.
  return level === now - 1 && speed > (levels[now]?.from ?? 0) * 0.8 ? now : level;
}

export type Shown = { clip: string; drawing: number };
export type Dance = {
  /** Goes on by so many seconds. */
  step: (seconds: number, speed: number) => Shown;
  /** How many times she has danced all there is for a speed. */
  rounds: () => number;
};

/** `beats` has the length of each clip. She may come in the middle of a download, and then she comes dancing. */
export function createDance(who: Who, beats: Readonly<Record<string, number>>, start: number, tune: () => Tune): Dance {
  const { levels, exits } = DANCERS[who];
  const clipsOf = (level: number): ReadonlyArray<string> => {
    const all = levels[level]?.clips ?? [];
    const some = all.filter((clip) => tune().times[clip] !== 0);
    return some.length > 0 ? some : all;
  };
  const tempoOf = (speed: number, level: number, clip: string): number => {
    const [low, high] = tune().tempo[level] ?? [HURRY, HURRY];
    const from = levels[level]?.from ?? 0;
    const share = (speed - from) / ((levels[level + 1]?.from ?? TOP) - from);
    return Math.min(low + (high - low) * Math.min(1, Math.max(0, share)), tune().most[clip] ?? Infinity);
  };

  let level = levelOf(levels, start, 0);
  let turn = 0;
  let done = 0;
  let rounds = 0;
  let clip = clipsOf(level)[0] ?? "calm";
  let beat = 0;
  let tempo = tempoOf(start, level, clip);

  const step = (seconds: number, speed: number): Shown => {
    const wanted = levelOf(levels, speed, level);
    const goal = wanted > level && clip === "calm" ? HURRY : tempoOf(speed, level, clip);
    tempo += (goal - tempo) * (1 - Math.exp(-seconds / 0.35));
    const before = beat;
    const length = beats[clip] ?? 1;
    const every = exits[clip] ?? length;
    beat += (seconds * tempo) / 60;
    const ended = beat >= length;
    const passed = Math.floor(beat / every) !== Math.floor(before / every);
    const free = clip === "calm" && !exits.calm && beat >= CALM_AGAIN;
    if (ended || ((passed || free) && wanted !== level)) {
      const over = ended ? beat - length : free ? 0 : beat % every;
      done += 1;
      if (wanted !== level) {
        level = wanted;
        turn = 0;
        done = 0;
      } else if (done >= (tune().times[clip] || 1)) {
        done = 0;
        turn += 1;
        if (turn >= clipsOf(level).length) {
          turn = 0;
          rounds += 1;
        }
      }
      clip = clipsOf(level)[turn] ?? clipsOf(level)[0] ?? "calm";
      beat = Math.min(over, (beats[clip] ?? 1) - 0.01);
    }
    return { clip, drawing: Math.floor(beat * PER) };
  };
  return { step, rounds: () => rounds };
}
