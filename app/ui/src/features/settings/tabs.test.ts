import assert from "node:assert/strict";
import { test } from "node:test";
import { TABS } from "./tabs.ts";

const keysOf = (name: string): ReadonlyArray<string> => TABS.find((tab) => tab.name === name)?.keys ?? [];

void test("every setting is in one section", () => {
  const all = TABS.flatMap(({ keys }) => keys);
  assert.equal(new Set(all).size, all.length);
});

void test("what is found on other sites is set under the search, not the server", () => {
  assert.deepEqual(keysOf("search"), ["torznab_urls", "torznab_key", "tmdb_key", "tmdb_url", "tmdb_image_url"]);
  assert.deepEqual(keysOf("server"), ["log"]);
});
