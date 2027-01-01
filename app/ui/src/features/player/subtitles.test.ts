import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { setLang } from "../../shared/i18n.ts";
import { findSubtitles, loadSubtitles } from "./subtitles.ts";

/** The labels for each film of a torrent. */
function found(paths: ReadonlyArray<string>): Record<string, Array<string>> {
  const files = paths.map((path, at) => ({ id: at + 1, path }));
  const films = files.filter((file) => /\.(?:mkv|mp4)$/.test(file.path));
  return Object.fromEntries(films.map((film) => [film.path, findSubtitles(files, film).map((one) => one.label)]));
}

void test("one film takes any subtitles, the language of the page first", () => {
  setLang("ru");
  const paths = [
    "Film/Film.2020.mkv",
    "Film/Film.2020.eng.srt",
    "Film/Film.2020.rus.forced.srt",
    "Film/Film.2020.rus.srt",
    "Film/Subs/2_English.srt",
    "Film/Subs/de.VTT",
    "Film/Film.2020.ass",
    "Film/Sample/sample.mkv",
    "Film/Film.2020.sub",
  ];
  const labels = (): Array<string> | undefined => found(paths)["Film/Film.2020.mkv"];
  assert.deepEqual(labels(), ["Русский", "Русский · forced", "English", "English · 2", "Deutsch", "Film.2020.ass"]);
  setLang("en");
  assert.equal(labels()?.[0], "English");
  setLang("ru");
  assert.deepEqual(found(["a/Кино.mkv", "a/Кино.srt", "a/Subs [One & Two]/Кино.srt", "a/Subs/Кино.ass", "a/Subs/Кино.srt"]), {
    "a/Кино.mkv": ["Русский", "Русский 2", "Русский 3", "Русский · One & Two"],
  });
  assert.deepEqual(found(["Casa.mkv", "Subs/La Casa de Papel.srt", "Subs/Casa.es.sdh.srt"]), {
    "Casa.mkv": ["Español · sdh", "La de Papel"],
  });
  const huge = [
    { id: 1, path: "a.mkv" },
    { id: 2, path: "a.srt", length: 1 << 30 },
  ];
  assert.deepEqual(findSubtitles(huge, { id: 1, path: "a.mkv" }), []);
});

void test("episodes take their own subtitles", () => {
  setLang("ru");
  const expected: Record<string, Array<string>> = {
    "Show/Season 1/Show.S01E01.1080p.mkv": ["Русский", "English"],
    "Show/Season 1/Show.S01E02.1080p.mkv": ["Русский", "English · 2"],
    "Show/Season 2/Show.S02E01.1080p.mkv": ["Русский"],
  };
  assert.deepEqual(
    found([
      ...Object.keys(expected),
      "Show/Season 1/Show.S01E01.rus.srt",
      "Show/Subs/show 1x02 rus.srt",
      "Show/Subs/Show.S01E01.eng.srt",
      "Show/Subs/Show.S01E02.1080p/2_English.srt",
      "Show/Season 2/Show.S02E01.ru.ass",
      "Show/Subs/Show.S01E03.rus.srt",
      "Show/Subs/comments.srt",
    ]),
    expected,
  );
  assert.deepEqual(found(["S1/01.mkv", "S1/02.mkv", "S2/01.mkv", "S2/02.mkv", "Subs/S01/01.srt", "S2/01.srt", "Subs/s2e02.srt"]), {
    "S1/01.mkv": ["S01"],
    "S1/02.mkv": [],
    "S2/01.mkv": ["01.srt"],
    "S2/02.mkv": ["s2e02.srt"],
  });
  assert.deepEqual(
    found(["Show 100 - 1 [x.265 5.1].mkv", "Show 100 - 10 [x.265 5.1].mkv", "Subs/Show 100 - 10.srt", "Subs/Show 100 - 01.srt"]),
    {
      "Show 100 - 1 [x.265 5.1].mkv": ["01"],
      "Show 100 - 10 [x.265 5.1].mkv": ["Show 100 - 10.srt"],
    },
  );
});

void test("films side by side do not mix their subtitles", () => {
  setLang("ru");
  assert.deepEqual(found(["Alien.mkv", "Alien 2.mkv", "Aliens.mkv", "Alien.en.srt", "Alien 2.en.srt", "Aliens.en.srt"]), {
    "Alien.mkv": ["English"],
    "Alien 2.mkv": ["English"],
    "Aliens.mkv": ["English"],
  });
  assert.deepEqual(found(["Rocky 2/Rocky 2.mkv", "Rocky 3/Rocky 3.mkv", "Rocky 3/Subs/2_English.srt", "WALL-E.2008/WALL-E.2008.mkv"]), {
    "Rocky 2/Rocky 2.mkv": [],
    "Rocky 3/Rocky 3.mkv": ["English · 2"],
    "WALL-E.2008/WALL-E.2008.mkv": [],
  });
});

const { fetch } = globalThis;
afterEach(() => {
  globalThis.fetch = fetch;
});

// In a browser it is there.
Object.assign(globalThis, { location: { origin: "http://tv:8090" } });

/** Reads a file as if a server gave it. */
async function load(file: string | Uint8Array<ArrayBuffer>, status = 206): Promise<string> {
  globalThis.fetch = async () => new Response(file, { status });
  return await loadSubtitles("abc", { id: 7, path: "a.srt", length: 1 });
}
const cues = async (file: string | Uint8Array<ArrayBuffer>): Promise<string> => (await load(file)).replace("WEBVTT\n\n", "").trim();

