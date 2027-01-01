import assert from "node:assert/strict";
import { test } from "node:test";
import { placeOf, readMib, readSeconds } from "./scale.ts";

void test("a time is read however it is typed", () => {
  assert.deepEqual(["45", "45 с", " 90s", "0"].map(readSeconds), [45, 45, 90, 0]);
  assert.deepEqual(["1:30", "2 мин", "2m", "1,5 мин", "1 min 30 s", "5 мин 20 с"].map(readSeconds), [90, 120, 120, 90, 90, 320]);
  assert.deepEqual(["", "мин", "-"].map(readSeconds), [null, null, null]);
});

void test("a size is read in megabytes and gigabytes", () => {
  assert.deepEqual(["384", "384 МБ", "1.5 GB", "2 г", ""].map(readMib), [384, 384, 1536, 2048, null]);
});

void test("a size of its own has the place of its nearest neighbour", () => {
  const all = [0, 5, 10, 60];
  assert.deepEqual(
    [0, 6, 20, 5000].map((size) => placeOf(size, all)),
    [0, 1, 2, 3],
  );
});
