// Packs what app/dancers has drawn: node pack.ts FROM TO
//
// A file has two bytes with the length of what follows in JSON, that, and the dots of all clips, one after another: what
// comes first is there first. How they are packed, unpack.ts tells.
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import type { Coder, Shape, Source } from "./unpack.ts";
import { BLOCK, REACH, SIDE, unpack, walk } from "./unpack.ts";

type Head = { clips: Array<Shape & { name: string }> };

function createWriter(): { coder: Coder; end: () => Uint8Array } {
  const bytes: Array<number> = [];
  let low = 0;
  let high = 0xff_ff_ff_ff;
  const coder: Coder = (chance, bit) => {
    const middle = low + Math.floor((high - low) / 4096) * chance;
    if (bit) {
      high = middle;
    } else {
      low = middle + 1;
    }
    while (((low ^ high) & 0xff_00_00_00) === 0) {
      bytes.push(high >>> 24);
      low = (low << 8) >>> 0;
      high = ((high << 8) | 255) >>> 0;
    }
    return bit;
  };
  const end = (): Uint8Array => Uint8Array.from([...bytes, low >>> 24, (low >>> 16) & 255, (low >>> 8) & 255, low & 255]);
  return { coder, end };
}

/** Tries every way a part may have moved, and takes the one with the fewest other dots. */
const mover =
  (clips: ReadonlyArray<Uint8Array>, shapes: ReadonlyArray<Shape>): Source["moveOf"] =>
  (clip, drawing, part, usual) => {
    const { w, h } = shapes[clip];
    const dots = clips[clip];
    const across = Math.ceil(w / BLOCK);
    const left = (part % across) * BLOCK;
    const top = Math.floor(part / across) * BLOCK;
    const others = (move: number, least: number): number => {
      const [dx, dy] = [(move % SIDE) - REACH, Math.floor(move / SIDE) - REACH];
      // To say that it is not the usual one costs something too.
      let count = move === usual ? 0 : 4;
      for (let y = top; y < Math.min(h, top + BLOCK) && count < least; y += 1) {
        for (let x = left; x < Math.min(w, left + BLOCK); x += 1) {
          const inside = x + dx >= 0 && y + dy >= 0 && x + dx < w && y + dy < h;
          const old = inside ? dots[((drawing - 1) * h + y + dy) * w + x + dx] : 0;
          count += old === dots[(drawing * h + y) * w + x] ? 0 : 1;
        }
      }
      return count;
    };
    let best = usual;
    let least = others(usual, Infinity);
    for (let move = 0; move < SIDE * SIDE; move += 1) {
      const count = others(move, least);
      if (count < least) {
        [best, least] = [move, count];
      }
    }
    return best;
  };

export function pack(clips: ReadonlyArray<Uint8Array>, shapes: ReadonlyArray<Shape>): Uint8Array {
  const { coder, end } = createWriter();
  const work = walk(coder, shapes, { clips, moveOf: mover(clips, shapes) });
  while (!work.next().done) {
    // It does all by itself.
  }
  return end();
}

export const unpackAll = (bytes: Uint8Array, shapes: ReadonlyArray<Shape>): Array<Uint8Array> =>
  [...unpack(bytes, shapes)].filter((dots) => dots !== undefined);

function main(from: string, to: string): void {
  // oxlint-disable-next-line typescript/no-unsafe-assignment
  const heads: Record<string, Head> = JSON.parse(readFileSync(join(from, "dancers.json"), "utf8"));
  mkdirSync(to, { recursive: true });
  for (const [who, head] of Object.entries(heads)) {
    const clips = head.clips.map(({ name }) => new Uint8Array(readFileSync(join(from, `${who}-${name}.dots`))));
    const packed = pack(clips, head.clips);
    if (!unpackAll(packed, head.clips).every((dots, at) => Buffer.compare(dots, clips[at]) === 0)) {
      throw new Error(`${who} is not unpacked to what she was`);
    }
    const text = Buffer.from(JSON.stringify(head));
    const length = Buffer.alloc(2);
    length.writeUInt16BE(text.length);
    writeFileSync(join(to, `${who}.pack`), Buffer.concat([length, text, packed]));
    console.log(`${who}: ${2 + text.length + packed.length} bytes`);
  }
}

if (import.meta.main) {
  main(process.argv[2], process.argv[3]);
}
