/** Numbers the server does not know are left out. */
export type Counts = Record<string, number>;
export type History = Record<string, Array<number>>;

export type Trouble = "trackers" | "nobody" | "unreachable" | "stalled";

export type Watcher = {
  client: string;
  hash: string;
  title: string;
  file: string;
  given: number;
  speed: number;
  /** Milliseconds. */
  waited: number;
  lasted: number;
  connections: number;
};

export type Tally = { verified: number; corrupt: number; wasted: number; repeats: number; evicted: number };

export type StatsTorrent = {
  hash: string;
  title: string;
  category: string;
  size: number;
  added: number;
  saved: boolean;
  open: boolean;
  storage?: "folder" | "s3";
  stored?: number;
  download_speed?: number;
  upload_speed?: number;
  peers?: number;
  seeds?: number;
  known?: number;
  downloaded?: number;
  uploaded?: number;
  buffer?: number;
  viewed: number;
  trouble?: Trouble;
};

export type Stats = {
  server: {
    version: string;
    system: string;
    uptime: number;
    memory?: number;
    memory_total?: number;
    cpu_millis?: number;
    threads?: number;
    descriptors?: number;
    load?: string;
    processors?: number;
    buffer: number;
    buffer_limit: number;
    torrents: number;
    viewers: number;
    peers: number;
    download_speed: number;
    upload_speed: number;
    downloaded: number;
    uploaded: number;
  };
  period: number;
  history: History;
  watchers: Array<Watcher>;
  network: {
    port?: number;
    port_v6?: number;
    chosen_port: number;
    ipv6: boolean;
    tcp_listening: boolean;
    utp: boolean;
    dht_on: boolean;
    pex: boolean;
    download_limit?: number;
    upload_limit?: number;
    connections_limit: number;
    utp_connections: number;
    utp_memory: number;
    dht: { nodes: number; searches: number; in_flight: number; queries: number; answers: number };
    dials: Record<"tcp" | "tcp_failed" | "utp" | "utp_failed" | "encrypted" | "incoming" | "incoming_failed", number>;
    announcing: number;
    announces_limit: number;
    cache: {
      held: number;
      limit: number;
      slabs: number;
      readers: number;
      unjudged: number;
      hasher: boolean;
      read_ahead: number;
      batches: number;
      batches_done: number;
    };
    tally: Tally;
    http_address?: string;
    https_address?: string;
    mdns_name?: string;
  };
  torrents: Array<StatsTorrent>;
  clients: Record<"programs" | "transport" | "encryption" | "source" | "direction", Counts>;
  http: Record<"connections" | "most" | "requests" | "ok" | "redirected" | "refused" | "failed" | "denied" | "sent", number> & {
    routes: Counts;
  };
  log: { lines: number; warnings: number; errors: number; lost: number };
};

export type Peer = {
  hash: string;
  title: string;
  address: string;
  client: string;
  utp?: { rtt: number; window: number; in_flight: number; resent: number; expired: number };
  encrypted: boolean;
  incoming: boolean;
  source: string;
  connected: number;
  download_speed: number;
  upload_speed: number;
  downloaded: number;
  uploaded: number;
  pieces: number;
  of: number;
  choking: boolean;
  choked: boolean;
  interested: boolean;
  owed: number;
  waiting: number;
  limit: number;
  /** Milliseconds, and microseconds. */
  round_trip?: number;
  per_block?: number;
  snubbed: boolean;
};

export type Tracker = {
  url: string;
  source: string;
  answered: boolean;
  ago?: number;
  peers: number;
  seeds?: number;
  leechers?: number;
  /** Seconds. */
  interval?: number;
  /** Milliseconds. */
  next?: number;
  error?: string;
};

export type Reader = {
  position: number;
  start: number;
  end: number;
  rate: number;
  pace?: number;
  waiting?: number;
  blocked?: number;
};

export type TorrentDetails = {
  hash: string;
  title: string;
  name: string;
  size: number;
  added: number;
  files?: number;
  pieces?: number;
  piece_length?: number;
  preload?: { planned: number; given: number; running: boolean };
  storage?: { path: string; stored: number; whole: boolean; error?: string };
  /** Seconds between two values of the history. */
  period: number;
  history: History;
  engine?: {
    open: boolean;
    joined: boolean;
    private: boolean;
    opened?: number;
    download_speed: number;
    upload_speed: number;
    downloaded: number;
    uploaded: number;
    tally: Tally;
    cached: number;
    checked: number;
    held: number;
    describing: number;
    metadata_pieces?: number;
    metadata_got?: number;
    paused: boolean;
    trouble?: Trouble;
    closes_in?: number;
    addresses: Record<
      "known" | "pex" | "dht" | "tracker" | "retracker" | "connecting" | "connected" | "failed" | "worked" | "banned",
      number
    >;
    trackers: Array<Tracker>;
    readers: Array<Reader>;
    storing?: { parts: number; stored: number; writing: boolean; failed: boolean };
  };
};