void test("letters are read in any of the usual encodings", async () => {
  const text = "1\r\n00:00:01,000 --> 00:00:02,000\r\nПривет, ёж\r\n";
  const expected = "00:00:01.000 --> 00:00:02.000\nПривет, ёж";
  const wide = Buffer.from(text, "utf16le");
  const old = Uint8Array.from(text, (letter) => {
    const code = letter.charCodeAt(0);
    return letter === "ё" ? 0xb8 : code < 0x80 ? code : code - "А".charCodeAt(0) + 0xc0;
  });
  const files = [text, `\uFEFF${text}`, wide, Buffer.from(`\uFEFF${text}`, "utf16le"), Buffer.from(wide).swap16(), old];
  for (const file of files) {
    assert.equal(await cues(typeof file === "string" ? file : new Uint8Array(file)), expected);
  }
  const cut = new TextEncoder().encode(text.trim()).slice(0, -1);
  assert.equal(await cues(cut), expected.replace("ж", "\uFFFD"));
});

void test("SRT keeps what is slanted, and nothing dangerous", async () => {
  const srt = [
    "1",
    "00:00:05,000 --> 00:00:06,5",
    String.raw`{\an8}<i>Up</i> <font color="red">red</font> & <3`,
    "",
    "goes on --> there",
    "",
    "2",
    "0:00:01.000 -> 0:00:02.000 X1:1",
    "<I>42",
    "3",
    "00:00:09,000 --> 00:00:08,000",
    "backwards",
    "",
    "00:00:10,000 --> 00:00:11,000",
    "<img src=x onerror=alert(1)></i>&lt;b&gt;<script>",
    "x",
    "00:00:12,000 --> 00:00:13,000",
    "",
  ].join("\n");
  assert.equal(
    await cues(srt),
    [
      "00:00:01.000 --> 00:00:02.000\n<i>42</i>\n",
      "00:00:05.000 --> 00:00:06.500\n<i>Up</i> red &amp; &lt;3\ngoes on --&gt; there\n",
      "00:00:10.000 --> 00:00:11.000\n&lt;b&gt;\nx",
    ].join("\n"),
  );
});

void test("WebVTT is written anew", async () => {
  const vtt =
    "WEBVTT - x\n\nSTYLE\n::cue{color:red}\n\nintro\n00:01.000 --> 00:02.000 line:10% align:start\n<v Bob>Hi <c.x>all</c>\n\nNOTE no\n\n01:00:00.000 --> 01:00:01.000 line:90%\nEnd";
  assert.equal(await cues(vtt), "00:00:01.000 --> 00:00:02.000\nHi all\n\n01:00:00.000 --> 01:00:01.000\nEnd");
});

void test("ASS and SSA keep the text, in order and once", async () => {
  const ass = [
    "[Script Info]",
    "[V4+ Styles]",
    "Format: Name, Italic, Alignment",
    "Style: Default,0,2",
    "Style: Sign,-1,8",
    "[Events]",
    "Format: Layer, Start, End, Style, Text",
    String.raw`Dialogue: 0,0:00:03.00,0:00:04.50,Default,One, two\N\N{\i1}three{\i0}{\fs20} {note}<b>\hx`,
    "Comment: 0,0:00:01.00,0:00:02.00,Default,no",
    String.raw`Dialogue: 0,0:00:01.00,0:00:02.00,Sign,Bar{\i0} open`,
    String.raw`Dialogue: 1,0:00:01.00,0:00:02.00,Sign,Bar{\i0} open`,
    String.raw`Dialogue: 0,0:00:01.00,0:00:02.00,Default,{\p1}m 0 0 l 1 1`,
    "Dialogue: broken",
  ].join("\r\n");
  assert.equal(
    await cues(ass),
    "00:00:01.000 --> 00:00:02.000\nBar open\n\n00:00:03.000 --> 00:00:04.500\nOne, two\n<i>three</i> &lt;b&gt; x",
  );
  const ssa =
    "[Script Info]\n[V4 Styles]\nFormat: Name, Italic, Alignment\nStyle: *Default,0,6\n[Events]\nDialogue: Marked=0,0:00:01.00,0:00:02.00,*Default,,0,0,0,,A, b";
  assert.equal(await cues(ssa), "00:00:01.000 --> 00:00:02.000\nA, b");
});

void test("what is not subtitles is refused in words", async () => {
  setLang("en");
  for (const file of ["", "<html>", new Uint8Array(64)]) {
    await assert.rejects(load(file), /^Error: Could not open the subtitles$/);
  }
  await assert.rejects(load("1\n00:00:01,000 --> 00:00:02,000\nA", 404), /^Error: Could not/);
});

void test("a file made to take forever is read at once", async () => {
  const srt = "1\n00:00:01,000 --> 00:00:02,000\nA\n\n2\n00:00:03,000 --> 00:00:04,000\nB";
  const start = performance.now();
  for (const [end, blank] of [
    ["\r", "\r"],
    ["\r\n", "\r\n"],
    ["\n", "\n"],
    ["\n", " \t"],
  ] as const) {
    const file = srt
      .split("\n")
      .join(end)
      .replace("A", `A${end}${blank.repeat(1 << 19)}`);
    assert.match(await cues(file), /^00:00:01.000 --> 00:00:02.000\nA\n\n00:00:03.000 --> 00:00:04.000\nB$/);
  }
  await assert.rejects(load(`[Events]\nFormat: ${"a,".repeat(1 << 18)}Text\n${"x\n".repeat(1 << 18)}`));
  assert.ok(performance.now() - start < 5000);
});
