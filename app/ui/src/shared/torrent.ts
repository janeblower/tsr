import { percent } from "./format.ts";
import { t } from "./text.ts";
import type { Torrent } from "./types.ts";

export const nameOf = (torrent: Torrent): string => torrent.title || torrent.name || torrent.hash;

/** How much of what is preloaded is there, from 0 to 1. */
export const preloaded = (torrent: Torrent): number => Math.min(1, (torrent.preloaded_bytes ?? 0) / (torrent.preload_size || 1));

/** How much of it is stored, from 0 to 1. */
export const stored = (torrent: Torrent): number => Math.min(1, (torrent.stored_size ?? 0) / (torrent.torrent_size || 1));

export const isStored = (torrent: Torrent): boolean => torrent.storage !== undefined && stored(torrent) === 1;

/** Whether the server has more of it to store. */
export const isDownload = (torrent: Torrent): boolean => torrent.storage !== undefined && !isStored(torrent);

/** Whether S3 has parts of files that are not whole yet. Nobody sees them there, but they are paid for. */
export const isHalfInS3 = (torrent: Torrent): boolean => torrent.storage === "s3" && isDownload(torrent) && (torrent.stored_size ?? 0) > 0;

const TROUBLES = { trackers: "noTrackers", nobody: "noPeers", unreachable: "noAnswer", stalled: "noData" } as const;

/** Why nothing comes, or an empty text. */
export const troubleOf = (torrent: Torrent): string => (torrent.trouble ? t()[TROUBLES[torrent.trouble]] : "");

export function stateOf(torrent: Torrent): string {
  // Until its files are known there is nothing to store.
  if (isDownload(torrent) && torrent.torrent_size) {
    const share = percent(Math.floor(stored(torrent) * 100) / 100);
    if (torrent.storage_error) {
      return t().stuck(share);
    }
    return torrent.stat === 5 ? t().queued(share) : t().downloading(share);
  }
  if (isStored(torrent) && torrent.stat !== 2) {
    return t().stored;
  }
  switch (torrent.stat) {
    case 1:
      return t().metadata;
    case 2:
      return t().preloading(percent(preloaded(torrent)));
    case 3:
      return torrent.trouble ? t().nothingComes : t().working;
    case 5:
      return torrent.torrent_size ? t().closed : t().unknown;
  }
}
