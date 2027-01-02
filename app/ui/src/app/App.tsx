import type { JSX } from "@solidjs/web";
import { createEffect, createSignal, Match, onSettled, Show, Switch } from "solid-js";
import { locked, online } from "../shared/api.ts";
import type { Command } from "./commands.tsx";
import { Commands } from "./commands.tsx";
import { Details } from "../features/details/details.tsx";
import { lang } from "../shared/i18n.ts";
import { Login } from "./login.tsx";
import { arrive, go, isHandingOver, leave, route, STATS, torrentHref, TORRENTS } from "../shared/nav.ts";
import { Preferences } from "./preferences.tsx";
import { unsaved } from "../features/settings/form.ts";
import { Settings } from "../features/settings/settings.tsx";
import { Statistics } from "../features/stats/stats.tsx";
import { t as statsText } from "../features/stats/text.ts";
import { t } from "../shared/text.ts";
import { openSearch, SearchHost } from "../features/search/search.tsx";
import { t as searchText } from "../features/search/text.ts";
import { AddHost, drafted, openAdd } from "../features/torrents/add.tsx";
import { t as torrentsText } from "../features/torrents/text.ts";
import { Torrents } from "../features/torrents/torrents.tsx";
import { IconButton } from "../shared/ui/button.tsx";
import { ConfirmHost, Dialog } from "../shared/ui/dialog.tsx";
import { isText, notePress, topDialog, walkWithArrows } from "../shared/ui/focus.ts";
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
  const [commanding, setCommanding] = createSignal(false);
  let main: HTMLElement | undefined;

  const moved = (): void => {
    arrive(location.hash);
    setSettings(false);
  };

  const shortcut = (event: KeyboardEvent): void => {
    if (event.defaultPrevented || locked() || topDialog()) {
      return;
    }
    // By the key, not the letter: with a Russian layout it types another one.
    if (event.code === "KeyK" && (event.ctrlKey || event.metaKey)) {
      event.preventDefault();
      setCommanding(true);
    }
    // Held down, it has closed something over the page just now.
    if (event.key === "Escape" && !event.repeat && !(document.activeElement && isText(document.activeElement))) {
      leave();
    }
  };
  const actions = (): Array<Command> => [
    { label: torrentsText().add, icon: "add", run: () => openAdd() },
    { label: searchText().title, icon: "search", run: () => openSearch() },
    { label: t().torrents, icon: "film", run: () => go(TORRENTS) },
    { label: statsText().title, icon: "pulse", run: () => go(STATS) },
    { label: t().settings, icon: "settings", run: () => setSettings(true) },
  ];

  onSettled(() => {
    window.addEventListener("keydown", shortcut);
    window.addEventListener("hashchange", moved);
    window.addEventListener("beforeunload", leaving);
    window.addEventListener("keydown", notePress, true);
    window.addEventListener("pointerdown", notePress, true);
    window.addEventListener("keydown", walkWithArrows);
    return () => {
      window.removeEventListener("keydown", shortcut);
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
  createEffect(route, (now, before) => {
    // At the start nothing has moved. The links between the tabs of statistics stay, and the focus on them.
    if (!before || (now.page === "stats" && before.page === "stats" && !now.hash && !before.hash)) {
      return;
    }
    const left = before.page === "torrent" ? main?.querySelector<HTMLElement>(`a[href="${torrentHref(before.hash)}"]`) : undefined;
    if (left) {
      left.focus();
    } else {
      window.scrollTo(0, 0);
      main?.focus({ preventScroll: true });
    }
  });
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
          <IconButton icon="search" label={searchText().title} onClick={openSearch} />
          <IconButton
            icon="pulse"
            label={statsText().title}
            pressed={route().page === "stats"}
            onClick={() => (route().page === "stats" ? leave() : go(STATS))}
          />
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
      <SearchHost />
      <Show when={commanding() && !locked()}>
        <Commands actions={actions()} onClose={() => setCommanding(false)} />
      </Show>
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
