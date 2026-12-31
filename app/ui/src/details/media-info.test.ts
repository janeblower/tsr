import assert from "node:assert/strict";
import { test } from "node:test";
import type { MediaInfo } from "./media-info.ts";
import { isKnown, missing, readMedia, resolution } from "./media-info.ts";

type Part = string | Array<number> | Buffer;
const join = (parts: ReadonlyArray<Part>): Buffer =>
  Buffer.concat(parts.map((part) => (typeof part === "string" ? Buffer.from(part) : Buffer.from(part))));

function big(value: number, length: number): Buffer {
  const bytes = Buffer.alloc(length);
  bytes.writeUIntBE(value, Math.max(0, length - 6), Math.min(length, 6));
  return bytes;
}

/** An element of MKV; its size takes 8 bytes, as some programs write it. */
function el(id: string, ...parts: Array<Part>): Buffer {
  const content = join(parts);
  return join([Buffer.from(id, "hex"), [1], big(content.length, 7), content]);
}
async function read(file: Buffer, size = file.length): Promise<{ info?: MediaInfo; reads: Array<number> }> {
  const reads: Array<number> = [];
  const info = await readMedia((from, to) => {
    reads.push(to - from);
    return Promise.resolve(new Uint8Array(join([file.subarray(from, to), Buffer.alloc(Math.max(0, to - Math.max(from, file.length)))])));
  }, size);
  return { info, reads };
}

const HEAD = el("1a45dfa3", el("4282", "matroska"));
const HVCC = Buffer.from("010220000000900000000000990000", "hex");
const duration = Buffer.alloc(8);
duration.writeDoubleBE(7_511_000);
const ABOUT = el("1549a966", el("2ad7b1", big(1_000_000, 3)), el("4489", duration));
const PICTURE = el("e0", el("b0", big(3840, 2)), el("ba", big(1600, 2)), el("55b0", el("55ba", [16])));
const sound = (codec: string, ...parts: Array<Part>): Buffer => el("ae", el("83", [2]), el("86", codec), el("e1", el("9f", [6])), ...parts);
const TRACKS = el(
  "1654ae6b",
  el("ae", el("83", [1]), el("86", "V_MPEGH/ISO/HEVC"), el("63a2", HVCC), PICTURE),
  sound("A_AC3", el("22b59c", "rus"), el("536e", "Дубляж")),
  sound("A_DTS"),
  el("ae", el("83", [17]), el("86", "S_HDMV/PGS"), el("22b59c", "und")),
);

void test("MKV tells its codecs and tracks", async () => {
  const film = join([HEAD, el("18538067", ABOUT, TRACKS, el("1f43b675", Buffer.alloc(300_000)))]);
  const { info, reads } = await read(film);
  // A type of 2 is a sound; its place is what is hidden from a player.
  const [first, second] = info?.audio ?? [];
  assert.deepEqual([film[first?.at ?? 0], film[second?.at ?? 0]], [2, 2]);
  assert.ok((first?.at ?? 0) < (second?.at ?? 0));
  assert.deepEqual(info, {
    segment: film.indexOf(ABOUT),
    tick: 0.001,
    duration: 7511,
    video: {
      codec: "HEVC",
      type: 'video/mp4; codecs="hvc1.1.6.L120.90"',
      language: "eng",
      name: undefined,
      number: 0,
      width: 3840,
      height: 1600,
      range: "HDR",
    },
    audio: [
      {
        codec: "AC-3",
        type: 'audio/mp4; codecs="ac-3"',
        language: "rus",
        name: "Дубляж",
        number: 0,
        channels: 6,
        at: first?.at,
        packed: undefined,
      },
      {
        codec: "DTS",
        type: 'audio/mp4; codecs="dtsc"',
        language: "eng",
        name: undefined,
        number: 0,
        channels: 6,
        at: second?.at,
        packed: undefined,
      },
    ],
    subtitles: [{ codec: "PGS", type: undefined, language: undefined, name: undefined, number: 0, packed: undefined }],
  });
  assert.deepEqual(reads, [65_536]);
});

