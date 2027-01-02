import type { JSX } from "@solidjs/web";
import { createSignal, createUniqueId, flush, Show } from "solid-js";
import { baseName } from "../../shared/api.ts";
import type { LogLevel, Mode, SettingKey, Settings } from "../../shared/types.ts";
import { IconButton } from "../../shared/ui/button.tsx";
import { Choices, NumberField, Select, TextArea, TextField } from "../../shared/ui/field.tsx";
import { cameByKeys, focusable } from "../../shared/ui/focus.ts";
import { Icon } from "../../shared/ui/icons.tsx";
import { Lines } from "../../shared/ui/lines.tsx";
import type { Form } from "./form.ts";
import { errors, HIDDEN, isFixed, SECRETS, sourceAtStart } from "./form.ts";
import { t } from "./text.ts";

type NumberKey = "cache" | "preload" | "connections" | "peer_port" | "disconnect_timeout" | "download_limit" | "upload_limit";
type SwitchKey = "no_auth" | "mdns" | "dht" | "pex" | "utp" | "encryption_thread" | "own_trackers";
type ModeKey = "encryption" | "ipv6";
type TextKey =
  | "listen"
  | "listen_tls"
  | "cert"
  | "key"
  | "mdns_name"
  | "trackers_url"
  | "tmdb_url"
  | "tmdb_image_url"
  | "downloads"
  | "s3_endpoint"
  | "s3_bucket"
  | "s3_region"
  | "s3_prefix"
  | "s3_access_key";
type HiddenKey = (typeof SECRETS)[number];
type RowKey = NumberKey | SwitchKey | ModeKey | TextKey | HiddenKey | "hosts" | "trusted_proxies" | "trackers" | "torznab_urls" | "log";

const switches = () => [
  { value: false, label: t().off },
  { value: true, label: t().on },
];
const modes = (): ReadonlyArray<{ value: Mode; label: string }> => [
  { value: "off", label: t().off },
  { value: "auto", label: t().auto },
  { value: "on", label: t().on },
];

const levels = (): ReadonlyArray<{ value: LogLevel; label: string }> => [
  { value: "error", label: t().onlyErrors },
  { value: "warn", label: t().warnings },
  { value: "info", label: t().usualLog },
  { value: "debug", label: t().fullLog },
];
const levelOf = (value: Settings["log"]): LogLevel => (value === "warning" ? "warn" : value);

const unitOf = (name: SettingKey): string | undefined =>
  ({
    cache: t().mib,
    preload: t().mib,
    disconnect_timeout: t().seconds,
    download_limit: t().kib,
    upload_limit: t().kib,
  })[String(name)];

function textOf(name: SettingKey, value: Settings[SettingKey]): string {
  if (name === "encryption" || name === "ipv6") {
    return modes().find((mode) => mode.value === value)?.label || "";
  }
  if (name === "log") {
    return levels().find((level) => level.value === value)?.label || "";
  }
  if (value === null) {
    return { trackers: t().builtIn, download_limit: t().unlimited, upload_limit: t().unlimited }[String(name)] ?? t().unset;
  }
  if (typeof value === "boolean") {
    return value ? t().on : t().off;
  }
  if (Array.isArray(value)) {
    return value.join(", ") || t().nothing;
  }
  return [value, unitOf(name)].filter(Boolean).join(" ");
}

const isSecret = (name: SettingKey): boolean => SECRETS.some((secret) => secret === name);

/** What sets it when the server starts, by its name; empty for a default. */
export function originOf(form: Form, name: SettingKey): string {
  const { settings } = form.document();
  const source = sourceAtStart(settings[name]);
  // A password from the same source is what turned `no_auth` off.
  const setter = name === "no_auth" && sourceAtStart(settings.auth) === source ? "auth" : name;
  switch (source) {
    case "flag":
      return `--${setter.replace(/_/g, "-")}`;
    case "env":
      return `TSR_${setter.toUpperCase()}`;
    case "file":
      return baseName(form.document().file);
    default:
      return "";
  }
}

/** That a flag or a variable sets some of these, if so. */
export function fixedText(form: Form, names: ReadonlyArray<SettingKey>): Array<string> {
  const fixed = names.filter((name) => isFixed(form.document().settings[name]));
  return fixed.length > 0 ? [t().fixed(fixed.map((name) => originOf(form, name)).join(", "))] : [];
}

/** What a restart brings back, and what sets it. */
export const backText = (value: string, origin: string): string => (value && origin ? `${value} (${origin})` : value || origin);

/** The usual preload goes by the memory there is by then. */
const defaultText = (form: Form, name: SettingKey): string => (name === "preload" ? t().half : textOf(name, form.defaultOf(name)));

function configText(form: Form, name: SettingKey): string {
  const origin = originOf(form, name);
  return backText(origin && isSecret(name) ? "" : origin ? textOf(name, form.configOf(name)) : defaultText(form, name), origin);
}

