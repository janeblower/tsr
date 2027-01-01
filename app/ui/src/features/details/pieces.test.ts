import assert from "node:assert/strict";
import { test } from "node:test";
import type { Cache } from "../../shared/types.ts";
import { firstShown, grid } from "./pieces.ts";

const cache = (readers: Array<number>, held: Array<number> = [], count = 1000): Cache => ({
  PiecesCount: count,
  Readers: readers.map((at) => ({ Start: at, End: at + 20, Reader: at })),
  Pieces: Object.fromEntries(held.map((id) => [id, { Id: id, Completed: true }])),
});

void test("the map follows the viewer who came last, by rows and not at every step", () => {
  let first: number | undefined;
  const seen = [0, 9, 29, 30, 49, 50, 500, 495, 480, 470].map((at) => (first = firstShown(cache([700, at]), 10, 4, first)));
  assert.deepEqual(seen, [0, 0, 0, 20, 20, 40, 490, 490, 470, 470]);
});

void test("with no viewer the map stays, or shows the buffer, or the start", () => {
  assert.equal(firstShown(cache([], [5]), 10, 4, 490), 490);
  assert.equal(firstShown(cache([], [0, 1, 312, 325, 333, 999]), 10, 4), 310);
  assert.equal(firstShown(cache([]), 10, 4), 0);
});

void test("the map keeps within the torrent", () => {
  assert.equal(firstShown(cache([999]), 10, 4), 960);
  assert.equal(firstShown(cache([], [], 995), 10, 4, 990), 960);
  assert.equal(firstShown(cache([20], [], 25), 10, 4), 0);
  // Turned on its side, a phone has other rows.
  assert.equal(firstShown(cache([505]), 30, 4, 490), 480);
});

void test("the map holds every piece and stays low", () => {
  for (const [width, pieces] of [
    [1300, 1],
    [1300, 3000],
    [330, 200_000],
  ] as const) {
    const { cell, columns, rows, share } = grid(width, pieces, 240);
    assert.ok(columns * rows * share >= pieces && rows * cell <= 240 && columns * cell <= width, `${width} ${pieces}`);
  }
});
