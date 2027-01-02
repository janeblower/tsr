import assert from "node:assert/strict";
import { test } from "node:test";
import type { Settings } from "../../shared/types.ts";
import type { Read } from "./rules.ts";
import { dangers, mistakes, newPlace } from "./rules.ts";
import { t } from "./text.ts";

const DEFAULTS: Settings = {
  listen: "127.0.0.1:8090",
  listen_tls: null,
  cert: null,
  key: null,
  auth: null,
  no_auth: false,
  hosts: [],
  trusted_proxies: [],
  mdns: true,
  mdns_name: "TSR nas",
  cache: 64,
  read_ahead: 75,
  by_time: false,
  seconds_ahead: 45,
  seconds_behind: 15,
  preload: 32,
  connections: 50,
  peer_port: 0,
  disconnect_timeout: 30,
  download_limit: null,
  upload_limit: null,
  dht: true,
  pex: true,
  utp: true,
  encryption: "auto",
  encryption_thread: false,
  ipv6: "auto",
  trackers: null,
  trackers_url: null,
  own_trackers: true,
  tmdb_url: "https://api.themoviedb.org",
  tmdb_image_url: "https://image.tmdb.org",
  downloads: "/downloads",
  s3_endpoint: null,
  s3_region: null,
  s3_bucket: null,
  s3_prefix: null,
  s3_access_key: null,
  s3_secret_key: null,
  tmdb_key: null,
  torznab_key: null,
  torznab_urls: [],
  log: "info",
};

const having =
  (change: Partial<Settings>): Read =>
  (key) =>
    ({ ...DEFAULTS, ...change })[key];

const keys = (change: Partial<Settings>): Array<string> => Object.keys(mistakes(having(change)));

void test("what the server would refuse is found at its field", () => {
  assert.deepEqual(keys({}), []);
  assert.deepEqual(keys({ cache: 15, connections: 201, disconnect_timeout: 4 }), ["cache", "connections", "disconnect_timeout"]);
  assert.deepEqual(
    [1, 1023, 1024, 65_535, 65_536].filter((port) => keys({ peer_port: port }).length > 0),
    [1, 1023, 65_536],
  );
  assert.deepEqual(keys({ cache: 32 }), []);
  assert.deepEqual(keys({ cache: 32, preload: 32, download_limit: 0 }), ["download_limit"]);
  assert.deepEqual(keys({ auth: "me" }), ["auth"]);
  assert.deepEqual(keys({ auth: "@users" }), []);
  assert.deepEqual(keys({ cert: "a.pem" }), ["listen_tls", "key"]);
  assert.deepEqual(keys({ listen: "0.0.0.0:8090" }), ["auth"]);
  assert.deepEqual(keys({ listen_tls: "[::]:443", cert: "a", key: "b" }), ["auth"]);
  assert.deepEqual(keys({ listen: "0.0.0.0:8090", auth: "***" }), []);
  assert.deepEqual(keys({ no_auth: true, auth: "***" }), ["no_auth"]);
  assert.deepEqual(keys({ listen: "nas" }), ["listen", "auth"]);
  const secure = { auth: "***", cert: "a", key: "b" };
  assert.deepEqual(keys({ ...secure, listen_tls: "[::1]" }), ["listen_tls"]);
  assert.deepEqual(keys({ ...secure, listen_tls: "0.0.0.0:8090" }), ["listen_tls"]);
  assert.deepEqual(keys({ ...secure, listen_tls: "127.0.0.2:8090" }), []);
  assert.deepEqual(keys({ s3_endpoint: "http://nas:9000" }), ["s3_bucket"]);
  assert.deepEqual(keys({ s3_bucket: "films" }), ["s3_endpoint"]);
  assert.deepEqual(keys({ s3_bucket: "films", s3_endpoint: "nas:9000" }), ["s3_endpoint"]);
  assert.deepEqual(keys({ s3_bucket: "films", s3_endpoint: "https://s3.example/base" }), []);
  assert.deepEqual(keys({ tmdb_url: "mirror.example", trackers_url: "https://a.example/list.txt" }), ["tmdb_url"]);
  assert.deepEqual(keys({ tmdb_url: "https://a.example?b=1", trackers_url: "https://a.example/list?b=1" }), ["tmdb_url"]);
  assert.deepEqual(keys({ trackers_url: "a.example/list?b=1" }), ["trackers_url"]);
});

const NAS = { protocol: "http:", hostname: "nas" };