/** Whether there is anything to take back: a change until a restart, an edit or what a file sets. */
export function canReset(form: Form, name: SettingKey): boolean {
  const all = form.edits();
  if (form.isPassing(name)) {
    return true;
  }
  if (name in all) {
    return all[name] !== null && all[name] !== undefined;
  }
  const { source } = form.document().settings[name];
  // The field of a secret always looks empty, so only this button can remove one.
  return source !== "default" && (isSecret(name) || (form.document().writable && source === "file"));
}

const idOf = (name: SettingKey): string => `wrong-${name}`;

/** The id of what is said to be wrong with a setting, if anything is. */
const wrongId = (name: SettingKey): string | undefined => (errors()[name] ? idOf(name) : undefined);

type LineProps = {
  /** Of the error, for the field to refer to. */
  errorId?: string;
  label: string;
  /** Shown when asked for. */
  hint?: string;
  error?: string;
  /** What a restart brings back, if it was changed until then. */
  back?: string;
  edited?: boolean;
  /** On a phone what it holds goes under the label. */
  long?: boolean;
  /** What the button that takes it back says, if there is anything to take back. */
  reset?: string;
  onReset?: () => void;
  children: JSX.Element;
};

export function Line(props: LineProps): JSX.Element {
  const [hinted, setHinted] = createSignal(false);
  const id = createUniqueId();
  let line: HTMLDivElement | undefined;
  const reset = (): void => {
    // The button goes away. Only keys need the focus back: on a phone it would open the keyboard.
    const byKeys = cameByKeys();
    props.onReset?.();
    flush();
    if (byKeys && line) {
      focusable(line.querySelector(".field") ?? line)[0]?.focus();
    }
  };
  return (
    <div ref={line} class={["setting", { long: props.long, edited: props.edited }]} role="group" aria-label={props.label}>
      <div class="name">
        <span>{props.label}</span>
        <Show when={props.hint}>
          <button
            type="button"
            class="button quiet square"
            aria-label={t().explain(props.label)}
            aria-expanded={hinted() ? "true" : "false"}
            aria-controls={id}
            onClick={() => setHinted(!hinted())}
          >
            <Icon name="info" />
          </button>
        </Show>
      </div>
      <Show when={props.reset}>
        {(label) => (
          <div class="reset">
            <IconButton icon="reset" label={label()} onClick={reset} />
          </div>
        )}
      </Show>
      {props.children}
      <Show when={props.back}>{(back) => <p class="back-to note">{t().untilRestart(back())}</p>}</Show>
      {/* Always there: only what comes into it is read aloud. */}
      <p id={id} class="hint note" aria-live="polite">
        <Show when={hinted() && props.hint}>{(hint) => <Lines text={hint()} />}</Show>
      </p>
      <Show when={props.error}>
        <p id={props.errorId} class="wrong note bad" role="alert">
          {props.error}
        </p>
      </Show>
    </div>
  );
}

/** A setting, and the way back to what it was before it was changed. */
function Row(props: { form: Form; name: RowKey; long?: boolean; onReset?: () => void; children: JSX.Element }): JSX.Element {
  const resetText = (): string =>
    props.form.isPassing(props.name) ? t().backTo(configText(props.form, props.name)) : t().resetTo(defaultText(props.form, props.name));
  return (
    <Line
      label={t()[props.name]}
      hint={[...fixedText(props.form, [props.name]), t()[`${props.name}Hint`]].join("\n")}
      error={errors()[props.name]}
      errorId={idOf(props.name)}
      back={props.form.isPassing(props.name) ? configText(props.form, props.name) : undefined}
      edited={props.name in props.form.edits()}
      long={props.long}
      reset={canReset(props.form, props.name) ? resetText() : undefined}
      onReset={() => {
        props.form.change(props.name, props.form.isPassing(props.name) ? undefined : null);
        props.onReset?.();
      }}
    >
      {props.children}
    </Line>
  );
}

export function NumberRow(props: { form: Form; name: NumberKey }): JSX.Element {
  // An emptied field means the default, but showing it at once would get in the way of typing.
  const [emptied, setEmptied] = createSignal(false);
  // Of a preload the server takes no more than there is memory.
  const least = (value: number): number => (props.name === "preload" ? Math.min(value, props.form.now("cache")) : value);
  const value = (): number | null => {
    const now = props.form.now(props.name);
    return now === null || (emptied() && now === props.form.defaultOf(props.name)) ? null : least(now);
  };
  const change = (next: number | null): void => {
    setEmptied(next === null);
    props.form.change(props.name, next === null ? null : least(next));
  };
  return (
    <Row form={props.form} name={props.name} onReset={() => setEmptied(false)}>
      <NumberField
        label={t()[props.name]}
        describedby={wrongId(props.name)}
        unit={unitOf(props.name)}
        placeholder={props.form.defaultOf(props.name)?.toString() ?? "∞"}
        value={value()}
        onValue={change}
      />
    </Row>
  );
}

export function ChoiceRow(props: { form: Form; name: SwitchKey | ModeKey }): JSX.Element {
  const options = (): ReadonlyArray<{ value: boolean | Mode; label: string }> =>
    typeof props.form.defaultOf(props.name) === "boolean" ? switches() : modes();
  return (
    <Row form={props.form} name={props.name}>
      <div class="field">
        <Choices
          label={t()[props.name]}
          options={options()}
          value={props.form.now(props.name)}
          describedby={wrongId(props.name)}
          onValue={(value) => props.form.change(props.name, value)}
        />
      </div>
    </Row>
  );
}

