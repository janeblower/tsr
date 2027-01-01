// The same width as in the styles.
const phone = globalThis.matchMedia?.("(max-width: 640px)");
const calm = globalThis.matchMedia?.("(prefers-reduced-motion: reduce)");

/** Whether what opens comes from the bottom, as a sheet. */
export const onPhone = (): boolean => phone?.matches ?? false;

/** How long a sheet takes to go down, in milliseconds. */
export const leavingTime = (): number => (onPhone() && !calm?.matches ? 150 : 0);

/** Whether a sheet let go of after `ms` goes away: it was pulled far, or quickly. */
export const letsGo = (pulled: number, height: number, ms: number): boolean => pulled > height / 3 || (pulled > 24 && pulled / ms > 0.5);

/** Whether the finger is free to pull: what lies under it is not scrolled, and has no use for the movement. */
function isFree(target: Element, sheet: Element): boolean {
  if (target.closest("dialog") !== sheet || document.fullscreenElement || target.closest(".player, input[type=range]")) {
    return false;
  }
  if (target.closest(".sheet > header")) {
    return true;
  }
  for (let at: Element | null = target; at && at !== sheet; at = at.parentElement) {
    if (at.scrollTop > 0) {
      return false;
    }
  }
  return true;
}

/** Lets a finger pull a sheet down and away. Not pointer events: they end as soon as the browser takes the finger for a scroll. */
export function swipeAway(sheet: HTMLElement, leave: () => void): () => void {
  let start: { x: number; y: number; at: number } | undefined;
  let pulled = 0;

  const goBack = (): void => {
    start = undefined;
    pulled = 0;
    sheet.style.transition = "transform 0.15s ease-out";
    sheet.style.transform = "";
  };
  const begin = (event: TouchEvent): void => {
    if (pulled > 0) {
      goBack();
    }
    const [finger, other] = event.touches;
    const target = finger && !other && onPhone() ? document.elementFromPoint(finger.clientX, finger.clientY) : null;
    start = finger && target && isFree(target, sheet) ? { x: finger.clientX, y: finger.clientY, at: event.timeStamp } : undefined;
  };
  const move = (event: TouchEvent): void => {
    const finger = event.touches[0];
    if (!start || !finger || event.defaultPrevented) {
      return;
    }
    const down = finger.clientY - start.y;
    const aside = Math.abs(finger.clientX - start.x);
    if (pulled === 0) {
      if (Math.max(Math.abs(down), aside) < 4) {
        return;
      }
      if (down <= aside) {
        start = undefined;
        return;
      }
    }
    if (event.cancelable) {
      event.preventDefault();
    }
    pulled = Math.max(1, down);
    sheet.style.transition = "";
    sheet.style.transform = `translateY(${pulled}px)`;
  };
  const end = (event: TouchEvent): void => {
    if (start && letsGo(pulled, sheet.offsetHeight, event.timeStamp - start.at)) {
      start = undefined;
      pulled = 0;
      leave();
    } else if (pulled > 0) {
      goBack();
    }
  };

  sheet.addEventListener("touchstart", begin, { passive: true });
  sheet.addEventListener("touchmove", move, { passive: false });
  sheet.addEventListener("touchend", end);
  sheet.addEventListener("touchcancel", goBack);
  return () => {
    sheet.removeEventListener("touchstart", begin);
    sheet.removeEventListener("touchmove", move);
    sheet.removeEventListener("touchend", end);
    sheet.removeEventListener("touchcancel", goBack);
  };
}
