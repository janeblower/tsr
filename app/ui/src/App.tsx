import type { JSX } from "@solidjs/web";
import { createEffect, createSignal, Match, onSettled, Show, Switch } from "solid-js";
import { locked, online } from "./api.ts";
import { Details } from "./details/details.tsx";
import { lang } from "./i18n.ts";
import { Login } from "./login.tsx";
import { isHandingOver, parse, route, setRoute, torrentHref, TORRENTS } from "./nav.ts";
import { Preferences } from "./preferences.tsx";
import { unsaved } from "./settings/form.ts";
import { Settings } from "./settings/settings.tsx";
import { t } from "./text.ts";
import { AddHost, drafted } from "./torrents/add.tsx";
import { Torrents } from "./torrents/torrents.tsx";
import { IconButton } from "./ui/button.tsx";
import { ConfirmHost, Dialog } from "./ui/dialog.tsx";
import { notePress, walkWithArrows } from "./ui/focus.ts";
import { Icon } from "./ui/icons.tsx";
import { NoticeHost } from "./ui/notice.tsx";

const openHash = (): string | undefined => {
  const now = route();
  return now.page === "torrent" ? now.hash : undefined;
};

function leaving(event: BeforeUnloadEvent): void {
  if (!isHandingOver() && (unsaved() || drafted())) {
    event.preventDefault();
  }
}

export function App(): JSX.Element {
  const [settings, setSettings] = createSignal(false);
  /** Read further down, a phone needs no header; it is back as soon as the page goes up. */
  const [away, setAway] = createSignal(false);
  let height = 0;
  let main: HTMLElement | undefined;

  const moved = (): void => {
    setRoute(parse(location.hash));
    setSettings(false);
  };

  const scrolled = (): void => {
    const now = window.scrollY;
    if (Math.abs(now - height) > 8) {
      setAway(now > height && now > 60);
      height = now;
    }
  };

  onSettled(() => {
    window.addEventListener("scroll", scrolled, { passive: true });
    window.addEventListener("hashchange", moved);
    window.addEventListener("beforeunload", leaving);
    window.addEventListener("keydown", notePress, true);
    window.addEventListener("pointerdown", notePress, true);
    window.addEventListener("keydown", walkWithArrows);
    return () => {
      window.removeEventListener("scroll", scrolled);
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
    // On its own page a torrent names the tab.
    () => (openHash() ? undefined : t().torrents),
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
      <header class={["top", { away: away() }]}>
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
