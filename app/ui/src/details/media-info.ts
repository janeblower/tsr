/** Tells what is inside MKV, WebM, MP4 and MOV from a few small parts of a file. */

export type Track = {
  codec: string;
  /** What to ask `canPlayType`; none if there is no telling. */
  type?: string;
  /** As the file has it: `ru`, `rus`, `pt-BR`. */
  language?: string;
  name?: string;
};
export type VideoTrack = Track & { width: number; height: number; range?: "HDR" | "Dolby Vision" };
export type AudioTrack = Track & { channels: number };
/** `start` is in seconds. */
export type Chapter = { start: number; name: string };

export type MediaInfo = {
  /** Seconds; 0 when the file does not say. */
  duration: number;
  video?: VideoTrack;
  audio: Array<AudioTrack>;
  subtitles: Array<Track>;
  /** Those at the head of the file. */
  chapters: Array<Chapter>;
};

/** Gives the bytes of a file from one place to before another. */
export type Read = (from: number, to: number) => Promise<Uint8Array>;
/** Gives fewer bytes than asked for at the end, or when enough was read. */
type Load = (at: number, length: number) => Promise<Uint8Array>;

const LIMIT = 2 << 20;
const CHUNK = 64 << 10;
/** The most that is read of one part, and how far the head of a file reaches. */
const PART = 512 << 10;
const HEAD = 1 << 20;
const MOST_TRACKS = 100;
const MOST_CHAPTERS = 500;
const NOTHING = new Uint8Array();

function loader(read: Read, size: number): Load {
  let held: Uint8Array = NOTHING;
  let from = 0;
  let left = LIMIT;
  return async (at, length) => {
    const end = Math.min(at + length, size);
    if (at < from || end > from + held.length) {
      const wanted = Math.min(Math.max(length, CHUNK), left, size - at);
      if (wanted <= 0) {
        return NOTHING;
      }
      // Tiny parts count as whole ones, or a file made for it would have us ask for ever.
      left -= Math.max(wanted, CHUNK);
      held = await read(at, at + wanted);
      from = at;
    }
    return held.subarray(at - from, end - from);
  };
}

/** Big-endian. Past the end there is nothing to add. */
const uint = (bytes: Uint8Array = NOTHING, at = 0, length = bytes.length): number =>
  bytes.subarray(at, at + length).reduce((value, byte) => value * 256 + byte, 0);

const text = (bytes: Uint8Array = NOTHING): string =>
  new TextDecoder()
    .decode(bytes.subarray(0, 400))
    .replace(/\0[^]*/, "")
    .trim()
    .slice(0, 120);

const hex = (value: number, digits = 0): string => value.toString(16).padStart(digits, "0");
const two = (value: number): string => String(value).padStart(2, "0");

const MP4 = (codecs: string, kind = "video"): string => `${kind}/mp4; codecs="${codecs}"`;
const WEBM = (codecs: string, kind = "video"): string => `${kind}/webm; codecs="${codecs}"`;

