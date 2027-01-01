import type { Cache } from "../../shared/types.ts";

/** The row of the piece that is best to be the first in sight, for `rows` of `columns` pieces out of all. */
function topRow(cache: Cache, columns: number, rows: number, before?: number): number {
  const rowOf = (piece: number): number => Math.floor(piece / columns);
  const readers = cache.Readers || [];
  // The server names them in the order they came.
  const reader = readers[readers.length - 1];
  if (reader) {
    const at = rowOf(reader.Reader);
    const top = before === undefined ? -1 : rowOf(before);
    // It stays while a row ahead is in sight, not to jump at every step.
    return top >= 0 && at >= top && at < top + rows - 1 ? top : at - 1;
  }
  if (before !== undefined) {
    return rowOf(before);
  }
  const held = new Map<number, number>();
  for (const piece of Object.values(cache.Pieces ?? {})) {
    const row = rowOf(piece.Id);
    held.set(row, (held.get(row) || 0) + 1);
  }
  let best = 0;
  let most = 0;
  for (const row of [...held.keys()].sort((a, b) => a - b)) {
    let sum = 0;
    for (let at = row; at < row + rows; at += 1) {
      sum += held.get(at) || 0;
    }
    if (sum > most) {
      most = sum;
      best = row;
    }
  }
  return best;
}

/**
 * The first piece of the part of the map to show: where the viewer who came last reads. With none it is where
 * it was `before`, else where most of the buffer is, else the start. It moves by whole rows.
 */
export function firstShown(cache: Cache, columns: number, rows: number, before?: number): number {
  const last = Math.ceil((cache.PiecesCount || 0) / columns) - rows;
  return Math.max(0, Math.min(last, topRow(cache, columns, rows, before))) * columns;
}
