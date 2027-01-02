import assert from "node:assert/strict";
import { test } from "node:test";
import type { Torrent } from "../../shared/types.ts";
import { labels, searchTitle, shortTitle } from "./title.ts";

const hash = "0123456789abcdef0123456789abcdef01234567";

void test("a title is what a torrent is, without how it was made", () => {
  const titles = {
    "[LAMPA] Знакомство с Факерами: Новая глава / Focker In-Law / 2026 / ДБ, ПМ, СТ / 4K, HEVC, HDR10, Dolby Vision P8 / WEB-DL (2160p) | HDRezka":
      "Знакомство с Факерами: Новая глава (2026)",
    "[LAMPA] Как приручить лису (1 сезон: 1-8 серии из 8) / 2025 / WEBRip (1080p)": "Как приручить лису (1 сезон: 1-8 серии из 8) (2025)",
    "Дюна: Часть вторая / Dune: Part Two (Дени Вильнёв / Denis Villeneuve) [2024, США, фантастика, WEB-DL 2160p, HDR10] Dub":
      "Дюна: Часть вторая / Dune: Part Two (2024)",
    "Чудо-Юдо / 2026 / РУ / WEBRip (1080p)": "Чудо-Юдо / 2026 / РУ",
    "Dune.Part.Two.2024.2160p.WEB-DL.DDP5.1.DV.HDR.H.265-FLUX.mkv": "Dune Part Two 2024",
    "Show.S01E02.720p.HDTV.x264-GROUP": "Show S01E02",
    "Blade Runner 2049 (2017) BDRip 1080p": "Blade Runner 2049 (2017)",
    "2012 (2009) [1080p]": "2012 (2009)",
    "[Group] Anime - 05 [1080p]": "Anime - 05",
    "Band - Album (2020) [FLAC]": "Band - Album (2020)",
    "Mr. Robot (US) S02": "Mr. Robot (US) S02",
    "4K Demo": "4K Demo",
    "[LAMPA]": "[LAMPA]",
    "Большие часы (2026)": "Большие часы (2026)",
    [hash]: hash,
  };
  assert.deepEqual(Object.keys(titles).map(shortTitle), Object.values(titles));
});

const marks = (...names: Array<string>): Array<string> => {
  const all = names.map((title, at): Torrent => ({ title, category: "", poster: "", timestamp: 0, hash: String(at), stat: 5 }));
  return [...labels(all).values()].map((label) => label.mark);
};

void test("titles that look the same are told apart", () => {
  assert.deepEqual(marks("Dune.2024.1080p.WEB-DL.x264", "Dune 2024 2160p WEB-DL HDR x265", "Alien 1979 1080p"), ["1080p", "2160p", ""]);
  assert.deepEqual(marks("Dune 2024", "Dune 2024 1080p"), ["", "1080p"]);
  assert.deepEqual(marks("Dune 1080p WEB-DL", "Dune 1080p BDRip", "Dune 2160p WEB-DL"), ["1080p WEB-DL", "1080p BDRip", "2160p"]);
  // The seasons are past what a card shows for sure.
  const show = "Очень длинное название одного сериала про лису";
  assert.deepEqual(marks(`${show} (1 сезон)`, `${show} (2 сезон)`), ["1 сезон", "2 сезон"]);
  // The same words, yet other names.
  assert.deepEqual(marks("Film 1080p AAC", "Film AAC 1080p"), ["Film 1080p AAC", "Film AAC 1080p"]);
  assert.deepEqual(marks("Film", "Film"), ["", ""]);
});

void test("a name without end does not hold the list up", () => {
  const start = performance.now();
  for (const part of [" ", "(", "( / ", "1 a ", "[ "]) {
    const names = ["b", "c", "b c"].map((end) => `Film ${part.repeat(50_000)}${end}`);
    assert.equal(marks(...names).length, 3);
  }
  assert.ok(performance.now() - start < 2000);
});

void test("a poster is looked for without the season and the year", () => {
  assert.equal(searchTitle("Sintel.2010.2160p.BluRay.x265"), "Sintel");
  assert.equal(searchTitle("Breaking.Open.S01-S02.1080p.WEB-DL"), "Breaking Open");
  assert.equal(searchTitle("1917.2019.1080p.BluRay"), "1917");
  // Safari before 16.4 has no lookbehind, and would refuse the whole page for one.
  assert.doesNotMatch(String(searchTitle), /\(\?<[=!]/);
});
