/** Tells what is inside MKV and WebM from a few small parts of a file. What a browser plays of the rest, it knows itself. */

export type Track = {
  codec: string;
  /** What to ask `canPlayType`; none if there is no telling. */
  type?: string;
  /** As the file has it: `ru`, `rus`, `pt-BR`. */
  language?: string;
  name?: string;
  /** In MKV: by what its blocks go, and where in the file its type stands. */
  number?: number;
  at?: number;
  /** How its blocks are packed: the bytes that each begins with, or `zlib`. */
  packed?: Uint8Array | "zlib";
};
export type VideoTrack = Track & { width: number; height: number; range?: "HDR" | "Dolby Vision" };
export type AudioTrack = Track & { channels: number };

export type MediaInfo = {
  /** Seconds; 0 when the file does not say. */
  duration: number;
  video?: VideoTrack;
  audio: Array<AudioTrack>;
  subtitles: Array<Track>;
  /** Of MKV: where its content begins, where its index is, and what a tick of its clock is, in seconds. */
  segment?: number;
  cues?: number;
  tick?: number;
};

/** Gives the bytes of a file from one place to before another. */
export type Read = (from: number, to: number) => Promise<Uint8Array>;
/** Gives fewer bytes than asked for at the end, or when enough was read. */
type Load = (at: number, length: number) => Promise<Uint8Array>;

const LIMIT = 2 << 20;
const CHUNK = 64 << 10;
/** The most that is read of one part. */
const PART = 512 << 10;
const MOST_TRACKS = 100;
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
export const uint = (bytes: Uint8Array = NOTHING, at = 0, length = bytes.length): number =>
  bytes.subarray(at, at + length).reduce((value, byte) => value * 256 + byte, 0);

const text = (bytes: Uint8Array = NOTHING): string =>
  new TextDecoder()
    .decode(bytes.subarray(0, 400))
    .replace(/\0[^]*/, "")
    .trim()
    .slice(0, 120);

const hex = (value: number, digits: number): string => value.toString(16).padStart(digits, "0");

const MP4 = (codecs: string, kind = "video"): string => `${kind}/mp4; codecs="${codecs}"`;
const WEBM = (codecs: string, kind = "video"): string => `${kind}/webm; codecs="${codecs}"`;

// By how their names begin. A browser asked about MKV denies it, so it is asked of the nearest kin.
const CODECS: ReadonlyArray<[names: string, codec: string, type?: string]> = [
  ["V_MPEG4/ISO/AVC H264", "H.264", MP4("avc1.640028")],
  ["V_MPEGH", "HEVC", MP4("hvc1.1.6.L120.90")],
  ["V_AV1", "AV1", MP4("av01.0.08M.08")],
  ["V_VP9", "VP9", WEBM("vp9")],
  ["V_VP8", "VP8", WEBM("vp8")],
  ["V_MPEG4 XVID DIVX DX50 DIV3 FMP4", "MPEG-4", MP4("mp4v.20.9")],
  ["V_MPEG2", "MPEG-2", MP4("mp4v.61")],
  ["WVC1", "VC-1", MP4("vc-1")],
  ["A_AAC", "AAC", MP4("mp4a.40.2", "audio")],
  ["A_AC3", "AC-3", MP4("ac-3", "audio")],
  ["A_EAC3", "E-AC-3", MP4("ec-3", "audio")],
  ["A_DTS", "DTS", MP4("dtsc", "audio")],
  ["A_TRUEHD", "TrueHD", MP4("mlpa", "audio")],
  ["A_OPUS", "Opus", WEBM("opus", "audio")],
  ["A_VORBIS", "Vorbis", WEBM("vorbis", "audio")],
  ["A_FLAC", "FLAC", "audio/flac"],
  ["A_MPEG/L3", "MP3", "audio/mpeg"],
  ["S_TEXT/UTF8", "SRT"],
  ["S_TEXT/ASS S_TEXT/SSA", "ASS"],
  ["S_HDMV/PGS", "PGS"],
];

function codecOf(name: string, setup: Uint8Array = NOTHING): Track {
  const [, codec, type] = CODECS.find(([names]) => names.split(" ").some((start) => name.toUpperCase().startsWith(start))) ?? [
    undefined,
    name.replace(/^[VAS]_/, ""),
  ];
  // Browsers show few of its profiles.
  return { codec, type: codec === "H.264" && setup.length >= 4 ? MP4(`avc1.${hex(uint(setup, 1, 3), 6)}`) : type };
}

/** PQ and HLG. */
const isHdr = (transfer: number): boolean => transfer === 16 || transfer === 18;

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

const CUES = 0x1c_53_bb_6b;
const EBML = 0x1a_45_df_a3;
const SEGMENT = 0x18_53_80_67;
const SEEK_HEAD = 0x11_4d_9b_74;
const INFO = 0x15_49_a9_66;
const TRACKS = 0x16_54_ae_6b;
const CLUSTER = 0x1f_43_b6_75;

