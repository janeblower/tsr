import assert from "node:assert/strict";
import { test } from "node:test";
import { flush } from "solid-js";
import { size, speed } from "./format.ts";
import { plural, setLang } from "./i18n.ts";

void test("numbers read as people write them", () => {
  setLang("en");
  flush();
  assert.deepEqual([0, 1023, 1024, 1536, 1024 * 1024 - 1, 150 * 1024 ** 2, 3 * 1024 ** 5].map(size), [
    "0\u00a0B",
    "1,023\u00a0B",
    "1\u00a0KB",
    "1.5\u00a0KB",
    "1\u00a0MB",
    "150\u00a0MB",
    "3,072\u00a0TB",
  ]);
  setLang("ru");
  flush();
  assert.equal(speed(2.5 * 1024 ** 2), "2,5\u00a0МБ/с");
  assert.deepEqual(
    [1, 3, 5, 11, 21].map((count) => plural(count, "файл", "файла", "файлов")),
    ["файл", "файла", "файлов", "файлов", "файл"],
  );
});
