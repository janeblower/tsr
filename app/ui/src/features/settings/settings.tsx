import type { JSX } from "@solidjs/web";
import { createSignal, flush, For, Match, onSettled, Show, Switch } from "solid-js";
import { getSettings, isApiError, saveSettings } from "../../shared/api.ts";
import { createAction, createPoll } from "../../shared/state.ts";
import type { SettingKey, SettingsDocument } from "../../shared/types.ts";
import { Button, IconButton } from "../../shared/ui/button.tsx";
import { confirm, Dialog } from "../../shared/ui/dialog.tsx";
import { cameByKeys, focusable } from "../../shared/ui/focus.ts";
import type { IconName } from "../../shared/ui/icons.tsx";
import { Icon } from "../../shared/ui/icons.tsx";
import { notify } from "../../shared/ui/notice.tsx";
import { ErrorNote, Loaded } from "../../shared/ui/status.tsx";
import { DancerRows } from "../dancers/rows.tsx";
import { Buffer } from "./buffer.tsx";
import { createForm, discard, edits, keysOf, setErrors, settle } from "./form.ts";
import { PlayerRows } from "./players.tsx";
import { ChoiceRow, HiddenRow, IndexersRow, HostsRow, Line, NumberRow, TextRow, TrackersRow } from "./rows.tsx";
import { dangers, mistakes, newPlace } from "./rules.ts";
import { Server } from "./server.tsx";
import "./settings.css";
import { t } from "./text.ts";

type TabName = "playback" | "network" | "downloading" | "access" | "server" | "look";

const S3 = ["s3_endpoint", "s3_bucket", "s3_region", "s3_prefix", "s3_access_key", "s3_secret_key"] as const;

const TABS: ReadonlyArray<{ name: TabName; icon: IconName; keys: ReadonlyArray<SettingKey> }> = [
  {
    name: "playback",
    icon: "play",
    keys: ["by_time", "seconds_ahead", "seconds_behind", "cache", "read_ahead", "preload", "disconnect_timeout"],
  },
  {
    name: "network",
    icon: "peers",
    keys: [
      "download_limit",
      "upload_limit",
      "connections",
      "peer_port",
      "dht",
      "pex",
      "utp",
      "ipv6",
      "encryption",
      "encryption_thread",
      "own_trackers",
      "trackers",
      "trackers_url",
    ],
  },
  { name: "downloading", icon: "download", keys: ["downloads", ...S3] },
  { name: "access", icon: "lock", keys: ["listen", "auth", "no_auth", "hosts", "mdns", "mdns_name", "listen_tls", "cert", "key"] },
  { name: "server", icon: "pulse", keys: ["torznab_urls", "torznab_key", "tmdb_key", "tmdb_url", "tmdb_image_url", "log"] },
  { name: "look", icon: "picture", keys: [] },
];

/** The sections. On a phone they are one line that scrolls. */
function Tabs(props: {
  now: TabName;
  edited: (keys: ReadonlyArray<SettingKey>) => boolean;
  onChoose: (name: TabName) => void;
}): JSX.Element {
  const [more, setMore] = createSignal({ left: false, right: false });
  let rail: HTMLDivElement | undefined;
  const look = (): void => {
    if (rail) {
      const { scrollLeft, clientWidth, scrollWidth } = rail;
      setMore({ left: scrollLeft > 2, right: scrollLeft + clientWidth < scrollWidth - 2 });
    }
  };
  onSettled(() => {
    look();
    window.addEventListener("resize", look);
    return () => window.removeEventListener("resize", look);
  });
  const scroll = (way: number): void => rail?.scrollBy({ left: way * rail.clientWidth * 0.6 });
  return (
    <div class={["tabs", more()]}>
      <div class="rail" role="tablist" aria-label={t().title} ref={rail} onScroll={look}>
        <For each={TABS}>
          {(tab) => (
            <button
              type="button"
              role="tab"
              aria-selected={props.now === tab.name ? "true" : "false"}
              onClick={(event) => {
                event.currentTarget.scrollIntoView({ block: "nearest", inline: "nearest" });
                props.onChoose(tab.name);
              }}
            >
              <Icon name={tab.icon} />
              {t()[tab.name]}
              <Show when={props.edited(tab.keys)}>
                <span class="dot" />
              </Show>
            </button>
          )}
        </For>
      </div>
      <Show when={more().left}>
        <button type="button" class="left" tabindex={-1} aria-label={t().toLeft} onClick={() => scroll(-1)}>
          <Icon name="left" />
        </button>
      </Show>
      <Show when={more().right}>
        <button type="button" class="right" tabindex={-1} aria-label={t().toRight} onClick={() => scroll(1)}>
          <Icon name="right" />
        </button>
      </Show>
    </div>
  );
}

