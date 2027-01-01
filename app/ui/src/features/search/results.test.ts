import assert from "node:assert/strict";
import { test } from "node:test";
import type { Result } from "../../shared/types.ts";
import { merge } from "./results.ts";

const of = (link: string, seeders: number | null): Result => ({ title: link, link, bytes: 0, seeders, peers: null, indexer: "" });

void test("each torrent is there once, the best seeded first", () => {
  const all = merge([of("found:a", 1), of("found:b", null)], [of("found:c", 9), of("found:a", 2)]);
  assert.deepEqual(
    all.map((result) => result.link),
    ["found:c", "found:a", "found:b"],
  );
});
