import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
import { handOver, launch } from "../../shared/nav.ts";
import { Button, LinkButton } from "../../shared/ui/button.tsx";
import { copyAndTell } from "../../shared/ui/copy.ts";
import { Menu } from "../../shared/ui/menu.tsx";
import { t as common } from "../../shared/text.ts";
import type { Player } from "./media.ts";
import { choice, chosenPlayer, choosePlayer, offered, players } from "./media.ts";
import { t } from "../details/text.ts";

const opens = (name: Player["name"]): string => (name === "app" ? t().openInApp : t().openIn(name));

const copies = (): boolean => choice() === "copy";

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
  /** Says that the address was copied, where a notice is not seen. */
  tell?: (words: string) => void;
  /** What the button says, if not where it opens; on a page, for in a dialog it takes the focus. */
  children?: JSX.Element;
};

/** One button to watch a file, and a menu of the other ways: the one taken there is on the button from then on. */
export function Players(props: PlayersProps): JSX.Element {
  const all = (): Array<Player> => offered(players(props.url, props.path, navigator.userAgent, props.time));
  const chosen = (): Player | undefined => chosenPlayer(props.url, props.path, props.time);
  /** None if the browser is to play it. */
  const main = (): Player | undefined =>
    copies() ? undefined : (chosen() ?? (!props.here || props.playing || props.elsewhere ? all()[0] : undefined));
  const copy = (): void => void copyAndTell(props.url, props.tell);
  const mayStart = (): boolean => props.here && !props.playing;
  return (
    <Show when={main() ?? (copies() || mayStart())}>
      <div class="split">
        <Show
          when={main()}
          fallback={
            <Button
              kind="primary"
              icon={copies() ? "link" : "play"}
              autofocus={!props.children}
              onClick={() => (copies() ? copy() : props.onHere())}
            >
              {props.children ?? (copies() ? common().copyLink : t().watchHere)}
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
        <Show when={all().length + (mayStart() ? 1 : 0) > (copies() ? 0 : 1)}>
          <Menu
            icon="down"
            label={t().where}
            items={[
              ...(mayStart()
                ? [
                    {
                      label: t().watchHere,
                      checked: !main() && !copies(),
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
