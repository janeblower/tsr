/** A track of sound on its way from the server to the ear: frames, then samples, then what is played when. No browser is needed for it. */
import type { MediaInfo } from "./media-info.ts";
import { elements, uint } from "./media-info.ts";

/** Where the server is to go on: an element of the file, and the time of the cluster it is in, in ticks. */
export type Place = { at: number; cluster: number };
/** Compressed; the time in seconds, none if it goes on right after the one before. */
export type Frame = { time?: number; data: Uint8Array };

/** What the server answers with, see app/src/sound.rs: where to go on and what time was reached, unless the file is over. */
export function framesOf(bytes: Uint8Array, tick: number): { frames: Array<Frame>; next?: Place; reached?: number } {
  const frames: Array<Frame> = [];
  for (let at = 0; at + 12 <= bytes.length;) {
    const time = uint(bytes, at, 8);
    const length = uint(bytes, at + 8, 4);
    at += 12;
    if (length === 0) {
      return { frames, next: { at: time, cluster: uint(bytes, at, 8) }, reached: uint(bytes, at + 8, 8) * tick };
    }
    frames.push({ time: time >= 2 ** 63 ? undefined : time * tick, data: bytes.subarray(at, at + length) });
    at += length;
  }
  return { frames };
}

/** The clusters that the index of a film names, in order, by their times in seconds. */
export function clustersOf(index: Uint8Array, { segment = 0, tick = 0 }: MediaInfo): Array<{ time: number; at: number }> {
  const found: Array<{ time: number; at: number }> = [];
  for (const [id, point] of elements(index)) {
    const fields = new Map(id === 0xbb ? elements(point) : []);
    const place = new Map(elements(fields.get(0xb7))).get(0xf1);
    if (place) {
      found.push({ time: uint(fields.get(0xb3)) * tick, at: segment + uint(place) });
    }
  }
  return found.sort((a, b) => a.time - b.time);
}

/** Times in a file are rounded, and frames follow one another all the same. */
const ROUNDED = 0.016;

/** Samples by their place in the film, for as long as they are of use. */
export class Samples {
  readonly rate: number;
  private parts: Array<{ from: number; left: Float32Array; right: Float32Array }> = [];

  constructor(rate: number) {
    this.rate = rate;
  }

  get start(): number {
    return this.parts[0]?.from ?? 0;
  }

  get end(): number {
    const last = this.parts[this.parts.length - 1];
    return last ? last.from + last.left.length : 0;
  }

  /** Whether there is something at a place, or nothing is to come there. */
  has(from: number, length: number): boolean {
    return this.parts.length > 0 && this.start <= from && from + length <= this.end;
  }

  /** `both` has left and right in turn. */
  add(time: number | undefined, both: Float32Array): void {
    const count = both.length / 2;
    const told = time === undefined ? this.end : Math.round(time * this.rate);
    const from = this.parts.length > 0 && Math.abs(told - this.end) < ROUNDED * this.rate ? this.end : told;
    const left = new Float32Array(count);
    const right = new Float32Array(count);
    for (let at = 0; at < count; at += 1) {
      left[at] = both[2 * at] ?? 0;
      right[at] = both[2 * at + 1] ?? 0;
    }
    this.parts.push({ from, left, right });
  }

  forget(before: number): void {
    const kept = this.parts.findIndex((part) => part.from + part.left.length > before);
    this.parts.splice(0, kept < 0 ? this.parts.length : kept);
  }

  /** What is missing is silent. */
  read(from: number, length: number): [left: Float32Array, right: Float32Array] {
    const left = new Float32Array(length);
    const right = new Float32Array(length);
    for (const part of this.parts) {
      const start = Math.max(from, part.from);
      const end = Math.min(from + length, part.from + part.left.length);
      if (start < end) {
        left.set(part.left.subarray(start - part.from, end - part.from), start - from);
        right.set(part.right.subarray(start - part.from, end - part.from), start - from);
      }
    }
    return [left, right];
  }
}

/** Pieces of so many samples are put together, each fading into the next: 20 ms. */
export const HOP = 960;
/** How far from its time a piece may be looked for. */
const REACH = 480;
/** Farther than this from the picture, the sound does not go on from where it is: 8 ms. */
const SLACK = 384;
const COARSE = 8;

const FADE = Float32Array.from({ length: HOP }, (_, at) => (1 - Math.cos((Math.PI * (at + 0.5)) / HOP)) / 2);

const mix = ([left, right]: [Float32Array, Float32Array]): Float32Array => left.map((value, at) => value + (right[at] ?? 0));

/** Of the pieces around `near`, where the one begins that is most like what would come next: then the seam is not heard. */
function alike(samples: Samples, next: number, near: number): number {
  const wanted = mix(samples.read(next, HOP));
  const around = mix(samples.read(near - REACH, HOP + 2 * REACH));
  const search = (from: number, to: number, step: number): number => {
    let best = REACH;
    let most = -Infinity;
    for (let shift = Math.max(0, from); shift <= Math.min(2 * REACH, to); shift += step) {
      let sum = 0;
      let power = 1e-6;
      for (let at = 0; at < HOP; at += step) {
        const value = around[shift + at] ?? 0;
        sum += value * (wanted[at] ?? 0);
        power += value * value;
      }
      const score = sum / Math.sqrt(power);
      if (score > most) {
        most = score;
        best = shift;
      }
    }
    return best;
  };
  const rough = search(0, 2 * REACH, COARSE);
  return near - REACH + search(rough - COARSE, rough + COARSE, 1);
}

/** Gives the sound of a film at any speed without a change of its pitch, and keeps it by the picture. */
export class Follower {
  /** Where the sound goes on by itself. */
  private next: number | undefined;

  /** The next 20 ms, which are to be heard with the picture at the place `wanted`. */
  piece(samples: Samples, wanted: number): [left: Float32Array, right: Float32Array] {
    const { next } = this;
    const away = next === undefined ? Infinity : Math.abs(wanted - next);
    if (next !== undefined && away <= SLACK) {
      this.next = next + HOP;
      return samples.read(next, HOP);
    }
    const from = next !== undefined && away < samples.rate / 10 ? alike(samples, next, wanted) : wanted;
    this.next = from + HOP;
    const [left, right] = samples.read(from, HOP);
    const [oldLeft, oldRight] = next === undefined ? [] : samples.read(next, HOP);
    for (let at = 0; at < HOP; at += 1) {
      const share = FADE[at] ?? 1;
      left[at] = (left[at] ?? 0) * share + (oldLeft?.[at] ?? 0) * (1 - share);
      right[at] = (right[at] ?? 0) * share + (oldRight?.[at] ?? 0) * (1 - share);
    }
    return [left, right];
  }

  /** After a pause or a jump the sound begins anew. */
  stop(): void {
    this.next = undefined;
  }
}
