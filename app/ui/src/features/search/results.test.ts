import assert from "node:assert/strict";
import { test } from "node:test";
import type { Item } from "./results.ts";
import { merge, toResult } from "./results.ts";

const HASH = "08ada5a7a6183aae1e09d831df6748d566095a10";
const item: Item = { title: "Sintel 1080p", link: "", size: "", url: "", length: "", indexer: "a", attrs: {} };

void test("a magnet goes before a torrent file, and a file before a bare hash", () => {
  const url = "http://jackett/dl?apikey=1";
  const magnet = `magnet:?xt=urn:btih:${HASH}&tr=x`;
  assert.equal(toResult({ ...item, url, attrs: { magneturl: magnet } })?.link, magnet);
  assert.equal(toResult({ ...item, url, attrs: { infohash: HASH } })?.link, url);
  assert.equal(toResult({ ...item, attrs: { infohash: HASH } })?.link, `magnet:?xt=urn:btih:${HASH}&dn=Sintel%201080p`);
});

void test("what cannot be added is left out", () => {
  assert.equal(toResult(item), undefined);
  assert.equal(toResult({ ...item, link: "javascript:alert(1)", attrs: { infohash: "12" } }), undefined);
});

void test("sizes and counts are read", () => {
  const result = toResult({ ...item, link: "https://a/b", length: "2048", attrs: { seeders: "5", peers: "7", leechers: "x" } });
  assert.deepEqual([result?.bytes, result?.seeders, result?.peers], [2048, 5, 7]);
});

function of(link: string, seeders: string): NonNullable<ReturnType<typeof toResult>> {
  const result = toResult({ ...item, link, attrs: { seeders } });
  assert.ok(result);
  return result;
}

void test("each torrent is there once, the best seeded first", () => {
  const all = merge([of("http://a", "1"), of("http://b", "")], [of("http://c", "9"), of("http://a", "2")]);
  assert.deepEqual(
    all.map((result) => result.link),
    ["http://c", "http://a", "http://b"],
  );
});
