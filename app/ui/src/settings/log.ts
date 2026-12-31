/**
 * The log for people: the newest line first, in the time of this device. Without what may let others in: a tracker that
 * refuses may name the key of a user. The start tells one torrent from another.
 */
export const shown = (log: string, time: Intl.DateTimeFormat): string =>
  log
    .trimEnd()
    // What a site says may take several lines, but only the first has a time.
    .split(/\n(?=\S+Z )/)
    .reverse()
    .join("\n")
    .replace(/^\d\S+Z/gm, (at) => time.format(new Date(at)))
    .replace(/([0-9a-z]{8})[0-9a-z]{12,}/gi, "$1…");
