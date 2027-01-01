import type { Tall } from "./choice.ts";
import type { Who } from "./dance.ts";

/** The drawings of a clip on one picture, in rows of eight. `x` and `y` are from the place she stands on. */
export type Sheet = { beats: number; w: number; h: number; x: number; y: number; image: HTMLImageElement };
export type Cast = Readonly<Record<Who, Readonly<Record<string, Sheet>>>>;

/** As the server has it. */
type Pack = Record<Who, Record<string, Omit<Sheet, "image"> & { src: string }>>;

export type Box = { x: number; y: number; w: number; h: number };

const casts = new Map<Tall, Promise<Cast>>();

const picture = (src: string): Promise<HTMLImageElement> =>
  new Promise((resolve, reject) => {
    const image = new Image();
    image.addEventListener("load", () => resolve(image));
    image.addEventListener("error", () => reject(new Error("no picture")));
    image.src = src;
  });

async function load(tall: Tall): Promise<Cast> {
  const answer = await fetch(`/dancers/${tall}.json`);
  if (!answer.ok) {
    throw new Error(`no dancers: ${answer.status}`);
  }
  // oxlint-disable-next-line typescript/no-unsafe-assignment
  const pack: Pack = await answer.json();
  const clips = async (who: Who): Promise<Record<string, Sheet>> =>
    Object.fromEntries(
      await Promise.all(
        Object.entries(pack[who]).map(async ([name, { src, ...sheet }]): Promise<[string, Sheet]> => [
          name,
          { ...sheet, image: await picture(src) },
        ]),
      ),
    );
  return { cyber: await clips("cyber"), goth: await clips("goth"), sport: await clips("sport") };
}

/** The drawings of this height; asked for once, unless that failed. */
export function castOf(tall: Tall): Promise<Cast> {
  const known = casts.get(tall) ?? load(tall);
  casts.set(tall, known);
  known.catch(() => casts.delete(tall));
  return known;
}

/** One for all: with her own, the next dancer would be of another height. */
export function boxOf(cast: Cast): Box {
  const sheets = Object.values(cast).flatMap((clips) => Object.values(clips));
  const x = Math.min(...sheets.map((sheet) => sheet.x));
  const y = Math.min(...sheets.map((sheet) => sheet.y));
  return {
    x,
    y,
    w: Math.max(...sheets.map((sheet) => sheet.x + sheet.w)) - x,
    h: Math.max(...sheets.map((sheet) => sheet.y + sheet.h)) - y,
  };
}