// By the names of both containers. A browser asked about MKV denies it, so it is asked of the nearest kin.
const CODECS: ReadonlyArray<[names: RegExp, codec: string, type?: string]> = [
  [/^(V_MPEG4\/ISO\/AVC|avc[13]|dva|H264)/i, "H.264", MP4("avc1.640028")],
  [/^(V_MPEGH\/ISO\/HEVC|hvc1|hev1|dvh)/i, "HEVC", MP4("hvc1.1.6.L120.90")],
  [/^(V_AV1|av01|dav1)/, "AV1", MP4("av01.0.08M.08")],
  [/^(V_VP9|vp09)/, "VP9", WEBM("vp9")],
  [/^(V_VP8|vp08)/, "VP8", WEBM("vp8")],
  [/^(V_MPEG4|mp4v|XVID|DIVX|DX50|DIV3|FMP4)/i, "MPEG-4", MP4("mp4v.20.9")],
  [/^(V_MPEG2|mp2v)/, "MPEG-2", MP4("mp4v.61")],
  [/^(WVC1|vc-1)/, "VC-1", MP4("vc-1")],
  [/^(A_AAC|mp4a)/, "AAC", MP4("mp4a.40.2", "audio")],
  [/^(A_AC3|ac-3)/, "AC-3", MP4("ac-3", "audio")],
  [/^(A_EAC3|ec-3)/, "E-AC-3", MP4("ec-3", "audio")],
  [/^(A_DTS|dts)/, "DTS", MP4("dtsc", "audio")],
  [/^(A_TRUEHD|mlpa)/, "TrueHD", MP4("mlpa", "audio")],
  [/^(A_OPUS|Opus)/, "Opus", WEBM("opus", "audio")],
  [/^A_VORBIS/, "Vorbis", WEBM("vorbis", "audio")],
  [/^(A_FLAC|fLaC)/, "FLAC", "audio/flac"],
  [/^(A_MPEG\/L3|\.mp3)/, "MP3", "audio/mpeg"],
  [/^(A_ALAC|alac)/, "ALAC", MP4("alac", "audio")],
  [/^(A_PCM|lpcm|sowt|twos|in24|in32|fl32|ipcm|fpcm)/, "PCM"],
  [/^S_TEXT\/UTF8|^tx3g/, "SRT"],
  [/^S_TEXT\/(ASS|SSA)/, "ASS"],
  [/^S_HDMV\/PGS/, "PGS"],
  [/^S_VOBSUB/, "VobSub"],
  [/^S_TEXT\/WEBVTT|^D_WEBVTT|^wvtt/, "WebVTT"],
];

/** The profile and the level, as in RFC 6381, from the setup of a decoder. */
const EXACT: Record<string, (setup: Uint8Array) => string> = {
  "H.264": (setup) => MP4(`avc1.${hex(uint(setup, 1, 3), 6)}`),
  HEVC: (setup) => {
    let compatible = 0;
    for (let bit = 0; bit < 32; bit += 1) {
      compatible += (((setup[2 + (bit >> 3)] ?? 0) >> (7 - (bit & 7))) & 1) * 2 ** bit;
    }
    const first = setup[1] ?? 0;
    const limits = [...setup.subarray(6, 12)];
    while (limits.length > 0 && limits[limits.length - 1] === 0) {
      limits.pop();
    }
    const profile = `${["", "A", "B", "C"][first >> 6]}${first & 31}`;
    const level = `${first & 32 ? "H" : "L"}${setup[12]}`;
    return MP4(["hvc1", profile, hex(compatible), level, ...limits.map((limit) => hex(limit))].join("."));
  },
  AV1: (setup) => {
    const [, first = 0, second = 0] = setup;
    const bits = second & 64 ? (second & 32 ? 12 : 10) : 8;
    return MP4(`av01.${first >> 5}.${two(first & 31)}${second & 128 ? "H" : "M"}.${two(bits)}`);
  },
};

function codecOf(name: string, setup: Uint8Array = NOTHING): Track {
  const [, codec, type] = CODECS.find(([names]) => names.test(name)) ?? [undefined, name.replace(/^[VAS]_/, "")];
  const exact = setup.length >= 4 && (codec !== "HEVC" || setup.length >= 13) ? EXACT[codec] : undefined;
  return { codec, type: exact ? exact(setup) : type };
}

const vp9 = (profile: number): string => WEBM(profile > 0 ? `vp09.${two(profile)}.51.${profile > 1 ? 10 : "08"}` : "vp9");

/** PQ and HLG. */
const isHdr = (transfer: number): boolean => transfer === 16 || transfer === 18;

function dolby(video: VideoTrack, setup: Uint8Array): void {
  video.range = "Dolby Vision";
  const [, , first = 0, second = 0, third = 0] = setup;
  // Without a layer that others can show, the colours are wrong in anything else.
  if (third >> 4 === 0 && video.codec === "HEVC") {
    video.type = MP4(`dvh1.${two(first >> 1)}.${two(((first & 1) << 5) | (second >> 3))}`);
  }
}

