export type Direction = "ArrowUp" | "ArrowDown" | "ArrowLeft" | "ArrowRight";
export type Box = { left: number; top: number; right: number; bottom: number };

const FOCUSABLE = "a[href], button, input, textarea, summary, video[controls], [tabindex]";

/** What can take the focus now, in the order of the page. */
export function focusable(root: ParentNode): Array<HTMLElement> {
  return [...root.querySelectorAll<HTMLElement>(FOCUSABLE)].filter(
    (element) => !element.matches(":disabled, [tabindex='-1']") && element.getClientRects().length > 0,
  );
}

const canFocus = (element: Element): element is Element & HTMLOrSVGElement => "focus" in element;

let byKeys = true;

/** Whether the last thing pressed was a key. `:focus-visible` cannot tell: in Safari a button takes no focus from a pointer. */
export const cameByKeys = (): boolean => byKeys;

/** Notes what was pressed; for `keydown` and `pointerdown` of the whole page. */
export function notePress(event: Event): void {
  byKeys = event.type === "keydown";
}

/** Gives the focus back to what had it, if that is still there. */
export function focusOn(element: Element | null): void {
  if (element?.isConnected && canFocus(element)) {
    element.focus({ preventScroll: true });
  }
}

/** Takes the focus where what had it is gone. */
export function focusIfLost(root: ParentNode | null | undefined): void {
  if (root && (!document.activeElement || document.activeElement === document.body)) {
    focusable(root)[0]?.focus();
  }
}

const inside = (inner: Box, outer: Box): boolean =>
  inner.left >= outer.left && inner.right <= outer.right && inner.top >= outer.top && inner.bottom <= outer.bottom;

/** Turned so that the way to go is down. */
function turn(box: Box, to: Direction): Box {
  switch (to) {
    case "ArrowDown":
      return box;
    case "ArrowUp":
      return { left: box.left, right: box.right, top: -box.bottom, bottom: -box.top };
    case "ArrowRight":
      return { left: box.top, right: box.bottom, top: box.left, bottom: box.right };
    case "ArrowLeft":
      return { left: box.top, right: box.bottom, top: -box.right, bottom: -box.left };
  }
}

/** Which of the boxes is the next one from here, or -1. */
export function nearest(from: Box, boxes: ReadonlyArray<Box>, to: Direction): number {
  const here = turn(from, to);
  let best = -1;
  let least = Infinity;
  for (const [at, box] of boxes.entries()) {
    const there = turn(box, to);
    // A button on a card is reached from the card, and the card from the button.
    // Only sideways: up and down go from card to card.
    const nested = (to === "ArrowLeft" || to === "ArrowRight") && (inside(box, from) || inside(from, box));
    const ahead = there.top + there.bottom > here.top + here.bottom && (nested || there.top >= here.bottom - 1);
    if (!ahead) {
      continue;
    }
    const along = nested ? 0 : there.top - here.bottom;
    const aside = Math.max(0, there.left - here.right, here.left - there.right);
    const skew = Math.abs(there.left - here.left);
    const cost = along + 3 * aside + skew / 100;
    if (cost < least) {
      least = cost;
      best = at;
    }
  }
  return best;
}

const isDirection = (key: string): key is Direction => key.startsWith("Arrow");

export const isText = (element: Element): element is HTMLInputElement | HTMLTextAreaElement =>
  element.matches("textarea, input:not([type=checkbox])");

/** Whether the arrow has work to do in the element itself. */
function keepsArrow(element: Element, to: Direction): boolean {
  if (!isText(element)) {
    return element.matches("video");
  }
  const end = to === "ArrowUp" || to === "ArrowLeft" ? 0 : element.value.length;
  const vertical = to === "ArrowUp" || to === "ArrowDown";
  return !(vertical && element.matches("input")) && (element.selectionStart !== end || element.selectionEnd !== end);
}

function isSeen(element: HTMLElement): boolean {
  const box = element.getBoundingClientRect();
  return box.bottom > 0 && box.top < window.innerHeight;
}

const BACK = new Set(["BrowserBack", "GoBack", "XF86Back"]);

/** Whether the key is the one that leaves, as remotes of TV sets name it. */
export const isBack = (event: KeyboardEvent): boolean => BACK.has(event.key);

/** The dialog over all others. */
export function topDialog(): Element | undefined {
  const open = document.querySelectorAll("dialog[open]");
  return open[open.length - 1];
}

/** Lets the arrows of a remote or a keyboard walk over the page. */
export function walkWithArrows(event: KeyboardEvent): void {
  if (event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey || !isDirection(event.key)) {
    return;
  }
  const to = event.key;
  const active = document.activeElement;
  const root = topDialog() ?? document.body;
  const lost = !active || active === document.body || active.matches("[tabindex='-1'], dialog");
  if (!lost && keepsArrow(active, to)) {
    return;
  }
  let next: HTMLElement | undefined;
  if (lost) {
    next = focusable(root.querySelector("main") ?? root).find(isSeen);
  } else {
    const others = focusable(root).filter((element) => element !== active);
    const from = active.getBoundingClientRect();
    const bar = active.closest(".top");
    const nearestOf = (elements: Array<HTMLElement>): HTMLElement | undefined =>
      elements[
        nearest(
          from,
          elements.map((element) => element.getBoundingClientRect()),
          to,
        )
      ];
    // The header stays in sight, and would be nearer than what has scrolled away under it.
    next = nearestOf(others.filter((element) => element.closest(".top") === bar)) ?? nearestOf(others);
    const box = next?.getBoundingClientRect();
    // Over a long text the page scrolls first.
    if (box && (box.top - from.bottom > window.innerHeight || from.top - box.bottom > window.innerHeight)) {
      next = undefined;
    }
  }
  if (next) {
    event.preventDefault();
    next.focus();
  }
}
