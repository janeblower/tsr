const numberIn = (text: string): number | null => {
  const found = /\d+(?:[.,]\d+)?/.exec(text);
  return found ? Number(found[0].replace(",", ".")) : null;
};

/** Reads `45`, `1:30`, `2 мин` or `1.5 min 10 s`. */
export function readSeconds(text: string): number | null {
  const clock = /^\s*(\d+)\s*:\s*(\d{1,2})\s*$/.exec(text);
  if (clock) {
    return Number(clock[1]) * 60 + Number(clock[2]);
  }
  const parts = /^(.*?\d)\s*[мm]\D*(.*)$/i.exec(text);
  const seconds = parts ? (numberIn(parts[1] ?? "") ?? 0) * 60 + (numberIn(parts[2] ?? "") ?? 0) : numberIn(text);
  return seconds === null ? null : Math.round(seconds);
}

/** Reads `512`, `512 МБ` or `1.5 GB`. */
export function readMib(text: string): number | null {
  const size = numberIn(text);
  return size === null ? null : Math.round(size * (/[гg]/i.test(text) ? 1024 : 1));
}

/** Where the size nearest to this one is. */
export function placeOf(size: number, all: ReadonlyArray<number>): number {
  let best = 0;
  for (const [at, other] of all.entries()) {
    if (Math.abs(other - size) < Math.abs((all[best] || 0) - size)) {
      best = at;
    }
  }
  return best;
}
