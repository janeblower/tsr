import { createSignal } from "solid-js";

export const STATS_TABS = ["overview", "torrents", "peers", "network", "cache", "server"] as const;
export type StatsTab = (typeof STATS_TABS)[number];

export type Route = { page: "torrents" } | { page: "torrent"; hash: string } | { page: "stats"; tab: StatsTab; hash?: string };

export const TORRENTS = "#/";
export const STATS = "#/stats";
/** What they tell of one torrent. */
export const statsOf = (hash: string): string => `${STATS}/torrents/${hash}`;
export const torrentHref = (hash: string): string => `#/torrent/${hash}`;
/** The same page, but it begins to play. */
export const playHref = (hash: string): string => `${torrentHref(hash)}/play`;

export function parse(address: string): Route {
  const hash = /^#\/torrent\/([0-9a-f]{40})(?:\/play)?$/i.exec(address)?.[1];
  if (hash) {
    return { page: "torrent", hash: hash.toLowerCase() };
  }
  const stats = /^#\/stats(?:\/([a-z]+))?(?:\/([0-9a-f]{40}))?$/i.exec(address);
  if (stats) {
    const tab = STATS_TABS.find((known) => known === stats[1]) ?? "overview";
    return { page: "stats", tab, hash: tab === "torrents" ? stats[2]?.toLowerCase() : undefined };
  }
  return { page: "torrents" };
}

const [route, setRoute] = createSignal<Route>(parse(globalThis.location?.hash || ""));
export { route };

/** What was open before the statistics; unknown if they were opened by a link. */
let under: Route | undefined;

/** Shows the page of an address that is already in the history. */
export function arrive(address: string): void {
  const now = route();
  if (now.page !== "stats") {
    under = now;
  }
  setRoute(parse(address));
}

/** Fires no `hashchange`: that one means the user went back, and closes the settings. */
export function go(href: string): void {
  history.pushState(null, "", href);
  arrive(href);
}

/** Where closing a page leads; nowhere from the list, which is under all others. */
export function wayOut(now: Route, before: Route | undefined): string | undefined {
  if (now.page === "torrents") {
    return undefined;
  }
  // Statistics opened by a link may still tell of one torrent.
  const back = now.page === "stats" ? (before ?? now) : undefined;
  return back && "hash" in back && back.hash ? torrentHref(back.hash) : TORRENTS;
}

/** Closes the page that is open. */
export function leave(): void {
  const out = wayOut(route(), under);
  if (out) {
    go(out);
  }
}

let handedOver = -Infinity;

/** Called before a link to a player: the browser fires `beforeunload`, though the page stays. */
export const handOver = (): void => void (handedOver = performance.now());

// Firefox fires `beforeunload` a little after the click.
export const isHandingOver = (): boolean => performance.now() - handedOver < 1000;

/** Opens a link to a player where there is none to follow. */
export function launch(href: string): void {
  handOver();
  location.assign(href);
}
