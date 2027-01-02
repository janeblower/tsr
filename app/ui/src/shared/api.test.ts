import assert from "node:assert/strict";
import { afterEach, mock, test } from "node:test";
import { flush } from "solid-js";
import { online, probeFile } from "./api.ts";

afterEach(() => mock.restoreAll());

void test("a request nobody waits for is ended, and does not say that the server is away", async () => {
  let asked: AbortSignal | null | undefined;
  mock.method(globalThis, "fetch", (_: string, { signal }: RequestInit) => {
    asked = signal;
    return new Promise((_resolve, reject) => {
      signal?.addEventListener("abort", () => reject(new Error("aborted")));
    });
  });
  const abort = new AbortController();
  const answer = probeFile("", 1, abort.signal);
  abort.abort();
  await assert.rejects(answer);
  flush();
  assert.ok(asked?.aborted);
  assert.ok(online());
});
