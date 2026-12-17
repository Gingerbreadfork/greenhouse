export type TorrentState =
  | 'downloading'
  | 'seeding'
  | 'paused'
  | 'complete'
  | 'checking'
  | 'moving'
  | 'error';

export interface TorrentRow {
  id: number;
  info_hash: string;
  name: string;
  state: TorrentState;
  error: string | null;
  progress: number;
  progress_bytes: number;
  total_bytes: number;
  uploaded_bytes: number;
  download_speed: number;
  upload_speed: number;
  eta_seconds: number | null;
  peers_live: number;
  peers_connecting: number;
  peers_queued: number;
  peers_seen: number;
  finished: boolean;
  output_folder: string;
  tracker_count: number;
  ratio: number;
  has_metadata: boolean;
  /** Not running, and not about to once a file check is over. */
  stopped: boolean;
  /** Paused until the disk it downloads to has room again. */
  waiting_for_space: boolean;
  /** Held by the limit on active downloads or seeds, not paused by hand. */
  queued: boolean;
  /** Marked private in its metainfo, so only its own trackers announce it. */
  private: boolean;
  /** The id of the label it carries. */
  label: string | null;
  /** The hosts its trackers are on, sorted, each once. */
  tracker_hosts: string[];
  /** What is wrong between it and its trackers, while it is running. */
  tracker_problem: TrackerProblem | null;
}

/** What stands between a running torrent and its trackers. */
export interface TrackerProblem {
  /**
   * The tracker does not know it, turned it down for another reason, none
   * answered, or none of them is one that may be used.
   */
  kind: 'unregistered' | 'rejected' | 'unreachable' | 'unused';
  /** The tracker's own words, or what happened when none answered. */
  message: string;
  /** The host of the tracker it is about, when it is about one. */
  tracker: string | null;
}

/** One tracker of a torrent with how its last announce went. */
export interface TrackerStatus {
  url: string;
  /** Unused is a tracker the engine does not announce this torrent to. */
  status: 'working' | 'rejected' | 'silent' | 'waiting' | 'unused';
  /** The tracker's own words, why it gave no answer, or why it is not used. */
  message: string | null;
  /** A refusal that means the tracker does not know the torrent. */
  unregistered: boolean;
  /** When it last answered or failed to, in seconds since 1970. */
  at: number | null;
  seeders: number | null;
  leechers: number | null;
  /** When it was last asked for those counts, whether or not it gave any. */
  counted_at: number | null;
}

/** The weekly window in which the slow limits are in force, in local time. */
export interface SpeedSchedule {
  enabled: boolean;
  /** The days a window starts on, from 0 for Sunday to 6 for Saturday. */
  days: number[];
  /** Minutes after midnight. */
  from: number;
  /** Minutes after midnight. At or before `from`, it is the next day's. */
  to: number;
}

/** Which pair of speed limits is in force. */
export interface LimitsStatus {
  /** Whether the slow limits are in force. */
  slow: boolean;
  /** The limits in force, in kilobytes per second. 0 means unlimited. */
  download_kbps: number;
  upload_kbps: number;
  /** When the schedule next flips the switch, if it ever will. */
  next: {
    /** From 0 for Sunday to 6 for Saturday. */
    weekday: number;
    /** Minutes after midnight, local time. */
    minute: number;
    /** Less than a day away, so the time alone says when. */
    within_a_day: boolean;
  } | null;
}

export interface SessionSummary {
  download_speed: number;
  upload_speed: number;
  peers_live: number;
  peers_connecting: number;
  peers_seen: number;
  uptime_seconds: number;
  dht_nodes: number | null;
  listen_port: number | null;
  /** The limits the engine is holding to now. 0 means unlimited. */
  download_limit_kbps: number;
  upload_limit_kbps: number;
  fetched_bytes: number;
  uploaded_bytes: number;
  blocked_incoming: number;
  blocked_outgoing: number;
  connect_tcp: number;
  connect_utp: number;
  /** Connections made through the proxy. */
  connect_socks: number;
  connect_errors: number;
}

