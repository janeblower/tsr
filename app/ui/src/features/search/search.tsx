import type { JSX } from "@solidjs/web";
import { createSignal, For, Show } from "solid-js";
import { addTorrent, errorMessage, getSettings, locked, searchIndexer } from "../../shared/api.ts";
import { size } from "../../shared/format.ts";
import { Button, IconButton } from "../../shared/ui/button.tsx";
import { Dialog } from "../../shared/ui/dialog.tsx";
import { TextField } from "../../shared/ui/field.tsx";
import { notify, notifyError } from "../../shared/ui/notice.tsx";
import { ErrorNote } from "../../shared/ui/status.tsx";
import { expect, isListed, setChanges } from "../torrents/listed.ts";
import { t as torrentsText } from "../torrents/text.ts";
import type { Result } from "./results.ts";
import { merge, toResult } from "./results.ts";
import { t } from "./text.ts";
import "./search.css";

// More would make an old TV stumble.
const SHOWN = 100;

// Kept past the closing of the dialog: a search takes a while, and is not to be made anew.
const [searching, setSearching] = createSignal(false);
const [query, setQuery] = createSignal("");
const [found, setFound] = createSignal<ReadonlyArray<Result> | undefined>();
const [problems, setProblems] = createSignal("");
const [busy, setBusy] = createSignal(false);
const [added, setAdded] = createSignal<ReadonlySet<string>>(new Set());
let latest = 0;

export const openSearch = (): void => void setSearching(true);

function read(xml: string): Array<Result> {
  const document = new DOMParser().parseFromString(xml, "text/xml");
  const root = document.documentElement;
  if (root.nodeName === "error") {
    throw new Error(root.getAttribute("description") || t().noAnswer);
  }
  if (root.nodeName !== "rss") {
    throw new Error(t().noAnswer);
  }
  return [...document.querySelectorAll("item")].flatMap((element) => {
    const children = [...element.children];
    const text = (name: string): string => children.find((child) => child.nodeName === name)?.textContent?.trim() ?? "";
    const enclosure = children.find((child) => child.nodeName === "enclosure");
    const attrs: Record<string, string> = {};
    for (const child of children) {
      if (child.localName === "attr") {
        attrs[(child.getAttribute("name") ?? "").toLowerCase()] = child.getAttribute("value") ?? "";
      }
    }
    const result = toResult({
      title: text("title"),
      link: text("link"),
      size: text("size"),
      url: enclosure?.getAttribute("url") ?? "",
      length: enclosure?.getAttribute("length") ?? "",
      indexer: text("jackettindexer") || text("prowlarrindexer"),
      attrs,
    });
    return result ? [result] : [];
  });
}

/** Asks all indexers at once, and shows what each answers as it comes. */
async function search(): Promise<void> {
  const wanted = query().trim();
  if (!wanted) {
    return;
  }
  latest += 1;
  const mine = latest;
  setBusy(true);
  setFound(undefined);
  setProblems("");
  let all: Array<Result> = [];
  const failed: Array<string> = [];
  try {
    const { settings } = await getSettings();
    const indexers = settings.torznab_urls.value;
    if (indexers.length === 0) {
      throw new Error(t().notSet);
    }
    await Promise.all(
      indexers.map(async (_, number) => {
        try {
          const more = read(await searchIndexer(number, wanted));
          if (mine === latest) {
            all = merge(all, more);
            setFound(all);
          }
        } catch (error) {
          failed.push(t().failed(number + 1, errorMessage(error)));
        }
      }),
    );
    if (mine === latest) {
      setProblems(failed.join("\n"));
      if (failed.length < indexers.length) {
        setFound(all);
      }
    }
  } catch (error) {
    if (mine === latest) {
      setProblems(errorMessage(error));
    }
  }
  if (mine === latest) {
    setBusy(false);
  }
}

async function add({ link, title }: Result): Promise<void> {
  const mark = (on: boolean): void =>
    void setAdded((before) => new Set(on ? [...before, link] : [...before].filter((other) => other !== link)));
  mark(true);
  try {
    const { hash } = await addTorrent(link, { title, category: "", poster: "" }, { save: true });
    notify(isListed(hash) ? torrentsText().already : torrentsText().addedCount(1));
    expect(hash);
    setChanges((times) => times + 1);
  } catch (error) {
    mark(false);
    notifyError(`${title}: ${errorMessage(error)}`);
  }
}

function SearchDialog(): JSX.Element {
  return (
    <Dialog title={t().title} class="searching" onClose={() => setSearching(false)}>
      <form
        onSubmit={(event) => {
          event.preventDefault();
          void search();
        }}
      >
        <TextField bare type="search" label={t().query} placeholder={t().query} value={query()} onValue={setQuery} />
        <Button type="submit" kind="primary" icon="search" busy={busy()}>
          {t().find}
        </Button>
      </form>
      <ErrorNote text={problems()} />
      <Show when={found()}>
        {(results) => (
          <>
            <ul>
              <For each={results().slice(0, SHOWN)} fallback={<li class="muted">{t().nothing}</li>}>
                {(result) => (
                  <li>
                    <div>
                      <span class="title">{result.title}</span>
                      <span class="muted">
                        {[
                          result.bytes ? size(result.bytes) : "",
                          result.seeders === undefined ? "" : t().seeders(result.seeders),
                          result.peers === undefined ? "" : t().peers(result.peers),
                          result.indexer,
                        ]
                          .filter(Boolean)
                          .join(" · ")}
                      </span>
                    </div>
                    <IconButton
                      icon={added().has(result.link) ? "check" : "add"}
                      label={added().has(result.link) ? t().added : t().add(result.title)}
                      disabled={added().has(result.link)}
                      onClick={() => void add(result)}
                    />
                  </li>
                )}
              </For>
            </ul>
            <Show when={results().length > SHOWN}>
              <p class="note">{t().shown(SHOWN, results().length)}</p>
            </Show>
          </>
        )}
      </Show>
    </Dialog>
  );
}

export function SearchHost(): JSX.Element {
  return (
    <Show when={searching() && !locked()}>
      <SearchDialog />
    </Show>
  );
}
