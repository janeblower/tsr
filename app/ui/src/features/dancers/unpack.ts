/**
 * Unpacks the drawings of a dancer. Each dot is guessed from its neighbours and from the drawing before, moved as she has
 * moved, and the file only says how the guesses were wrong: half of what WebP takes. The guesses learn on the way, so both
 * sides must count the same: in whole numbers, and with nothing that browsers round each in its own way.
 */

export type Shape = { count: number; w: number; h: number };

/** The side of a part that moves as a whole, how far it may move, and how many ways that makes along a line. */
export const BLOCK = 12;
export const REACH = 7;
export const SIDE = REACH * 2 + 1;
/** So many guesses are weighed against each other for every bit. */
const GUESSES = 4;
const BITS = 20;
/** Bits of a colour. */
const DEPTH = 6;
/** Chances are out of this. */
const ONE = 4096;

// The logistic curve of lpaq, in whole numbers, and the way back.
const CURVE = [
  1, 2, 3, 6, 10, 16, 27, 45, 73, 120, 194, 310, 488, 747, 1101, 1546, 2047, 2549, 2994, 3348, 3607, 3785, 3901, 3975, 4022, 4050, 4068,
  4079, 4085, 4089, 4092, 4093, 4094,
];

function squash(value: number): number {
  if (value > 2047) {
    return ONE - 1;
  }
  if (value < -2047) {
    return 0;
  }
  const part = value & 127;
  const at = (value >> 7) + 16;
  return (CURVE[at] * (128 - part) + CURVE[at + 1] * part + 64) >> 7;
}

function stretched(): Int16Array {
  const table = new Int16Array(ONE).fill(2047);
  let at = 0;
  for (let value = -2047; value <= 2047; value += 1) {
    for (const end = squash(value); at <= end; at += 1) {
      table[at] = value;
    }
  }
  return table;
}

const clamp = (chance: number): number => Math.min(ONE - 1, Math.max(1, chance));

/** Takes the chance that a bit is 1 and gives the bit: the one it is told while packing, the one in the file otherwise. */
export type Coder = (chance: number, bit: number) => number;

/** While packing: what is to be written. */
export type Source = {
  clips: ReadonlyArray<Uint8Array>;
  /** Where a part of a drawing was in the one before; `usual` costs the least. */
  moveOf: (clip: number, drawing: number, part: number, usual: number) => number;
};

/** Gives back the bits an arithmetic coder has written. */
function createReader(bytes: Uint8Array): Coder {
  let at = 4;
  let low = 0;
  let high = 0xff_ff_ff_ff;
  let value = ((bytes[0] << 24) | (bytes[1] << 16) | (bytes[2] << 8) | bytes[3]) >>> 0;
  return (chance) => {
    const middle = low + Math.floor((high - low) / ONE) * chance;
    const bit = value <= middle ? 1 : 0;
    if (bit) {
      high = middle;
    } else {
      low = middle + 1;
    }
    while (((low ^ high) & 0xff_00_00_00) === 0) {
      low = (low << 8) >>> 0;
      high = ((high << 8) | 255) >>> 0;
      value = ((value << 8) | (at < bytes.length ? bytes[at] : 0)) >>> 0;
      at += 1;
    }
    return bit;
  };
}

/**
 * Goes over all the dots, to pack them if there is a `source` and else to unpack them: one way to guess for both. Yields
 * after every row, for the page to do something else, and after the last one of a clip the colours of all its dots.
 */
