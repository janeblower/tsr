import assert from "node:assert/strict";
import { test } from "node:test";
import { isHalfInS3 } from "./torrent.ts";
import type { Torrent } from "./types.ts";

const torrent = (change: Partial<Torrent>): Torrent => ({
  title: "",
  category: "",
  poster: "",
  timestamp: 0,
  hash: "",
  stat: 3,
  torrent_size: 100,
  ...change,
});

void test("only what is not whole in S3 would be left there unseen", () => {
  const half = [
    torrent({ storage: "s3", stored_size: 40 }),
    torrent({ storage: "s3", stored_size: 100 }),
    torrent({ storage: "s3" }),
    torrent({ storage: "folder", stored_size: 40 }),
    torrent({}),
  ].map(isHalfInS3);
  assert.deepEqual(half, [true, false, false, false, false]);
});
