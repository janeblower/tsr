import type { JSX } from "@solidjs/web";
import { createEffect, createSignal, flush, For, Show } from "solid-js";
import { Dialog } from "./dialog.tsx";
import { focusable, isBack } from "./focus.ts";
import type { IconName } from "./icons.tsx";
import { Icon } from "./icons.tsx";
import { onPhone } from "./sheet.ts";

export type MenuItem = {
  label: string;
  icon?: IconName;
  danger?: boolean;
  disabled?: boolean;
  /** For a choice of one: whether it is this. */
  checked?: boolean;
  onSelect: () => void;
};

type MenuProps = {
  id?: string;
  label: string;
  /** Stands over the items on a phone, instead of the label. */
  title?: string;
  items: ReadonlyArray<MenuItem>;
  icon?: IconName;
  /** Shown on the button instead of an icon alone. */
  text?: string;
  disabled?: boolean;
};

const GAP = 4;

/** Beside the button, on the side with more room. Fixed, so nothing that scrolls cuts it. */
function place(menu: HTMLElement, button: HTMLElement): void {
  const at = button.getBoundingClientRect();
  const below = window.innerHeight - at.bottom;
  const under = below >= Math.min(menu.scrollHeight + 2 * GAP, at.top);
  // Near the edge of the window, it would be measured with less room than it gets.
  menu.style.left = "0";
  menu.style.minWidth = `${at.width}px`;
  menu.style.maxHeight = `${(under ? below : at.top) - 3 * GAP}px`;
  menu.style[under ? "top" : "bottom"] = `${(under ? at.bottom : window.innerHeight - at.top) + GAP}px`;
  const left = at.left + menu.offsetWidth > window.innerWidth - GAP ? at.right - menu.offsetWidth : at.left;
  menu.style.left = `${Math.max(GAP, left)}px`;
}

/** Opens beside its button, and on a phone from the bottom. */
export function Menu(props: MenuProps): JSX.Element {
  const [open, setOpen] = createSignal<"beside" | "sheet" | undefined>();
  let box: HTMLDivElement | undefined;
  let button: HTMLButtonElement | undefined;
  let menu: HTMLDivElement | undefined;

  const close = (): void => {
    setOpen(undefined);
    // An open sheet lets nothing else have the focus.
    flush();
    button?.focus({ preventScroll: true });
  };

  const outside = (event: Event): void => {
    const within = event.type === "pointerdown" ? box : menu;
    if (within && !event.composedPath().includes(within)) {
      setOpen(undefined);
    }
  };

  createEffect(open, (shown) => {
    if (shown !== "beside" || !menu || !button) {
      return undefined;
    }
    place(menu, button);
    (menu.querySelector<HTMLElement>("[aria-checked=true]") ?? focusable(menu)[0])?.focus({ preventScroll: true });
    window.addEventListener("resize", outside);
    document.addEventListener("scroll", outside, true);
    document.addEventListener("pointerdown", outside);
    return () => {
      window.removeEventListener("resize", outside);
      document.removeEventListener("scroll", outside, true);
      document.removeEventListener("pointerdown", outside);
    };
  });

  const onKeyDown = (event: KeyboardEvent): void => {
    if (open() !== "beside" || !menu) {
      return;
    }
    const items = focusable(menu);
    const at = items.findIndex((item) => item.matches(":focus"));
    const next = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: -1 }[event.key];
    if (next !== undefined) {
      items[(next + items.length) % items.length]?.focus();
    } else if (isBack(event) || ["Escape", "Tab", "ArrowLeft", "ArrowRight"].includes(event.key)) {
      close();
    } else {
      return;
    }
    event.preventDefault();
  };

  // They are made anew with every answer of the server, and must not lose the focus.
  const items = (): JSX.Element => (
    <For each={props.items} keyed={(item) => item.label}>
      {(item) => (
        <button
          type="button"
          role={item().checked === undefined ? "menuitem" : "menuitemradio"}
          aria-checked={item().checked === undefined ? undefined : item().checked ? "true" : "false"}
          class={{ bad: item().danger, pictured: Boolean(item().icon) }}
          disabled={item().disabled}
          autofocus={item().checked}
          onClick={() => {
            const { onSelect } = item();
            close();
            onSelect();
          }}
        >
          <Show when={item().icon ?? (item().checked === undefined ? undefined : "check")}>{(name) => <Icon name={name()} />}</Show>
          {item().label}
        </button>
      )}
    </For>
  );

  return (
    <div class="menu" ref={box} onKeyDown={onKeyDown}>
      <button
        ref={button}
        id={props.id}
        type="button"
        class={["button", props.text === undefined ? "quiet square" : "plain choice"]}
        title={props.text === undefined ? props.label : undefined}
        aria-label={props.label}
        aria-haspopup="menu"
        aria-expanded={open() ? "true" : "false"}
        disabled={props.disabled}
        onClick={() => setOpen(open() ? undefined : onPhone() ? "sheet" : "beside")}
      >
        <Show when={props.icon ?? (props.text === undefined ? "more" : undefined)}>{(name) => <Icon name={name()} />}</Show>
        <Show when={props.text !== undefined}>
          <span>{props.text}</span>
          <Icon name="down" />
        </Show>
      </button>
      <Show when={open() === "beside"}>
        <div class="popup options" role="menu" aria-label={props.label} ref={menu}>
          {items()}
        </div>
      </Show>
      <Show when={open() === "sheet"}>
        <Dialog class="picker" title={props.title ?? props.label} onClose={close}>
          <div class="options" role="menu" aria-label={props.label}>
            {items()}
          </div>
        </Dialog>
      </Show>
    </div>
  );
}
