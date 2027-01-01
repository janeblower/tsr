import type { JSX } from "@solidjs/web";
import { createEffect, createSignal, Match, onSettled, Show, Switch } from "solid-js";
import { locked, online } from "../shared/api.ts";
import { Details } from "../features/details/details.tsx";
import { lang } from "../shared/i18n.ts";
import { Login } from "./login.tsx";
import { go, isHandingOver, parse, route, setRoute, STATS, torrentHref, TORRENTS } from "./nav.ts";
import { Preferences } from "./preferences.tsx";
import { unsaved } from "../features/settings/form.ts";
import { Settings } from "../features/settings/settings.tsx";
import { Statistics } from "../features/stats/stats.tsx";
import { t as statsText } from "../features/stats/text.ts";
import { t } from "../shared/text.ts";
import { AddHost, drafted } from "../features/torrents/add.tsx";
import { Torrents } from "../features/torrents/torrents.tsx";
import { IconButton } from "../shared/ui/button.tsx";
import { ConfirmHost, Dialog } from "../shared/ui/dialog.tsx";
import { notePress, walkWithArrows } from "../shared/ui/focus.ts";
import { Icon } from "../shared/ui/icons.tsx";
import { NoticeHost } from "../shared/ui/notice.tsx";

const openHash = (): string | undefined => {
  const now = route();
  return now.page === "torrent" ? now.hash : undefined;
};

const openStats = () => {
  const now = route();
  return now.page === "stats" ? now : undefined;
};

function leaving(event: BeforeUnloadEvent): void {
  if (!isHandingOver() && (unsaved() || drafted())) {
    event.preventDefault();
  }
}

export function App(): JSX.Element {
  const [settings, setSettings] = createSignal(false);
  let main: HTMLElement | undefined;

  const moved = (): void => {
    setRoute(parse(location.hash));
    setSettings(false);
  };

  onSettled(() => {
    window.addEventListener("hashchange", moved);
    window.addEventListener("beforeunload", leaving);
    window.addEventListener("keydown", notePress, true);
    window.addEventListener("pointerdown", notePress, true);
    window.addEventListener("keydown", walkWithArrows);
    return () => {
      window.removeEventListener("hashchange", moved);
      window.removeEventListener("beforeunload", leaving);
      window.removeEventListener("keydown", notePress, true);
      window.removeEventListener("pointerdown", notePress, true);
      window.removeEventListener("keydown", walkWithArrows);
    };
  });

  createEffect(lang, (now) => {
    document.documentElement.lang = now;
  });
  createEffect(
    // Other pages name the tab themselves.
    () => (route().page === "torrents" ? t().torrents : undefined),
    (title) => {
      if (title) {
        document.title = `${title} · TSR`;
      }
    },
  );
  // The link that was followed is gone with its page. Back in the list, it is there again.
  createEffect(
    route,
    (_, before) => {
      const left = before?.page === "torrent" ? main?.querySelector<HTMLElement>(`a[href="${torrentHref(before.hash)}"]`) : undefined;
      if (left) {
        left.focus();
      } else {
        window.scrollTo(0, 0);
        main?.focus({ preventScroll: true });
      }
    },
    { defer: true },
  );
  createEffect(
    () => locked() === "page",
    () => {
      (main?.querySelector<HTMLElement>("[autofocus]") ?? main)?.focus();
    },
    { defer: true },
  );

  return (
    <>
      <header class="top">
        <a class="brand" href={TORRENTS}>
          <Icon name="play" />
          TSR
        </a>
        <span class="offline" role="status">
          <Show when={!online()}>
            <Icon name="alert" />
            <span>{t().offline}</span>
          </Show>
        </span>
        <Preferences />
        <Show when={!locked()}>
          <IconButton icon="pulse" label={statsText().title} onClick={() => go(STATS)} />
          <div class="marked">
            <IconButton
              icon="settings"
              label={unsaved() ? `${t().settings}: ${t().unsaved}` : t().settings}
              onClick={() => setSettings(true)}
            />
            <Show when={unsaved()}>
              <span class="dot" />
            </Show>
          </div>
        </Show>
      </header>
      <main ref={main} tabindex={-1}>
        <Switch fallback={<Torrents />}>
          <Match when={locked() === "page"}>
            <Login />
          </Match>
          <Match when={openHash()} keyed>
            {(hash) => <Details hash={hash} />}
          </Match>
          <Match when={openStats()}>{(now) => <Statistics tab={now().tab} hash={now().hash} />}</Match>
        </Switch>
      </main>
      <AddHost />
      <Show when={settings() && !locked()}>
        <Settings onClose={() => setSettings(false)} />
      </Show>
      <Show when={!locked()}>
        <ConfirmHost />
      </Show>
      <Show when={locked() === "over"}>
        <Dialog title={t().signIn}>
          <Login />
        </Dialog>
      </Show>
      <NoticeHost />
    </>
  );
}