const languageOf = (code: string): string | undefined => (/^[a-z]/i.test(code) && !/^(und|mis|zxx)$/.test(code) ? code : undefined);

function add(info: MediaInfo, track: VideoTrack | AudioTrack | Track): void {
  if ("width" in track) {
    // A second one is a cover.
    info.video ??= track;
    return;
  }
  const list: Array<Track> = "channels" in track ? info.audio : info.subtitles;
  if (list.length < MOST_TRACKS) {
    list.push(track);
  }
}

const EBML = 0x1a_45_df_a3;
const SEGMENT = 0x18_53_80_67;
const SEEK_HEAD = 0x11_4d_9b_74;
const INFO = 0x15_49_a9_66;
const TRACKS = 0x16_54_ae_6b;
const CHAPTERS = 0x10_43_a7_70;
const CLUSTER = 0x1f_43_b6_75;

/** The name of an element, how long its head is, and its content: without end if that is not known. */
function element(bytes: Uint8Array): { id: number; skip: number; length: number } | undefined {
  const name = Math.clz32(bytes[0] ?? 0) - 23;
  const first = bytes[name] ?? 0;
  const wide = Math.clz32(first) - 23;
  if (name > 4 || wide > 8 || bytes.length < name + wide) {
    return undefined;
  }
  const length = (first & (0xff >> wide)) * 256 ** (wide - 1) + uint(bytes, name + 1, wide - 1);
  return { id: uint(bytes, 0, name), skip: name + wide, length: length === 2 ** (7 * wide) - 1 ? Infinity : length };
}

function* elements(bytes: Uint8Array = NOTHING): Generator<[id: number, content: Uint8Array]> {
  for (let at = 0; at < bytes.length;) {
    const head = element(bytes.subarray(at, at + 12));
    if (!head) {
      return;
    }
    const start = at + head.skip;
    at = start + head.length;
    yield [head.id, bytes.subarray(start, at)];
  }
}

function float(bytes: Uint8Array = NOTHING): number {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.length);
  return bytes.length === 8 ? view.getFloat64(0) : bytes.length === 4 ? view.getFloat32(0) : 0;
}

function addMatroska(info: MediaInfo, entry: Uint8Array): void {
  const fields = new Map(elements(entry));
  let setup = fields.get(0x63_a2);
  let id = text(fields.get(0x86));
  if (id === "V_MS/VFW/FOURCC") {
    id = text(setup?.subarray(16, 20));
    setup = undefined;
  }
  const track: Track = {
    ...codecOf(id, setup),
    // The one that is meant when none is written.
    language: languageOf(text(fields.get(0x22_b5_9d) ?? fields.get(0x22_b5_9c)) || "eng"),
    name: text(fields.get(0x53_6e)) || undefined,
  };
  const kind = uint(fields.get(0x83));
  if (kind === 1) {
    const picture = new Map(elements(fields.get(0xe0)));
    const color = new Map(elements(picture.get(0x55_b0)));
    const video: VideoTrack = { ...track, width: uint(picture.get(0xb0)), height: uint(picture.get(0xba)) };
    if (isHdr(uint(color.get(0x55_ba)))) {
      video.range = "HDR";
    }
    if (video.codec === "VP9") {
      video.type = vp9(setup?.[0] === 1 ? (setup[2] ?? 0) : uint(color.get(0x55_b2)) > 8 ? 2 : 0);
    }
    for (const [name, content] of elements(entry)) {
      const addition = new Map(name === 0x41_e4 ? elements(content) : []);
      if (/^dv[cvw]C$/.test(text(addition.get(0x41_e7)))) {
        dolby(video, addition.get(0x41_ed) ?? NOTHING);
      }
    }
    add(info, video);
  } else if (kind === 2) {
    const sound = new Map(elements(fields.get(0xe1)));
    add(info, { ...track, channels: uint(sound.get(0x9f)) || 1 });
  } else if (kind === 17) {
    add(info, track);
  }
}

