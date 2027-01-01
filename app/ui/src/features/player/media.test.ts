import assert from "node:assert/strict";
import { test } from "node:test";
import { canWatch, choosePlayer, episodes, folders, grid, isExtra, listPlayers, players, resumeAt, upNext } from "./media.ts";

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
  assert.deepEqual(
    [5, 700, 2900].map((time) => resumeAt(time, 3000)),
    [0, 700, 0],
  );
  assert.equal(folders([{ id: 1, path: "Show/S1/e1.mkv" }])[0]?.path, "");
});

const intent = (start: string): string =>
  `intent://tv:8090/stream/a%3B.mkv?link=1&index=1&play#Intent;scheme=http;action=android.intent.action.VIEW;type=video/*;S.title=a%3B.mkv;${start}end`;

void test("a device gets links it can open", () => {
  const url = "http://tv:8090/stream/a%3B.mkv?link=1&index=1&play";
  const coded = "url=http%3A%2F%2Ftv%3A8090%2Fstream%2Fa%253B.mkv%3Flink%3D1%26index%3D1%26play";
  const links = (agent: string, time = 0, touches = 0): Array<string> =>
    players(url, "x/a;.mkv", agent, time, touches).map((player) => player.href);
  assert.deepEqual(links("Windows NT 10.0"), [`potplayer:${url}`, `${url}&m3u`]);
  assert.deepEqual(links("Linux; Android 14"), [intent("")]);
  assert.deepEqual(links("Linux; Android 14", 61.5), [intent("i.position=61000;")]);
  const phone = links("iPhone; CPU iPhone OS 18_0 like Mac OS X", 61.5);
  assert.deepEqual(phone, [
    `infuse://x-callback-url/play?${coded}&position=61&filename=a%3B.mkv`,
    `vlc-x-callback://x-callback-url/stream?${coded}`,
    `senplayer://x-callback-url/play?${coded}`,
    `open-vidhub://x-callback-url/play?${coded}`,
  ]);
  assert.deepEqual(links("Macintosh; Intel Mac OS X 10_15_7", 61.5, 5), phone);
  assert.deepEqual(links("Macintosh; Intel Mac OS X 10_15_7"), [
    `iina://weblink?${coded}`,
    `infuse://x-callback-url/play?${coded}&filename=a%3B.mkv`,
    `${url}&m3u`,
    `senplayer://x-callback-url/play?${coded}`,
    `open-vidhub://x-callback-url/play?${coded}`,
  ]);
  assert.deepEqual(links("Linux; Tizen 7"), []);
  // What a browser hands over is the address as it writes it.
  for (const link of links("Windows NT 10.0").slice(0, 1).concat(phone)) {
    assert.equal(new URL(link).href, link);
  }
});

void test("several files go to the players that take them", () => {
  const files = [1, 2].map((id) => ({ url: `http://tv/${id}`, path: `Show/e${id}.mkv` }));
  const links = (agent: string, list = files): Array<string> => listPlayers("http://tv/all.m3u", list, agent, 0).map((one) => one.href);
  assert.deepEqual(links("Macintosh"), [
    "iina://weblink?url=http%3A%2F%2Ftv%2Fall.m3u",
    "infuse://x-callback-url/play?url=http%3A%2F%2Ftv%2F1&filename=e1.mkv&url=http%3A%2F%2Ftv%2F2&filename=e2.mkv",
  ]);
  assert.deepEqual(links("Windows NT 10.0"), []);
  // A link too long for the system is cut between files, and never in one.
  const many = Array.from({ length: 5000 }, (_, id) => ({ url: `http://tv/${id}`, path: "e.mkv" }));
  const long = links("iPhone", many)[0] || "";
  assert.ok(long.length <= 65_536 && long.endsWith("&filename=e.mkv"), `${long.length}`);
  assert.deepEqual(
    (["Infuse", "VLC", "VidHub"] as const).map((name) => isExtra(name, "Macintosh", 0)),
    [false, true, true],
  );
});

void test("where watching copies the link, only films and music are watched", () => {
  choosePlayer("copy");
  assert.deepEqual(["a.mkv", "a.flac", "a.srt", "a.txt"].map(canWatch), [true, true, false, false]);
  choosePlayer();
});

void test("the map holds every piece and stays low", () => {
  for (const [width, pieces] of [
    [1300, 1],
    [1300, 3000],
    [330, 200_000],
  ] as const) {
    const { cell, columns, rows, share } = grid(width, pieces, 240);
    assert.ok(columns * rows * share >= pieces && rows * cell <= 240 && columns * cell <= width, `${width} ${pieces}`);
  }
});
