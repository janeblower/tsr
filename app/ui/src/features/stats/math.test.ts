import assert from "node:assert/strict";
import { test } from "node:test";
import { area, line, SAMPLES, slices } from "./math.ts";

void test("a chart ends at the right edge and keeps its scale while it fills", () => {
  assert.equal(line([0, 10], 10), `M${SAMPLES - 2} 100.00L${SAMPLES - 1} 4.00`);
  assert.equal(area([10], 10), `M${SAMPLES - 1} 4.00V100H${SAMPLES - 1}Z`);
});

void test("nothing to draw is not a division by zero", () => {
  assert.equal(area([], 0), "");
  assert.equal(line([0], 0), `M${SAMPLES - 1} 100.00`);
});

void test("a ring names the three largest and keeps their colours by name", () => {
  const ring = slices({ d: 1, c: 5, b: 3, a: 1, none: 0 }, "rest");
  assert.deepEqual(
    ring.map((slice) => [slice.name, slice.value, slice.other]),
    [
      ["a", 1, false],
      ["b", 3, false],
      ["c", 5, false],
      ["rest", 1, true],
    ],
  );
  assert.equal(
    ring.reduce((sum, slice) => sum + slice.share, 0),
    100,
  );
  assert.equal(ring[2]?.from, 40);
  assert.deepEqual(slices({}, "rest"), []);
});