/** The name of an element, how long its head is, and its content: without end if that is not known. */
export function element(bytes: Uint8Array): { id: number; skip: number; length: number } | undefined {
  const name = Math.clz32(bytes[0] || 0) - 23;
  const first = bytes[name] || 0;
  const wide = Math.clz32(first) - 23;
  if (name > 4 || wide > 8 || bytes.length < name + wide) {
    return undefined;
  }
  const length = (first & (0xff >> wide)) * 256 ** (wide - 1) + uint(bytes, name + 1, wide - 1);
  return { id: uint(bytes, 0, name), skip: name + wide, length: length === 2 ** (7 * wide) - 1 ? Infinity : length };
}

export function* elements(bytes: Uint8Array = NOTHING): Generator<[id: number, content: Uint8Array]> {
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

function packing(encodings: Uint8Array | undefined): Track["packed"] {
  const [first] = elements(encodings);
  const packed = first && new Map(elements(new Map(elements(first[1])).get(0x50_34)));
  return packed && (uint(packed.get(0x42_54)) === 3 ? packed.get(0x42_55) : "zlib");
}

/** `from` is where in the file the buffer of the entry begins. */
function addMatroska(info: MediaInfo, entry: Uint8Array, from: number): void {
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
    number: uint(fields.get(0xd7)),
  };
  const type = fields.get(0x83);
  const kind = uint(type);
  if (kind === 1) {
    const picture = new Map(elements(fields.get(0xe0)));
    const color = new Map(elements(picture.get(0x55_b0)));
    const video: VideoTrack = { ...track, width: uint(picture.get(0xb0)), height: uint(picture.get(0xba)) };
    if (isHdr(uint(color.get(0x55_ba)))) {
      video.range = "HDR";
    }
    for (const [name, content] of elements(entry)) {
      const addition = new Map(name === 0x41_e4 ? elements(content) : []);
      if (/^dv[cvw]C$/.test(text(addition.get(0x41_e7)))) {
        video.range = "Dolby Vision";
      }
    }
    add(info, video);
  } else if (kind === 2) {
    const sound = new Map(elements(fields.get(0xe1)));
    // The last byte of it: some write more than one.
    add(info, { ...track, channels: uint(sound.get(0x9f)) || 1, at: type && from + type.byteOffset + type.length - 1 });
  } else if (kind === 17) {
    add(info, { ...track, packed: packing(fields.get(0x6d_80)) });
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
      info.segment = start;
      return start;
    }
    if ([SEEK_HEAD, INFO, TRACKS].includes(head.id) && !found.has(head.id)) {
      const bytes = await load(start, Math.min(head.length, PART));
      if (head.id === SEEK_HEAD) {
        for (const [, content] of elements(bytes)) {
          const fields = new Map(elements(content));
          const id = uint(fields.get(0x53_ab));
          const place = segment + uint(fields.get(0x53_ac));
          if (id === CUES) {
            info.cues = place;
          } else if ([SEEK_HEAD, INFO, TRACKS].includes(id) && !sought.has(id)) {
            sought.set(id, place);
          }
        }
        return start + head.length;
      }
      found.add(head.id);
      if (head.id === INFO) {
        const fields = new Map(elements(bytes));
        info.tick = (uint(fields.get(0x2a_d7_b1)) || 1e6) / 1e9;
        info.duration = float(fields.get(0x44_89)) * info.tick;
      } else {
        for (const [id, content] of elements(bytes)) {
          if (id === 0xae) {
            addMatroska(info, content, start - bytes.byteOffset);
          }
        }
      }
    }
    return start + head.length;
  };

  for (let at = 0; at < size && !enough();) {
    at = await take(at);
  }
  // One found on the way may name others.
  for (const [id, at] of sought) {
    if (!enough() && !found.has(id)) {
      await take(at);
    }
  }
}

/** Nothing if it is another kind of file, or a broken one. */
export async function readMedia(read: Read, size: number): Promise<MediaInfo | undefined> {
  const load = loader(read, size);
  const info: MediaInfo = { duration: 0, audio: [], subtitles: [] };
  const start = await load(0, 12);
  if (uint(start, 0, 4) === EBML) {
    await readMatroska(info, load, size);
  }
  return info.video || info.audio.length > 0 ? info : undefined;
}

/** Codecs that are not here: of the picture, and of the sound if no track of it can be heard. */
export function missing(info: MediaInfo, plays: (type: string) => boolean): { picture?: string; sound?: string } {
  const lacks = (track: Track): boolean => track.type !== undefined && !plays(track.type);
  const { video, audio } = info;
  return {
    picture: video && lacks(video) ? video.codec : undefined,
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