function addChapters(info: MediaInfo, bytes: Uint8Array): void {
  const edition = new Map(elements(bytes)).get(0x45_b9);
  for (const [id, content] of elements(edition)) {
    if (id === 0xb6 && info.chapters.length < MOST_CHAPTERS) {
      const fields = new Map(elements(content));
      const shown = new Map(elements(fields.get(0x80)));
      info.chapters.push({ start: uint(fields.get(0x91)) / 1e9, name: text(shown.get(0x85)) });
    }
  }
}

async function readMatroska(info: MediaInfo, load: Load, size: number): Promise<void> {
  const found = new Set<number>();
  const sought = new Map<number, number>();
  let segment = 0;
  const enough = (): boolean => found.has(INFO) && found.has(TRACKS);

  /** Takes what is at this place, and tells where to go on. */
  const take = async (at: number): Promise<number> => {
    const head = element(await load(at, 12));
    if (!head || head.id === CLUSTER) {
      return Infinity;
    }
    const start = at + head.skip;
    if (head.id === SEGMENT) {
      segment = start;
      return start;
    }
    if ([SEEK_HEAD, INFO, TRACKS, CHAPTERS].includes(head.id) && !found.has(head.id)) {
      const bytes = await load(start, Math.min(head.length, PART));
      if (head.id === SEEK_HEAD) {
        for (const [, content] of elements(bytes)) {
          const fields = new Map(elements(content));
          const id = uint(fields.get(0x53_ab));
          if ([SEEK_HEAD, INFO, TRACKS].includes(id) && !sought.has(id)) {
            sought.set(id, segment + uint(fields.get(0x53_ac)));
          }
        }
        return start + head.length;
      }
      found.add(head.id);
      if (head.id === INFO) {
        const fields = new Map(elements(bytes));
        info.duration = (float(fields.get(0x44_89)) * (uint(fields.get(0x2a_d7_b1)) || 1e6)) / 1e9;
      } else if (head.id === CHAPTERS) {
        addChapters(info, bytes);
      } else {
        for (const [id, content] of elements(bytes)) {
          if (id === 0xae) {
            addMatroska(info, content);
          }
        }
      }
    }
    return start + head.length;
  };

  // Chapters may stand at the end, which would take one more piece from the peers.
  for (let at = 0; at < (enough() ? HEAD : size);) {
    at = await take(at);
  }
  // One found on the way may name others.
  for (const [id, at] of sought) {
    if (!enough() && !found.has(id)) {
      await take(at);
    }
  }
}

/** The name of a box, how long its head is, and its content: without end if it is the last one. */
function box(bytes: Uint8Array): { name: string; skip: number; length: number } | undefined {
  const size = uint(bytes, 0, 4);
  const skip = size === 1 ? 16 : 8;
  const length = size === 0 ? Infinity : (size === 1 ? uint(bytes, 8, 8) : size) - skip;
  return bytes.length < skip || length < 0 ? undefined : { name: String.fromCharCode(...bytes.subarray(4, 8)), skip, length };
}

function* boxes(bytes: Uint8Array): Generator<[name: string, content: Uint8Array]> {
  for (let at = 0; at < bytes.length;) {
    const head = box(bytes.subarray(at, at + 16));
    if (!head) {
      return;
    }
    const start = at + head.skip;
    at = start + head.length;
    yield [head.name, bytes.subarray(start, at)];
  }
}

/** The codec of `mp4a` and `mp4v`, and how many channels it has, 0 if it does not say. */
function streamOf(setup: Uint8Array): { codec?: string; channels: number } {
  let codec: string | undefined;
  for (let at = 4; at < setup.length;) {
    const tag = setup[at];
    at += 1;
    while ((setup[at] ?? 0) & 128) {
      at += 1;
    }
    at += 1;
    if (tag === 3) {
      const flags = setup[at + 2] ?? 0;
      at += 3 + (flags & 128 ? 2 : 0) + (flags & 32 ? 2 : 0);
    } else if (tag === 4) {
      const kind = setup[at] ?? 0;
      codec =
        kind === 0x69 || kind === 0x6b
          ? "A_MPEG/L3"
          : kind >= 0x60 && kind <= 0x65
            ? "V_MPEG2"
            : { 0xa5: "ac-3", 0xa6: "ec-3", 0xa9: "dtsc", 0xad: "Opus" }[kind];
      at += 13;
    } else {
      const [first = 0, second = 0] = setup.subarray(at);
      const known = tag === 5 && first >> 3 !== 31 && (((first & 7) << 1) | (second >> 7)) !== 15;
      const channels = known ? (second >> 3) & 15 : 0;
      return { codec, channels: channels === 7 ? 8 : channels };
    }
  }
  return { codec, channels: 0 };
}

