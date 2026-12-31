import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
import { date, size } from "../format.ts";
import { isStored, nameOf } from "../torrent.ts";
import type { Cache, Torrent } from "../types.ts";
import { CopyButton } from "../ui/copy-button.tsx";
import { Dialog } from "../ui/dialog.tsx";
import { WholeMap } from "./cache.tsx";
import { t } from "./text.ts";

const bytes = (value?: number): string => (value ? size(value) : "");

/** Nothing for what is empty or zero. */
function Fact(props: { name: string; children: string | number | undefined }): JSX.Element {
  return (
    <Show when={props.children}>
      <div>
        <dt>{props.name}</dt>
        <dd>{props.children}</dd>
      </div>
    </Show>
  );
}

type FactsDialogProps = {
  torrent: Torrent;
  /** None if there is no map to show. */
  cache?: Cache;
  onClose: () => void;
};

/** All that is known of a torrent, for the few who ask. */
export function FactsDialog(props: FactsDialogProps): JSX.Element {
  const peers = (): string => {
    const { active_peers: active = 0, total_peers: known } = props.torrent;
    return known ? t().ofKnown(String(active), String(known)) : "";
  };
  return (
    <Dialog class="facts-dialog" title={t().facts} onClose={() => props.onClose()}>
      {/* It takes the focus, else the dialog would open at its button, which is at the end. */}
      <div class="whole" tabindex={-1} autofocus>
        <Show when={props.cache}>{(cache) => <WholeMap cache={cache()} stored={isStored(props.torrent)} />}</Show>
      </div>
      <dl class="facts">
        <Fact name={t().cache}>{props.cache?.Filled && t().filled(size(props.cache.Filled), size(props.cache.Capacity ?? 0))}</Fact>
        <Fact name={t().inPieces}>{props.cache && t().pieces(props.cache.PiecesCount ?? 0, size(props.cache.PiecesLength ?? 0))}</Fact>
        <Fact name={t().readers}>{props.cache?.Readers?.length}</Fact>
        <Fact name={t().peers}>{peers()}</Fact>
        <Fact name={t().seeds}>{props.torrent.connected_seeders}</Fact>
        <Fact name={t().loaded}>{bytes(props.torrent.bytes_read)}</Fact>
        <Fact name={t().given}>{bytes(props.torrent.bytes_written)}</Fact>
        <Fact name={t().size}>{bytes(props.torrent.torrent_size)}</Fact>
        <Fact name={t().added}>{date(props.torrent.timestamp)}</Fact>
      </dl>
      <dl class="facts long">
        <Fact name={t().fileName}>{props.torrent.name !== nameOf(props.torrent) ? props.torrent.name : ""}</Fact>
        <Fact name={t().storedAt}>{props.torrent.torrent_size && props.torrent.storage_path}</Fact>
        <Fact name={t().hash}>{props.torrent.hash}</Fact>
      </dl>
      <div class="actions">
        <CopyButton text={props.torrent.hash}>{t().copyHash}</CopyButton>
      </div>
    </Dialog>
  );
}