void test("tracks at the end are found by the index at the head", async () => {
  const seek = (at: number): Buffer => el("114d9b74", el("4dbb", el("53ab", Buffer.from("1654ae6b", "hex")), el("53ac", big(at, 8))));
  const film = el("1f43b675", Buffer.alloc(3_000_000));
  const place = seek(0).length + ABOUT.length + film.length;
  const { info, reads } = await read(join([HEAD, el("18538067", seek(place), ABOUT, film, TRACKS)]));
  assert.equal(info?.audio.length, 2);
  assert.equal(reads.length, 2);
});

const VISION = el(
  "1654ae6b",
  el("ae", el("83", [1]), el("86", "V_MPEGH/ISO/HEVC"), PICTURE, el("41e4", el("41e7", "dvcC"), el("41ed", [1, 0, 10, 53, 0]))),
);

void test("Dolby Vision is told from HDR", async () => {
  assert.equal((await read(join([HEAD, el("18538067", ABOUT, VISION)]))).info?.video?.range, "Dolby Vision");
});

void test("a hostile file ends the reading soon", async () => {
  const huge = 2 ** 50;
  const files = [
    Buffer.alloc(0),
    Buffer.from("just a text, and not a film at all"),
    // Sizes past the end, sizes of nothing, and more tiny parts than anyone needs.
    join([HEAD, Buffer.from("18538067", "hex"), [1], Buffer.alloc(7, 0xff), Buffer.from("1654ae6b", "hex"), [1], Buffer.alloc(7, 0xfe)]),
    join([HEAD, el("18538067", Buffer.alloc(600_000, Buffer.from("ec80", "hex")))]),
    join([HEAD, el("18538067", TRACKS, el("1549a966"), ...Array.from({ length: 9 }, () => TRACKS))]),
  ];
  const began = Date.now();
  for (const file of files) {
    for (const size of [file.length, huge]) {
      const { reads } = await read(file, size);
      assert.ok(reads.length <= 32 && reads.reduce((sum, length) => sum + length, 0) <= 2 << 20, String(reads));
    }
  }
  assert.ok(Date.now() - began < 5000);
  const many = el("1654ae6b", ...Array.from({ length: 2000 }, () => sound("A_AAC")));
  assert.equal((await read(join([HEAD, el("18538067", ABOUT, many)]))).info?.audio.length, 100);
});

const heard = (codec: string, type?: string): MediaInfo["audio"][number] => ({ codec, type, channels: 2 });

const lacks =
  (...played: Array<string>) =>
  ({ type }: { type?: string }): boolean =>
    type !== undefined && !played.includes(type);

void test("a browser that lacks a codec is told of", () => {
  const info: MediaInfo = {
    duration: 1,
    video: { codec: "HEVC", type: "hevc", width: 1, height: 1 },
    audio: [heard("AC-3", "ac3"), heard("AC-3", "ac3")],
    subtitles: [],
  };
  const none = { picture: undefined, sound: undefined };
  assert.deepEqual(missing(info, lacks("hevc")), { ...none, sound: "AC-3" });
  assert.deepEqual(missing(info, lacks("ac3")), { ...none, picture: "HEVC" });
  // Another track can be heard, or nobody knows.
  assert.deepEqual(missing({ ...info, audio: [...info.audio, heard("AAC", "aac")] }, lacks("hevc", "aac")), none);
  const odd = { ...info, audio: [heard("QCELP")] };
  assert.deepEqual(missing(odd, lacks("hevc")), none);
  assert.deepEqual([isKnown(info), isKnown(odd)], [true, false]);
});

void test("a size has the name people know", () => {
  const sizes = [
    [3840, 1600],
    [1920, 800],
    [1440, 1080],
    [1080, 1920],
    [1280, 536],
    [720, 576],
    [0, 0],
  ] as const;
  assert.deepEqual(
    sizes.map(([width, height]) => resolution({ width, height })),
    ["4K", "1080p", "1080p", "1080p", "720p", "720×576", ""],
  );
});
