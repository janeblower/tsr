import assert from "node:assert/strict";
import { beforeEach, test } from "node:test";
import { flush } from "solid-js";
import type { Setting, SettingsDocument } from "../../shared/types.ts";
import type { Form } from "./form.ts";
import { createForm, discard, edits, SECRETS } from "./form.ts";

const plain = <T>(value: T): Setting<T> => ({ value, default: value, source: "default" });

const given = (writable: boolean): SettingsDocument => ({
  version: "",
  file: "config.json",
  writable,
  settings: {
    cache: { value: 256, default: 64, source: "session", config: { value: 128, source: "env" } },
    preload: plain(128),
    download_limit: writable
      ? { value: 500, default: null, source: "file" }
      : { value: 500, default: null, source: "session", config: { value: null, source: "file" } },
    auth: { value: "***", default: null, source: "session", config: { source: "env" } },
    s3_secret_key: { value: "***", default: null, source: "session", config: { source: "default" } },
    tmdb_key: plain(null),
    torznab_key: plain(null),
    torznab_urls: plain([]),
    connections: plain(50),
    peer_port: plain(0),
    listen: plain("127.0.0.1:8090"),
    listen_tls: plain(null),
    cert: plain(null),
    key: plain(null),
    no_auth: plain(false),
    hosts: plain([]),
    trusted_proxies: plain([]),
    mdns: plain(true),
    mdns_name: plain("TSR nas"),
    read_ahead: plain(75),
    by_time: plain(false),
    seconds_ahead: plain(45),
    seconds_behind: plain(15),
    disconnect_timeout: plain(30),
    upload_limit: plain(null),
    dht: plain(true),
    pex: plain(true),
    utp: plain(true),
    encryption: plain("auto"),
    encryption_thread: plain(false),
    ipv6: plain("auto"),
    trackers: plain(null),
    trackers_url: plain(null),
    own_trackers: plain(true),
    tmdb_url: plain("https://api.themoviedb.org"),
    tmdb_image_url: plain("https://image.tmdb.org"),
    downloads: plain("/downloads"),
    s3_endpoint: plain(null),
    s3_region: plain(null),
    s3_bucket: plain(null),
    s3_prefix: plain(null),
    s3_access_key: plain(null),
    log: plain("info"),
  },
});

const change: Form["change"] = (key, value) => {
  createForm(() => given(true)).change(key, value);
  flush();
};

beforeEach(() => {
  discard();
  flush();
});

void test("what a restart would bring back is asked for as such", () => {
  const form = createForm(() => given(true));
  assert.ok(form.isPassing("cache"));
  change("cache", 300);
  assert.deepEqual([form.now("cache"), form.configOf("cache"), form.isPassing("cache")], [300, 128, true]);
  // The same value as an own one would stay until a restart.
  change("cache", 128);
  assert.deepEqual(Object.entries(edits()), [["cache", undefined]]);
  assert.deepEqual([form.now("cache"), form.now("preload"), form.isPassing("cache")], [128, 64, false]);
  change("auth", undefined);
  change("s3_secret_key", undefined);
  assert.deepEqual([form.now("auth"), form.now("s3_secret_key")], ["***", null]);
  change("cache", 256);
  change("connections", undefined);
  assert.deepEqual(Object.keys(edits()), ["auth", "s3_secret_key"]);
});

void test("an edit lasts only until a restart where there is no file to keep it", () => {
  const [kept, passing] = [createForm(() => given(true)), createForm(() => given(false))];
  change("connections", 60);
  change("download_limit", null);
  assert.deepEqual([kept.isPassing("connections"), kept.isPassing("download_limit")], [false, false]);
  assert.deepEqual([passing.isPassing("connections"), passing.isPassing("download_limit")], [true, true]);
  assert.equal(passing.configOf("download_limit"), null);
});

void test("the usual preload goes by the memory there is by then", () => {
  const document = given(true);
  document.settings.preload = { value: 100, default: 128, source: "session", config: { value: 64, source: "default" } };
  const form = createForm(() => document);
  form.change("preload", 64);
  flush();
  // A restart would make it 64, but until then half of 256 is 128.
  assert.deepEqual(Object.entries(edits()), [["preload", 64]]);
  form.change("preload", undefined);
  flush();
  assert.equal(form.now("preload"), 128);
});

void test("less memory leaves the preload that was set", () => {
  const document = given(true);
  document.settings.preload = { value: 200, default: 128, source: "file" };
  const form = createForm(() => document);
  form.change("cache", 64);
  flush();
  assert.deepEqual([form.edits(), form.now("preload")], [{ cache: 64 }, 200]);
});

void test("a password taken off until a restart can be given back", () => {
  const document = given(true);
  for (const secret of SECRETS) {
    document.settings[secret] = { value: null, default: null, source: "session", config: { source: "env" } };
  }
  const form = createForm(() => document);
  for (const secret of SECRETS) {
    form.change(secret, undefined);
    flush();
    assert.equal(form.now(secret), "***", secret);
  }
  // It is what the start says of the password that keeps this out of the file.
  form.change("no_auth", true);
  flush();
  assert.ok(form.isPassing("no_auth"));
});

void test("a password over a start without one lasts until a restart", () => {
  const document = given(true);
  document.settings.auth = plain(null);
  document.settings.no_auth = { value: true, default: false, source: "env" };
  const form = createForm(() => document);
  form.change("auth", "me:x");
  form.change("no_auth", false);
  flush();
  assert.deepEqual([form.isPassing("auth"), form.configOf("auth")], [true, null]);
  document.settings.no_auth = { value: true, default: false, source: "file" };
  assert.ok(!form.isPassing("auth"));
  document.settings.no_auth = { value: false, default: false, source: "env" };
  assert.ok(!form.isPassing("auth"));
});
