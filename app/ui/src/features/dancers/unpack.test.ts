import assert from "node:assert/strict";
import { test } from "node:test";
import { pack, unpackAll } from "./pack.ts";

void test("drawings are unpacked to what they were", () => {
  // Something round with stripes that moves, as she does, and now and then jumps out of reach.
  const shapes = [
    { count: 9, w: 40, h: 31 },
    { count: 1, w: 5, h: 3 },
  ];
  const clips = shapes.map(({ count, w, h }) =>
    Uint8Array.from({ length: count * w * h }, (_, at) => {
      const drawing = Math.floor(at / (w * h));
      const x = (at % w) - w / 2 - (drawing % 4) * 5;
      const y = (Math.floor(at / w) % h) - h / 2;
      return x * x + y * y < 90 ? 1 + ((Math.abs(Math.floor(x + y * 3)) * 7) % 63) : 0;
    }),
  );
  const packed = pack(clips, shapes);
  assert.ok(packed.length < clips[0].length / 3, `${packed.length} bytes`);
  assert.deepEqual(unpackAll(packed, shapes), clips);
});
