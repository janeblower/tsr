import { focusOn } from "./focus.ts";
import { notify, notifyError } from "./notice.tsx";
import { t } from "./text.ts";

/** Copies a text and tells whether it worked. */
export async function copyText(text: string): Promise<boolean> {
  // Browsers have no clipboard for pages without HTTPS, which is how most open this one.
  if (navigator.clipboard) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      // The old way may still be allowed.
    }
  }
  const before = document.activeElement;
  const area = document.createElement("textarea");
  area.value = text;
  area.className = "unseen";
  // Beside an open dialog nothing can be selected.
  (before?.closest("dialog") ?? document.body).append(area);
  area.select();
  const copied = document.execCommand("copy");
  area.remove();
  focusOn(before);
  return copied;
}

/** Copies a text and says so; under an open dialog a notice is not seen, so it may take the words itself. */
export async function copyAndTell(text: string, tell?: (words: string) => void): Promise<void> {
  if (await copyText(text)) {
    (tell ?? notify)(t().copied);
  } else {
    (tell ?? notifyError)(`${t().notCopied}: ${text}`);
  }
}
