import type { JSX } from "@solidjs/web";
import { createSignal } from "solid-js";
import { dropTorrent, errorMessage, magnetUrl, removeTorrent } from "../../shared/api.ts";
import { t as common } from "../../shared/text.ts";
import { isDownload, isHalfInS3, nameOf } from "../../shared/torrent.ts";
import type { Torrent } from "../../shared/types.ts";
import { copyAndTell } from "../../shared/ui/copy.ts";
import { confirm } from "../../shared/ui/dialog.tsx";
import type { MenuItem } from "../../shared/ui/menu.tsx";
import { Menu } from "../../shared/ui/menu.tsx";
import { notifyError } from "../../shared/ui/notice.tsx";
import { dismiss, forget, isDeleting, whileDeleting } from "./listed.ts";
import { RemoveFiles } from "./remove-files.tsx";
import { t } from "./text.ts";

type TorrentMenuProps = {
  torrent: Torrent;
  /** What else there is to do, before the rest. */
  more?: ReadonlyArray<MenuItem>;
  /** Begins to pick several; only a list has them. */
  onPick?: () => void;
  onEdit: () => void;
  /** It is closed now, or not there any more. */
  onGone: () => void | Promise<void>;
};

export function TorrentMenu(props: TorrentMenuProps): JSX.Element {
  const name = (): string => nameOf(props.torrent);
  const deleting = (): boolean => isDeleting(props.torrent.hash);
  const act = async (work: (hash: string) => Promise<void>): Promise<void> => {
    const { hash } = props.torrent;
    try {
      dismiss(hash);
      await work(hash);
    } catch (error) {
      notifyError(errorMessage(error));
      return;
    }
    await props.onGone();
  };
  const drop = async (): Promise<void> => {
    if (await confirm({ title: t().dropTitle, text: t().dropText(name()), action: t().drop })) {
      await act(dropTorrent);
    }
  };
  const remove = async (): Promise<void> => {
    // As it is now: it may be done while the question is asked.
    const half = isHalfInS3(props.torrent);
    const [files, setFiles] = createSignal(half);
    const path = props.torrent.stored_size ? props.torrent.storage_path : undefined;
    const more = path
      ? () => (
          <RemoveFiles
            label={half ? t().removeHalf : t().removeFiles}
            hint={half && files() ? t().removeHalfHint(path) : path}
            half={half}
            checked={files()}
            onChange={setFiles}
          />
        )
      : undefined;
    if (await confirm({ title: t().removeTitle, text: name(), action: t().remove, danger: true, more })) {
      const work = async (hash: string): Promise<void> => {
        await removeTorrent(hash, files());
        forget(hash);
      };
      await whileDeleting([props.torrent.hash], () => act(work));
    }
  };
  return (
    <Menu
      // Not disabled itself: it has the focus.
      label={deleting() ? `${t().deleting}: ${name()}` : t().actions(name())}
      title={name()}
      items={[
        ...(props.more || []),
        ...(props.onPick ? [{ label: t().pick, icon: "check" as const, disabled: deleting(), onSelect: props.onPick }] : []),
        { label: t().edit, icon: "edit", disabled: deleting(), onSelect: () => props.onEdit() },
        { label: common().copyMagnet, icon: "link", onSelect: () => void copyAndTell(magnetUrl(props.torrent.hash, name())) },
        {
          label: t().drop,
          icon: "stop",
          disabled: deleting() || props.torrent.stat === 5 || isDownload(props.torrent),
          onSelect: () => void drop(),
        },
        { label: t().remove, icon: "trash", danger: true, disabled: deleting(), onSelect: () => void remove() },
      ]}
    />
  );
}
