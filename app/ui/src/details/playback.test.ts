import assert from "node:assert/strict";
import { test } from "node:test";
import type { Command } from "./playback.ts";
import { commandOf, loadedTo, nearEnd, otherSpeed } from "./playback.ts";

const press = (key: string, code = "", shiftKey = false): Command | undefined => commandOf({ key, code, shiftKey });

void test("keys mean the same with any alphabet", () => {
  assert.deepEqual([press("k", "KeyK"), press("K", "KeyK", true), press("л", "KeyK"), press(" ", "Space")], Array(4).fill("toggle"));
  assert.deepEqual([press(">", "Period", true), press("Ю", "Period", true), press("ю", "Period")], ["faster", "faster", undefined]);
  assert.deepEqual([press("7"), press("0"), press("MediaPause"), press("Tab")], [7, 0, "pause", undefined]);
  // Where the letters are elsewhere, what is written on the key counts.
  assert.equal(press("j", "KeyC"), "back");
});

void test("only what is loaded without a gap counts", () => {
  const parts = [
    [0, 10],
    [20, 30],
  ] as const;
  const ranges = { length: 2, start: (at: number) => parts[at]?.[0] ?? 0, end: (at: number) => parts[at]?.[1] ?? 0 };
  assert.deepEqual(
    [5, 10, 15, 19.8, 25].map((time) => loadedTo(ranges, time)),
    [10, 10, 15, 30, 30],
  );
});

void test("the next is offered at the end, and speeds have ends", () => {
  assert.deepEqual(
    [nearEnd(2559, 2600), nearEnd(2561, 2600), nearEnd(90, 100), nearEnd(96, 100), nearEnd(0, 0)],
    [false, true, false, true, false],
  );
  assert.deepEqual([otherSpeed(1, 1), otherSpeed(2, 1), otherSpeed(0.5, -1)], [1.25, 2, 0.5]);
});
