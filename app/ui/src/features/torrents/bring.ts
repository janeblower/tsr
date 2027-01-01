import { addTorrent, errorMessage, isApiError, listTorrents, listViewed, setTime } from "../../shared/api.ts";
import { confirm } from "../../shared/ui/dialog.tsx";
import { notify, notifyError } from "../../shared/ui/notice.tsx";
import { saveText } from "../../shared/ui/save.ts";
import { expect, isListed } from "./listed.ts";
import { t } from "./text.ts";
import type { Item } from "./transfer.ts";
import { read, write } from "./transfer.ts";

/** A larger file is a film chosen by mistake. */
const MAX_SIZE = 32 << 20;
const AT_ONCE = 3;

export async function exportList(): Promise<void> {
  try {
    const [torrents, viewed] = await Promise.all([listTorrents(), listViewed()]);
    saveText(write(torrents, viewed), `tsr-${new Date().toISOString().slice(0, 10)}.json`, "application/json");
  } catch (error) {
    notifyError(errorMessage(error));
  }
}

const chooseFile = (): Promise<File | undefined> =>
  new Promise((resolve) => {
    const picker = document.createElement("input");
    picker.type = "file";
    picker.hidden = true;
    picker.accept = ".json,.txt,application/json,text/plain";
    const done = (): void => {
      picker.remove();
      resolve(picker.files?.[0]);
    };
    picker.addEventListener("change", done);
    picker.addEventListener("cancel", done);
    // Safari forgets one that is not on the page.
    document.body.append(picker);
    picker.click();
  });

/** Lets a file be chosen and tells what is in it; gives what is not in the list yet, if it is to be added. */
export async function chooseList(): Promise<Array<Item>> {
  const file = await chooseFile();
  if (!file) {
    return [];
  }
  const { items, bad } = read(file.size > MAX_SIZE ? "" : await file.text().catch(() => ""));
  if (items.length === 0) {
    throw new Error(t().importNothing);
  }
  const fresh = items.filter((item) => item.hash === undefined || !isListed(item.hash));
  if (fresh.length === 0) {
    notify(t().importNoNew);
    return [];
  }
  const old = items.length - fresh.length;
  const text = [...(old > 0 ? [t().importOld(old)] : []), ...(bad > 0 ? [t().importBad(bad)] : [])].join("\n");
  return (await confirm({ title: t().importTitle(fresh.length), text, action: t().add })) ? fresh : [];
}

/** Adds them all and tells what failed. Chosen again, the same file brings only the rest. */
export async function bring(items: ReadonlyArray<Item>, onProgress: (share: number) => void): Promise<Array<string>> {
  // The first line is the newest, as in the list.
  const now = Math.floor(Date.now() / 1000);
  const queue = [...items.entries()];
  const failed: Array<string> = [];
  const work = async (): Promise<void> => {
    for (let next = queue.shift(); next; next = queue.shift()) {
      const [at, item] = next;
      const { link, title, category, poster, timestamp = now - at } = item;
      try {
        const { hash } = await addTorrent(link, { title, category, poster }, { save: true }, timestamp);
        expect(hash);
        for (const [file, seconds] of item.viewed) {
          await setTime(hash, file, seconds, false);
        }
      } catch (error) {
        if (!isApiError(error) || error.status === 401) {
          // The rest would fail alike.
          queue.length = 0;
          throw error;
        }
        failed.push(`${title || link}: ${errorMessage(error)}`);
      }
      onProgress(1 - queue.length / items.length);
    }
  };
  await Promise.all(Array.from({ length: AT_ONCE }, work));
  return failed;
}
