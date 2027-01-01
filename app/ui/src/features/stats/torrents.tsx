import type { JSX } from "@solidjs/web";
import { createSignal, For, Show } from "solid-js";
import { getCache, getTorrentStats } from "../../shared/api.ts";
import { date, percent, size, speed } from "../../shared/format.ts";
import { STATS, statsOf, torrentHref } from "../../shared/nav.ts";
import { createPoll } from "../../shared/state.ts";
import { told } from "../../shared/text.ts";
import { Button, LinkButton } from "../../shared/ui/button.tsx";
import { Loaded } from "../../shared/ui/status.tsx";
import type { Reader, Stats, StatsTorrent, TorrentDetails, Tracker } from "../../shared/stats.ts";
import { WholeMap } from "../details/cache.tsx";
import { Chart, Facts, Meters, Tile } from "./chart.tsx";
import { Table } from "./table.tsx";
import { t } from "./text.ts";
import { bytes, millis, rate, ratio, troubleName, yes } from "./values.ts";

export function Torrents(props: { stats: Stats }): JSX.Element {
  return (
    <Table<StatsTorrent>
      title={t().torrents}
      rows={props.stats.torrents}
      id={(one) => one.hash}
      columns={[
        {
          name: t().torrent,
          cell: (one) => <a href={statsOf(one.hash)}>{one.title || one.hash.slice(0, 8)}</a>,
          by: (one) => one.title,
          text: true,
        },
        { name: t().state, cell: (one) => (one.open ? t().open : t().closed), by: (one) => Number(one.open) },
        {
          name: t().trouble,
          cell: (one) => <span class="bad">{troubleName(one.trouble)}</span>,
          by: (one) => one.trouble ?? "",
          text: true,
        },
        { name: t().size, cell: (one) => size(one.size), by: (one) => one.size },
        { name: t().download, cell: (one) => rate(one.download_speed), by: (one) => one.download_speed ?? 0 },
        { name: t().upload, cell: (one) => rate(one.upload_speed), by: (one) => one.upload_speed ?? 0 },
        {
          name: `${t().peerCount} / ${t().known.toLowerCase()}`,
          cell: (one) => (one.open ? `${one.peers ?? 0} / ${one.known ?? 0}` : ""),
          by: (one) => one.peers ?? 0,
        },
        { name: t().seeds, cell: (one) => one.seeds, by: (one) => one.seeds ?? 0 },
        { name: t().downloaded, cell: (one) => bytes(one.downloaded), by: (one) => one.downloaded ?? 0 },
        { name: t().uploaded, cell: (one) => bytes(one.uploaded), by: (one) => one.uploaded ?? 0 },
        {
          name: t().ratio,
          cell: (one) => ratio(one.uploaded ?? 0, one.downloaded ?? 0),
          by: (one) => (one.uploaded ?? 0) / (one.downloaded || 1),
        },
        { name: t().buffer, cell: (one) => bytes(one.buffer), by: (one) => one.buffer ?? 0 },
        { name: t().stored, cell: (one) => bytes(one.stored), by: (one) => one.stored ?? 0 },
        { name: t().viewed, cell: (one) => one.viewed || "", by: (one) => one.viewed },
      ]}
    />
  );
}

/** Asked for by hand, as to ask for it keeps the torrent open. */
function PieceMap(props: { hash: string }): JSX.Element {
  const poll = createPoll(() => getCache(props.hash), { every: 1000 });
  return (
    <Loaded poll={poll}>
      {(cache) => (
        <Show when={cache().PiecesCount} fallback={<p class="muted">{t().empty}</p>}>
          <div class="whole">
            <WholeMap cache={cache()} stored={false} />
          </div>
        </Show>
      )}
    </Loaded>
  );
}

