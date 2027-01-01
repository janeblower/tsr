import type { JSX } from "@solidjs/web";
import { createEffect, onSettled, untrack } from "solid-js";
import { dancers } from "./choice.ts";
import type { Dance, Shown, Who } from "./dance.ts";
import { createDance, WHO } from "./dance.ts";
import type { Box, Cast } from "./sheets.ts";
import { boxOf, castOf } from "./sheets.ts";
import "./dancers.css";
import { t } from "./text.ts";

/** How long one takes to leave while the next comes, in seconds. */
const PASSING = 0.7;
const ROW = 8;

type OnStage = { who: Who; dance: Dance; now: Shown };

/** A dancer who is the livelier the faster it loads. `speed` is in bytes a second. */
export function Stage(props: { speed: number }): JSX.Element {
  let canvas: HTMLCanvasElement | undefined;
  let cast: Cast | undefined;
  let box: Box | undefined;
  let here: OnStage | undefined;
  let leaving: OnStage | undefined;
  /** From 0 to 1, how far the next one has come. */
  let passed = 1;
  let drawn = "";
  const still = matchMedia("(prefers-reduced-motion: reduce)");
  const speed = (): number => untrack(() => props.speed) / (1 << 20);

  const enter = (who: Who): void => {
    if (!cast) {
      return;
    }
    const beats = Object.fromEntries(Object.entries(cast[who]).map(([name, sheet]) => [name, sheet.beats]));
    const dance = createDance(who, beats, speed(), () => untrack(dancers).tunes[who]);
    leaving = still.matches ? undefined : here;
    passed = leaving ? 0 : 1;
    here = { who, dance, now: dance.step(0, speed()) };
  };

  const move = (seconds: number): void => {
    const { who, rounds } = untrack(dancers);
    if (!here) {
      enter(who === "all" ? WHO[0] : who);
    } else if (who === "all" ? here.dance.rounds() >= rounds : here.who !== who) {
      const at = WHO.indexOf(here.who);
      enter(who === "all" ? (WHO[(at + 1) % WHO.length] ?? WHO[0]) : who);
    }
    if (still.matches) {
      return;
    }
    if (leaving) {
      passed = Math.min(1, passed + seconds / PASSING);
      leaving.now = leaving.dance.step(seconds, speed());
      if (passed === 1) {
        leaving = undefined;
      }
    }
    if (here) {
      here.now = here.dance.step(seconds, speed());
    }
  };

  const draw = (): void => {
    const context = canvas?.getContext("2d");
    if (!canvas || !context || !cast || !box || !here) {
      return;
    }
    const shown = [here.who, here.now.clip, here.now.drawing, passed, box.h].join();
    if (shown === drawn) {
      return;
    }
    drawn = shown;
    if (canvas.width !== box.w || canvas.height !== box.h) {
      canvas.width = box.w;
      canvas.height = box.h;
    }
    context.clearRect(0, 0, box.w, box.h);
    const put = (one: OnStage, aside: number, seen: number): void => {
      const sheet = cast?.[one.who][one.now.clip];
      if (sheet && box) {
        const { drawing } = one.now;
        context.globalAlpha = seen;
        context.drawImage(
          sheet.image,
          (drawing % ROW) * sheet.w,
          Math.floor(drawing / ROW) * sheet.h,
          sheet.w,
          sheet.h,
          Math.round(sheet.x - box.x + aside),
          sheet.y - box.y,
          sheet.w,
          sheet.h,
        );
      }
    };
    const [out, left] = [passed ** 2, (1 - passed) ** 2];
    if (leaving) {
      put(leaving, box.w * out, 1 - out);
    }
    put(here, -box.w * left, 1 - left);
  };

  createEffect(
    () => dancers().tall,
    (tall) => {
      let over = false;
      castOf(tall).then(
        (loaded) => {
          if (!over) {
            cast = loaded;
            box = boxOf(loaded);
          }
        },
        // The page is as good without them.
        () => undefined,
      );
      return () => {
        over = true;
      };
    },
  );
  onSettled(() => {
    let frame = 0;
    let last = performance.now();
    const next = (now: number): void => {
      // A tab that was out of sight does not catch up.
      move(Math.min(0.1, Math.max(0, now - last) / 1000));
      last = now;
      draw();
      frame = requestAnimationFrame(next);
    };
    frame = requestAnimationFrame(next);
    return () => cancelAnimationFrame(frame);
  });

  return (
    <div class="dancers">
      <canvas ref={canvas} role="img" aria-label={t().stage} />
    </div>
  );
}
