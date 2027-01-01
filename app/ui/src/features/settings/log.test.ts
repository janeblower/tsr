import assert from "node:assert/strict";
import { test } from "node:test";
import { linesOf, pick, shown } from "./log.ts";

const LINES = linesOf(`2026-12-31T08:00:00Z info  serves http://0.0.0.0:8090
2026-12-31T08:00:01Z warn  tracker 0123abcd http://a.example/…: no such key
2026-12-31T08:00:02Z debug peer 0123abcd 8.8.8.8:1: Chokes us, an error
2026-12-31T08:00:03Z error storage 0123abcd: the disk is full
`);

void test("the log goes from its end, in local time", () => {
  const time = new Intl.DateTimeFormat("en", { timeStyle: "medium", hourCycle: "h23", timeZone: "Europe/Moscow" });
  assert.equal(
    shown(LINES.slice(0, 2), time),
    "11:00:01 warn  tracker 0123abcd http://a.example/…: no such key\n11:00:00 info  serves http://0.0.0.0:8090",
  );
  assert.equal(shown([], time), "");
});

const found = (...by: [Parameters<typeof pick>[1], string]): Array<number> => pick(LINES, ...by).map((line) => LINES.indexOf(line));

void test("lines are found by level and text", () => {
  assert.deepEqual(found("debug", ""), [0, 1, 2, 3]);
  assert.deepEqual(found("info", ""), [0, 1, 3]);
  assert.deepEqual(found("warn", ""), [1, 3]);
  assert.deepEqual(found("error", ""), [3]);
  assert.deepEqual(found("debug", " 0123ABCD "), [1, 2, 3]);
  assert.deepEqual(found("info", "chokes"), []);
});
