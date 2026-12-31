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
  /** Frames of the track from a place up to a time, in ticks. */
  frames: (place: Place, until: number, signal: AbortSignal) => Promise<Uint8Array>;
};

const DECODER = "/ac3.wasm";
/** The index of a film of four hours takes less than 2 MB. */
const LARGEST = 16 << 20;
/** All in seconds. How much is asked for at once, */
const PART = 4;
/** how far ahead of the picture, if the browser has that much of the film, */
const AHEAD = 60;
/** and even if it has not; */
const LEAST = 5;
/** what is kept behind for a step back, */
const BEHIND = 30;
/** how much is given to the browser: a page out of sight is let run once in a second, */
const LEAD = 0.4;
const HIDDEN_LEAD = 2.5;
/** and the time it takes to begin. */
const START = 0.02;
const TICK_MS = 100;
const RETRY_MS = 1000;
const WAIT_MS = 50;
/** Pieces that go to the browser as one. */
const PIECES = 5;
/** The clock of a context goes by steps of 20 ms. Of a difference to the picture, this much is believed at once, */
const BELIEF = 0.05;
/** and all of it if it is larger than this. */
const JUMP = 0.08;
const MOST_TRAPS = 3;

/** Whether the browser can do its part; it is as well as said where the page has no certificate. */
export const canDecode = (track: AudioTrack, media: MediaInfo): boolean =>
  (track.codec === "AC-3" || track.codec === "E-AC-3") &&
  track.packed !== "zlib" &&
  media.cues !== undefined &&
  "WebAssembly" in globalThis &&
  "AudioContext" in globalThis;

let compiled: Promise<WebAssembly.Module> | undefined;

async function load(): Promise<Decoder> {
  compiled ??= (async () => {
    const response = await fetch(DECODER);
    if (!response.ok) {
      throw new Error(`HTTP ${response.status}`);
    }
    return WebAssembly.compile(await response.arrayBuffer());
  })();
  try {
    const { exports } = await WebAssembly.instantiate(await compiled);
    // oxlint-disable-next-line typescript/no-unsafe-type-assertion
    return exports as Decoder;
  } catch (error) {
    compiled = undefined;
    throw error;
  }
}

/** Whether the browser decodes a sound by itself, though it denied that. */
const isHeard = ({ mozHasAudio, webkitAudioDecodedByteCount = 0, audioTracks }: Film): boolean =>
  mozHasAudio === true || webkitAudioDecodedByteCount > 0 || (audioTracks?.length ?? 0) > 0;

const lead = (): number => (document.hidden ? HIDDEN_LEAD : LEAD);

/** Plays a track along with the video until what it gives back is called. */
export function playSound(video: HTMLVideoElement, media: MediaInfo, track: AudioTrack, source: Source, onFault: () => void): () => void {
  const { tick = 0.001, cues = 0, segment = 0 } = media;
  let gone = false;
  let decoder: Decoder | undefined;
  let traps = 0;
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
          void load().then((fresh) => {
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
    const wanted = Math.min(now + AHEAD, Math.max(now + LEAST, loadedTo(video.buffered, now)));
    if (loaded >= wanted || (loaded > now + LEAST && loaded > wanted - PART)) {
      return;
    }
    const abort = new AbortController();
    asking = abort;
    const to = Math.max(loaded, now) + PART;
    let wait = RETRY_MS;
    try {
      const found = framesOf(await source.frames(place, Math.ceil(to / tick), abort.signal), tick);
      if (asking !== abort) {
        return;
      }
      const kept = frames.findIndex(({ time }) => time !== undefined && time > now - BEHIND);
      cursor = Math.max(0, cursor - Math.max(0, kept));
      frames = [...frames.slice(Math.max(0, kept)), ...found.frames];
      begun = kept > 0 ? (frames[0]?.time ?? begun) : begun;
      place = found.next;
      over = !found.next;
      const reached = found.reached ?? to;
      // The rest is still to come from peers.
      wait = reached < to ? WAIT_MS : 0;
      loaded = Math.max(loaded, Math.min(reached, to));
    } catch {
      if (asking !== abort) {
        return;
      }
    }
    asking = undefined;
    rest = performance.now() + wait;
    clearTimeout(timer);
    timer = setTimeout(() => void fill(), wait);
    step();
  };

  const step = (): void => {
    if (gone) {
      return;
    }
    const now = video.currentTime;
    if (isHeard(video)) {
      hush();
      return;
    }
    decode(now);
    if (gone) {
      return;
    }
    if (video.paused || video.seeking || video.readyState < HTMLMediaElement.HAVE_FUTURE_DATA) {
      hush();
    } else {
      play(now);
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
        timer = setTimeout(begin, RETRY_MS);
      });
    }
  };
  begin();
  void load().then((fresh) => {
    decoder = fresh;
    step();
  }, fail);
  return stop;
}
