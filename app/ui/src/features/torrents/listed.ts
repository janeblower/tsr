import { createSignal } from "solid-js";
import { listTorrents, listViewed } from "../../shared/api.ts";
import { nameOf, stateOf } from "../../shared/torrent.ts";
import type { Torrent } from "../../shared/types.ts";
import { notifyError } from "../../shared/ui/notice.tsx";
import type { Started } from "./list.ts";
import { byTorrent, lost } from "./list.ts";
import { t } from "./text.ts";

// Outlives the section: back from a torrent, the list is as it was left.
let last: Array<Torrent> | undefined;
let started: Started = new Map();
// Those taken away here: nobody has to be told that they are gone.
const dismissed = new Set<string>();
const [deleting, setDeleting] = createSignal<ReadonlyArray<string>>([]);

export const isDeleting = (hash: string): boolean => deleting().includes(hash);

/** Marks torrents while they are being deleted, for nobody to delete them twice. `work` lasts until they are out of sight. */
export async function whileDeleting(hashes: ReadonlyArray<string>, work: () => Promise<void>): Promise<void> {
  setDeleting((before) => [...before, ...hashes]);
  try {
    await work();
  } finally {
    setDeleting((before) => before.filter((hash) => !hashes.includes(hash)));
  }
}

/** What a torrent does now, on its card and its page. */
export const doing = (torrent: Torrent): string => (isDeleting(torrent.hash) ? t().deleting : stateOf(torrent));

/** Counts the times torrents were added or taken away past the list, for it to ask at once. */
export const [changes, setChanges] = createSignal(0);

export const lastList = (): Array<Torrent> | undefined => last;

export const lastStarted = (): Started => started;

export async function loadStarted(): Promise<Started> {
  started = byTorrent(await listViewed());
  return started;
}

export const isListed = (hash: string): boolean => last?.some((torrent) => torrent.hash === hash) ?? false;

export const dismiss = (hash: string): void => void dismissed.add(hash);

/** The list opens with its last contents: takes a deleted torrent out of them. */
export const forget = (hash: string): void => void (last = last?.filter((torrent) => torrent.hash !== hash));

/** It may be the one that was dismissed before. */
export const expect = (hash: string): void => void dismissed.delete(hash);

export async function loadList(): Promise<Array<Torrent>> {
  const now = await listTorrents();
  const gone = lost(last || [], now, dismissed);
  last = now;
  if (gone.length > 0) {
    notifyError(t().lost(gone.map(nameOf).join(", ")));
  }
  return now;
}
