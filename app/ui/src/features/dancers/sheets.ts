import type { Who } from "./dance.ts";
import type { Shape } from "./unpack.ts";
import { unpack } from "./unpack.ts";

export type Box = { x: number; y: number; w: number; h: number };
/** The drawings of a clip, one after another, as numbers of colours. `x` and `y` are from the place she stands on. */
export type Clip = Box & { beats: number; dots: Uint8Array };
export type Looks = {
  /** One for all dancers: with her own, the next one would be of another height. */
  box: Box;
  /** Drawings in a beat. */
  perBeat: number;
  /** As a canvas wants them; the first one is nothing. */
  colours: Uint32Array;
  /** The length of each clip, also of those that are not unpacked yet. */
  beats: ReadonlyMap<string, number>;
  clips: ReadonlyMap<string, Clip>;
};

/** What a file begins with, after two bytes with its length. */
type Head = { box: Box; perBeat: number; colours: string; clips: Array<Box & Shape & { name: string; beats: number }> };

/** How long the page may be kept from everything else, in milliseconds. */
const TURN = 6;

const pause = (): Promise<void> =>
  new Promise((resolve) => {
    setTimeout(resolve);
  });

/** Calls `began` when the first clip is there, the calm one; the others come into `clips` later. */
async function load(who: Who, began: (looks: Looks) => void): Promise<void> {
  const answer = await fetch(`/dancers/${who}.pack`);
  if (!answer.ok) {
    throw new Error(`no dancer: ${answer.status}`);
  }
  const bytes = new Uint8Array(await answer.arrayBuffer());
  const start = 2 + bytes[0] * 256 + bytes[1];
  // oxlint-disable-next-line typescript/no-unsafe-assignment
  const head: Head = JSON.parse(new TextDecoder().decode(bytes.subarray(2, start)));

  const rgba = new Uint8ClampedArray((head.colours.length / 6) * 4);
  for (let at = 4; at < rgba.length; at += 1) {
    const from = Math.floor(at / 4) * 6 + (at % 4) * 2;
    rgba[at] = at % 4 === 3 ? 255 : Number.parseInt(head.colours.slice(from, from + 2), 16);
  }
  const clips = new Map<string, Clip>();
  const beats = new Map(head.clips.map((clip) => [clip.name, clip.beats]));
  const looks = { box: head.box, perBeat: head.perBeat, colours: new Uint32Array(rgba.buffer), beats, clips };

  let end = performance.now() + TURN;
  for (const dots of unpack(bytes.subarray(start), head.clips)) {
    const clip = head.clips[clips.size];
    if (dots && clip) {
      clips.set(clip.name, { ...clip, dots });
      began(looks);
    }
    if (performance.now() > end) {
      await pause();
      end = performance.now() + TURN;
    }
  }
}

const known = new Map<Who, Promise<Looks>>();

/** Asked for once, unless that failed. */
export function looksOf(who: Who): Promise<Looks> {
  const looks =
    known.get(who) ??
    new Promise<Looks>((resolve, reject) => {
      load(who, resolve).catch(reject);
    });
  known.set(who, looks);
  looks.catch(() => known.delete(who));
  return looks;
}
