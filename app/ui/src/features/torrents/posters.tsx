import type { JSX } from "@solidjs/web";
import { createSignal, For, Show } from "solid-js";
import { findPosters, isApiError } from "../../shared/api.ts";
import { lang } from "../../shared/i18n.ts";
import { createAction } from "../../shared/state.ts";
import { Button } from "../../shared/ui/button.tsx";
import { Poster } from "../../shared/ui/poster.tsx";
import { ErrorNote } from "../../shared/ui/status.tsx";
import { t } from "./text.ts";

const SHOWN = 12;

type PosterSearchProps = { query: string; chosen: string; disabled?: boolean; onChoose: (poster: string) => void };

/** Posters TMDB has for a title, to pick one of. */
export function PosterSearch(props: PosterSearchProps): JSX.Element {
  const [found, setFound] = createSignal<ReadonlyArray<string> | undefined>();
  const { busy, error, run } = createAction();
  const search = (): Promise<boolean> =>
    run(async () => {
      setFound(undefined);
      try {
        setFound((await findPosters(props.query, lang())).slice(0, SHOWN));
      } catch (error_) {
        throw isApiError(error_) && error_.status === 404 ? new Error(t().noPosterKey) : error_;
      }
    });
  return (
    <div class="posters">
      <Button icon="search" busy={busy()} disabled={props.disabled || !props.query} onClick={() => void search()}>
        {t().findPoster}
      </Button>
      <ErrorNote text={error()} />
      <Show when={found()}>
        {(posters) => (
          <ul>
            <For each={posters()} fallback={<li class="muted">{t().noPosters}</li>}>
              {(poster, at) => (
                <li>
                  <button
                    type="button"
                    aria-label={t().posterNumber(at() + 1)}
                    aria-pressed={poster === props.chosen ? "true" : "false"}
                    disabled={props.disabled}
                    onClick={() => props.onChoose(poster)}
                  >
                    <Poster src={poster} category="" />
                  </button>
                </li>
              )}
            </For>
          </ul>
        )}
      </Show>
      <Show when={found()?.length}>
        <p class="note">{t().fromTmdb}</p>
      </Show>
    </div>
  );
}