/** Channels by `acmod`, without the one for bass. */
const DOLBY = [2, 1, 2, 3, 3, 4, 4, 5];

/** What a track of MP4 has told of itself so far. */
type Raw = { id: number; kind?: string; language?: string; name?: string; sample?: [name: string, content: Uint8Array] };

function addMp4(info: MediaInfo, raw: Raw): void {
  if (!raw.sample) {
    return;
  }
  const [name, content] = raw.sample;
  const about = { language: raw.language, name: raw.name };
  if (raw.kind === "vide") {
    const fields = new Map(boxes(content.subarray(78)));
    const setup = fields.get("avcC") ?? fields.get("hvcC") ?? fields.get("av1C");
    const { codec = name } = streamOf(fields.get("esds") ?? NOTHING);
    const video: VideoTrack = { ...codecOf(codec, setup), ...about, width: uint(content, 24, 2), height: uint(content, 26, 2) };
    if (video.codec === "VP9") {
      video.type = vp9(fields.get("vpcC")?.[4] ?? 0);
    }
    if (isHdr(uint(fields.get("colr"), 6, 2))) {
      video.range = "HDR";
    }
    const vision = fields.get("dvcC") ?? fields.get("dvvC") ?? fields.get("dvwC");
    if (vision) {
      dolby(video, vision);
    }
    add(info, video);
  } else if (raw.kind === "soun") {
    const version = uint(content, 8, 2);
    const fields = new Map(boxes(content.subarray(28 + ([0, 16, 36][version] ?? 0))));
    // QuickTime puts them one level deeper.
    for (const [inner, setup] of boxes(fields.get("wave") ?? NOTHING)) {
      fields.set(inner, setup);
    }
    const stream = streamOf(fields.get("esds") ?? NOTHING);
    const old = fields.get("dac3")?.[1];
    const enhanced = fields.get("dec3")?.[3];
    // The number beside it is 2 whatever there is.
    const channels =
      old !== undefined
        ? (DOLBY[(old >> 3) & 7] ?? 0) + ((old >> 2) & 1)
        : enhanced !== undefined
          ? (DOLBY[(enhanced >> 1) & 7] ?? 0) + (enhanced & 1)
          : stream.channels || (version === 2 ? uint(content, 40, 4) : uint(content, 16, 2));
    add(info, { ...codecOf(stream.codec ?? name), ...about, channels });
  } else if (raw.kind !== undefined && ["sbtl", "subt", "text", "clcp"].includes(raw.kind)) {
    add(info, { ...codecOf(name), ...about });
  }
}

const HOLDERS = new Set(["moov", "trak", "mdia", "minf", "stbl", "udta"]);
const TOLD = new Set(["mvhd", "tkhd", "tref", "mdhd", "hdlr", "stsd", "name", "chpl"]);