/** Shows the new address of the server, unless it still answers here. */
async function follow(place: string | undefined): Promise<void> {
  const isHere = await getSettings().then(
    () => true,
    // It answers here, but asks for a password.
    (error: unknown) => isApiError(error) && error.status === 401,
  );
  if (isHere) {
    return;
  }
  if (place === undefined) {
    throw new Error(t().gone);
  }
  if (await confirm({ title: t().movedTitle, text: t().movedNow(place), action: t().openThere })) {
    location.assign(place);
  }
}

function Editor(props: { document: SettingsDocument; onSaved: (now: SettingsDocument) => void; onSignOut: () => void }): JSX.Element {
  const form = createForm(() => props.document);
  const { busy, error, run } = createAction();
  const [tab, setTab] = createSignal<TabName>("playback");
  /** Whether the page of S3 is open instead of the section it belongs to. */
  const [inside, setInside] = createSignal(false);
  /** The window covers the notice, so it says here that all is saved. */
  const [done, setDone] = createSignal("");
  const count = (): number => Object.keys(form.edits()).length;
  const edited = (keys: ReadonlyArray<SettingKey>): boolean => keys.some((key) => key in form.edits());
  let editor: HTMLDivElement | undefined;
  let panel: HTMLDivElement | undefined;

  // The window opens before there is anything in it to take the focus.
  onSettled(() => editor?.querySelector<HTMLElement>("[aria-selected=true]")?.focus());

  const show = (name: TabName, s3 = false): void => {
    setTab(name);
    setInside(s3);
    flush();
    panel?.scrollTo(0, 0);
  };
  const enter = (s3: boolean): void => {
    show("downloading", s3);
    panel?.querySelector<HTMLElement>(s3 ? ".back button" : ".act button")?.focus();
  };
  const status = (): string => (count() > 0 ? t().changed(count()) : done());

  /** Runs what turns the save buttons off and keeps the place of those who came by keys. */
  const leave = (work: () => void): void => {
    const byKeys = cameByKeys();
    work();
    flush();
    if (byKeys) {
      editor?.querySelector<HTMLElement>("[aria-selected=true]")?.focus();
    }
  };
  const refuse = (found: Partial<Record<SettingKey, string>>): void => {
    const wrong = (keys: ReadonlyArray<SettingKey>): boolean => keys.some((key) => found[key]);
    const place = TABS.find(({ name, keys }) => name === tab() && wrong(keys)) ?? TABS.find(({ keys }) => wrong(keys));
    setErrors(found);
    if (place) {
      show(place.name, place.name === "downloading" && !found.downloads);
    }
    const line = panel?.querySelector(".wrong")?.closest(".setting")?.querySelector(".field");
    if (line) {
      focusable(line)[0]?.focus();
    }
  };
  const save = async (): Promise<void> => {
    const [made, sent, before] = [edits(), form.edits(), props.document.settings];
    const found = mistakes(form.now);
    if (Object.keys(found).length > 0) {
      refuse(found);
      return;
    }
    setErrors({});
    const warnings = dangers(form.saved, form.now, location, props.document.memory);
    // Both passwords are hidden, so they look equal even if they differ.
    if ("auth" in sent && sent.auth === undefined && form.now("auth") === form.saved("auth")) {
      warnings.push(t().newPassword);
    }
    if (warnings.length > 0 && !(await confirm({ title: t().risky, text: warnings.join("\n"), action: t().save, danger: true }))) {
      return;
    }
    await run(async () => {
      let now: SettingsDocument;
      try {
        now = await saveSettings(sent);
      } catch (error) {
        const key = isApiError(error) ? error.key : undefined;
        if (!isApiError(error) || !key || !(key in props.document.settings)) {
          throw error;
        }
        const { memory } = props.document;
        const forms: Partial<Record<string, string | undefined>> = {
          // Less is said by the page itself, and the server leaves this much for all else.
          cache: memory === undefined ? undefined : t().between(16, memory - 64),
          hosts: t().hostsForm,
          peer_port: t().portTaken,
          trackers: t().trackersForm,
          s3_bucket: t().s3_bucketForm,
          tmdb_url: t().keyAgain,
          torznab_urls: t().keyAgain,
        };
        refuse({ [key]: forms[key] ?? t().refused(error.message) });
        return;
      }
      props.onSaved(now);
      const { settings } = now;
      const passing = keysOf(sent).map((key) => settings[key].source === "session");
      const told = passing.every(Boolean) ? t().savedForNow : passing.some(Boolean) ? t().savedInPart : t().saved;
      setDone(told);
      leave(() => settle(made));
      notify(told);
      const { listen, listen_tls: secure } = settings;
      if (listen.value !== before.listen.value || secure.value !== before.listen_tls.value) {
        await follow(newPlace(location, listen.value, secure.value));
      }
    });
  };

  return (
    <div class="editor" ref={editor}>
      <Tabs now={tab()} edited={edited} onChoose={(name) => show(name)} />
      <div class="panel" role="tabpanel" aria-label={t()[tab()]} ref={panel}>
        <Show when={!props.document.writable}>
          <p class="note warn">{(props.document.reason === "denied" ? t().denied : t().readOnly)(props.document.file)}</p>
        </Show>
        <Switch>
          <Match when={tab() === "playback"}>
            <Buffer form={form} />
            <Show when={form.now("by_time")}>
              <NumberRow form={form} name="cache" />
            </Show>
            <NumberRow form={form} name="preload" />
            <NumberRow form={form} name="disconnect_timeout" />
            <PlayerRows />
          </Match>
          <Match when={tab() === "network"}>
            <NumberRow form={form} name="download_limit" />
            <NumberRow form={form} name="upload_limit" />
            <NumberRow form={form} name="connections" />
            <NumberRow form={form} name="peer_port" />
            <ChoiceRow form={form} name="dht" />
            <ChoiceRow form={form} name="pex" />
            <ChoiceRow form={form} name="utp" />
            <ChoiceRow form={form} name="ipv6" />
            <ChoiceRow form={form} name="encryption" />
            <ChoiceRow form={form} name="encryption_thread" />
            <ChoiceRow form={form} name="own_trackers" />
            <TrackersRow form={form} />
            <TextRow form={form} name="trackers_url" />
          </Match>
          <Match when={tab() === "downloading" && !inside()}>
            <TextRow form={form} name="downloads" />
            <Line label={t().s3} hint={t().s3Hint} edited={edited(S3)} long>
              <div class="field act">
                <span>{form.now("s3_bucket") ?? t().s3None}</span>
                <Button onClick={() => enter(true)}>{t().setUp}</Button>
              </div>
            </Line>
          </Match>
          <Match when={tab() === "downloading"}>
            <div class="back">
              <IconButton icon="left" label={t().back} onClick={() => enter(false)} />
              <h3>{t().s3}</h3>
            </div>
            <TextRow form={form} name="s3_endpoint" />
            <TextRow form={form} name="s3_bucket" />
            <TextRow form={form} name="s3_region" />
            <TextRow form={form} name="s3_prefix" />
            <TextRow form={form} name="s3_access_key" />
            <HiddenRow form={form} name="s3_secret_key" />
          </Match>
          <Match when={tab() === "access"}>
            <TextRow form={form} name="listen" />
            <HiddenRow form={form} name="auth" />
            <ChoiceRow form={form} name="no_auth" />
            <HostsRow form={form} />
            <ChoiceRow form={form} name="mdns" />
            <Show when={form.now("mdns")}>
              <TextRow form={form} name="mdns_name" />
            </Show>
            <TextRow form={form} name="listen_tls" />
            <TextRow form={form} name="cert" />
            <TextRow form={form} name="key" />
          </Match>
          <Match when={tab() === "server"}>
            <IndexersRow form={form} />
            <HiddenRow form={form} name="torznab_key" />
            <HiddenRow form={form} name="tmdb_key" />
            <TextRow form={form} name="tmdb_url" />
            <TextRow form={form} name="tmdb_image_url" />
            <Server form={form} onSignOut={props.onSignOut} />
          </Match>
          <Match when={tab() === "look"}>
            <DancerRows />
          </Match>
        </Switch>
      </div>
      <footer>
        <ErrorNote text={error()} />
        <span class="note" role="status">
          {status()}
        </span>
        <Button
          disabled={count() === 0 || busy()}
          onClick={() => {
            setDone("");
            leave(discard);
          }}
        >
          {t().cancel}
        </Button>
        <Button kind="primary" disabled={count() === 0} busy={busy()} onClick={() => void save()}>
          {t().save}
        </Button>
      </footer>
    </div>
  );
}

export function Settings(props: { onClose: () => void }): JSX.Element {
  // Seldom: only another window changes them.
  const poll = createPoll(getSettings, { every: 10_000 });
  return (
    <Dialog title={t().title} class="settings" onClose={props.onClose}>
      <Loaded poll={poll}>{(document) => <Editor document={document()} onSaved={poll.set} onSignOut={props.onClose} />}</Loaded>
    </Dialog>
  );
}
