import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
import type { IconName } from "./icons.tsx";
import { Icon } from "./icons.tsx";

export type ButtonKind = "plain" | "primary" | "quiet" | "danger";

type ButtonProps = {
  kind?: ButtonKind;
  icon?: IconName;
  type?: "button" | "submit";
  /** Shows that the work goes on. The button keeps the focus, which a remote needs, but does nothing. */
  busy?: boolean;
  disabled?: boolean;
  autofocus?: boolean;
  onClick?: () => void;
  children: JSX.Element;
};

export function Button(props: ButtonProps): JSX.Element {
  return (
    <button
      type={props.type === "submit" ? "submit" : "button"}
      class={["button", props.kind ?? "plain"]}
      disabled={props.disabled}
      autofocus={props.autofocus}
      aria-busy={props.busy ? "true" : undefined}
      onClick={(event) => {
        if (props.busy) {
          event.preventDefault();
        } else {
          props.onClick?.();
        }
      }}
    >
      <Show when={props.icon}>{(name) => <Icon name={name()} />}</Show>
      {props.children}
    </button>
  );
}

type IconButtonProps = {
  icon: IconName;
  /** Read aloud, and shown under the pointer. */
  label: string;
  pressed?: boolean;
  disabled?: boolean;
  onClick: () => void;
};

export function IconButton(props: IconButtonProps): JSX.Element {
  return (
    <button
      type="button"
      class="button quiet square"
      title={props.label}
      aria-label={props.label}
      aria-pressed={props.pressed === undefined ? undefined : props.pressed ? "true" : "false"}
      disabled={props.disabled}
      onClick={() => props.onClick()}
    >
      <Icon name={props.icon} />
    </button>
  );
}

type LinkButtonProps = {
  href: string;
  kind?: ButtonKind;
  icon?: IconName;
  /** Saves what is there under this name. */
  download?: string;
  autofocus?: boolean;
  onClick?: () => void;
  children: JSX.Element;
};

/** A link that looks like a button. */
export function LinkButton(props: LinkButtonProps): JSX.Element {
  return (
    <a
      class={["button", props.kind ?? "plain"]}
      href={props.href}
      download={props.download}
      autofocus={props.autofocus}
      onClick={() => props.onClick?.()}
    >
      <Show when={props.icon}>{(name) => <Icon name={name()} />}</Show>
      {props.children}
    </a>
  );
}