export interface TorrentFileEntry {
  index: number;
  name: string;
  components: string[];
  length: number;
  included: boolean;
  progress_bytes: number;
}

export interface PeerEntry {
  addr: string;
  state: string;
  conn_kind: string | null;
  client_name: string | null;
  fetched_bytes: number;
  uploaded_bytes: number;
}

export interface TorrentDetail {
  id: number;
  info_hash: string;
  name: string;
  output_folder: string;
  total_pieces: number;
  piece_size: number;
  files: TorrentFileEntry[];
  trackers: string[];
  /** The same trackers with how the last announce to each went. */
  tracker_status: TrackerStatus[];
  peers: Record<string, unknown>;
  added_source: string | null;
}

export interface TorrentPieces {
  /** How many pieces the torrent has. Zero until its metadata arrives. */
  total: number;
  /**
   * One bit per piece as hex, the first piece in the top bit of the first
   * byte. Null while the engine keeps no record, as during a file check.
   */
  have: string | null;
}

export interface TrackerPack {
  id: string;
  name: string;
  description: string;
  enabled: boolean;
  source_url: string | null;
  updated_at: string | null;
  trackers: string[];
}

export interface Label {
  id: string;
  name: string;
  /** Where torrents added with this label are saved. Empty means the usual folder. */
  download_dir: string;
  /** Ratio to stop seeding at. Null follows the general limit, 0 is never. */
  seed_ratio_limit: number | null;
  /** Minutes to seed for. Null follows the general limit, 0 is never. */
  seed_time_limit_minutes: number | null;
  /** A new torrent with a tracker on one of these hosts gets this label. */
  tracker_hosts: string[];
}

/** What a tracker said when asked whether it is there. */
export interface TrackerHealth {
  url: string;
  status: 'answered' | 'silent' | 'skipped';
  /** The round trip in milliseconds, when it answered. */
  ms: number | null;
  /** Why it did not answer, or why it was not checked. */
  reason: string | null;
}

/** The SOCKS5 proxy outgoing connections go through, when it is on. */
export interface ProxySettings {
  enabled: boolean;
  host: string;
  port: number;
  /** Empty, with the password, for a proxy that asks for neither. */
  username: string;
  password: string;
  /** Turn off everything that would go around the proxy. */
  only: boolean;
}

/** The listener other programs control Greenhouse through. */
export interface RemoteSettings {
  enabled: boolean;
  port: number;
  username: string;
  /** Listen for other devices on the network, not this machine alone. */
  allow_lan: boolean;
  /** Other names a client may reach Greenhouse by. */
  hosts: string[];
}

/** Whether remote control is listening, and where. */
export interface RemoteStatus {
  listening: boolean;
  /** When it started listening, in seconds since 1970. */
  since: number | null;
  /** Why it is not listening although it is turned on. */
  problem: string | null;
  /** Whether a password has been set. The password itself is never sent here. */
  has_password: boolean;
  port: number | null;
  /** Whether other devices can reach it as it is listening now. */
  lan: boolean;
  /** The addresses to give a client, the one for this machine first. */
  addresses: string[];
}

/** What the running engine does about the proxy. */
export interface ProxyInUse {
  /** Outgoing connections go through a proxy. */
  active: boolean;
  /** Everything that would go around it is off. */
  only: boolean;
}

/** What a proxy did when it was tried. */
export interface ProxyTest {
  status:
    | 'ok'
    | 'not_found'
    | 'refused'
    | 'unreachable'
    | 'no_reply'
    | 'not_socks'
    | 'login_refused'
    | 'login_needed'
    | 'login_unsupported';
  /** Whether it asked for the username and password before saying yes. */
  asked_for_login: boolean;
  /** How long it took to say yes, in milliseconds. */
  ms: number | null;
}

