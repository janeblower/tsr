/** What the player does at a key; a number goes to that tenth of the film. */
export type Command =
  | "toggle"
  | "play"
  | "pause"
  | "back"
  | "forward"
  | "full"
  | "mute"
  | "subtitles"
  | "next"
  | "slower"
  | "faster"
  | number;

const KEYS: Record<string, Command> = {
  " ": "toggle",
  k: "toggle",
  j: "back",
  l: "forward",
  f: "full",
  m: "mute",
  c: "subtitles",
  n: "next",
  "<": "slower",
  ">": "faster",
  MediaPlayPause: "toggle",
  MediaPlay: "play",
  MediaPause: "pause",
  MediaRewind: "back",
  MediaFastForward: "forward",
  MediaTrackNext: "next",
};

export function commandOf({ key, code, shiftKey }: Pick<KeyboardEvent, "key" | "code" | "shiftKey">): Command | undefined {
  if (/^\d$/.test(key)) {
    return Number(key);
  }
  // With another alphabet a letter is where the Latin one is.
  const foreign = key.length === 1 && key > "~";
  const letter = foreign ? (/^Key(.)$/.exec(code)?.[1] ?? (shiftKey ? { Comma: "<", Period: ">" }[code] : undefined) ?? "") : key;
  return KEYS[letter.length === 1 ? letter.toLowerCase() : letter];
}

/** Up to where the film is loaded without a gap from here. */
export function loadedTo(ranges: Pick<TimeRanges, "length" | "start" | "end">, time: number): number {
  for (let at = 0; at < ranges.length; at += 1) {
    // After a seek the picture may begin a little later than asked.
    if (ranges.start(at) <= time + 0.5 && time < ranges.end(at)) {
      return ranges.end(at);
    }
  }
  return time;
}

/** Whether it is time to offer what comes next. */
export const nearEnd = (time: number, length: number): boolean => length > 0 && length - time <= Math.min(40, length * 0.05);

export const SPEEDS: ReadonlyArray<number> = [0.5, 0.75, 1, 1.25, 1.5, 1.75, 2];

/** The next of the speeds to that side, or the same at the end. */
export const otherSpeed = (speed: number, by: 1 | -1): number => SPEEDS[SPEEDS.indexOf(speed) + by] ?? speed;
