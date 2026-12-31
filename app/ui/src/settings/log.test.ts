import assert from "node:assert/strict";
import { test } from "node:test";
import type { Setting, SettingSource } from "../types.ts";
import { linesOf, masked, read, reportOf } from "./log.ts";

const LOG = `2026-12-31T08:00:00Z info  tsr 0.6.0 serves http://0.0.0.0:8090
2026-12-31T08:00:01Z warn  tracker a.example: no such key
0123456789abcdef0123456789abcdef
2026-12-31T08:00:02Z debug "Фильм" is wrong
`;

const set = (value: unknown, source: SettingSource = "file"): Setting<unknown> => ({ value, default: null, source });

void test("a line of the log has a time, a level and a text", () => {
  const lines = linesOf(LOG).map(read);
  assert.deepEqual(
    lines.map(({ level }) => level),
    ["info", "warn", "debug"],
  );
  assert.equal(lines[1]?.time?.getTime(), Date.UTC(2026, 11, 31, 8, 0, 1));
  assert.equal(lines[1]?.text, "tracker a.example: no such key\n0123456789abcdef0123456789abcdef");
  assert.equal(lines[2]?.text, '"Фильм" is wrong');
  assert.deepEqual(linesOf(""), []);
  assert.deepEqual(read("odd"), { time: undefined, level: "info", text: "odd" });
});

void test("a report has no secrets", () => {
  const settings = {
    cache: set(128, "env"),
    preload: set(64, "default"),
    ipv6: set("off"),
    listen: set("0.0.0.0:8090", "flag"),
    auth: set("@/run/hush"),
    downloads: set("/home/hush"),
    s3_endpoint: set("https://hush.example"),
    s3_access_key: set("HUSH"),
    trackers: set(["udp://hush.example/hush", "udp://hush"]),
  };
  const counts = {
    buffer: 0,
    buffer_limit: 0,
    torrents: 0,
    viewers: 0,
    peers: 0,
    download_speed: 0,
    upload_speed: 0,
    downloaded: 0,
    uploaded: 7,
  };
  const state = { version: "0.6.0", system: "linux x86_64", uptime: 5, ...counts, log: 3 };
  const report = reportOf(state, settings, masked(LOG), "Browser/1");
  assert.equal(
    report,
    `TSR 0.6.0, linux x86_64
Browser/1

uptime: 5
${Object.entries(counts)
  .map(([name, count]) => `${name}: ${count}`)
  .join("\n")}

cache: 128 (env)
ipv6: off (file)
listen: 0.0.0.0:8090 (flag)
auth: set (file)
downloads: set (file)
s3_endpoint: set (file)
s3_access_key: set (file)
trackers: 2 set (file)

${LOG.replace("0123456789abcdef0123456789abcdef", "01234567…")}`,
  );
});
