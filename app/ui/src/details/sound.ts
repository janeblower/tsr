/** Plays a sound this browser does not know: the server gives it as compressed as it is, WASM decodes it, and here it is kept by the picture. */
import type { Frame, Place } from "./frames.ts";
import { clustersOf, Follower, framesOf, HOP, Samples } from "./frames.ts";
import type { AudioTrack, MediaInfo, Read } from "./media-info.ts";
import { element } from "./media-info.ts";
import { loadedTo } from "./playback.ts";

/** See app/sound/src/lib.rs. */
type Decoder = {
  memory: WebAssembly.Memory;
  input: () => number;
  capacity: () => number;
  decode: (length: number) => number;
  output: () => number;
  rate: () => number;
  reset: () => void;
};
/** Each browser has one of these to tell of a sound of its own. */
export type Film = HTMLVideoElement & { mozHasAudio?: boolean; webkitAudioDecodedByteCount?: number; audioTracks?: { length: number } };

export type Source = {
  /** Bytes of the film, for its index. */
  read: Read;
  /** How long it is, in bytes. */
  size: number;
  /** Frames of the track from a place up to a time, in ticks. */
  frames: (place: Place, until: number, signal: AbortSignal) => Promise<Uint8Array>;
};

/** By codec; of DTS only the core, which all of its kinds but a few have. */
const DECODERS: Record<string, string> = { "AC-3": "/ac3.wasm", "E-AC-3": "/ac3.wasm", DTS: "/dts.wasm" };
/** The index of a film of four hours takes less than 2 MB. */
const LARGEST = 16 << 20;
/** All in seconds. How far ahead of the picture, if the browser has that much of the film, */
const AHEAD = 60;
/** and even if it has not; */
const LEAST = 2;
/** the first of it, to be here soon; */
const FIRST = 0.5;
/** how far beyond what is loaded of that, also in bytes, */
const MOST_NEAR = 4;
const NEAR = 8 << 20;
/** what is kept behind for a step back, */
const BEHIND = 30;
/** how much is given to the browser: a page out of sight is let run once in a second, */
const LEAD = 0.4;
const HIDDEN_LEAD = 2.5;
/** and the time it takes to begin. */
const START = 0.02;
const TICK_MS = 100;
const RETRY_MS = 1000;
/** Pieces that go to the browser as one. */
const PIECES = 5;
/** The clock of a context goes by steps of 20 ms. Of a difference to the picture, this much is believed at once, */
const BELIEF = 0.05;
/** and all of it if it is larger than this. */
const JUMP = 0.08;
const MOST_TRAPS = 3;
/** So many frames in a row, or answers, that are of no use: then there will be no sound. */
const MOST_STRANGE = 50;
const MOST_REFUSED = 30;
/** The picture waits when the sound is late for longer than this, */
const LATE_MS = 1000;
/** as is told by how much of it there is ahead; and until there is more, in seconds. */
const LITTLE = 0.2;
const ENOUGH = 1.5;

/** Whether the browser can do its part; it is as well as said where the page has no certificate. */
export const canDecode = (track: AudioTrack, media: MediaInfo): boolean =>
  track.codec in DECODERS &&
  track.packed !== "zlib" &&
  media.cues !== undefined &&
  "WebAssembly" in globalThis &&
  "AudioContext" in globalThis;

const compiled = new Map<string, Promise<WebAssembly.Module>>();

async function compile(address: string): Promise<WebAssembly.Module> {
  const response = await fetch(address);
  if (!response.ok) {
    throw new Error(`HTTP ${response.status}`);
  }
  return WebAssembly.compile(await response.arrayBuffer());
}

async function load(codec: string): Promise<Decoder> {
  const module = compiled.get(codec) ?? compile(DECODERS[codec] ?? "");
  compiled.set(codec, module);
  try {
    const { exports } = await WebAssembly.instantiate(await module);
    // oxlint-disable-next-line typescript/no-unsafe-type-assertion
    return exports as Decoder;
  } catch (error) {
    compiled.delete(codec);
    throw error;
  }
}

