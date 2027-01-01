/** The geometry and the sums of the charts, apart from how they are drawn. */

/** As many samples as the server keeps: a chart does not move its scale while it fills. */
export const SAMPLES = 180;

/** A line over a box of SAMPLES-1 by 100, the newest at the right, `top` at 4 from the top. */
export function line(values: ReadonlyArray<number>, top: number): string {
  const start = SAMPLES - values.length;
  return values.map((value, at) => `${at ? "L" : "M"}${start + at} ${(100 - (value / (top || 1)) * 96).toFixed(2)}`).join("");
}

/** The same, closed down to the bottom of the box. */
export const area = (values: ReadonlyArray<number>, top: number): string =>
  values.length > 0 ? `${line(values, top)}V100H${SAMPLES - values.length}Z` : "";

/** How many are named in a ring; the rest are one slice, as there are no more colours to tell apart. */
export const NAMED = 3;

export type Slice = { name: string; value: number; share: number; from: number; other: boolean };

/**
 * The largest of `counts`, in the order of their names so that a colour stays with its name, and
 * the rest together as `other`. `from` and `share` are parts of 100.
 */
export function slices(counts: Record<string, number>, other: string): Array<Slice> {
  const all = Object.entries(counts).filter(([, value]) => value > 0);
  const total = all.reduce((sum, [, value]) => sum + value, 0);
  all.sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]));
  const named = all.slice(0, NAMED).sort((a, b) => a[0].localeCompare(b[0]));
  const rest = all.slice(NAMED).reduce((sum, [, value]) => sum + value, 0);
  let from = 0;
  return [...named.map(([name, value]) => [name, value, false] as const), ...(rest ? [[other, rest, true] as const] : [])].map(
    ([name, value, isOther]) => {
      const slice = { name, value, share: (value / total) * 100, from, other: isOther };
      from += slice.share;
      return slice;
    },
  );
}