export function LevelRow(props: { form: Form }): JSX.Element {
  return (
    <Row form={props.form} name="log">
      <Select
        bare
        label={t().log}
        options={levels()}
        value={levelOf(props.form.now("log"))}
        onValue={(value) => props.form.change("log", value)}
      />
    </Row>
  );
}

const EXAMPLES: Partial<Record<TextKey, string>> = {
  s3_endpoint: "https://",
  trackers_url: "https://",
  s3_region: "us-east-1",
  listen_tls: "0.0.0.0:8443",
};

export function TextRow(props: { form: Form; name: TextKey }): JSX.Element {
  const [emptied, setEmptied] = createSignal(false);
  const value = (): string => {
    const now = props.form.now(props.name);
    return emptied() && now === props.form.defaultOf(props.name) ? "" : (now ?? "");
  };
  return (
    <Row form={props.form} name={props.name} long onReset={() => setEmptied(false)}>
      <TextField
        bare
        label={t()[props.name]}
        describedby={wrongId(props.name)}
        placeholder={props.form.defaultOf(props.name) ?? EXAMPLES[props.name]}
        value={value()}
        onValue={(next) => {
          setEmptied(next === "");
          props.form.change(props.name, next.trim() || null);
        }}
      />
    </Row>
  );
}

export function HiddenRow(props: { form: Form; name: HiddenKey }): JSX.Element {
  const isHidden = (): boolean => props.form.now(props.name) === HIDDEN;
  return (
    <Row form={props.form} name={props.name} long>
      <TextField
        bare
        label={t()[props.name]}
        describedby={wrongId(props.name)}
        placeholder={isHidden() ? t()[`${props.name}Kept`] : t()[`${props.name}Example`]}
        value={isHidden() ? "" : props.form.now(props.name) || ""}
        onValue={(next) => {
          // Emptied after a change of mind, the field keeps the password there was.
          props.form.change(props.name, next || (props.form.saved(props.name) === HIDDEN ? HIDDEN : null));
        }}
      />
    </Row>
  );
}

const partsOf = (text: string, end: RegExp): Array<string> =>
  text
    .split(end)
    .map((part) => part.trim())
    .filter(Boolean);

/** A list as a text. As typed: the setting itself has no empty parts, and the next one starts empty. */
function createList(form: Form, name: "hosts" | "trusted_proxies" | "trackers" | "torznab_urls", end: RegExp, joint: string) {
  const [typed, setTyped] = createSignal("");
  const value = (): string => {
    const now = (form.now(name) || []).join(joint);
    return partsOf(typed(), end).join(joint) === now ? typed() : now;
  };
  const change = (next: string): void => {
    setTyped(next);
    form.change(name, partsOf(next, end));
  };
  return { value, change };
}

export function HostsRow(props: { form: Form }): JSX.Element {
  const list = createList(props.form, "hosts", /[\s,]+/, ", ");
  return (
    <Row form={props.form} name="hosts" long>
      <TextField
        bare
        label={t().hosts}
        placeholder="tsr.example.com"
        describedby={wrongId("hosts")}
        value={list.value()}
        onValue={list.change}
      />
    </Row>
  );
}

export function ProxiesRow(props: { form: Form }): JSX.Element {
  const list = createList(props.form, "trusted_proxies", /[\s,]+/, ", ");
  return (
    <Row form={props.form} name="trusted_proxies" long>
      <TextField
        bare
        label={t().trusted_proxies}
        placeholder="192.168.1.2"
        describedby={wrongId("trusted_proxies")}
        value={list.value()}
        onValue={list.change}
      />
    </Row>
  );
}

export function IndexersRow(props: { form: Form }): JSX.Element {
  const list = createList(props.form, "torznab_urls", /[\s,]+/, "\n");
  return (
    <Row form={props.form} name="torznab_urls" long>
      <TextArea
        bare
        label={t().torznab_urls}
        describedby={wrongId("torznab_urls")}
        placeholder="http://192.168.1.2:9117/api/v2.0/indexers/all/results/torznab/"
        rows={3}
        value={list.value()}
        onValue={list.change}
      />
    </Row>
  );
}

export function TrackersRow(props: { form: Form }): JSX.Element {
  const list = createList(props.form, "trackers", /\n/, "\n");
  const own = (): boolean => props.form.now("trackers") !== null;
  return (
    <>
      <Row form={props.form} name="trackers">
        <div class="field">
          <Choices
            label={t().trackers}
            options={switches()}
            value={own()}
            onValue={(on) => props.form.change("trackers", on ? props.form.saved("trackers") || [] : null)}
          />
        </div>
      </Row>
      <Show when={own()}>
        <TextArea
          bare
          label={t().trackerList}
          hint={t().trackerListHint}
          describedby={wrongId("trackers")}
          rows={6}
          value={list.value()}
          onValue={list.change}
        />
      </Show>
    </>
  );
}
