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
/** A box of MP4. */
function box(name: string, ...parts: Array<Part>): Buffer {
  const content = join(parts);
  return join([big(content.length + 8, 4), name, content]);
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
const CHAPTER = el("1043a770", el("45b9", el("b6", el("91", big(90e9, 8)), el("80", el("85", "Начало\0")))));

void test("MKV tells its codecs, tracks and chapters", async () => {
  const { info, reads } = await read(join([HEAD, el("18538067", ABOUT, TRACKS, CHAPTER, el("1f43b675", Buffer.alloc(300_000)))]));
  assert.deepEqual(info, {
    duration: 7511,
    video: {
      codec: "HEVC",
      type: 'video/mp4; codecs="hvc1.2.4.L153.90"',
      language: "eng",
      name: undefined,
      width: 3840,
      height: 1600,
      range: "HDR",
    },
    audio: [
      { codec: "AC-3", type: 'audio/mp4; codecs="ac-3"', language: "rus", name: "Дубляж", channels: 6 },
      { codec: "DTS", type: 'audio/mp4; codecs="dtsc"', language: "eng", name: undefined, channels: 6 },
    ],
    subtitles: [{ codec: "PGS", type: undefined, language: undefined, name: undefined }],
    chapters: [{ start: 90, name: "Начало" }],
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

const vision = (profile: number, base: number): Buffer =>
  el(
    "1654ae6b",
    el(
      "ae",
      el("83", [1]),
      el("86", "V_MPEGH/ISO/HEVC"),
      el("63a2", HVCC),
      PICTURE,
      el("41e4", el("41e7", "dvcC"), el("41ed", [1, 0, profile << 1, (6 << 3) | 5, base << 4])),
    ),
  );

void test("Dolby Vision alone needs a decoder of its own", async () => {
  const types = [vision(5, 0), vision(8, 1)].map(async (tracks) => (await read(join([HEAD, el("18538067", ABOUT, tracks)]))).info?.video);
  const [alone, layered] = await Promise.all(types);
  assert.deepEqual([alone?.range, alone?.type], ["Dolby Vision", 'video/mp4; codecs="dvh1.05.06"']);
  assert.deepEqual([layered?.range, layered?.type], ["Dolby Vision", 'video/mp4; codecs="hvc1.2.4.L153.90"']);
});

/** A track of MP4: its number, kind and the entry of its codec. */
const track = (id: number, kind: string, entry: Buffer, ...more: Array<Buffer>): Buffer =>
  box(
    "trak",
    box("tkhd", Buffer.alloc(12), big(id, 4), Buffer.alloc(68)),
    ...more,
    box(
      "mdia",
      box("mdhd", Buffer.alloc(20), big(0x4a_b3, 2), [0, 0]),
      box("hdlr", Buffer.alloc(8), kind, Buffer.alloc(13)),
      box("minf", box("stbl", box("stsd", Buffer.alloc(4), big(1, 4), entry), box("stsz", Buffer.alloc(200_000)))),
    ),
  );
const MOOV = box(
  "moov",
  box("mvhd", Buffer.alloc(12), big(1000, 4), big(7_511_000, 4), Buffer.alloc(80)),
  track(
    1,
    "vide",
    box(
      "avc1",
      Buffer.alloc(24),
      big(1920, 2),
      big(800, 2),
      Buffer.alloc(50),
      box("avcC", [1, 0x64, 0, 0x28, 0xff]),
      box("colr", "nclx", big(1, 2), big(1, 2)),
    ),
    box("tref", box("chap", big(4, 4))),
  ),
  track(
    2,
    "soun",
    box(
      "mp4a",
      Buffer.alloc(16),
      big(2, 2),
      Buffer.alloc(10),
      box("esds", Buffer.from("00000000031900010004114015000000000000000000000005021190", "hex")),
    ),
  ),
  track(3, "soun", box("ac-3", Buffer.alloc(16), big(2, 2), Buffer.alloc(10), box("dac3", [0x10, 0x3d, 0xc0]))),
  track(4, "text", box("text", Buffer.alloc(8))),
  track(5, "sbtl", box("tx3g", Buffer.alloc(8))),
  box("udta", box("chpl", [1, 0, 0, 0, 0, 0, 0, 0, 1], big(90e7, 8), [2], "II")),
);

void test("MP4 tells the same, with its index at either end", async () => {
  const start = box("ftyp", "isom");
  const film = box("mdat", Buffer.alloc(5_000_000));
  for (const file of [join([start, MOOV, film]), join([start, film, MOOV])]) {
    const { info, reads } = await read(file);
    assert.deepEqual(info, {
      duration: 7511,
      video: { codec: "H.264", type: 'video/mp4; codecs="avc1.640028"', language: "rus", name: undefined, width: 1920, height: 800 },
      audio: [
        { codec: "AAC", type: 'audio/mp4; codecs="mp4a.40.2"', language: "rus", name: undefined, channels: 2 },
        { codec: "AC-3", type: 'audio/mp4; codecs="ac-3"', language: "rus", name: undefined, channels: 6 },
      ],
      subtitles: [{ codec: "SRT", type: undefined, language: "rus", name: undefined }],
      chapters: [{ start: 90, name: "II" }],
    });
    // The tables of the film are not read.
    assert.ok(reads.reduce((sum, length) => sum + length, 0) < 500_000, String(reads));
  }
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
    join([box("ftyp"), Buffer.from("000000016d6f6f76ffffffffffffffff", "hex")]),
    join([box("ftyp"), Buffer.alloc(2_400_000, box("trak"))]),
    join([box("ftyp"), big(3, 4), "moov"]),
    join([box("ftyp"), box("moov", track(1, "soun", box("mp4a", Buffer.alloc(28), box("esds", Buffer.alloc(9, 0xff)))))]),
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

void test("a browser that lacks a codec is told of", () => {
  const info: MediaInfo = {
    duration: 1,
    video: { codec: "HEVC", type: "hevc", width: 1, height: 1 },
    audio: [heard("AC-3", "ac3"), heard("AC-3", "ac3")],
    subtitles: [],
    chapters: [],
  };
  const none = { picture: undefined, sound: undefined };
  assert.deepEqual(
    missing(info, (type) => type === "hevc"),
    { ...none, sound: "AC-3" },
  );
  assert.deepEqual(
    missing(info, (type) => type === "ac3"),
    { ...none, picture: "HEVC" },
  );
  // Another track can be heard, or nobody knows.
  assert.deepEqual(
    missing({ ...info, audio: [...info.audio, heard("AAC", "aac")] }, (type) => type !== "ac3"),
    none,
  );
  const odd = { ...info, audio: [heard("QCELP")] };
  assert.deepEqual(
    missing(odd, (type) => type === "hevc"),
    none,
  );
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