void test("losing access is warned of", () => {
  const open = { listen: "0.0.0.0:8090", auth: "***" };
  const warned = (change: Partial<Settings>, hostname = "10.0.0.2", from: Partial<Settings> = open): Array<string> =>
    dangers(having(from), having({ ...from, ...change }), { protocol: "http:", hostname });
  assert.deepEqual(warned({ cache: 128, hosts: ["a.example"] }), []);
  assert.deepEqual(warned({ cache: 2048 }), [t().muchMemory(2048)]);
  assert.deepEqual(dangers(having({}), having({ cache: 2048 }), NAS, 4096), []);
  assert.deepEqual(dangers(having({}), having({ cache: 300 }), NAS, 512), [t().muchMemory(300)]);
  assert.deepEqual(warned({ listen: "127.0.0.1:8090" }), [t().hidden]);
  assert.deepEqual(warned({ listen: "0.0.0.0:80", auth: "me:x" }), [t().moved("http://10.0.0.2:80"), t().newPassword]);
  assert.deepEqual(warned({ listen: "10.0.0.3:8090" }), [t().moved("http://10.0.0.3:8090")]);
  assert.deepEqual(warned({ listen: "[::]:8090" }), []);
  const home = { ...open, listen: "127.0.0.1:8090" };
  assert.deepEqual(warned({ listen: "0.0.0.0:8090" }, "localhost", home), []);
  assert.deepEqual(warned({ listen: "0.0.0.0:80" }, "localhost", home), [t().moved(`http://${t().serverIp}:80`)]);
  assert.deepEqual(warned({ listen: "127.0.0.1:80" }, "localhost", home), [t().moved("http://localhost:80")]);
  assert.deepEqual(warned({ listen: "127.0.0.1:8090" }, "localhost"), [t().hidden]);
  // One of the two addresses is still open.
  const both = having({ ...open, listen_tls: "0.0.0.0:443" });
  const pages = ["https:", "http:"].map((protocol) => ({ protocol, hostname: "nas" }));
  for (const page of pages) {
    assert.deepEqual(dangers(both, having({ listen: "127.0.0.1:8090", listen_tls: "0.0.0.0:443" }), page), [t().moved("https://nas:443")]);
  }
  const [secure, usual] = pages.map((page) => dangers(both, having({ ...open, listen_tls: "127.0.0.1:443" }), page));
  assert.deepEqual([secure, usual], [[t().moved("http://nas:8090")], []]);
  const [last] = pages.map((page) => dangers(having({ listen_tls: "0.0.0.0:443" }), having({ listen_tls: "127.0.0.1:443" }), page));
  assert.deepEqual(last, [t().hidden]);
  // It is a proxy that leads there.
  assert.deepEqual(warned({ listen: "127.0.0.1:80" }, "tv.example", home), [t().moved("127.0.0.1:80")]);
  assert.deepEqual(warned({ listen_tls: "0.0.0.0:443" }, "tv.example", home), []);
  const free = { auth: null, no_auth: true };
  assert.deepEqual(warned(free), [t().open]);
  assert.deepEqual(warned(free, "tv.example"), [t().open, t().unnamed("tv.example")]);
  assert.deepEqual(warned({ ...free, hosts: ["TV.example"] }, "tv.example"), [t().open]);
  assert.deepEqual(warned({ hosts: [] }, "tv.example", { ...free, hosts: ["tv.example"] }), [t().unnamed("tv.example")]);
});

void test("the page finds the server where it moves", () => {
  const secure = { protocol: "https:", hostname: "nas" };
  const near = { protocol: "http:", hostname: "localhost" };
  assert.equal(newPlace(NAS, "0.0.0.0:80", null), "http://nas:80");
  assert.equal(newPlace(NAS, "[::]:80", "0.0.0.0:443"), "http://nas:80");
  assert.equal(newPlace(NAS, "10.0.0.3:80", null), "http://10.0.0.3:80");
  assert.equal(newPlace(NAS, "127.0.0.1:80", null), undefined);
  assert.equal(newPlace(near, "127.0.0.1:80", null), "http://localhost:80");
  assert.equal(newPlace(secure, "0.0.0.0:80", "0.0.0.0:443"), "https://nas:443");
  assert.equal(newPlace(secure, "0.0.0.0:80", null), "http://nas:80");
  assert.equal(newPlace(secure, "0.0.0.0:80", "127.0.0.1:443"), "http://nas:80");
  assert.equal(newPlace(NAS, "127.0.0.1:80", "0.0.0.0:443"), "https://nas:443");
  assert.equal(newPlace(secure, "127.0.0.1:80", "127.0.0.1:443"), undefined);
});
