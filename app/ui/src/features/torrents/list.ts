import { lang } from "../../shared/i18n.ts";
import { nameOf } from "../../shared/torrent.ts";
import type { Torrent, Viewed } from "../../shared/types.ts";
import { shortTitle } from "./title.ts";

export const SORTS = ["added", "started", "name", "size"] as const;
export type Sort = (typeof SORTS)[number];

export const STATES = ["all", "active", "unwatched", "noPoster"] as const;
export type State = (typeof STATES)[number];

export type Filter = {
  search: string;
  /** `undefined` for any; an empty one is of torrents without a category. */
  category: string | undefined;
  sort: Sort;
  started: Started;
  state?: State;
};

/** Where the files watched of torrents were left, in their order; 0 for one watched to its end. */
export type Started = ReadonlyMap<string, ReadonlyArray<number>>;

export function byTorrent(viewed: ReadonlyArray<Viewed>): Started {
  const found = new Map<string, Array<number>>();
  for (const { hash, timecode } of viewed) {
    const times = found.get(hash);
    if (times) {
      times.push(timecode);
    } else {
      found.set(hash, [timecode]);
    }
  }
  return found;
}

/** Left halfway comes before watched, and that before untouched. The server does not know when it was. */
function rank(times: ReadonlyArray<number> | undefined): number {
  return times ? (times[times.length - 1] ? 2 : 1) : 0;
}

/** Has every word looked for and is of the category, in the order chosen. */
export function pick(torrents: ReadonlyArray<Torrent>, { search, category, sort, started, state = "all" }: Filter): Array<Torrent> {
  const is: Record<State, (torrent: Torrent) => boolean> = {
    all: () => true,
    // Asking for its files, preloading or working.
    active: (torrent) => torrent.stat >= 1 && torrent.stat <= 3,
    unwatched: (torrent) => !started.has(torrent.hash),
    noPoster: (torrent) => !torrent.poster,
  };
  const words = search.toLowerCase().split(/\s+/);
  const { compare } = new Intl.Collator(lang(), { numeric: true });
  const orders: Record<Sort, (a: Torrent, b: Torrent) => number> = {
    added: (a, b) => b.timestamp - a.timestamp,
    started: (a, b) => rank(started.get(b.hash)) - rank(started.get(a.hash)) || orders.added(a, b),
    // As they are shown.
    name: (a, b) => compare(shortTitle(nameOf(a)), shortTitle(nameOf(b))),
    size: (a, b) => (b.torrent_size ?? 0) - (a.torrent_size ?? 0),
  };
  return (
    torrents
      .filter((torrent) => {
        const names = `${torrent.title} ${torrent.name || ""}`.toLowerCase();
        return (
          is[state](torrent) && (category === undefined || torrent.category === category) && words.every((word) => names.includes(word))
        );
      })
      // The server keeps no order, so equal ones would change places.
      .sort((a, b) => orders[sort](a, b) || (a.hash < b.hash ? -1 : 1))
  );
}

/** What was typed, one link or hash on a line. */
export const readLinks = (text: string): Array<string> => [
  ...new Set(
    text
      .split("\n")
      .map((line) => line.trim())
      .filter(Boolean),
  ),
];

/** Whether the server can make something of it: a magnet link, a web address or a hash. */
export const isLink = (line: string): boolean =>
  /^(magnet:\?(.+&)?xt[.\d]*=urn(:|%3a)btih(:|%3a)([\da-f]{40}|[a-z2-7]{32})(&.*)?|https?:\/\/.+|[\da-f]{40}|[a-z2-7]{32})$/i.test(line);

/** Those that have left the list before anyone told their files, but for the dismissed. */
export const lost = (before: ReadonlyArray<Torrent>, now: ReadonlyArray<Torrent>, dismissed: ReadonlySet<string>): Array<Torrent> =>
  before.filter(({ stat, hash }) => stat === 1 && !dismissed.has(hash) && !now.some((torrent) => torrent.hash === hash));