function Trackers(props: { trackers: ReadonlyArray<Tracker> }): JSX.Element {
  return (
    <Table<Tracker>
      title={t().trackers}
      rows={props.trackers}
      id={(one) => `${one.url} ${props.trackers.indexOf(one)}`}
      columns={[
        { name: t().tracker, cell: (one) => one.url, by: (one) => one.url, text: true },
        { name: t().source, cell: (one) => (one.source === "tracker" ? t().fromTracker : t().fromRetracker), text: true },
        {
          name: t().answer,
          cell: (one) => (one.ago === undefined ? t().notAsked : t().ago(millis(one.ago))),
          by: (one) => one.ago ?? Number.MAX_SAFE_INTEGER,
        },
        { name: t().found, cell: (one) => one.peers, by: (one) => one.peers },
        { name: t().seeds, cell: (one) => one.seeds, by: (one) => one.seeds ?? -1 },
        { name: t().leechers, cell: (one) => one.leechers, by: (one) => one.leechers ?? -1 },
        { name: t().interval, cell: (one) => millis(one.interval === undefined ? undefined : one.interval * 1000) },
        { name: t().nextAsk, cell: (one) => millis(one.next), by: (one) => one.next ?? Number.MAX_SAFE_INTEGER },
        { name: t().error, cell: (one) => <span class="bad">{one.error}</span>, text: true },
      ]}
    />
  );
}

