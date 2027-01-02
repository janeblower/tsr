import assert from "node:assert/strict";
import { test } from "node:test";
import { parse, STATS, statsOf, torrentHref, TORRENTS, wayOut } from "./nav.ts";

const HASH = "0123456789abcdef0123456789abcdef01234567";

void test("the pages of statistics have addresses of their own", () => {
  assert.deepEqual(parse("#/stats"), { page: "stats", tab: "overview", hash: undefined });
  assert.deepEqual(parse("#/stats/peers"), { page: "stats", tab: "peers", hash: undefined });
  assert.deepEqual(parse(`#/stats/torrents/${HASH.toUpperCase()}`), { page: "stats", tab: "torrents", hash: HASH });
  assert.deepEqual(parse("#/stats/nonsense"), { page: "stats", tab: "overview", hash: undefined });
  assert.deepEqual(parse("#/statsx"), { page: "torrents" });
});

const out = (now: string, before?: string): string | undefined => wayOut(parse(now), before === undefined ? undefined : parse(before));

void test("closing a page leads to what it was opened from", () => {
  assert.equal(out(STATS, torrentHref(HASH)), torrentHref(HASH));
  assert.equal(out(`${STATS}/peers`, torrentHref(HASH)), torrentHref(HASH));
  assert.equal(out(statsOf(HASH), TORRENTS), TORRENTS);
  // Opened by a link.
  assert.equal(out(STATS), TORRENTS);
  assert.equal(out(statsOf(HASH)), torrentHref(HASH));
  assert.equal(out(torrentHref(HASH)), TORRENTS);
  assert.equal(out(TORRENTS), undefined);
});
