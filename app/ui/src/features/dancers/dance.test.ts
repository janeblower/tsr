import assert from "node:assert/strict";
import { test } from "node:test";
import type { Shown, Tune, Who } from "./dance.ts";
import { createDance, DANCERS, PER, TUNES, WHO } from "./dance.ts";

const BEATS: Record<Who, Record<string, number>> = {
  cyber: { calm: 4, dance: 4, hands: 11, steps: 7 },
  goth: { calm: 4, dance: 6, vogue: 7, lean: 9, hands: 12 },
  sport: { calm: 4, dance: 8, bounce: 9, jump: 10, turn: 9 },
};
const FRAME = 1 / 60;

void test("each clip is danced the set number of times, then a round is counted", () => {
  for (const who of WHO) {
    for (const { from, clips } of DANCERS[who].levels) {
      const dance = createDance(who, BEATS[who], from + 1, () => TUNES[who]);
      const seen: Array<string> = [];
      let last: Shown | undefined;
      for (let at = 0; at < 120 / FRAME && dance.rounds() === 0; at += 1) {
        const now = dance.step(FRAME, from + 1);
        if (dance.rounds() === 0 && (now.clip !== last?.clip || now.drawing < last.drawing)) {
          seen.push(now.clip);
        }
        last = now;
      }
      assert.deepEqual(
        seen,
        clips.flatMap((clip) => Array.from({ length: TUNES[who].times[clip] ?? 0 }, () => clip)),
      );
    }
  }
});

void test("a clip with no repeats is left out, unless it is the only one", () => {
  const tune: Tune = { ...TUNES.sport, times: { ...TUNES.sport.times, turn: 0, calm: 0 } };
  for (const [speed, clip] of [
    [100, "jump"],
    [0, "calm"],
  ] as const) {
    const dance = createDance("sport", BEATS.sport, speed, () => tune);
    for (let at = 0; at < 30 / FRAME; at += 1) {
      assert.equal(dance.step(FRAME, speed).clip, clip);
    }
  }
});

void test("a clip changes only in the common pose, and every drawing exists", () => {
  const speeds = [0, 3, 50, 0.5, 29, 31, 100];
  for (const who of WHO) {
    const { exits } = DANCERS[who];
    const dance = createDance(who, BEATS[who], 0, () => TUNES[who]);
    let last: Shown = { clip: "calm", drawing: 0 };
    for (let at = 0; at < 600 / FRAME; at += 1) {
      const now = dance.step(FRAME, speeds[Math.floor(at / 97) % speeds.length] ?? 0);
      assert.ok(now.drawing >= 0 && now.drawing < (BEATS[who][now.clip] ?? 0) * PER);
      if (now.clip !== last.clip) {
        const every = (exits[last.clip] ?? BEATS[who][last.clip] ?? 1) * PER;
        assert.ok(now.drawing <= 1);
        assert.ok(
          (last.clip === "calm" && last.drawing >= 19) || last.drawing % every >= every - 2,
          `left ${last.clip} at ${last.drawing}`,
        );
      }
      last = now;
    }
  }
});

void test("she answers a fast download within three seconds", () => {
  for (const who of WHO) {
    const dance = createDance(who, BEATS[who], 0, () => TUNES[who]);
    for (let at = 0; at < 5 / FRAME; at += 1) {
      dance.step(FRAME, 0);
    }
    let waited = 0;
    while (dance.step(FRAME, 50).clip === "calm") {
      waited += FRAME;
      assert.ok(waited < 3);
    }
  }
});