export function* walk(coder: Coder, shapes: ReadonlyArray<Shape>, source?: Source): Generator<Uint8Array | undefined, void> {
  const stretch = stretched();
  const size = 1 << BITS;
  const chances = Array.from({ length: GUESSES }, () => new Uint16Array(size).fill(32_768));
  const seen = Array.from({ length: GUESSES }, () => new Uint8Array(size));
  const weights = new Int32Array(3 * 64 * GUESSES).fill(29_491);
  const flags = new Uint16Array(ONE).fill(32_768);
  const rates = Int32Array.from({ length: 32 }, (_, times) => Math.floor(65_536 / (times + 1.6)));
  const hash = new Int32Array(GUESSES);
  const places = new Int32Array(GUESSES);
  const inputs = new Int32Array(GUESSES);

  const flag = (which: number, wanted: number): number => {
    const chance = flags[which];
    const bit = coder(clamp(chance >> 4), wanted);
    flags[which] = bit ? chance + ((65_535 - chance) >> 5) : chance - (chance >> 5);
    return bit;
  };

  /** A colour, bit by bit, by what `hash` says is around it. */
  const colour = (set: number, wanted: number): number => {
    let node = 1;
    for (let bit = 0; bit < DEPTH; bit += 1) {
      const first = (set * 64 + node) * GUESSES;
      let sum = 0;
      for (let guess = 0; guess < GUESSES; guess += 1) {
        const place = Math.imul(hash[guess] * 64 + node, 0x9e_37_79_b1) >>> (32 - BITS);
        const input = stretch[chances[guess][place] >> 4];
        places[guess] = place;
        inputs[guess] = input;
        sum += (input * weights[first + guess]) / 65_536;
      }
      const chance = clamp(squash(Math.trunc(sum)));
      const one = coder(chance, (wanted >> (DEPTH - 1 - bit)) & 1);
      const wrong = (one * ONE - chance) * 10;
      for (let guess = 0; guess < GUESSES; guess += 1) {
        weights[first + guess] += Math.trunc((inputs[guess] * wrong + 32_768) / 65_536);
        const place = places[guess];
        const times = seen[guess][place];
        const old = chances[guess][place];
        chances[guess][place] = old + Math.trunc(((one ? 65_535 : 0) - old) * (rates[times] / 65_536));
        if (times < 28) {
          seen[guess][place] = times + 1;
        }
      }
      node = node * 2 + one;
    }
    return node - 64;
  };

  for (const [clip, { count, w, h }] of shapes.entries()) {
    const given = source?.clips[clip];
    const dots = new Uint8Array(w * h * count);
    // With room around, where there is nothing.
    const wide = w + 4;
    let before = new Uint8Array(wide * (h + 3));
    let now = new Uint8Array(wide * (h + 3));
    const across = Math.ceil(w / BLOCK);
    const moves = new Int32Array(across * Math.ceil(h / BLOCK));

    const followMoves = (drawing: number): void => {
      for (let at = 0; at < moves.length; at += 1) {
        const usual = at % across ? moves[at - 1] : at ? moves[at - across] : (SIDE * SIDE) >> 1;
        const wanted = source ? source.moveOf(clip, drawing, at, usual) : 0;
        let move = usual;
        if (!flag(4000, wanted === usual ? 1 : 0)) {
          let node = 1;
          for (let bit = 7; bit >= 0; bit -= 1) {
            node = node * 2 + flag(3000 + node, (wanted >> bit) & 1);
          }
          move = node - 256;
        }
        moves[at] = move;
      }
    };

    const followRow = (drawing: number, y: number): void => {
      for (let x = 0; x < w; x += 1) {
        const wanted = given ? given[(drawing * h + y) * w + x] : 0;
        const at = (y + 2) * wide + x + 2;
        const left = now[at - 1];
        const up = now[at - wide];
        const upRight = now[at - wide + 1];
        const upLeft = now[at - wide - 1];
        let old = 0;
        let oldRight = 0;
        let oldDown = 0;
        let oldUp = 0;
        let oldLeft = 0;
        if (drawing > 0) {
          const move = moves[Math.floor(y / BLOCK) * across + Math.floor(x / BLOCK)];
          const oldX = x + (move % SIDE) - REACH;
          const oldY = y + Math.floor(move / SIDE) - REACH;
          if (oldX >= 0 && oldY >= 0 && oldX < w && oldY < h) {
            const place = (oldY + 2) * wide + oldX + 2;
            old = before[place];
            oldRight = before[place + 1];
            oldDown = before[place + wide];
            oldUp = before[place - wide];
            oldLeft = before[place - 1];
          }
        }
        if (!(left | up | upRight | upLeft)) {
          // Most of a drawing is empty.
          const around =
            (old ? 1 : 0) |
            (oldRight ? 2 : 0) |
            (oldDown ? 4 : 0) |
            (oldLeft ? 8 : 0) |
            (now[at - 2] ? 16 : 0) |
            (now[at - 2 * wide] ? 32 : 0);
          if (!flag(around, wanted ? 1 : 0)) {
            continue;
          }
        }
        const fits = (oldUp === up ? 1 : 0) | (oldLeft === left ? 2 : 0) | (old === left ? 4 : 0) | (old === up ? 8 : 0);
        hash[0] = (left * 64 + up) * 64 + upLeft + 0x8_00_03;
        hash[1] = (left * 64 + up) * 64 + upRight + 0x4_00_01;
        hash[2] = (old * 64 + oldRight) * 64 + oldDown + 0x10_00_07;
        hash[3] = (old * 16 + fits) * 64 + left + 0x14_00_09;
        now[at] = colour(left === up ? (old === left ? 0 : 1) : 2, wanted);
      }
    };

    for (let drawing = 0; drawing < count; drawing += 1) {
      now.fill(0);
      if (drawing > 0) {
        followMoves(drawing);
      }
      for (let y = 0; y < h; y += 1) {
        followRow(drawing, y);
        const start = (y + 2) * wide + 2;
        dots.set(now.subarray(start, start + w), (drawing * h + y) * w);
        yield undefined;
      }
      [before, now] = [now, before];
    }
    yield dots;
  }
}

export const unpack = (bytes: Uint8Array, shapes: ReadonlyArray<Shape>): Generator<Uint8Array | undefined, void> =>
  walk(createReader(bytes), shapes);
