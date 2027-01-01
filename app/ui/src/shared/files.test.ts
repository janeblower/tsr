import assert from "node:assert/strict";
import { test } from "node:test";
import { episodes, folders, upNext } from "./files.ts";

const files = ["Show/S2/e1.mkv", "Show/S1/e10.mkv", "Show/S1/e2.mkv", "Show/S1/e2.rus.mka", "Show/info.txt"].map((path, at) => ({
  id: at + 1,
  path,
}));

void test("files go by folders, and what to watch goes on after the last watched", () => {
  const all = folders(files);
  assert.deepEqual(
    all.map((folder) => [folder.path, folder.files.map((file) => file.id)]),
    [
      ["", [5]],
      ["S1", [3, 4, 2]],
      ["S2", [1]],
    ],
  );
  const list = episodes(all);
  assert.deepEqual(
    [[], [3], [2], [1, 3]].map((viewed) => upNext(list, new Map(viewed.map((id) => [id, 0])))?.id),
    [3, 2, 1, undefined],
  );
  assert.equal(
    upNext(
      list,
      new Map([
        [3, 0],
        [2, 700],
      ]),
    )?.id,
    2,
  );
  assert.equal(folders([{ id: 1, path: "Show/S1/e1.mkv" }])[0]?.path, "");
});
