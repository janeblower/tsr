import { createSignal } from "solid-js";
import type { Setting, SettingKey, SettingsChange, SettingsDocument } from "../../shared/types.ts";
import type { Mistakes, Read } from "./rules.ts";

export type Form = {
  document: () => SettingsDocument;
  /** What is in force. */
  saved: Read;
  /** The same with the edits. */
  now: Read;
  defaultOf: Read;
  edits: () => SettingsChange;
  /** What a restart returns a setting to if it was changed only until then; else what is in force. */
  configOf: Read;
  /** Whether a setting was changed, or will be once the edits are saved, only until a restart. */
  isPassing: (key: SettingKey) => boolean;
  /** What an edit makes of a setting; `null` is the default, `undefined` what a restart would make of it. */
  change: <K extends SettingKey>(key: K, value: SettingsChange[K]) => void;
};

// Outlive the page: a look at the torrents must not lose them.
const [edits, setEdits] = createSignal<SettingsChange>({});
export const [errors, setErrors] = createSignal<Mistakes>({});
export { edits };
export const unsaved = (): boolean => Object.keys(edits()).length > 0;

export function discard(): void {
  setEdits({});
  setErrors({});
}

/** Forgets the edits that were sent, but not those made meanwhile. */
export function settle(sent: SettingsChange): void {
  setEdits((all) => {
    const left = { ...all };
    for (const key of keysOf(sent)) {
      if (left[key] === sent[key]) {
        delete left[key];
      }
    }
    return left;
  });
}

const isKey = (name: string, sent: SettingsChange): name is SettingKey => name in sent;
export const keysOf = (sent: SettingsChange): Array<SettingKey> => Object.keys(sent).filter((name) => isKey(name, sent));

/** What the server never tells, only whether it is there. */
export const SECRETS = ["auth", "s3_secret_key", "tmdb_key", "torznab_key"] as const;

/** What the server says instead of a password. */
export const HIDDEN = "***";

/** Where it comes from when the server starts. */
export const sourceAtStart = ({ source, config }: Setting<unknown>) => config?.source ?? source;

/** Whether it was set at the start, and no file can change that. */
export const isFixed = (setting: Setting<unknown>): boolean => ["flag", "env"].includes(sourceAtStart(setting));

/** A password in the file, a flag or a variable: there is one, whatever is in force now. */
const withHidden = (setting: Setting<string | null>): Setting<string | null> =>
  setting.config ? { ...setting, config: { ...setting.config, value: HIDDEN } } : setting;

const same = (one: unknown, other: unknown): boolean => JSON.stringify(one) === JSON.stringify(other);

export function createForm(document: () => SettingsDocument): Form {
  const cache = (): number => {
    const { value, default: usual, config } = document().settings.cache;
    const all = edits();
    if (!("cache" in all)) {
      return value;
    }
    return all.cache === undefined ? (config?.value ?? value) : (all.cache ?? usual);
  };
  /** Unless somebody has set it, the preload follows the edits of the memory. */
  const settings = (): SettingsDocument["settings"] => {
    const all = document().settings;
    const half = Math.floor(cache() / 2);
    const value = all.preload.source === "default" ? half : all.preload.value;
    return {
      ...all,
      auth: withHidden(all.auth),
      s3_secret_key: withHidden(all.s3_secret_key),
      tmdb_key: withHidden(all.tmdb_key),
      torznab_key: withHidden(all.torznab_key),
      preload: { ...all.preload, value, default: half },
    };
  };
  const of = <K extends SettingKey>(key: K): SettingsDocument["settings"][K] => settings()[key];
  const saved: Read = (key) => of(key).value;
  const defaultOf: Read = (key) => of(key).default;
  const configOf: Read = (key) => {
    const { config, value, default: usual } = of(key);
    if (config?.source === "default") {
      // Not `config.value`: the usual preload goes by the memory there is by then.
      return usual;
    }
    return config?.value === undefined ? value : config.value;
  };
  const now: Read = (key) => {
    const all = edits();
    return key in all ? (all[key] === undefined ? configOf(key) : (all[key] ?? defaultOf(key))) : saved(key);
  };
  /** Whether a flag or a variable says that no password is needed: with one in the file the server would not start. */
  const isOpenAtStart = (): boolean => isFixed(of("no_auth")) && configOf("no_auth");
  const isPassing: Form["isPassing"] = (key) => {
    const all = edits();
    if (key in all) {
      // The server never writes that no password is needed over one given at the start.
      const fixed = isFixed(of(key)) || (key === "no_auth" && isFixed(of("auth"))) || (key === "auth" && isOpenAtStart());
      return all[key] !== undefined && (!document().writable || fixed);
    }
    return of(key).source === "session";
  };
  const change: Form["change"] = (key, value) => {
    const { source } = of(key);
    const kept = value === undefined ? source !== "session" : same(value, saved(key)) || (value === null && source === "default");
    const back = source === "session" && same(value, configOf(key));
    setEdits((all) => {
      const { [key]: _, ...others } = all;
      return kept ? others : { ...others, [key]: back ? undefined : value };
    });
    setErrors((all) => ({ ...all, [key]: undefined }));
  };
  return { document, saved, now, defaultOf, configOf, isPassing, edits, change };
}
