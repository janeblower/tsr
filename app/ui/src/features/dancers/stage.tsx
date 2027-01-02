import type { JSX } from "@solidjs/web";
import { onSettled, untrack } from "solid-js";
import { dancers } from "./choice.ts";
import type { Dance, Shown, Tune, Who } from "./dance.ts";
import { createDance, DANCERS, WHO } from "./dance.ts";
import type { Looks } from "./sheets.ts";
import { looksOf } from "./sheets.ts";
import "./dancers.css";
import { t } from "./text.ts";

/** How long one takes to leave while the next comes, in seconds. */
const PASSING = 0.7;

type OnStage = { who: Who; looks: Looks; dance: Dance; now: Shown };

const drawingOf = ({ looks, now }: OnStage): number => Math.floor(now.beat * looks.perBeat);

const after = (who: Who): Who => WHO[(WHO.indexOf(who) + 1) % WHO.length] ?? who;

/** Leaves out what is not unpacked yet. */
const tuneFor = (who: Who, looks: Looks): Tune => {
  const tune = untrack(dancers).tunes[who];
  return looks.clips.size === looks.beats.size
    ? tune
    : {
        ...tune,
        times: Object.fromEntries(Object.entries(tune.times).map(([clip, times]) => [clip, looks.clips.has(clip) ? times : 0])),
      };
};

/** A dancer who is the livelier the faster it loads. `speed` is in bytes a second. While `paused` she takes no time of the processor. */
export function Stage(props: { speed: number; paused?: boolean }): JSX.Element {
  let canvas: HTMLCanvasElement | undefined;
  let here: OnStage | undefined;
  let leaving: OnStage | undefined;
  /** From 0 to 1, how far the next one has come. */
  let passed = 1;
  let drawn = "";
  const ready = new Map<Who, Looks>();
  const asked = new Set<Who>();
  const one = document.createElement("canvas");
  const still = matchMedia("(prefers-reduced-motion: reduce)");
  /** In MB/s, but no more than she has a dance for: the faster ones are unpacked last. */
  const speedFor = (who: Who, looks: Looks): number => {
    const ready = DANCERS[who].levels.filter((level) => level.clips.some((clip) => looks.clips.has(clip))).length;
    const next = DANCERS[who].levels[ready]?.from ?? Infinity;
    return Math.min(untrack(() => props.speed) / (1 << 20), next - 0.01);
  };

  const ask = (who: Who): void => {
    if (!asked.has(who)) {
      asked.add(who);
      looksOf(who).then(
        (looks) => ready.set(who, looks),
        // The page is as good without them.
        () => undefined,
      );
    }
  };

  /** Brings her as soon as she can come; till then the one before dances on. */
  const enter = (who: Who): void => {
    ask(who);
    const looks = ready.get(who);
    if (!looks) {
      return;
    }
    const dance = createDance(who, Object.fromEntries(looks.beats), speedFor(who, looks), () => tuneFor(who, looks));
    leaving = still.matches ? undefined : here;
    passed = leaving ? 0 : 1;
    here = { who, looks, dance, now: dance.step(0, speedFor(who, looks)) };
  };

  const move = (seconds: number): void => {
    const { who, rounds } = untrack(dancers);
    if (!here) {
      enter(who === "all" ? WHO[0] : who);
    } else if (who === "all") {
      ask(after(here.who));
      if (here.dance.rounds() >= rounds) {
        enter(after(here.who));
      }
    } else if (here.who !== who) {
      enter(who);
    }
    if (still.matches) {
      return;
    }
    if (leaving) {
      passed = Math.min(1, passed + seconds / PASSING);
      leaving.now = leaving.dance.step(seconds, speedFor(leaving.who, leaving.looks));
      if (passed === 1) {
        leaving = undefined;
      }
    }
    if (here) {
      here.now = here.dance.step(seconds, speedFor(here.who, here.looks));
    }
  };

  const draw = (): void => {
    const context = canvas?.getContext("2d");
    const brush = one.getContext("2d");
    if (!canvas || !context || !brush || !here) {
      return;
    }
    const shown = [here.who, here.now.clip, drawingOf(here), passed].join();
    if (shown === drawn) {
      return;
    }
    drawn = shown;
    const { box } = here.looks;
    if (canvas.width !== box.w || canvas.height !== box.h) {
      canvas.width = box.w;
      canvas.height = box.h;
    }
    context.clearRect(0, 0, box.w, box.h);
    const put = (dancer: OnStage, aside: number, seen: number): void => {
      const { looks, now } = dancer;
      const clip = looks.clips.get(now.clip);
      if (!clip) {
        return;
      }
      const { w, h, dots } = clip;
      const picture = brush.createImageData(w, h);
      const colours = new Uint32Array(picture.data.buffer);
      const first = drawingOf(dancer) * w * h;
      for (let at = 0; at < colours.length; at += 1) {
        colours[at] = looks.colours[dots[first + at]];
      }
      one.width = w;
      one.height = h;
      brush.putImageData(picture, 0, 0);
      context.globalAlpha = seen;
      context.drawImage(one, Math.round(clip.x - box.x + aside), clip.y - box.y);
    };
    const [out, left] = [passed ** 2, (1 - passed) ** 2];
    if (leaving) {
      put(leaving, box.w * out, 1 - out);
    }
    put(here, -box.w * left, 1 - left);
  };

  onSettled(() => {
    let frame = 0;
    let last = performance.now();
    const next = (now: number): void => {
      if (!untrack(() => props.paused)) {
        // A tab that was out of sight does not catch up.
        move(Math.min(0.1, Math.max(0, now - last) / 1000));
        draw();
      }
      last = now;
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
