import type { JSX } from "@solidjs/web";
import { createSignal } from "solid-js";
import { getPeerStats } from "../../shared/api.ts";
import { percent, size, speed } from "../../shared/format.ts";
import { statsOf } from "../../shared/nav.ts";
import { createPoll } from "../../shared/state.ts";
import { TextField } from "../../shared/ui/field.tsx";
import { Loaded } from "../../shared/ui/status.tsx";
import type { Peer } from "../../shared/stats.ts";
import { Table } from "./table.tsx";
import { t } from "./text.ts";
import { bytes, fraction, millis, rate } from "./values.ts";

const flags = (peer: Peer): string =>
  [peer.choking && t().chokesUs, peer.choked && t().choked, peer.interested && t().interested, peer.snubbed && t().snubbed]
    .filter(Boolean)
    .join(", ");

/** Nothing for a peer spoken to over TCP. */
const utp = (peer: Peer, of: (it: NonNullable<Peer["utp"]>) => string | number): string | number => (peer.utp ? of(peer.utp) : "");

export function Peers(): JSX.Element {
  const poll = createPoll(getPeerStats, { every: 2000 });
  const [wanted, setWanted] = createSignal("");
  const found = (peers: ReadonlyArray<Peer>): ReadonlyArray<Peer> => {
    const text = wanted().toLowerCase();
    return text ? peers.filter((peer) => `${peer.address} ${peer.client} ${peer.title}`.toLowerCase().includes(text)) : peers;
  };
  return (
    <>
      <div class="bar plate">
        <TextField bare type="search" label={t().find} placeholder={t().find} value={wanted()} onValue={setWanted} />
        <span class="muted">
          {t().download}: {speed(found(poll.data() ?? []).reduce((all, peer) => all + peer.download_speed, 0))}
        </span>
      </div>
      <Loaded poll={poll}>
        {(peers) => (
          <Table<Peer>
            title={t().peers}
            empty={t().noPeers}
            rows={found(peers())}
            id={(peer) => `${peer.hash} ${peer.address}`}
            columns={[
              { name: t().address, cell: (peer) => peer.address, by: (peer) => peer.address, text: true },
              { name: t().client, cell: (peer) => peer.client, by: (peer) => peer.client, text: true },
              {
                name: t().torrent,
                cell: (peer) => <a href={statsOf(peer.hash)}>{peer.title || peer.hash.slice(0, 8)}</a>,
                by: (peer) => peer.title,
                text: true,
              },
              { name: t().download, cell: (peer) => rate(peer.download_speed), by: (peer) => peer.download_speed },
              { name: t().upload, cell: (peer) => rate(peer.upload_speed), by: (peer) => peer.upload_speed },
              { name: t().downloaded, cell: (peer) => bytes(peer.downloaded), by: (peer) => peer.downloaded },
              { name: t().uploaded, cell: (peer) => bytes(peer.uploaded), by: (peer) => peer.uploaded },
              {
                name: t().has,
                cell: (peer) => (peer.of ? (peer.pieces >= peer.of ? t().seed : percent(peer.pieces / peer.of)) : ""),
                by: (peer) => peer.pieces / (peer.of || 1),
              },
              { name: t().transport, cell: (peer) => (peer.utp ? "uTP" : "TCP"), by: (peer) => (peer.utp ? 1 : 0) },
              { name: t().encryption, cell: (peer) => (peer.encrypted ? t().encrypted : t().plain), by: (peer) => Number(peer.encrypted) },
              { name: t().direction, cell: (peer) => (peer.incoming ? t().incoming : t().outgoing), by: (peer) => Number(peer.incoming) },
              { name: t().source, cell: (peer) => t().word(peer.source), by: (peer) => peer.source },
              { name: t().connectedFor, cell: (peer) => millis(peer.connected), by: (peer) => peer.connected },
              { name: t().flags, cell: flags, by: flags, text: true },
              { name: t().owed, cell: (peer) => peer.owed || "", by: (peer) => peer.owed },
              { name: t().queue, cell: (peer) => `${peer.waiting} / ${peer.limit}`, by: (peer) => peer.waiting },
              {
                name: t().roundTrip,
                cell: (peer) => (peer.round_trip === undefined ? "" : `${peer.round_trip} ${t().ms}`),
                by: (peer) => peer.round_trip ?? Number.MAX_SAFE_INTEGER,
              },
              {
                name: t().perBlock,
                cell: (peer) => (peer.per_block === undefined ? "" : `${fraction(peer.per_block / 1000, 1)} ${t().ms}`),
                by: (peer) => peer.per_block ?? Number.MAX_SAFE_INTEGER,
              },
              { name: "uTP RTT", cell: (peer) => utp(peer, (it) => `${it.rtt} ${t().ms}`), by: (peer) => peer.utp?.rtt ?? -1 },
              { name: t().utpWindow, cell: (peer) => utp(peer, (it) => size(it.window)), by: (peer) => peer.utp?.window ?? -1 },
              { name: t().inFlight, cell: (peer) => utp(peer, (it) => size(it.in_flight)), by: (peer) => peer.utp?.in_flight ?? -1 },
              { name: t().resent, cell: (peer) => utp(peer, (it) => it.resent), by: (peer) => peer.utp?.resent ?? -1 },
              { name: t().timeouts, cell: (peer) => utp(peer, (it) => it.expired), by: (peer) => peer.utp?.expired ?? -1 },
            ]}
          />
        )}
      </Loaded>
    </>
  );
}
