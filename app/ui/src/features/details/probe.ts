import { clock } from "../../shared/format.ts";
import type { Probe, ProbeStream } from "../../shared/types.ts";
import { t } from "./text.ts";

export type Part = { title: string; lines: Array<string> };

/** Of `24000/1001`; empty for what says nothing. */
function rate(fraction = ""): string {
  const [frames, seconds] = fraction.split("/").map(Number);
  return frames && seconds ? t().fps(String(Math.round((frames / seconds) * 1000) / 1000)) : "";
}

const speed = (bits: string | undefined): string => {
  const value = Number(bits);
  if (!value) {
    return "";
  }
  return value >= 1_000_000 ? t().mbit((value / 1_000_000).toFixed(1)) : t().kbit(Math.round(value / 1000));
};

const joined = (parts: ReadonlyArray<string | undefined>): string => parts.filter(Boolean).join(" · ");

function line(stream: ProbeStream): string {
  const { tags, width, height, channels } = stream;
  const language = tags?.language === "und" ? undefined : tags?.language;
  return joined([
    language?.toUpperCase(),
    tags?.title,
    joined([stream.codec_name?.toUpperCase(), stream.profile === "unknown" ? undefined : stream.profile]),
    width && height ? `${width}×${height}` : undefined,
    stream.codec_type === "video" ? rate(stream.avg_frame_rate) : undefined,
    stream.channel_layout || (channels ? t().channels(channels) : undefined),
    speed(stream.bit_rate),
  ]);
}

/** What is inside, in parts to read; those without anything are left out. */
export function describe({ format, streams = [] }: Probe): Array<Part> {
  const of = (type: string): Array<string> =>
    streams.filter((stream) => stream.codec_type === type && !stream.disposition?.attached_pic).map(line);
  const length = Number(format?.duration);
  const whole = [
    format?.format_long_name ? `${t().container}: ${format.format_long_name}` : "",
    length ? `${t().duration}: ${clock(Math.round(length))}` : "",
    speed(format?.bit_rate) ? `${t().bitrate}: ${speed(format?.bit_rate)}` : "",
  ].filter(Boolean);
  return [
    { title: t().general, lines: whole },
    { title: t().picture, lines: of("video") },
    { title: t().sound, lines: of("audio") },
    { title: t().subtitles, lines: of("subtitle") },
  ].filter((part) => part.lines.length > 0);
}
