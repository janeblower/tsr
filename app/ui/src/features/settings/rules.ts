import type { SettingKey, Settings } from "../../shared/types.ts";
import { t } from "./text.ts";

export type Read = <K extends SettingKey>(key: K) => Settings[K];
export type Mistakes = Partial<Record<SettingKey, string>>;

/** More may well be a slip where it is not known how much there is. In MiB. */
const MUCH_MEMORY = 1024;
const ADDRESS = /^([\d.]+|\[[^\]]+\]):\d{1,5}$/;
const LOCAL_NAMES = [".local", ".lan", ".home.arpa"];

const isLoopback = (address: string): boolean => /^(127\.|\[::1\]:)/.test(address);

/** Whether two addresses cannot be served at once. */
function clash(one: string, other: string): boolean {
  const [ip, otherIp] = [one, other].map((address) => address.slice(0, address.lastIndexOf(":")));
  const samePort = one.slice(one.lastIndexOf(":")) === other.slice(other.lastIndexOf(":"));
  return samePort && (ip === otherIp || [ip, otherIp].some((every) => every === "0.0.0.0" || every === "[::]"));
}

const plain = (name: string): string => name.toLowerCase().replace(/\.$/, "");

/** Whether the server answers to this name without a password, as its access.rs has it. */
function isKnown(host: string, hosts: ReadonlyArray<string>): boolean {
  const name = plain(host);
  return (
    /^[\d.]+$|^\[/.test(name) ||
    !name.includes(".") ||
    LOCAL_NAMES.some((local) => name.endsWith(local)) ||
    hosts.some((known) => plain(known) === name)
  );
}

const isAddress = (value: string): boolean => /^https?:\/\/[^/?#@\s]+(\/[^?#\s]*)?$/i.test(value);

/** What the server would refuse, said in the language of the page. The rest it says itself. */
export function mistakes(now: Read): Mistakes {
  const found: Mistakes = {};
  if (now("cache") < 16) {
    found.cache = t().atLeast(16);
  }
  if (now("download_limit") === 0) {
    found.download_limit = t().stopsLoading;
  }
  if (now("connections") < 5 || now("connections") > 200) {
    found.connections = t().between(5, 200);
  }
  const port = now("peer_port");
  if (port !== 0 && (port < 1024 || port > 65_535)) {
    found.peer_port = t().portForm;
  }
  if (now("disconnect_timeout") < 5 || now("disconnect_timeout") > 3600) {
    found.disconnect_timeout = t().between(5, 3600);
  }
  const auth = now("auth");
  if (auth !== null && !/^(@.+|[^:]*:.+|\*\*\*)$/s.test(auth)) {
    found.auth = t().accountForm;
  }
  for (const name of ["trackers_url", "tmdb_url", "tmdb_image_url"] as const) {
    // A path is added to the others.
    const value = name === "trackers_url" ? (now(name)?.replace(/\?.*/, "") ?? null) : now(name);
    if (value !== null && !isAddress(value)) {
      found[name] = t().endpointForm;
    }
  }
  if (!(now("torznab_urls") ?? []).every((url) => isAddress(url))) {
    found.torznab_urls = t().endpointForm;
  }
  if (now("s3_endpoint") !== null && !isAddress(now("s3_endpoint") ?? "")) {
    found.s3_endpoint = t().endpointForm;
  } else if ((now("s3_endpoint") === null) !== (now("s3_bucket") === null)) {
    found[now("s3_bucket") === null ? "s3_bucket" : "s3_endpoint"] = t().bucketToo;
  }
  const [listen, tls] = [now("listen"), now("listen_tls")];
  if (!ADDRESS.test(listen)) {
    found.listen = t().listenForm;
  }
  const secure = (["listen_tls", "cert", "key"] as const).filter((name) => now(name) === null);
  if (secure.length < 3) {
    for (const name of secure) {
      found[name] = t().together;
    }
  }
  if (tls !== null && !ADDRESS.test(tls)) {
    found.listen_tls = t().listenForm;
  } else if (tls !== null && clash(listen, tls)) {
    found.listen_tls = t().samePort;
  }
  const seen = [listen, tls].some((address) => address !== null && !isLoopback(address));
  if (now("no_auth") && auth !== null) {
    found.no_auth = t().contradiction;
  } else if (seen && !now("no_auth") && auth === null) {
    found.auth = t().needPassword;
  }
  return found;
}

type Page = { protocol: string; hostname: string };

/** Whether the page is open on the computer of the server. */
export const isNear = ({ hostname }: Page): boolean => hostname === "localhost" || isLoopback(`${hostname}:`);

/**
 * Where the page is once the server listens at these addresses; nothing if that is out of its reach.
 * `name` is what to call a server that is open to the network.
 */
export function newPlace(page: Page, listen: string, secure: string | null, name = page.hostname): string | undefined {
  const isReached = (address: string | null): address is string => address !== null && (isNear(page) || !isLoopback(address));
  const isSecure = isReached(secure) && (page.protocol === "https:" || !isReached(listen));
  const address = isSecure ? secure : listen;
  if (!isReached(address)) {
    return undefined;
  }
  const at = address.lastIndexOf(":");
  const every = /^(0\.0\.0\.0|\[::\]):/.test(address);
  const host = isLoopback(address) ? page.hostname : every ? name : address.slice(0, at);
  return `${isSecure ? "https" : "http"}://${host}${address.slice(at)}`;
}

/** What may shut people out, let everyone in or take the `memory` there is once the settings go from one to the other. */
export function dangers(before: Read, after: Read, page: Page, memory?: number): Array<string> {
  const found: Array<string> = [];
  if (after("cache") > (memory === undefined ? MUCH_MEMORY : memory / 2) && after("cache") > before("cache")) {
    found.push(t().muchMemory(after("cache")));
  }
  const [listen, auth] = [after("listen"), after("auth")];
  const [was, place] = [before, after].map((read) => newPlace(page, read("listen"), read("listen_tls")));
  const closes = isLoopback(listen) && !isLoopback(before("listen"));
  if ((place === undefined && was !== undefined) || (closes && isNear(page))) {
    found.push(t().hidden);
  } else if (closes || (was === undefined ? listen !== before("listen") : place !== was)) {
    // To a TV `localhost` is the TV.
    const told = isNear(page) ? newPlace(page, listen, after("listen_tls"), t().serverIp) : place;
    found.push(t().moved(told ?? listen));
  }
  if (auth !== null && auth !== before("auth")) {
    found.push(t().newPassword);
  }
  if (after("no_auth") && !before("no_auth")) {
    found.push(t().open);
  }
  const answered = before("auth") !== null || isKnown(page.hostname, before("hosts"));
  if (auth === null && answered && !isKnown(page.hostname, after("hosts"))) {
    found.push(t().unnamed(page.hostname));
  }
  return found;
}
