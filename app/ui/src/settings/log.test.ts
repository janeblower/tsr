import assert from "node:assert/strict";
import { test } from "node:test";
import { shown } from "./log.ts";

void test("the log goes from its end, in local time and without keys", () => {
  const log = `2026-12-31T08:00:00Z info  serves http://0.0.0.0:8090
2026-12-31T08:00:01Z warn  tracker a.example: no such key
0123456789abcdef0123456789abcdef
`;
  const time = new Intl.DateTimeFormat("en", { timeStyle: "medium", hourCycle: "h23", timeZone: "Europe/Moscow" });
  assert.equal(shown(log, time), "11:00:01 warn  tracker a.example: no such key\n01234567…\n11:00:00 info  serves http://0.0.0.0:8090");
  assert.equal(shown("", time), "");
});
