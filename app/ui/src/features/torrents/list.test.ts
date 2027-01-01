import assert from "node:assert/strict";
import { test } from "node:test";
import type { Torrent } from "../../shared/types.ts";
import type { Filter } from "./list.ts";
import { byTorrent, isLink, lost, pick, readLinks } from "./list.ts";

const torrent = (hash: string, title: string, category: string, timestamp: number, size?: number): Torrent => ({
  hash,
  title,
  category,
  timestamp,
  torrent_size: size,
  poster: "",
  stat: 5,
});

void test("the list is searched, filtered and sorted", () => {
  const all = [
    torrent("b", "Show 10", "tv", 5, 30),
    torrent("a", "Show 2", "tv", 5),
    torrent("c", "A film", "movie", 9, 20),
    torrent("d", "Other", "", 1, 40),
  ];
  const started = byTorrent([
    { hash: "a", file_index: 1, timecode: 90 },
    { hash: "a", file_index: 2, timecode: 0 },
    { hash: "d", file_index: 1, timecode: 90 },
  ]);
  const hashes = (filter: Partial<Filter>): string =>
    pick(all, { search: "", category: undefined, sort: "added", started, ...filter })
      .map((found) => found.hash)
      .join("");
  assert.equal(hashes({}), "cabd");
  assert.equal(hashes({ sort: "started" }), "dacb");
  assert.equal(hashes({ sort: "name" }), "cdab");
  assert.equal(hashes({ sort: "size" }), "dbca");
  assert.equal(hashes({ category: "tv" }), "ab");
  assert.equal(hashes({ category: "" }), "d");
  assert.equal(hashes({ search: " 10 SHOW " }), "b");
  assert.equal(hashes({ state: "unwatched" }), "cb");
  // All are closed and have no poster.
  assert.equal(hashes({ state: "active" }), "");
  assert.equal(hashes({ state: "noPoster" }), "cabd");
});

void test("links are read line by line", () => {
  const hash = "0123456789abcdef0123456789ABCDEF01234567";
  assert.deepEqual(readLinks(` ${hash}\r\n\n${hash}\nmagnet:?xt=1&dn=a b\n`), [hash, "magnet:?xt=1&dn=a b"]);
  const magnet = `magnet:?dn=a&xt=urn:btih:${hash}`;
  for (const good of [hash, magnet, `${magnet}&tr=b`, magnet.replace(/:/g, "%3A").replace("%3A", ":"), "HTTP://host/a", "a2".repeat(16)]) {
    assert.ok(isLink(good), good);
  }
  for (const bad of ["film", hash.slice(1), "ftp://host/a", "magnet:", "magnet:?dn=a", magnet.slice(0, -1), `${magnet}0`]) {
    assert.ok(!isLink(bad), bad);
  }
});

void test("a torrent that is gone without its files is noticed, once closed or deleted here it is not", () => {
  const asking = (hash: string): Torrent => ({ ...torrent(hash, hash, "", 1), stat: 1 });
  const before = [asking("a"), asking("b"), asking("c"), torrent("d", "", "", 1)];
  assert.deepEqual(lost(before, [asking("a")], new Set(["b"])), [asking("c")]);
});
