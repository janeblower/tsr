import assert from "node:assert/strict";
import { test } from "node:test";
import { hashOf, read, write } from "./transfer.ts";

const HASH = "0123456789abcdef0123456789abcdef01234567";
const OTHER = "f".repeat(40);
const BLANK = { title: "", category: "", poster: "", timestamp: undefined, viewed: [] };

void test("what is written is read again", () => {
  const torrent = { hash: HASH, title: "Кино & 1", category: "movie", poster: "http://p/1", timestamp: 7, stat: 5 } as const;
  const viewed = [
    { hash: HASH, file_index: 1, timecode: 0 },
    { hash: OTHER, file_index: 1, timecode: 9 },
    { hash: HASH, file_index: 12, timecode: 754.25 },
  ];
  const text = write([torrent, { ...torrent, hash: OTHER, title: "" }], viewed.slice(0, 1).concat(viewed[2] ?? []));
  const { hash, title, category, poster, timestamp } = torrent;
  const link = `magnet:?xt=urn:btih:${HASH}&dn=%D0%9A%D0%B8%D0%BD%D0%BE%20%26%201`;
  assert.deepEqual(read(text), {
    items: [
      {
        link,
        hash,
        title,
        category,
        poster,
        timestamp,
        viewed: [
          [1, 0],
          [12, 754.25],
        ],
      },
      { link: `magnet:?xt=urn:btih:${OTHER}&dn=${OTHER}`, hash: OTHER, title: "", category, poster, timestamp, viewed: [] },
    ],
    bad: 0,
  });
});

void test("the export of lampac-nextgen is read", () => {
  const rows = [
    { hash: HASH.toUpperCase(), title: "", name: "Show", category: "tv", torrs_hash: "mxVr89", torrent_size: 5, timestamp: 1_700_000_002 },
    { hash: "f".repeat(64), title: "v2" },
    { hash: OTHER, title: 5, timestamp: "1", viewed: { a: 1, 0: 1, 3: "x", 4: -1 } },
    { hash: HASH, title: "again" },
    null,
  ];
  assert.deepEqual(read(JSON.stringify(rows)), {
    items: [
      { ...BLANK, link: HASH.toUpperCase(), hash: HASH, title: "Show", category: "tv", timestamp: 1_700_000_002 },
      { ...BLANK, link: OTHER, hash: OTHER },
    ],
    bad: 2,
  });
});

void test("links are read line by line, whatever is beside them", () => {
  const text = `\uFEFF# films\r\n\r\nA film: magnet:?xt=urn:btih:${HASH}&dn=a b\r\n${HASH}\r\n<a href="magnet:?xt=urn:btih:${OTHER}">\nhttps://host/a.torrent\nnothing\n`;
  assert.deepEqual(read(text), {
    items: [
      { ...BLANK, link: `magnet:?xt=urn:btih:${HASH}&dn=a b`, hash: HASH },
      { ...BLANK, link: `magnet:?xt=urn:btih:${OTHER}`, hash: OTHER },
      { ...BLANK, link: "https://host/a.torrent", hash: undefined },
    ],
    bad: 1,
  });
  assert.equal(read("1".repeat(40)).items.length, 1);
  assert.deepEqual(read(""), { items: [], bad: 0 });
});

void test("a hash is known in either of its forms", () => {
  const wanted = "ffffffffffffffffffffffffffffffffffffffff";
  assert.equal(hashOf("7".repeat(32)), wanted);
  assert.equal(hashOf(`magnet:?dn=a&xt=urn%3Abtih%3A${"7".repeat(32)}&tr=b`), wanted);
  assert.equal(hashOf("AERUKZ4JVPG66AJDIVTYTK6N54ASGRLH"), HASH);
  assert.equal(hashOf("https://host/a"), undefined);
});