async function readMp4(info: MediaInfo, load: Load, size: number): Promise<void> {
  const tracks: Array<Raw> = [];
  /** Tracks that hold the names of chapters. */
  const chapters = new Set<number>();
  let end = size;
  for (let at = 0; at < end;) {
    const head = box(await load(at, 16));
    if (!head) {
      break;
    }
    const start = at + head.skip;
    at = HOLDERS.has(head.name) ? start : start + head.length;
    if (head.name === "moov") {
      end = Math.min(size, start + head.length);
    } else if (head.name === "trak") {
      tracks.push({ id: 0 });
    }
    if (!TOLD.has(head.name)) {
      continue;
    }
    const bytes = await load(start, Math.min(head.length, CHUNK));
    const track: Raw | undefined = tracks[tracks.length - 1];
    const long = bytes[0] === 1;
    if (head.name === "mvhd") {
      const length = long ? uint(bytes, 24, 8) : uint(bytes, 16, 4);
      // All ones when it is not known.
      info.duration = length >= 0xff_ff_ff_ff ? 0 : length / (uint(bytes, long ? 20 : 12, 4) || 1);
    } else if (head.name === "chpl") {
      let place = long ? 9 : 5;
      for (let left = bytes[place - 1] ?? 0; left > 0 && place + 9 <= bytes.length; left -= 1) {
        const length = bytes[place + 8] ?? 0;
        info.chapters.push({ start: uint(bytes, place, 8) / 1e7, name: text(bytes.subarray(place + 9, place + 9 + length)) });
        place += 9 + length;
      }
    } else if (!track) {
      continue;
    } else if (head.name === "tkhd") {
      track.id = uint(bytes, long ? 20 : 12, 4);
    } else if (head.name === "tref") {
      const ids = new Map(boxes(bytes)).get("chap") ?? NOTHING;
      for (let place = 0; place < ids.length; place += 4) {
        chapters.add(uint(ids, place, 4));
      }
    } else if (head.name === "mdhd") {
      const code = uint(bytes, long ? 32 : 20, 2);
      // Smaller ones are numbers of old Macintosh languages.
      track.language = code < 0x4_00 ? undefined : languageOf(String.fromCharCode(...[10, 5, 0].map((bit) => ((code >> bit) & 31) + 0x60)));
    } else if (head.name === "hdlr") {
      // MOV has a second one for where the data is.
      track.kind ??= text(bytes.subarray(8, 12));
    } else if (head.name === "stsd") {
      [track.sample] = boxes(bytes.subarray(8));
    } else {
      track.name = text(bytes) || undefined;
    }
  }
  for (const track of tracks) {
    if (!chapters.has(track.id)) {
      addMp4(info, track);
    }
  }
}

/** Nothing if it is another kind of file, or a broken one. */
export async function readMedia(read: Read, size: number): Promise<MediaInfo | undefined> {
  const load = loader(read, size);
  const info: MediaInfo = { duration: 0, audio: [], subtitles: [], chapters: [] };
  const start = await load(0, 12);
  if (uint(start, 0, 4) === EBML) {
    await readMatroska(info, load, size);
  } else if (/^(ftyp|moov|mdat|wide|free|skip)$/.test(String.fromCharCode(...start.subarray(4, 8)))) {
    await readMp4(info, load, size);
  }
  return info.video || info.audio.length > 0 ? info : undefined;
}

/** Codecs that are not here: of the picture, and of the sound if no track of it can be heard. */
export function missing(info: MediaInfo, plays: (type: string) => boolean): { picture?: string; sound?: string } {
  const lacks = (track: Track): boolean => track.type !== undefined && !plays(track.type);
  const { video, audio } = info;
  return {
    picture: video && lacks(video) ? (video.type?.includes("dvh1") ? "Dolby Vision" : video.codec) : undefined,
    sound: audio.length > 0 && audio.every(lacks) ? [...new Set(audio.map((track) => track.codec))].join(", ") : undefined,
  };
}

/** Whether the codecs are all of those a browser can be asked about. */
export const isKnown = (info: MediaInfo): boolean => [info.video, ...info.audio].every((track) => !track || track.type !== undefined);

/** `4K`, `1080p`, or the numbers of a small one. Films are cut at the top or at the sides, so either will do. */
export function resolution({ width, height }: { width: number; height: number }): string {
  const [long, short] = [Math.max(width, height), Math.min(width, height)];
  const steps = [
    [7600, 4300, "8K"],
    [3800, 2100, "4K"],
    [2500, 1400, "1440p"],
    [1900, 1000, "1080p"],
    [1200, 700, "720p"],
  ] as const;
  const step = steps.find(([wide, high]) => long >= wide || short >= high);
  return step ? step[2] : long > 0 ? `${width}×${height}` : "";
}
