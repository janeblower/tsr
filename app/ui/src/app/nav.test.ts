import assert from "node:assert/strict";
import { test } from "node:test";
import { parse } from "./nav.ts";

const HASH = "0123456789abcdef0123456789abcdef01234567";

void test("the pages of statistics have addresses of their own", () => {
  assert.deepEqual(parse("#/stats"), { page: "stats", tab: "overview", hash: undefined });
  assert.deepEqual(parse("#/stats/peers"), { page: "stats", tab: "peers", hash: undefined });
  assert.deepEqual(parse(`#/stats/torrents/${HASH.toUpperCase()}`), { page: "stats", tab: "torrents", hash: HASH });
  assert.deepEqual(parse("#/stats/nonsense"), { page: "stats", tab: "overview", hash: undefined });
  assert.deepEqual(parse("#/statsx"), { page: "torrents" });
});
