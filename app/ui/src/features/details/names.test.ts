import assert from "node:assert/strict";
import { test } from "node:test";
import { episodes, folders } from "../player/media.ts";
import { distinct, nameParts, readNames, seasons, shared, unfinished } from "./names.ts";

const list = (paths: Array<string>): Array<{ id: number; path: string }> => paths.map((path, at) => ({ id: at + 1, path }));

const told = (path: string): string => {
  const { season = "", episode = "", until, title, tags } = nameParts(path);
  return [season, until ? `${episode}-${until}` : episode, title, tags.join(" ")].join("|");
};

void test("a name tells the season, the episode, the title and the quality", () => {
  for (const [path, parts] of [
    ["Show/Season 1/Show.S01E03.webm", "1|3||"],
    ["Show.S02E10.The.Pilot.1080p.WEB-DL.x265.mkv", "2|10|The Pilot|1080p WEB-DL HEVC"],
    ["Show_s01e01-e02_720p.mkv", "1|1-2||720p"],
    ["Show.S01E03-720p.mkv", "1|3||720p"],
    ["Show S01E03 2019.mkv", "1|3|2019|"],
    ["Show 1x05.avi", "1|5||"],
    ["Шоу/Сезон 2/03. Дом.mkv", "2|3|Дом|"],
    ["Шоу (2 сезон)/5 серия.mkv", "2|5||"],
    ["Show/S03/01.mkv", "3|1||"],
    ["Show S01-S03/Bonus.mkv", "|||"],
    ["Шоу 1-3 сезон/s02e04.mkv", "2|4||"],
    ["WALL-E.2008.1080p.mkv", "||WALL-E (2008)|1080p"],
    ["[Group] Anime - 07 [1080p][HEVC].mkv", "|7||1080p HEVC"],
    ["Big.Clock.2026.webm", "||Big Clock (2026)|"],
    ["Blade.Runner.2049.2017.2160p.UHD.BDRemux.DV.HDR10.HEVC.mkv", "||Blade Runner 2049 (2017)|2160p Remux Dolby Vision HDR HEVC"],
    ["1917.2019.BDRip.mkv", "||1917 (2019)|BluRay"],
    ["12 Angry Men (1957) [1080p].mkv", "||12 Angry Men (1957)|1080p"],
    ["Фильм HDRip.avi", "||Фильм|HDRip"],
    ["<img src=x onerror=alert(1)>.mkv", "|||"],
    ["VID_20190101_120000.mp4", "|||"],
  ] as const) {
    assert.equal(told(path), parts, path);
  }
});

const groups = (paths: Array<string>): Array<unknown> => {
  const tree = folders(list(paths));
  return seasons(tree, episodes(tree), readNames(list(paths))).map(({ season, path, files }) => [
    season,
    path,
    files.map((file) => file.id),
  ]);
};

void test("groups stay the same while what was watched is left out", () => {
  const paths = ["A/A.S01E01.mkv", "A/A.S02E01.mkv", "A/A.S02E02.mkv"];
  const tree = folders(list(paths));
  const all = seasons(tree, episodes(tree), readNames(list(paths)));
  const left = unfinished(all, new Map([1, 2].map((id) => [id, 0])));
  assert.equal(left.length, 1);
  assert.equal(left[0], all[1]);
});

void test("episodes go by seasons, whatever folders they are in", () => {
  assert.deepEqual(groups(["A/A.S02E01.mkv", "A/A.S01E02.mkv", "A/A.S01E01.mkv", "A/A.S01E01.srt", "A/Subs/A.S01E01.srt"]), [
    [1, "", [3, 2]],
    [2, "", [1]],
  ]);
  assert.deepEqual(groups(["A/Season 1/1.mkv", "A/Season 2/1.mkv", "A/Extra/Making of.mkv"]), [
    [undefined, "Extra", [3]],
    [1, "Season 1", [1]],
    [2, "Season 2", [2]],
  ]);
});

void test("tags of all are told once", () => {
  const files = list(["A/A.S01E01.1080p.HEVC.mkv", "A/A.S01E02.1080p.mkv"]);
  assert.deepEqual(shared(readNames(files)), ["1080p"]);
});

void test("names that do not tell files apart are left as they are", () => {
  const all = list(["A.S01E01.mkv", "A.S01E01.other.mkv", "A.S01E02.v1.mkv", "A.S01E02.v1.avi", "A.S01E03.srt", "A.mkv"]);
  assert.deepEqual([...distinct([{ path: "", files: all }], readNames(all)).keys()], [1, 2]);
});

void test("a name without end is read at once", () => {
  const start = performance.now();
  assert.equal(nameParts(`Show S01E02 a${" ".repeat(200_000)}b.mkv`).episode, 2);
  assert.ok(performance.now() - start < 1000);
});
