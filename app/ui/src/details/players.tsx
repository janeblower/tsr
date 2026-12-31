import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
import { handOver, launch } from "../nav.ts";
import { Button, LinkButton } from "../ui/button.tsx";
import { Menu } from "../ui/menu.tsx";
import type { Player } from "./media.ts";
import { chosenPlayer, choosePlayer, players, playsHere } from "./media.ts";
import { t } from "./text.ts";

const opens = (name: Player["name"]): string => (name === "app" ? t().openInApp : t().openIn(name));

type PlayersProps = {
  url: string;
  path: string;
  /** Where it was left, in seconds. */
  time: number;
  /** Whether it is played here already. */
  playing: boolean;
  onHere: () => void;
  /** A player gets it. */
  onAway: () => void;
};

/** One button to watch a file, and a menu of the other ways: the one taken there is on the button from then on. */
export function Players(props: PlayersProps): JSX.Element {
  const here = (): boolean => playsHere(props.path);
  const all = (): Array<Player> => players(props.url, props.path, navigator.userAgent, props.time);
  const chosen = (): Player | undefined => chosenPlayer(props.url, props.path, props.time);
  /** None if the browser is to play it, or if there are several and none was chosen. */
  const main = (): Player | undefined => chosen() ?? (!here() && all().length === 1 ? all()[0] : undefined);
  return (
    <>
      <Show
        when={main()}
        fallback={
          <Show when={here() && !props.playing}>
            <Button kind="primary" icon="play" autofocus onClick={() => props.onHere()}>
              {t().watchHere}
            </Button>
          </Show>
        }
      >
        {(player) => (
          <LinkButton
            kind="primary"
            icon="external"
            autofocus
            href={player().href}
            onClick={() => {
              handOver();
              props.onAway();
            }}
          >
            {opens(player().name)}
          </LinkButton>
        )}
      </Show>
      <Show when={all().length + (here() ? 1 : 0) > 1}>
        <Menu
          icon="external"
          label={t().choosePlayer}
          text={main() ? t().otherPlayer : t().openInPlayer}
          items={[
            ...all().map((player) => ({
              label: opens(player.name),
              checked: player.name === main()?.name,
              onSelect: () => {
                choosePlayer(player.name);
                props.onAway();
                launch(player.href);
              },
            })),
            ...(here()
              ? [
                  {
                    label: t().watchHere,
                    checked: main() === undefined,
                    onSelect: () => {
                      choosePlayer();
                      props.onHere();
                    },
                  },
                ]
              : []),
          ]}
        />
      </Show>
    </>
  );
}