/** Whether the browser decodes a sound by itself, though it denied that. */
const isHeard = ({ mozHasAudio, webkitAudioDecodedByteCount = 0, audioTracks }: Film): boolean =>
  mozHasAudio === true || webkitAudioDecodedByteCount > 0 || (audioTracks?.length ?? 0) > 0;

const lead = (): number => (document.hidden ? HIDDEN_LEAD : LEAD);

type Listeners = {
  /** There will be no sound. */
  onFault: () => void;
  /** The picture waits for the sound, or does not any more. */
  onLate: (late: boolean) => void;
};

/** Plays a track along with the video until what it gives back is called. */
export function playSound(
  video: HTMLVideoElement,
  media: MediaInfo,
  track: AudioTrack,
  source: Source,
  { onFault, onLate }: Listeners,
): () => void {
  const { tick = 0.001, cues = 0, segment = 0 } = media;
  /** How far beyond what is loaded of the picture the sound may be asked for: then it is not late, and peers send little ahead of its time. */
  const near = Math.min(MOST_NEAR, (NEAR * media.duration) / Math.max(1, source.size));
  let gone = false;
  let decoder: Decoder | undefined;
  let traps = 0;
  let strange = 0;
  let refused = 0;
  /** Since when the sound is late, and the speed to go on with if the picture waits for it. */
  let since: number | undefined;
  let held: number | undefined;
  let places: Array<{ time: number; at: number }> = [];

  /** What has come and may still be needed, in order, and where to go on. */
  let frames: Array<Frame> = [];
  let place: Place | undefined;
  /** From where and up to where there is all of it. */
  let begun = 0;
  let loaded = 0;
  let over = false;
  /** Of the frames, the next to be decoded. */
  let cursor = 0;
  let samples: Samples | undefined;
  let asking: AbortController | undefined;
  /** Until then nothing is asked for. */
  let rest = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;

  let context: AudioContext | undefined;
  let gain: GainNode | undefined;
  let resuming = false;
  const follower = new Follower();
  let playing: Array<AudioBufferSourceNode> = [];
  /** By the clock of the context: up to when there is sound, */
  let until = 0;
  /** and the place in the film at its zero, were it always played at this speed. */
  let zero: number | undefined;
  /** How often that was looked at. */
  let looks = 0;

  const fail = (): void => {
    if (!gone) {
      stop();
      onFault();
    }
  };

  const hush = (): void => {
    for (const node of playing) {
      node.stop();
    }
    playing = [];
    until = 0;
    zero = undefined;
    follower.stop();
  };

  /** Decodes what is needed soon. */
  const decode = (now: number): void => {
    if (!decoder) {
      return;
    }
    if (samples && (now * samples.rate < samples.start || now * samples.rate > samples.end + samples.rate)) {
      samples = undefined;
    }
    if (!samples) {
      // One before it, as each fades into the next.
      const after = frames.findIndex(({ time }) => time !== undefined && time > now);
      cursor = Math.max(0, (after < 0 ? frames.length : after) - 3);
      decoder.reset();
    }
    // At twice the speed as much again is needed.
    const soon = now + lead() * Math.max(1, video.playbackRate) + 0.5;
    while (cursor < frames.length && (!samples || samples.end < soon * samples.rate)) {
      const { time, data } = frames[cursor] ?? { data: new Uint8Array() };
      cursor += 1;
      const packed = typeof track.packed === "object" ? track.packed : new Uint8Array();
      const length = packed.length + data.length;
      if (length > decoder.capacity()) {
        continue;
      }
      try {
        // Any call may move the memory to another buffer, so that one is taken last.
        const at = decoder.input();
        const input = new Uint8Array(decoder.memory.buffer, at, length);
        input.set(packed);
        input.set(data, packed.length);
        const rate = decoder.rate();
        const count = decoder.decode(length);
        strange = rate > 0 ? 0 : strange + 1;
        if (strange > MOST_STRANGE) {
          fail();
          return;
        }
        if (rate > 0 && count > 0) {
          if (samples?.rate !== rate) {
            samples = new Samples(rate);
          }
          const from = decoder.output();
          samples.add(time, new Float32Array(decoder.memory.buffer, from, count));
        }
      } catch {
        // What has trapped is of no more use.
        decoder = undefined;
        traps += 1;
        if (traps > MOST_TRAPS) {
          fail();
        } else {
          void load(track.codec).then((fresh) => {
            decoder = fresh;
          }, fail);
        }
        return;
      }
    }
    samples?.forget((now - 1) * samples.rate);
  };

  const play = (now: number): void => {
    if (!samples) {
      return;
    }
    const { rate } = samples;
    if (context?.sampleRate !== rate) {
      hush();
      void context?.close();
      context = new AudioContext({ sampleRate: rate });
      resuming = false;
      gain = context.createGain();
      gain.connect(context.destination);
      setVolume();
    }
    if (!gain) {
      return;
    }
    if (context.state !== "running") {
      if (!resuming) {
        resuming = true;
        const done = (): void => {
          resuming = false;
          step();
        };
        void context.resume().then(done, done);
      }
      return;
    }
    const speed = video.playbackRate;
    // What is heard at this moment left the context a while ago.
    const heard = context.currentTime - (context.outputLatency || context.baseLatency || 0);
    const seen = now - heard * speed;
    if (zero === undefined || Math.abs(seen - zero) > JUMP) {
      zero = seen;
      looks = 0;
    }
    looks += 1;
    zero += (seen - zero) * Math.max(BELIEF, 1 / looks);
    if (until < context.currentTime + START / 2) {
      until = Math.ceil((context.currentTime + START) * rate) / rate;
      follower.stop();
    }
    while (until < context.currentTime + lead()) {
      const from = Math.round((zero + until * speed) * rate);
      const step = HOP * speed;
      if (!samples.has(from, Math.round((PIECES + 1) * step))) {
        break;
      }
      const buffer = context.createBuffer(2, PIECES * HOP, rate);
      const [left, right] = [buffer.getChannelData(0), buffer.getChannelData(1)];
      for (let at = 0; at < PIECES; at += 1) {
        const [one, other] = follower.piece(samples, Math.round(from + at * step));
        left.set(one, at * HOP);
        right.set(other, at * HOP);
      }
      const node = context.createBufferSource();
      node.buffer = buffer;
      node.connect(gain);
      node.addEventListener("ended", () => {
        playing = playing.filter((one) => one !== node);
      });
      node.start(until);
      playing.push(node);
      until += buffer.duration;
    }
  };

  const isAway = (now: number): boolean => now < begun || now > loaded + LEAST;

  /** Asks for what comes next, one part after another. */
  const fill = async (): Promise<void> => {
    if (gone || asking || places.length === 0 || performance.now() < rest) {
      return;
    }
    const now = video.currentTime;
    if (over && now >= begun) {
      return;
    }
    if (!place || isAway(now)) {
      const from = places.filter(({ time }) => time <= now - 0.1).pop() ?? places[0];
      place = { at: from?.at ?? segment, cluster: 0 };
      frames = [];
      samples = undefined;
      over = false;
      begun = Math.min(from?.time ?? 0, now);
      loaded = begun;
    }
    const wanted = Math.min(now + AHEAD, Math.max(now + LEAST, loadedTo(video.buffered, now)) + near);
    // An answer comes when the picture is loaded farther: the server alone knows where that is, and keeps little of what it has passed.
    if (loaded > now + AHEAD || (video.paused && loaded > wanted)) {
      return;
    }
    const abort = new AbortController();
    asking = abort;
    let wait = RETRY_MS;
    try {
      const found = framesOf(await source.frames(place, Math.ceil((loaded > now ? wanted : now + FIRST) / tick), abort.signal), tick);
      if (asking !== abort) {
        return;
      }
      const kept = frames.findIndex(({ time }) => time !== undefined && time > now - BEHIND);
      cursor = Math.max(0, cursor - Math.max(0, kept));
      frames = [...frames.slice(Math.max(0, kept)), ...found.frames];
      begun = kept > 0 ? (frames[0]?.time ?? begun) : begun;
      place = found.next;
      over = !found.next;
      refused = 0;
      loaded = Math.max(loaded, found.reached ?? 0);
      wait = 0;
    } catch {
      if (asking !== abort) {
        return;
      }
      refused += 1;
      if (refused > MOST_REFUSED) {
        fail();
        return;
      }
    }
    asking = undefined;
    rest = performance.now() + wait;
    clearTimeout(timer);
    timer = setTimeout(() => void fill(), wait);
    step();
  };

  /** Whether there is sound for so many seconds, or none is to come. */
  const has = (now: number, ahead: number): boolean =>
    decoder !== undefined && now >= begun && (over || (place !== undefined && loaded >= now + ahead));

  const release = (): void => {
    if (held !== undefined) {
      video.playbackRate = held;
      held = undefined;
      onLate(false);
    }
  };
  /** Has the picture wait for the sound if that is late. It goes on at no speed: a pause would be the person's own. */
  const wait = (now: number): void => {
    if (held !== undefined) {
      if (has(now, ENOUGH)) {
        release();
      }
      return;
    }
    if (has(now, LITTLE)) {
      since = undefined;
      return;
    }
    since ??= performance.now();
    if (performance.now() - since > LATE_MS) {
      since = undefined;
      held = video.playbackRate;
      video.playbackRate = 0;
      hush();
      onLate(true);
    }
  };

  const step = (): void => {
    if (gone) {
      return;
    }
    const now = video.currentTime;
    if (isHeard(video)) {
      hush();
      release();
      return;
    }
    decode(now);
    if (gone) {
      return;
    }
    if (video.paused || video.seeking || video.readyState < HTMLMediaElement.HAVE_FUTURE_DATA) {
      since = undefined;
      hush();
    } else {
      wait(now);
      if (held === undefined) {
        play(now);
      }
    }
    void fill();
  };

  const onSeeking = (): void => {
    hush();
    const now = video.currentTime;
    if (isAway(now)) {
      asking?.abort();
      asking = undefined;
      place = undefined;
      rest = 0;
    }
    step();
  };
  const onRate = (): void => {
    if (held !== undefined && video.playbackRate > 0) {
      // Another speed was chosen meanwhile.
      held = video.playbackRate;
      video.playbackRate = 0;
    }
    hush();
    step();
  };
  const onPause = (): void => {
    hush();
    void context?.suspend();
  };
  const setVolume = (): void => {
    if (gain) {
      gain.gain.value = video.muted ? 0 : video.volume;
    }
  };
  const events: Array<[string, () => void]> = [
    ["seeking", onSeeking],
    ["seeked", step],
    ["playing", step],
    ["waiting", hush],
    ["pause", onPause],
    ["progress", step],
    ["ratechange", onRate],
    ["volumechange", setVolume],
  ];
  for (const [name, listener] of events) {
    video.addEventListener(name, listener);
  }
  const ticking = setInterval(() => {
    if (!video.paused) {
      step();
    }
  }, TICK_MS);

  function stop(): void {
    if (gone) {
      return;
    }
    gone = true;
    hush();
    release();
    asking?.abort();
    clearInterval(ticking);
    clearTimeout(timer);
    for (const [name, listener] of events) {
      video.removeEventListener(name, listener);
    }
    void context?.close();
  }

  const readIndex = async (): Promise<void> => {
    const { skip = 0, length = Infinity } = element(await source.read(cues, cues + 12)) ?? {};
    places = length <= LARGEST ? clustersOf(await source.read(cues + skip, cues + skip + length), media) : [];
    if (places.length === 0) {
      fail();
    }
    step();
  };
  const begin = (): void => {
    if (!gone) {
      // There may be no peers yet.
      readIndex().catch(() => {
        refused += 1;
        if (refused > MOST_REFUSED) {
          fail();
        } else {
          timer = setTimeout(begin, RETRY_MS);
        }
      });
    }
  };
  begin();
  void load(track.codec).then((fresh) => {
    decoder = fresh;
    step();
  }, fail);
  return stop;
}