function Details(props: { data: TorrentDetails }): JSX.Element {
  const engine = (): TorrentDetails["engine"] => props.data.engine;
  const history = (name: string): Array<number> => props.data.history[name] ?? [];
  const length = (): number => props.data.size || 1;
  /** What is on its way to being whole. */
  const progress = (): Array<{ name: string; value: string; share: number }> => {
    const items = [];
    const now = engine();
    if (now?.metadata_pieces) {
      const got = now.metadata_got ?? 0;
      items.push({ name: t().metadata, value: `${got} / ${now.metadata_pieces}`, share: got / now.metadata_pieces });
    }
    if (props.data.preload?.planned) {
      const { given, planned } = props.data.preload;
      items.push({ name: t().preload, value: `${size(given)} / ${size(planned)}`, share: given / planned });
    }
    if (props.data.storage) {
      const { stored } = props.data.storage;
      items.push({ name: t().storedShare, value: `${size(stored)} / ${size(props.data.size)}`, share: stored / length() });
    }
    return items;
  };
  return (
    <>
      <Show when={engine()}>
        {(now) => (
          <div class="tiles">
            <Tile name={t().download} value={speed(now().download_speed)} sub={size(now().downloaded)} trend={history("download")} />
            <Tile name={t().upload} value={speed(now().upload_speed)} sub={size(now().uploaded)} trend={history("upload")} />
            <Tile name={t().peerCount} value={now().addresses.connected} sub={`/ ${now().addresses.known}`} trend={history("peers")} />
            <Tile name={t().buffer} value={size(now().held)} sub={`${t().cached}: ${now().cached}`} trend={history("buffer")} />
          </div>
        )}
      </Show>
      <div class="charts">
        <Chart
          title={t().speeds}
          period={props.data.period}
          format={speed}
          series={[
            { name: t().download, values: history("download") },
            { name: t().upload, values: history("upload") },
          ]}
        />
        <Chart
          title={t().peerCount}
          period={props.data.period}
          format={String}
          series={[{ name: t().peerCount, values: history("peers") }]}
        />
        <Chart title={t().buffer} period={props.data.period} format={size} series={[{ name: t().buffer, values: history("buffer") }]} />
      </div>
      <div class="boxes">
        <Show when={progress().length > 0}>
          <Meters title={t().limits} items={progress()} />
        </Show>
        <Facts
          title={t().passport}
          items={[
            [t().name, props.data.name],
            [t().hash, props.data.hash],
            [t().size, size(props.data.size)],
            [t().files, props.data.files],
            [t().pieces, props.data.pieces],
            [t().pieceLength, bytes(props.data.piece_length)],
            [t().added, date(props.data.added)],
            [t().openFor, millis(engine()?.opened)],
            [t().private, engine() && yes(engine()?.private ?? false)],
            [t().describing, engine()?.describing || undefined],
            [t().trouble, troubleName(engine()?.trouble)],
            [t().paused, engine() && yes(engine()?.paused ?? false)],
            [t().closesIn, millis(engine()?.closes_in)],
          ]}
        />
        <Show when={engine()}>
          {(now) => (
            <>
              <Facts
                title={t().pieceStats}
                items={[
                  [t().downloaded, size(now().downloaded)],
                  [t().uploaded, size(now().uploaded)],
                  [t().ratio, ratio(now().uploaded, now().downloaded)],
                  [t().cached, now().cached],
                  [t().checked, now().checked],
                  [t().held, size(now().held)],
                  [t().verified, now().tally.verified],
                  [t().corrupt, now().tally.corrupt],
                  [t().wasted, size(now().tally.wasted)],
                  [t().repeats, now().tally.repeats],
                  [t().evicted, now().tally.evicted],
                ]}
              />
              <Facts
                title={t().addresses}
                items={[
                  [t().total, now().addresses.known],
                  [t().connected, now().addresses.connected],
                  [t().connecting, now().addresses.connecting],
                  [t().worked, now().addresses.worked],
                  [t().failed, now().addresses.failed],
                  [t().banned, now().addresses.banned],
                  [t().fromPex, now().addresses.pex],
                  [t().fromDht, now().addresses.dht],
                  [t().fromTracker, now().addresses.tracker],
                  [t().fromRetracker, now().addresses.retracker],
                ]}
              />
            </>
          )}
        </Show>
        <Show when={props.data.preload}>
          {(preload) => (
            <Facts
              title={t().preload}
              items={[
                [t().planned, size(preload().planned)],
                [t().fetched, size(preload().given)],
                [t().running, yes(preload().running)],
              ]}
            />
          )}
        </Show>
        <Show when={props.data.storage}>
          {(storage) => (
            <Facts
              title={t().storage}
              items={[
                [t().path, storage().path],
                [t().stored, `${size(storage().stored)} · ${percent(Math.min(1, storage().stored / length()))}`],
                [t().parts, engine()?.storing && `${engine()?.storing?.stored} / ${engine()?.storing?.parts}`],
                [t().writing, engine()?.storing && yes(engine()?.storing?.writing ?? false)],
                [t().error, told(storage().error ?? "")],
              ]}
            />
          )}
        </Show>
      </div>
      <Show when={engine()}>
        {(now) => (
          <>
            <Table<Reader>
              title={t().readers}
              rows={now().readers}
              id={(one) => String(now().readers.indexOf(one))}
              columns={[
                { name: t().position, cell: (one) => `${size(one.position)} · ${percent(Math.min(1, one.position / length()))}` },
                { name: t().window, cell: (one) => `${size(one.start)} – ${size(one.end)}` },
                { name: t().rate, cell: (one) => speed(one.rate) },
                { name: t().pace, cell: (one) => rate(one.pace) },
                { name: t().waiting, cell: (one) => millis(one.waiting) },
                { name: t().blocked, cell: (one) => millis(one.blocked) },
              ]}
            />
            <Trackers trackers={now().trackers} />
          </>
        )}
      </Show>
    </>
  );
}

export function OneTorrent(props: { hash: string }): JSX.Element {
  const poll = createPoll(() => getTorrentStats(props.hash), { every: 2000 });
  const [map, setMap] = createSignal(false);
  return (
    <>
      <nav class="crumbs">
        <LinkButton href={`${STATS}/torrents`} kind="quiet" icon="back">
          {t().back}
        </LinkButton>
        <LinkButton href={torrentHref(props.hash)} kind="quiet" icon="film">
          {t().toTorrent}
        </LinkButton>
      </nav>
      <Loaded poll={poll}>
        {(data) => (
          <>
            <h2>{data().title || data().name || props.hash}</h2>
            <Details data={data()} />
          </>
        )}
      </Loaded>
      <section class="card-box wide">
        <div>
          <Button onClick={() => setMap((shown) => !shown)}>{t().showMap}</Button>
        </div>
        <p class="note muted">{t().mapHint}</p>
        <For each={map() ? [props.hash] : []}>{(hash) => <PieceMap hash={hash} />}</For>
      </section>
    </>
  );
}
