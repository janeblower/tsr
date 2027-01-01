import assert from "node:assert/strict";
import { test } from "node:test";
import { describe } from "./probe.ts";

void test("the answer of ffprobe is told in lines, without covers and empty parts", () => {
  const parts = describe({
    format: { duration: "61.4", bit_rate: "8300000" },
    streams: [
      { codec_type: "video", codec_name: "h264", profile: "High", width: 1920, height: 1080, avg_frame_rate: "24000/1001" },
      { codec_type: "video", codec_name: "mjpeg", disposition: { attached_pic: 1 } },
      { codec_type: "audio", codec_name: "ac3", channel_layout: "5.1", bit_rate: "640000", tags: { language: "rus", title: "Dub" } },
    ],
  });
  assert.equal(parts.length, 3);
  assert.equal(parts[0]?.lines.length, 2);
  assert.match(parts[1]?.lines.join() || "", /^H264 · High · 1920×1080 · 23\.976 \S+$/);
  assert.match(parts[2]?.lines.join() || "", /^RUS · Dub · AC3 · 5\.1 · 640 \S+/);
});
