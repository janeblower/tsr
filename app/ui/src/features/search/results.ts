/** What an `item` of a Torznab answer says. */
export type Item = {
  title: string;
  link: string;
  size: string;
  /** Of its `enclosure`. */
  url: string;
  length: string;
  indexer: string;
  /** Its `torznab:attr`, by name. */
  attrs: Record<string, string>;
};

export type Result = {
  title: string;
  /** What is added. */
  link: string;
  bytes: number;
  seeders: number | undefined;
  peers: number | undefined;
  indexer: string;
};

const count = (text: string | undefined): number | undefined => (text && /^\d+$/.test(text) ? Number(text) : undefined);

/** None if there is nothing to add it by. */
export function toResult({ title, link, size, url, length, indexer, attrs }: Item): Result | undefined {
  // A magnet needs no key in it. A torrent file is next: of a private tracker a bare hash finds nobody.
  const hash = /^[0-9a-f]{40}$/i.test(attrs.infohash ?? "") ? `magnet:?xt=urn:btih:${attrs.infohash}&dn=${encodeURIComponent(title)}` : "";
  const found = [attrs.magneturl, url, link, hash].find((it) => it && /^(magnet:|https?:\/\/)/i.test(it));
  if (!title || !found) {
    return;
  }
  return {
    title,
    link: found,
    bytes: count(size) ?? count(attrs.size) ?? count(length) ?? 0,
    seeders: count(attrs.seeders),
    peers: count(attrs.leechers) ?? count(attrs.peers),
    indexer,
  };
}

/** Both lists, each torrent once, the best seeded first. */
export function merge(known: ReadonlyArray<Result>, more: ReadonlyArray<Result>): Array<Result> {
  const all = new Map([...known, ...more].map((result) => [result.link, result]));
  return Array.from(all.values()).sort((a, b) => (b.seeders ?? -1) - (a.seeders ?? -1));
}
