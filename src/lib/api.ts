import { invoke } from '@tauri-apps/api/core';
import type {
  ActivityEntry,
  ApplyTrackersResult,
  BulkApplyResult,
  RestoreToken,
  SavedTorrentFiles,
  Bootstrap,
  BlocklistStatus,
  CommitResult,
  EngineInfo,
  FeedStatus,
  LimitsStatus,
  MoveStarted,
  NetInterface,
  PlayResult,
  ProxySettings,
  ProxyTest,
  RemoteStatus,
  SessionSummary,
  Settings,
  StagedInfo,
  TorrentDetail,
  TorrentPieces,
  TorrentRow,
  TrackerEdit,
  TrackerEditPreview,
  TrackerEditResult,
  TrackerHealth,
  TrackerStatus
} from './types';

export const api = {
  bootstrap: () => invoke<Bootstrap>('bootstrap'),
  takeLaunchArguments: () => invoke<string[]>('take_launch_arguments'),
  restartEngine: () => invoke<EngineInfo>('restart_engine'),
  freeSpace: (path: string) => invoke<number | null>('free_space', { path }),
  listInterfaces: () => invoke<NetInterface[]>('list_interfaces'),
  blocklistStatus: () => invoke<BlocklistStatus>('blocklist_status'),
  refreshBlocklist: () => invoke<BlocklistStatus>('refresh_blocklist'),
  quit: () => invoke<void>('quit'),
  saveSettings: (next: Settings) => invoke<Settings>('save_settings', { next }),
  speedLimits: () => invoke<LimitsStatus>('speed_limits'),
  /** Switches the slow limits on or off by hand. */
  setSlowLimits: (slow: boolean) => invoke<LimitsStatus>('set_slow_limits', { slow }),
  remoteStatus: () => invoke<RemoteStatus>('remote_status'),
  /** Sets the remote control password. It is kept as a hash and never read back. */
  setRemotePassword: (password: string) =>
    invoke<RemoteStatus>('set_remote_password', { password }),
  setLabel: (infoHashes: string[], label: string | null) =>
    invoke<number>('set_label', { infoHashes, label }),
  listTorrents: () => invoke<TorrentRow[]>('list_torrents'),
  sessionStats: () => invoke<SessionSummary>('session_stats'),
  torrentDetail: (id: number) => invoke<TorrentDetail>('torrent_detail', { id }),
  torrentPieces: (id: number) => invoke<TorrentPieces>('torrent_pieces', { id }),
  torrentAction: (id: number, action: 'pause' | 'start' | 'forget' | 'delete') =>
    invoke<void>('torrent_action', { id, action }),
  setFileSelection: (id: number, indices: number[]) =>
    invoke<void>('set_file_selection', { id, indices }),

  playFile: (id: number, fileIndex: number) =>
    invoke<PlayResult>('play_file', { id, fileIndex }),
  openFolder: (id: number) => invoke<void>('open_folder', { id }),

  activityList: () => invoke<ActivityEntry[]>('activity_list'),
  clearActivity: () => invoke<void>('clear_activity'),
  feedsStatus: () => invoke<Record<string, FeedStatus>>('feeds_status'),
  checkFeed: (id: string) => invoke<FeedStatus>('check_feed', { id }),
  addFeedItem: (feedId: string, guid: string) =>
    invoke<void>('add_feed_item', { feedId, guid }),

  stageSource: (kind: 'text' | 'file', value: string) =>
    invoke<StagedInfo>('stage_source', { request: { kind, value } }),
  resolveStaged: (token: string) => invoke<StagedInfo>('resolve_staged', { token }),
  discardStaged: (token: string) => invoke<void>('discard_staged', { token }),
  commitStaged: (request: {
    token: string;
    download_dir: string;
    start_paused: boolean;
    use_auto_packs: boolean;
    pack_ids: string[];
    extra_trackers: string[];
    selected_files: number[] | null;
    /** A label id, empty for none, or null to go by the trackers it came with. */
    label: string | null;
  }) => invoke<CommitResult>('commit_staged', { request }),

  parseTrackers: (blob: string) => invoke<string[]>('parse_trackers', { blob }),
  testNotification: () => invoke<void>('test_notification'),
  /** Tries a proxy as it is filled in. It is not asked to connect anywhere. */
  testProxy: (proxy: ProxySettings) => invoke<ProxyTest>('test_proxy', { proxy }),
  fetchTrackerList: (url: string) => invoke<string[]>('fetch_tracker_list', { url }),
  checkTrackers: (trackers: string[]) =>
    invoke<TrackerHealth[]>('check_trackers', { trackers }),
  applyTrackers: (id: number, trackers: string[], replace: boolean) =>
    invoke<ApplyTrackersResult>('apply_trackers', { id, trackers, replace }),
  applyTrackersToAll: (trackers: string[]) =>
    invoke<BulkApplyResult>('apply_trackers_to_all', { trackers }),
  applyTrackersMany: (ids: number[], trackers: string[]) =>
    invoke<BulkApplyResult>('apply_trackers_many', { ids, trackers }),
  /** Asks a torrent's trackers for seeder and leecher counts, at most every few minutes. */
  scrapeTrackers: (id: number, force: boolean) =>
    invoke<TrackerStatus[]>('scrape_trackers', { id, force }),
  previewTrackerEdit: (edit: TrackerEdit) =>
    invoke<TrackerEditPreview>('preview_tracker_edit', { edit }),
  editTrackers: (edit: TrackerEdit) => invoke<TrackerEditResult>('edit_trackers', { edit }),
  magnetLink: (id: number) => invoke<string>('magnet_link', { id }),
  torrentFileName: (id: number) => invoke<string>('torrent_file_name', { id }),
  saveTorrentFile: (id: number, path: string) =>
    invoke<string>('save_torrent_file', { id, path }),
  saveTorrentFiles: (ids: number[], folder: string) =>
    invoke<SavedTorrentFiles>('save_torrent_files', { ids, folder }),
  forgetTorrent: (id: number) => invoke<RestoreToken>('forget_torrent', { id }),
  restoreTorrent: (token: RestoreToken) => invoke<number>('restore_torrent', { token }),
  moveTorrents: (ids: number[], folder: string) =>
    invoke<MoveStarted>('move_torrents', { ids, folder }),
  /** Which of these torrents have files that are not in that folder. */
  torrentsElsewhere: (ids: number[], folder: string) =>
    invoke<number[]>('torrents_elsewhere', { ids, folder })
};
