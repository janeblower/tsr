import type { JSX } from "@solidjs/web";
import { createSignal, createUniqueId, onCleanup, onSettled, Show, untrack } from "solid-js";
import { Button, IconButton } from "./button.tsx";
import { focusable, focusOn, isBack, topDialog } from "./focus.ts";
import { Lines } from "./lines.tsx";
import { leavingTime, swipeAway } from "./sheet.ts";
import { t } from "./text.ts";

type DialogProps = {
  title: string;
  /** More of it, for a pointer. */
  hint?: string;
  class?: string;
  /** Read aloud with its title when it opens. */
  told?: boolean;
  /** Without it there is no way out but what the dialog asks for. */
  onClose?: () => void;
  /** Buttons under the content. */
  actions?: JSX.Element;
  children?: JSX.Element;
};

/**
 * Shown while it is mounted. Esc, the backdrop, the cross and, on a phone, a swipe down call `onClose`,
 * and the parent then takes the dialog away. The focus goes to `autofocus` or to the first field, and back afterwards.
 */
export function Dialog(props: DialogProps): JSX.Element {
  const id = createUniqueId();
  const opener = document.activeElement;
  let dialog: HTMLDialogElement | undefined;
  let body: HTMLDivElement | undefined;
  let pressedOutside = false;
  let leaving: ReturnType<typeof setTimeout> | undefined;
  /** Goes down first where it came from the bottom. */
  const leave = (): void => {
    const time = leavingTime();
    if (!dialog || !props.onClose || time === 0) {
      props.onClose?.();
      return;
    }
    if (leaving !== undefined) {
      return;
    }
    const shown = dialog;
    shown.dataset.leaving = "";
    leaving = setTimeout(() => {
      // The parent may keep it.
      leaving = undefined;
      delete shown.dataset.leaving;
      shown.style.transform = "";
      props.onClose?.();
    }, time);
  };
  onSettled(() => {
    if (!dialog || !body) {
      return undefined;
    }
    const shown = dialog;
    shown.showModal();
    const first = shown.querySelector<HTMLElement>("[autofocus]") ?? focusable(body)[0];
    first?.focus();
    const back = (event: KeyboardEvent): void => {
      // Told not to by `cancel`, browsers still close a dialog at the next Esc, and the one under it too.
      if (!event.defaultPrevented && (isBack(event) || (!props.onClose && event.key === "Escape")) && topDialog() === shown) {
        event.preventDefault();
        leave();
      }
    };
    window.addEventListener("keydown", back);
    const keep = props.onClose && swipeAway(shown, leave);
    return () => {
      clearTimeout(leaving);
      keep?.();
      window.removeEventListener("keydown", back);
      // The page takes no focus while the dialog is open.
      shown.close();
      focusOn(opener);
    };
  });
  return (
    <dialog
      ref={dialog}
      class={["dialog", props.class]}
      aria-labelledby={id}
      aria-describedby={props.told ? `${id}-content` : undefined}
      // Told not to again and again, browsers close it all the same, and the dialog under it too.
      closedby={props.onClose ? undefined : "none"}
      onCancel={(event) => {
        event.preventDefault();
        leave();
      }}
      onClose={() => {
        // The back gesture of a phone is no key.
        if (!props.onClose && dialog?.isConnected) {
          dialog.showModal();
        }
      }}
      onPointerDown={(event) => {
        pressedOutside = event.target === dialog;
      }}
      onClick={(event) => {
        // Selecting a text may end outside.
        if (pressedOutside && event.target === dialog) {
          leave();
        }
      }}
    >
      <div class="sheet">
        <header>
          <h2 id={id} title={props.hint}>
            {props.title}
          </h2>
          <Show when={props.onClose}>
            <span class="grip" />
            <IconButton icon="close" label={t().close} onClick={leave} />
          </Show>
        </header>
        <div id={`${id}-content`} class="content" ref={body}>
          {props.children}
        </div>
        <Show when={props.actions}>
          <footer>{props.actions}</footer>
        </Show>
      </div>
    </dialog>
  );
}

export type Question = {
  title: string;
  text?: string;
  /** What the button that agrees says. */
  action: string;
  danger?: boolean;
  /** What else there is to choose. */
  more?: () => JSX.Element;
};

type Asked = Question & { answer: (yes: boolean) => void };

const [asked, setAsked] = createSignal<Asked | undefined>(undefined, { ownedWrite: true });

/** Asks to confirm. Whatever closes the question means no. */
export const confirm = (question: Question): Promise<boolean> =>
  new Promise((resolve) => {
    setAsked({
      ...question,
      answer: (yes) => {
        setAsked(undefined);
        resolve(yes);
      },
    });
  });

export function ConfirmHost(): JSX.Element {
  onCleanup(() => untrack(asked)?.answer(false));
  return (
    <Show when={asked()} keyed>
      {(question) => (
        <Dialog
          title={question.title}
          told
          onClose={() => question.answer(false)}
          actions={
            <>
              <Button autofocus onClick={() => question.answer(false)}>
                {t().cancel}
              </Button>
              <Button kind={question.danger ? "danger" : "primary"} onClick={() => question.answer(true)}>
                {question.action}
              </Button>
            </>
          }
        >
          <Show when={question.text}>
            {(text) => (
              <p>
                <Lines text={text()} />
              </p>
            )}
          </Show>
          {question.more?.()}
        </Dialog>
      )}
    </Show>
  );
}