export interface Settings {
  download_dir: string;
  start_paused: boolean;
  auto_add: boolean;
  auto_apply_trackers: boolean;
  theme: 'system' | 'dark' | 'light';
  accent: string;
  compact: boolean;
  reduce_motion: boolean;
  confirm_remove: boolean;
  download_limit_kbps: number;
  upload_limit_kbps: number;
  /** The limits in force while the slow limits are on. 0 means unlimited. */
  slow_download_limit_kbps: number;
  slow_upload_limit_kbps: number;
  speed_schedule: SpeedSchedule;
  listen_port: number;
  enable_upnp: boolean;
  transport: 'tcp' | 'utp' | 'both';
  peer_limit_per_torrent: number;
  bind_interface: string;
  blocklist_url: string;
  proxy: ProxySettings;
  remote: RemoteSettings;
  incomplete_dir: string;
  watch_dir: string;
  skip_types_enabled: boolean;
  skip_types: string[];
  max_active_downloads: number;
  max_active_seeds: number;
  seed_ratio_limit: number;
  seed_time_limit_minutes: number;
  /** Megabytes to keep free where a download is written. 0 means off. */
  min_free_space_mb: number;
  notify_on_done: boolean;
  close_to_background: boolean;
  start_on_login: boolean;
  check_updates: boolean;
  install_updates: boolean;
  player_command: string;
  packs: TrackerPack[];
  labels: Label[];
  /** Groups in the sidebar that are folded away. */
  sidebar_folded: ('labels' | 'trackers')[];
  feeds: Feed[];
  feed_interval_minutes: number;
}

export interface Bootstrap {
  settings: Settings;
  version: string;
  default_download_dir: string;
  home_dir: string;
  /** The settings file, as an absolute path. */
  settings_file: string;
  /** Where session state and torrent files are kept, without a trailing separator. */
  data_dir: string;
  /** "linux", "windows" or "macos". */
  platform: string;
  /** The interface traffic is tied to for this run, if any. */
  bound_interface: string | null;
  proxy: ProxyInUse;
  /** Whether this system can turn off everything that goes around a proxy. */
  proxy_only_supported: boolean;
  limits: LimitsStatus;
  remote: RemoteStatus;
  warnings: string[];
  /** Why the saved settings were not used, when they could not be read. */
  settings_problem: string | null;
  /** False when a store such as Flathub updates Greenhouse instead. */
  self_updates: boolean;
}

export interface ActivityEntry {
  /** Seconds since 1970. */
  at: number;
  kind:
    | 'added'
    | 'failed'
    | 'finished'
    | 'stopped'
    | 'moved'
    | 'removed'
    | 'trackers'
    | 'waiting'
    | 'resumed';
  title: string;
  detail: string | null;
}

export interface Feed {
  id: string;
  name: string;
  url: string;
  /** Whether new matching items are added on their own. */
  enabled: boolean;
  /** Comma-separated words a title must all contain. */
  must_contain: string;
  /** Comma-separated words that rule a title out. */
  must_not_contain: string;
  /** A regular expression a title must match. Empty matches anything. */
  must_match: string;
  /** A regular expression that rules a title out. */
  must_not_match: string;
  /** Take the first copy of each episode and skip the rest. */
  episode_filter: boolean;
  /** Empty means the usual download folder. */
  download_dir: string;
  /** The id of the label its torrents are added with. Empty means none. */
  label: string;
}

export interface FeedItem {
  guid: string;
  title: string;
  link: string;
  published: string | null;
  matches: boolean;
  /** Another copy of this episode has been added already. */
  repeat: boolean;
  added: boolean;
}

export interface FeedStatus {
  /** Seconds since 1970. */
  checked_at: number | null;
  error: string | null;
  items: FeedItem[];
}

export interface PlayResult {
  player: string;
  /** True when the file is still downloading and is being streamed. */
  streaming: boolean;
}

