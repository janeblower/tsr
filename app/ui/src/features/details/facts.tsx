import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
import { date, size } from "../../shared/format.ts";
import { isStored, nameOf } from "../../shared/torrent.ts";
import type { Cache, Torrent } from "../../shared/types.ts";
import { CopyButton } from "../../shared/ui/copy-button.tsx";
import { Dialog } from "../../shared/ui/dialog.tsx";
import { FactList } from "../../shared/ui/status.tsx";
import { WholeMap } from "./cache.tsx";
import { t } from "./text.ts";

const bytes = (value?: number): string => (value ? size(value) : "");

type FactsDialogProps = {
  torrent: Torrent;
  /** None if there is no map to show. */
  cache?: Cache;
  onClose: () => void;
};

/** All that is known of a torrent, for the few who ask. */
export function FactsDialog(props: FactsDialogProps): JSX.Element {
  return (
    <Dialog class="facts-dialog" title={t().facts} onClose={() => props.onClose()}>
      {/* It takes the focus, else the dialog would open at its button, which is at the end. */}
      <div class="whole" tabindex={-1} autofocus>
        <Show when={props.cache}>{(cache) => <WholeMap cache={cache()} stored={isStored(props.torrent)} />}</Show>
      </div>
      <FactList
        items={[
          [t().inPieces, props.cache && t().pieces(props.cache.PiecesCount ?? 0, size(props.cache.PiecesLength ?? 0))],
          [t().seeds, props.torrent.connected_seeders || undefined],
          [t().loaded, bytes(props.torrent.bytes_read)],
          [t().given, bytes(props.torrent.bytes_written)],
          [t().added, date(props.torrent.timestamp)],
          [t().fileName, props.torrent.name ?? nameOf(props.torrent)],
          [t().storedAt, props.torrent.torrent_size ? props.torrent.storage_path : undefined],
        ]}
      />
      <div class="actions">
        <CopyButton text={props.torrent.hash}>{t().copyHash}</CopyButton>
      </div>
    </Dialog>
  );
}
