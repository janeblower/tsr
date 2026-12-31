import assert from "node:assert/strict";
import { test } from "node:test";
import { letsGo } from "./sheet.ts";

void test("a sheet goes away when it is pulled far or quickly", () => {
  assert.equal(letsGo(250, 600, 2000), true);
  assert.equal(letsGo(60, 600, 80), true);
  assert.equal(letsGo(60, 600, 800), false);
  assert.equal(letsGo(10, 600, 5), false);
  assert.equal(letsGo(0, 600, 0), false);
});
