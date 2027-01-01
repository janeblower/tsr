import assert from "node:assert/strict";
import { test } from "node:test";
import { deflateSync } from "node:zlib";
import { isReadable, openEmbedded } from "./embedded.ts";
import type { MediaInfo, Track } from "./media-info.ts";
import { hiding, likest } from "./tracks.ts";

const join = (parts: ReadonlyArray<Buffer>): Buffer => Buffer.concat(parts);
const el = (id: string, ...parts: Array<Buffer>): Buffer => {
  const content = join(parts);
  return join([Buffer.from(id, "hex"), Buffer.from([0x40 | (content.length >> 8), content.length & 0xff]), content]);
};
const num = (value: number): Buffer => Buffer.from(value.toString(16).padStart(6, "0"), "hex");

type Said = { track: number; time: number; text: Buffer; length?: number };

/** A film of nothing but subtitles, with a block of another track before each of them. */
function film(lines: ReadonlyArray<Said>): {
  bytes: Buffer;
  media: MediaInfo;
  reads: Array<number>;
  read: (from: number, to: number) => Promise<Uint8Array>;
} {
  const head = Buffer.alloc(50);
  const clusters: Array<Buffer> = [];
  const points: Array<Buffer> = [];
  let at = 0;
  for (const { track, time, text, length } of lines) {
    const other = el("a3", Buffer.from([0x81, 0, 0, 0x80]), Buffer.alloc(100));
    const block = join([Buffer.from([0x80 | track, 0, 0, 0]), text]);
    const cluster = el("1f43b675", other, length === undefined ? el("a3", block) : el("a0", el("a1", block), el("9b", num(length))));
    points.push(el("bb", el("b3", num(time)), el("b7", el("f7", num(track)), el("f1", num(at)), el("f0", num(other.length)))));
    clusters.push(cluster);
    at += cluster.length;
  }
  const bytes = join([head, ...clusters, el("1c53bb6b", ...points), Buffer.alloc(9000)]);
  const reads: Array<number> = [];
  return {
    bytes,
    reads,
    media: { duration: 100, audio: [], subtitles: [], segment: 50, cues: 50 + at, tick: 0.001 },
    read: (from, to) => {
      reads.push(from);
      return Promise.resolve(new Uint8Array(bytes.subarray(from, to)));
    },
  };
}

const srt: Track = { codec: "SRT", number: 3 };

void test("lines inside a film are read as it comes to them", async () => {
  const { media, read, reads } = film([
    { track: 3, time: 1000, text: Buffer.from("<i>Раз</i> <b>& два"), length: 1500 },
    { track: 4, time: 1500, text: Buffer.from("another"), length: 1000 },
    { track: 3, time: 12_000, text: Buffer.alloc(5000, "x"), length: 2000 },
    { track: 3, time: 60_000, text: Buffer.from("later") },
  ]);
  const lines = await openEmbedded(read, media, srt);
  const first = await lines(0);
  assert.deepEqual(first[0], { start: 1, end: 2.5, text: "<i>Раз</i> &amp; два" });
  assert.equal(first[1]?.text.length, 5000);
  assert.equal(first.length, 2);
  const before = reads.length;
  assert.deepEqual(await lines(1), []);
  assert.equal(reads.length, before);
  assert.deepEqual(await lines(55), [{ start: 60, end: 64, text: "later" }]);
});

void test("lines of ASS lose their fields, packed ones are unpacked", async () => {
  const text = Buffer.from(String.raw`7,0,Default,,0,0,0,,{\i1}Да, конечно\Nи нет`);
  const { media, read } = film([{ track: 3, time: 0, text: deflateSync(text), length: 1000 }]);
  const lines = await openEmbedded(read, media, { codec: "ASS", number: 3, packed: "zlib" });
  assert.deepEqual(await lines(0), [{ start: 0, end: 1, text: "<i>Да, конечно\nи нет</i>" }]);
  const cut = film([{ track: 3, time: 0, text: Buffer.from("ello"), length: 1000 }]);
  const whole = await openEmbedded(cut.read, cut.media, { ...srt, packed: new Uint8Array([72]) });
  assert.equal((await whole(0))[0]?.text, "Hello");
});

void test("what has no index cannot be read", async () => {
  const { media, read } = film([{ track: 4, time: 0, text: Buffer.from("x") }]);
  await assert.rejects(openEmbedded(read, media, srt));
  assert.equal(isReadable({ codec: "PGS" }, media), false);
  assert.equal(isReadable(srt, { ...media, cues: undefined }), false);
  assert.equal(isReadable(srt, media), true);
});

void test("a voice hides the others and is found in the next episode", () => {
  const tracks = [
    { codec: "AAC", name: "Дубляж", language: "rus", channels: 2, at: 10 },
    { codec: "AC-3", name: "Дубляж", language: "rus", channels: 6, at: 20 },
    { codec: "AAC", name: "Original", language: "eng", channels: 2, at: 30 },
  ];
  assert.equal(hiding(tracks, tracks[1]), "&hide=10,30");
  assert.equal(hiding(tracks, undefined), "");
  assert.equal(likest(tracks, { codec: "AC-3", name: "Дубляж", language: "rus" }), tracks[1]);
  assert.equal(likest(tracks, { codec: "DTS", name: "Original", language: "eng" }), tracks[2]);
  assert.equal(likest(tracks, { codec: "AAC", name: "Другая", language: "rus" }), undefined);
});
