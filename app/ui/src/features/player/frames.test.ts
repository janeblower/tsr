import assert from "node:assert/strict";
import { test } from "node:test";
import { clustersOf, Follower, framesOf, HOP, Samples } from "./frames.ts";
import type { AudioTrack } from "./media-info.ts";
import { likest } from "./tracks.ts";

const big = (value: number, length: number): Buffer => {
  const bytes = Buffer.alloc(length);
  bytes.writeUIntBE(value, Math.max(0, length - 6), Math.min(length, 6));
  return bytes;
};
const frame = (time: Buffer, data: string): Buffer => Buffer.concat([time, big(data.length, 4), Buffer.from(data)]);

const data = (text: string): Uint8Array => new Uint8Array(Buffer.from(text));
const plain = (bytes: Array<Buffer>): ReturnType<typeof framesOf> => framesOf(new Uint8Array(Buffer.concat(bytes)), 0.001);

void test("an answer of the server is told apart", () => {
  const first = [frame(big(1500, 8), "one"), frame(Buffer.alloc(8, 0xff), "two")];
  const frames = [
    { time: 1.5, data: data("one") },
    { time: undefined, data: data("two") },
  ];
  assert.deepEqual(plain(first), { frames });
  const end = Buffer.concat([big(77_000_000_000, 8), Buffer.alloc(4), big(1400, 8), big(1520, 8)]);
  assert.deepEqual(plain([...first, end]), { frames, next: { at: 77_000_000_000, cluster: 1400 }, reached: 1.52 });
  assert.deepEqual(plain([]), { frames: [] });
});

const el = (id: string, ...parts: Array<Buffer>): Buffer => {
  const content = Buffer.concat(parts);
  return Buffer.concat([Buffer.from(id, "hex"), Buffer.from([0x80 | content.length]), content]);
};

void test("the index leads to the clusters", () => {
  const point = (time: number, at: number): Buffer => el("bb", el("b3", big(time, 4)), el("b7", el("f7", big(1, 1)), el("f1", big(at, 4))));
  const index = Buffer.concat([point(8000, 900), el("bb", el("b3", big(1, 1))), point(0, 100)]);
  assert.deepEqual(clustersOf(new Uint8Array(index), { duration: 9, audio: [], subtitles: [], segment: 40, tick: 0.001 }), [
    { time: 0, at: 140 },
    { time: 8, at: 940 },
  ]);
});

const RATE = 48_000;
const LONG = RATE * 4;
const tone = (at: number): number => Math.sin((at * 440 * 2 * Math.PI) / RATE);
function film(): Samples {
  const samples = new Samples(RATE);
  for (let from = 0; from < LONG; from += 1536) {
    // As a file has it: in whole milliseconds.
    const time = Math.round((from / RATE) * 1000) / 1000;
    samples.add(
      from % 4608 === 0 ? time : undefined,
      Float32Array.from({ length: 3072 }, (_, at) => tone(from + (at >> 1))),
    );
  }
  return samples;
}

void test("samples follow one another though times are rounded", () => {
  const samples = film();
  const [left, right] = samples.read(-10, RATE);
  assert.deepEqual(
    [...left.subarray(0, 10)],
    Array.from({ length: 10 }, () => 0),
  );
  assert.ok(left.every((value, at) => at < 10 || Math.abs(value - tone(at - 10)) < 1e-6));
  assert.deepEqual(left, right);
  // A gap in the film is silent.
  samples.add(5, new Float32Array(200).fill(1));
  assert.deepEqual(samples.read(5 * RATE - 1, 2)[0], Float32Array.from([0, 1]));
  samples.forget(5 * RATE);
  assert.deepEqual([samples.start, samples.end], [5 * RATE, 5 * RATE + 100]);
  assert.ok(samples.has(5 * RATE, 100) && !samples.has(5 * RATE, 101) && !samples.has(5 * RATE - 1, 1));
});

/** What is heard of the film when the picture is at `place(n)` for the n-th piece. */
function heard(pieces: number, place: (piece: number) => number): Float32Array {
  const samples = film();
  const follower = new Follower();
  const out = new Float32Array(pieces * HOP);
  for (let piece = 0; piece < pieces; piece += 1) {
    out.set(follower.piece(samples, Math.round(place(piece)))[0], piece * HOP);
  }
  return out;
}
/** The highest step from sample to sample; that of the tone is 0.058. */
const roughest = (wave: Float32Array): number =>
  wave.reduce((most, value, at) => Math.max(most, at === 0 ? 0 : Math.abs(value - (wave[at - 1] ?? 0))), 0);
const crossings = (wave: Float32Array): number => wave.reduce((sum, value, at) => sum + (value >= 0 && (wave[at - 1] ?? 0) < 0 ? 1 : 0), 0);

void test("the sound goes on untouched while it is near the picture", () => {
  const wave = heard(100, (piece) => RATE + piece * HOP + (piece % 3) * 100);
  assert.ok(wave.every((value, at) => at < HOP || Math.abs(value - tone(RATE + at)) < 1e-6));
});

void test("the sound keeps to the picture without a click, and at any speed without another pitch", () => {
  for (const speed of [0.5, 0.99, 1.002, 1.25, 2]) {
    const pieces = Math.floor(LONG / 2 / HOP / Math.max(speed, 1));
    const wave = heard(pieces, (piece) => RATE + piece * HOP * speed);
    assert.ok(roughest(wave) < 0.075, `${speed}: ${roughest(wave)}`);
    const pitch = crossings(wave.subarray(HOP)) / ((wave.length - HOP) / RATE);
    assert.ok(Math.abs(pitch - 440) < 8, `${speed}: ${pitch}`);
  }
});

const track = (codec: string, at: number, name = "Дубляж"): AudioTrack => ({ codec, at, name, language: "rus", channels: 6 });

void test("a voice stays the same in another codec", () => {
  const next = [track("Opus", 1, "Original"), track("AAC", 2)];
  assert.equal(likest(next, track("AC-3", 9)), next[1]);
  assert.equal(likest([track("E-AC-3", 3), ...next], next[1])?.codec, "AAC");
});