export interface BlocklistStatus {
  /** Whether this run of the engine loaded the list. */
  active: boolean;
  /** Seconds since 1970, or null when nothing has been downloaded. */
  updated_at: number | null;
  /** When the copy in use was downloaded; older than updated_at means a newer one waits. */
  loaded_at: number | null;
  bytes: number;
}

export interface EngineInfo {
  bound_interface: string | null;
  proxy: ProxyInUse;
  blocklist_active: boolean;
  warnings: string[];
}

export interface NetInterface {
  name: string;
  up: boolean;
}

export interface StagedFile {
  index: number;
  name: string;
  components: string[];
  length: number;
}

export interface StagedInfo {
  token: string;
  kind: 'magnet' | 'file' | 'url';
  source: string;
  info_hash: string | null;
  name: string | null;
  total_bytes: number;
  trackers: string[];
  files: StagedFile[];
  skipped: number[];
  resolved: boolean;
  needs_resolve: boolean;
  private: boolean;
}

export interface CommitResult {
  /** Null while the add is still waiting for metadata. */
  id: number | null;
  name: string;
  tracker_count: number;
  pending: boolean;
  /** The torrent was in the list already, so nothing new was added. */
  already: boolean;
}

/** A confirmed add that is still waiting for peers to send its metadata. */
export interface PendingAdd {
  token: string;
  name: string;
  info_hash: string | null;
  waiting_seconds: number;
}

export interface SavedTorrentFiles {
  /** Where each file was written. */
  saved: string[];
  /** Torrents whose file could not be written. */
  failed: number;
  /** Why the last of those failed. */
  error: string | null;
}

export interface RestoreToken {
  info_hash: string;
  name: string | null;
  output_folder: string;
  trackers: string[];
  only_files: number[] | null;
  paused: boolean;
  /** The id it had in the list, which is its place in the queue. */
  id?: number | null;
}

/** What became of each torrent a move was asked for. */
export interface MoveStarted {
  /** Torrents whose files are being moved, one after another. */
  moving: number;
  /** Downloads still in the incomplete folder, which go there when they finish. */
  later: number;
  /** Torrents whose files are there already. */
  already: number;
  /** Torrents that stay where they are, each with the reason. */
  refused: { name: string; reason: string }[];
}

export interface ApplyTrackersResult {
  id: number;
  tracker_count: number;
  added: number;
}

export interface BulkApplyResult {
  changed: number;
  /** Torrents that had every one of the trackers already. */
  unchanged: number;
  /** Private torrents, which keep their own trackers. */
  skipped_private: number;
  /** Torrents the trackers could not be added to. */
  failed: number;
  /** Why the last of those failed. */
  error: string | null;
}

/** A change to make to every tracker address that contains some text. */
export interface TrackerEdit {
  /** The torrents to look through. Null is every torrent. */
  ids: number[] | null;
  /** Take the matching trackers off, rather than rewrite them. */
  remove: boolean;
  find: string;
  /** What takes the place of `find`. Not used when removing. */
  replace: string;
}

/** A torrent an edit matched but cannot or could not be made to. */
export interface EditNote {
  name: string;
  reason: string;
}

/** What an edit of tracker addresses would do, before it is made. */
export interface TrackerEditPreview {
  /** Torrents whose trackers would change. */
  torrents: number;
  /** Tracker addresses that would be rewritten or removed across them. */
  trackers: number;
  /** How many of those torrents are private. */
  private: number;
  /** How many of them would be left with no tracker at all. */
  bare: number;
  /** The first few changes. Nothing after means the tracker is removed. */
  examples: { name: string; before: string; after: string | null }[];
  /** Torrents that match but would be left alone, each with the reason. */
  skipped: EditNote[];
}

/** What an edit of tracker addresses did. */
export interface TrackerEditResult {
  changed: number;
  trackers: number;
  /** Torrents that matched but were left alone, each with the reason. */
  skipped: EditNote[];
  /** Torrents the change could not be made to, which keep their trackers. */
  failed: EditNote[];
}
