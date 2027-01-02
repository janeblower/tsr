import type { SettingKey } from "../../shared/types.ts";
import type { IconName } from "../../shared/ui/icons.tsx";

export type TabName = "playback" | "downloading" | "search" | "network" | "access" | "server" | "look";

export const S3 = ["s3_endpoint", "s3_bucket", "s3_region", "s3_prefix", "s3_access_key", "s3_secret_key"] as const;

/** The sections, and where each setting is: an edit marks its section, and an error opens it. */
export const TABS: ReadonlyArray<{ name: TabName; icon: IconName; keys: ReadonlyArray<SettingKey> }> = [
  {
    name: "playback",
    icon: "play",
    keys: ["by_time", "seconds_ahead", "seconds_behind", "cache", "read_ahead", "preload", "disconnect_timeout"],
  },
  { name: "downloading", icon: "download", keys: ["downloads", ...S3] },
  { name: "search", icon: "search", keys: ["torznab_urls", "torznab_key", "tmdb_key", "tmdb_url", "tmdb_image_url"] },
  {
    name: "network",
    icon: "peers",
    keys: [
      "download_limit",
      "upload_limit",
      "connections",
      "peer_port",
      "utp",
      "ipv6",
      "encryption",
      "encryption_thread",
      "dht",
      "pex",
      "own_trackers",
      "trackers",
      "trackers_url",
    ],
  },
  {
    name: "access",
    icon: "lock",
    keys: ["listen", "auth", "no_auth", "hosts", "mdns", "mdns_name", "listen_tls", "cert", "key", "trusted_proxies"],
  },
  { name: "server", icon: "pulse", keys: ["log"] },
  { name: "look", icon: "picture", keys: [] },
];
