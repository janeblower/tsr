/** Zero counters and unknown fields are left out by the server. */
export type Torrent = {
  title: string;
  category: string;
  poster: string;
  /** Unix time of adding, seconds. */
  timestamp: number;
  name?: string;
  hash: string;
  stat: TorrentState;
  torrent_size?: number;
  preloaded_bytes?: number;
  preload_size?: number;
  /** Bytes per second. */
  download_speed?: number;
  upload_speed?: number;
  total_peers?: number;
  active_peers?: number;
  connected_seeders?: number;
  /** Where it is stored; not there if only in memory. */
  storage?: Storage;
  /** Bytes of it stored so far. */
  stored_size?: number;
  storage_path?: string;
  /** Why storing or reading fails now. The server goes on trying. */
  storage_error?: string;
  /** Why nothing comes though it is wanted, once that has lasted. */
  trouble?: Trouble;
  bytes_written?: number;
  bytes_read?: number;
  /** Known once the torrent is open and peers have described it; left out of a brief answer. */
  file_stats?: Array<TorrentFile>;
};

/** No tracker answers, those that do name no peers, no peer lets us in, the connected send nothing. */
export type Trouble = "trackers" | "nobody" | "unreachable" | "stalled";

export type Storage = "folder" | "s3";

/** 1 asks peers for the files, 2 preloads, 3 works, 5 is closed and only kept in the list. */
export type TorrentState = 1 | 2 | 3 | 5;

export type TorrentFile = {
  /** From 1; `index` in links and `file_index` in what was watched. */
  id: number;
  path: string;
  length?: number;
};

export type Details = {
  title: string;
  category: string;
  poster: string;
};

export type CachePiece = {
  Id: number;
  Completed: boolean;
  /** Bytes: of a whole piece, and those there. */
  Length?: number;
  Size?: number;
};

/** Piece numbers: the window a reader keeps, and where it is. */
export type CacheReader = {
  Start: number;
  End: number;
  Reader: number;
};

/** An empty object while the torrent is closed. */
export type Cache = {
  Capacity?: number;
  Filled?: number;
  PiecesLength?: number;
  PiecesCount?: number;
  /** Only pieces that hold something, by their number. */
  Pieces?: Record<string, CachePiece>;
  Readers?: Array<CacheReader>;
};

export type Viewed = {
  hash: string;
  file_index: number;
  /** Seconds; 0 when it was watched to the end or nobody has told. */
  timecode: number;
};

/** Whether to use something; `auto` as far as it is possible. */
export type Mode = "off" | "auto" | "on";
export type LogLevel = "error" | "warn" | "info" | "debug";

export type Settings = {
  listen: string;
  listen_tls: string | null;
  cert: string | null;
  key: string | null;
  auth: string | null;
  no_auth: boolean;
  hosts: Array<string>;
  /** Addresses, or networks as `10.0.0.0/8`. */
  trusted_proxies: Array<string>;
  mdns: boolean;
  mdns_name: string;
  /** MiB. */
  cache: number;
  /** The percentage of the cache for what is not watched yet. */
  read_ahead: number;
  /** Whether the next two say how much is kept, the cache being the most that takes. */
  by_time: boolean;
  /** Seconds of a film. */
  seconds_ahead: number;
  seconds_behind: number;
  /** MiB. */
  preload: number;
  connections: number;
  peer_port: number;
  /** Seconds. */
  disconnect_timeout: number;
  /** KiB/s. */
  download_limit: number | null;
  /** KiB/s; 0 turns uploads off. */
  upload_limit: number | null;
  dht: boolean;
  pex: boolean;
  utp: boolean;
  encryption: Mode;
  encryption_thread: boolean;
  ipv6: Mode;
  trackers: Array<string> | null;
  trackers_url: string | null;
  own_trackers: boolean;
  downloads: string;
  s3_endpoint: string | null;
  tmdb_url: string;
  tmdb_image_url: string;
  torznab_urls: Array<string>;
  s3_region: string | null;
  s3_bucket: string | null;
  s3_prefix: string | null;
  s3_access_key: string | null;
  s3_secret_key: string | null;
  tmdb_key: string | null;
  torznab_key: string | null;
  log: LogLevel | "warning";
};

export type SettingKey = keyof Settings;
/** `session` is a change that lasts until a restart. */
export type SettingSource = "default" | "file" | "env" | "flag" | "session";

export type Setting<T> = {
  value: T;
  default: T;
  source: SettingSource;
  /** What a restart returns it to, if it lasts only until then. Passwords come without a value. */
  config?: { value?: T; source: SettingSource };
};

export type SettingsDocument = {
  version: string;
  file: string;
  writable: boolean;
  reason?: "read_only" | "denied";
  /** MiB there are for the server, if that is known. */
  memory?: number;
  settings: { [K in SettingKey]: Setting<Settings[K]> };
};

/** `null` is the default, `undefined` what a restart would return the setting to. */
export type SettingsChange = { [K in SettingKey]?: Settings[K] | null };

/** The server as a whole. */
export type ServerState = {
  version: string;
  system: string;
  /** Seconds. */
  uptime: number;
  /** Bytes of the process, where the system tells. */
  memory?: number;
  /** Bytes. */
  buffer: number;
  buffer_limit: number;
  /** Those that are open. */
  torrents: number;
  viewers: number;
  peers: number;
  /** Bytes per second. */
  download_speed: number;
  upload_speed: number;
  /** Bytes since the start. */
  downloaded: number;
  uploaded: number;
  /** Lines of the log since the start. */
  log: number;
};

/** Of the answer of `ffprobe`, what the page shows. */
export type ProbeStream = {
  codec_type?: string;
  codec_name?: string;
  profile?: string;
  width?: number;
  height?: number;
  avg_frame_rate?: string;
  channels?: number;
  channel_layout?: string;
  sample_rate?: string;
  bit_rate?: string;
  tags?: { language?: string; title?: string };
  disposition?: { attached_pic?: number };
};

export type Probe = {
  streams?: Array<ProbeStream>;
  format?: { format_long_name?: string; duration?: string; bit_rate?: string };
};

/** A torrent found at an indexer. */
export type Result = {
  title: string;
  /** What it is added by: a magnet, a hash, or a name only the server knows the address by. */
  link: string;
  bytes: number;
  seeders: number | null;
  peers: number | null;
  indexer: string;
};
