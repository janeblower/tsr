import type { Accessor } from "solid-js";
import { createSignal, onSettled } from "solid-js";
import { errorMessage } from "./api.ts";

export type Poll<T> = {
  /** The last answer; it stays when a later request fails. */
  data: Accessor<T | undefined>;
  /** Why the last request failed, or an empty text. */
  error: Accessor<string>;
  /** Asks at once, after a change made here. */
  refresh: () => Promise<void>;
  /** Takes what the server has just told instead of asking. */
  set: (value: T) => void;
};

/** Asks again and again while the component lives and its tab is seen. */
export function createPoll<T>(load: () => Promise<T>, options: { every?: number; initial?: T } = {}): Poll<T> {
  const [data, setData] = createSignal<T | undefined>(() => options.initial);
  const [error, setError] = createSignal("");
  let timer: ReturnType<typeof setTimeout> | undefined;
  let last = 0;
  let over = false;

  const later = (): void => {
    if (!document.hidden) {
      timer = setTimeout(() => void refresh(), options.every ?? 1500);
    }
  };
  const refresh = async (): Promise<void> => {
    // What was begun before the component went away may still ask.
    if (over) {
      return;
    }
    clearTimeout(timer);
    last += 1;
    const turn = last;
    let failure = "";
    let answer: { value: T } | undefined;
    try {
      answer = { value: await load() };
    } catch (error) {
      failure = errorMessage(error);
    }
    if (turn !== last) {
      return;
    }
    if (answer) {
      const { value } = answer;
      setData(() => value);
    }
    setError(failure);
    later();
  };
  const set = (value: T): void => {
    if (over) {
      return;
    }
    clearTimeout(timer);
    last += 1;
    setData(() => value);
    setError("");
    later();
  };

  const seen = (): void => {
    if (document.hidden) {
      clearTimeout(timer);
    } else {
      void refresh();
    }
  };
  onSettled(() => {
    document.addEventListener("visibilitychange", seen);
    seen();
    return () => {
      over = true;
      last += 1;
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", seen);
    };
  });
  return { data, error, refresh, set };
}

export type Action = {
  busy: Accessor<boolean>;
  error: Accessor<string>;
  /** Runs one at a time; tells whether it went well. */
  run: (work: () => Promise<void>) => Promise<boolean>;
};

/** Work a button starts, with what to show meanwhile and when it fails. */
export function createAction(): Action {
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  let running = false;
  const run = async (work: () => Promise<void>): Promise<boolean> => {
    if (running) {
      return false;
    }
    running = true;
    setBusy(true);
    setError("");
    try {
      await work();
      return true;
    } catch (error) {
      setError(errorMessage(error));
      return false;
    } finally {
      running = false;
      setBusy(false);
    }
  };
  return { busy, error, run };
}
