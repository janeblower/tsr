import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
import { handOver, launch } from "../../app/nav.ts";
import { Button, LinkButton } from "../../shared/ui/button.tsx";
import { Menu } from "../../shared/ui/menu.tsx";
import type { Player } from "./media.ts";
import { chosenPlayer, choosePlayer, players } from "./media.ts";
import { t } from "../details/text.ts";

const opens = (name: Player["name"]): string => (name === "app" ? t().openInApp : t().openIn(name));

type PlayersProps = {
  url: string;
  path: string;
  /** Where it was left, in seconds. */
  time: number;
  /** Whether this browser may play it. */
  here: boolean;
  /** Whether it does so already. */
  playing?: boolean;
  /** Whether it would do better in a player. */
  elsewhere?: boolean;
  onHere: () => void;
  /** A player gets it. */
  onAway?: () => void;
  /** What the button says, if not where it opens; on a page, for in a dialog it takes the focus. */
  children?: JSX.Element;
};

/** One button to watch a file, and a menu of the other ways: the one taken there is on the button from then on. */
export function Players(props: PlayersProps): JSX.Element {
  const all = (): Array<Player> => players(props.url, props.path, navigator.userAgent, props.time);
  const chosen = (): Player | undefined => chosenPlayer(props.url, props.path, props.time);
  /** None if the browser is to play it. */
  const main = (): Player | undefined => chosen() ?? (!props.here || props.playing || props.elsewhere ? all()[0] : undefined);
  const mayStart = (): boolean => props.here && !props.playing;
  return (
    <Show when={main() ?? mayStart()}>
      <div class="split">
        <Show
          when={main()}
          fallback={
            <Button kind="primary" icon="play" autofocus={!props.children} onClick={() => props.onHere()}>
              {props.children ?? t().watchHere}
            </Button>
          }
        >
          {(player) => (
            <LinkButton
              kind={props.playing && !props.elsewhere ? "plain" : "primary"}
              icon="external"
              autofocus={!props.children && !props.playing}
              href={player().href}
              onClick={() => {
                handOver();
                props.onAway?.();
              }}
            >
              {props.children ?? opens(player().name)}
            </LinkButton>
          )}
        </Show>
        <Show when={all().length + (mayStart() ? 1 : 0) > 1}>
          <Menu
            icon="down"
            label={t().where}
            items={[
              ...(mayStart()
                ? [
                    {
                      label: t().watchHere,
                      checked: !main(),
                      onSelect: () => {
                        choosePlayer();
                        props.onHere();
                      },
                    },
                  ]
                : []),
              ...all().map((player) => ({
                label: opens(player.name),
                checked: player.name === main()?.name,
                onSelect: () => {
                  choosePlayer(player.name);
                  props.onAway?.();
                  launch(player.href);
                },
              })),
            ]}
          />
        </Show>
      </div>
    </Show>
  );
}
