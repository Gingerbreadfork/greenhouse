import pkg from '../../package.json';
import {
  UDP_OFF,
  activity,
  detail,
  feedStatus,
  session,
  settings,
  statusesOf,
  torrents,
  trackersOf
} from '../fixtures';
import { byHand, decide, scheduleAround, statusOf, type Position } from '../limits';
import { detailOf, pickFiles, piecesOf } from '../pieces';
import {
  TAKEN_PORT,
  checkPassword,
  checkRemote,
  follow,
  remoteStatusOf,
  type RemoteKept
} from '../remote';
import type {
  ProxyInUse,
  ProxySettings,
  ProxyTest,
  SpeedSchedule,
  TorrentRow,
  TrackerEdit
} from '../../src/lib/types';

const empty = typeof location !== 'undefined' && location.search.includes('empty');
let live = empty ? [] : torrents.map((t) => ({ ...t }));
const state = { settings: { ...settings }, session: { ...session } };

export const listeners = new Map<string, (e: { payload: unknown }) => void>();

const slow = typeof location !== 'undefined' && location.search.includes('slow');
const idle = typeof location !== 'undefined' && location.search.includes('idle');
const delay = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** How long a move asked for in the preview shows as under way. */
export const MOVE_TAKES = 6000;

/** How long each torrent takes when trackers are rewritten in the preview. */
export const EDIT_TAKES = 220;

/** Each torrent's trackers once they have been looked at or changed, by id. */
const trackerLists = new Map<number, string[]>();
/** Torrents whose trackers have been asked for seeders and leechers. */
const counted = new Set<number>();

function trackersNow(row: TorrentRow): string[] {
  if (!trackerLists.has(row.id)) trackerLists.set(row.id, trackersOf(row));
  return trackerLists.get(row.id)!;
}

const hostOf = (url: string) => url.replace(/^[a-z]+:\/\//i, '').split(/[/:?#]/)[0].toLowerCase();

/** Gives a torrent new trackers, and drops a problem that was about one it has lost. */
function setTrackers(id: number, list: string[]) {
  trackerLists.set(id, list);
  const hosts = [...new Set(list.map(hostOf))].sort();
  live = live.map((t) => {
    if (t.id !== id) return t;
    const problem = t.tracker_problem;
    const gone = problem?.tracker ? !hosts.includes(problem.tracker) : problem !== null;
    return {
      ...t,
      tracker_hosts: hosts,
      tracker_count: list.length,
      tracker_problem: gone ? null : problem
    };
  });
}

/** What the engine of the preview does about the proxy. */
let proxyInUse: ProxyInUse = { active: false, only: false };

const UDP_ONLY =
  'it is only announced to UDP trackers, which are off while nothing but the proxy is used';

/** The tracker problem a fixture torrent starts with. */
const before = (t: TorrentRow) =>
  torrents.find((row) => row.info_hash === t.info_hash)?.tracker_problem ?? null;

/** Starts the engine of the preview again with these proxy settings. */
function useProxy(proxy: ProxySettings) {
  proxyInUse = { active: proxy.enabled, only: proxy.enabled && proxy.only };
  state.session = {
    ...state.session,
    dht_nodes: proxyInUse.only ? null : session.dht_nodes,
    listen_port: proxyInUse.only ? null : state.settings.listen_port || session.listen_port,
    connect_tcp: proxyInUse.active ? 0 : session.connect_tcp,
    connect_socks: proxyInUse.active ? session.connect_tcp : 0
  };
  live = live.map((t) => {
    const list = trackersNow(t);
    const running = t.has_metadata && (t.state === 'downloading' || t.state === 'seeding');
    if (proxyInUse.only && running && list.length > 0 && list.every((url) => /^udp:/i.test(url))) {
      return { ...t, tracker_problem: { kind: 'unused', message: UDP_ONLY, tracker: null } };
    }
    return t.tracker_problem?.kind === 'unused' ? { ...t, tracker_problem: before(t) } : t;
  });
}

/** What the engine makes of proxy settings it is asked to save. */
function checkProxy(proxy: ProxySettings) {
  if (!proxy.enabled) return;
  if (!proxy.host.trim()) throw new Error("Give the proxy's host name or address.");
  if (!(proxy.port >= 1 && proxy.port <= 65535)) {
    throw new Error("Give the proxy's port, from 1 to 65535.");
  }
  if ((proxy.username === '') !== (proxy.password === '')) {
    const missing = proxy.username === '' ? 'username' : 'password';
    throw new Error(
      `A proxy login needs a ${missing} too. Leave both empty for a proxy without one.`
    );
  }
  for (const [what, text] of [
    ['username', proxy.username],
    ['password', proxy.password]
  ]) {
    const awkward = /[\s"#%/:;<=>?@[\\\]^`{|}]/.exec(text);
    if (awkward) {
      const named = /\s/.test(awkward[0]) ? 'a space' : `the character ${awkward[0]}`;
      throw new Error(
        `The engine cannot send ${named} in a proxy ${what}. Use a ${what} without it.`
      );
    }
  }
}

/** A test of a proxy, decided by what its address is called. */
function tryProxy(proxy: ProxySettings): ProxyTest {
  const failed = (status: ProxyTest['status']): ProxyTest => ({
    status,
    asked_for_login: status.startsWith('login'),
    ms: null
  });
  const host = proxy.host.toLowerCase();
  const hasLogin = proxy.username !== '' || proxy.password !== '';
  if (host.includes('missing')) return failed('not_found');
  if (host.includes('refused')) return failed('refused');
  if (host.includes('silent')) return failed('no_reply');
  if (host.includes('web')) return failed('not_socks');
  if (host.includes('locked') && !hasLogin) return failed('login_needed');
  if (proxy.password === 'wrong') return failed('login_refused');
  return { status: 'ok', asked_for_login: hasLogin && host.includes('locked'), ms: 23 };
}

const proxyQuery =
  typeof location !== 'undefined' ? new URLSearchParams(location.search).get('proxy') : null;
if (proxyQuery !== null) {
  state.settings = {
    ...state.settings,
    proxy: { ...state.settings.proxy, enabled: true, host: '127.0.0.1', port: 9050, only: proxyQuery === 'only' }
  };
  useProxy(state.settings.proxy);
}

/** The password and the listener of the preview's remote control. */
let remoteKept: RemoteKept = { hasPassword: false, since: null };

const remoteQuery =
  typeof location !== 'undefined' ? new URLSearchParams(location.search).get('remote') : null;
if (remoteQuery !== null) {
  const remote = {
    ...state.settings.remote,
    enabled: true,
    username: 'greenhouse',
    port: remoteQuery === 'taken' ? TAKEN_PORT : state.settings.remote.port,
    allow_lan: remoteQuery === 'lan'
  };
  state.settings = { ...state.settings, remote };
  // Up for a while already, as it is after a launch.
  remoteKept = follow(remote, { hasPassword: true, since: null });
  if (remoteKept.since !== null) remoteKept.since -= 47 * 60;
}

/** Where the speed limits switch of the preview stands. */
let position: Position = { slow: false, held: null };

/** Looks at the clock as the engine does, and says which limits are in force. */
function limitsNow() {
  const now = Date.now();
  position = decide(state.settings.speed_schedule, position, now);
  return statusOf(state.settings, position, now);
}

const limitsQuery =
  typeof location !== 'undefined' ? new URLSearchParams(location.search).get('limits') : null;
if (limitsQuery === 'slow') position = { slow: true, held: null };
if (limitsQuery === 'clock') {
  state.settings = { ...state.settings, speed_schedule: scheduleAround(Date.now()) };
}

/** A share of what was moving, when the limit in force is below it. */
function held(speeds: number[], limitKbps: number): number {
  const total = speeds.reduce((sum, speed) => sum + speed, 0);
  return limitKbps > 0 && total > limitKbps * 1024 ? (limitKbps * 1024) / total : 1;
}

/** The torrents with their speeds kept under the limits in force. */
function shown(): TorrentRow[] {
  const limits = limitsNow();
  const down = held(live.map((t) => t.download_speed), limits.download_kbps);
  const up = held(live.map((t) => t.upload_speed), limits.upload_kbps);
  if (down === 1 && up === 1) return live;
  return live.map((t) => ({
    ...t,
    download_speed: Math.round(t.download_speed * down),
    upload_speed: Math.round(t.upload_speed * up)
  }));
}

const isTrackerAddress = (text: string) =>
  /^(https?|udp|wss?):\/\/[^/\s,;]+(\/[^\s,;]*)?$/i.test(text);

/** What an edit comes to for each torrent it matches, as the engine works it out. */
function planEdit(edit: TrackerEdit) {
  const rows = live.filter((t) => t.state !== 'moving' && (!edit.ids || edit.ids.includes(t.id)));
  const plans: {
    row: TorrentRow;
    trackers?: string[];
    changes: { before: string; after: string | null }[];
    skip?: string;
  }[] = [];
  for (const row of rows) {
    const kept: string[] = [];
    const changes: { before: string; after: string | null }[] = [];
    let skip: string | undefined;
    for (const tracker of trackersNow(row)) {
      if (!tracker.includes(edit.find)) {
        kept.push(tracker);
      } else if (edit.remove) {
        changes.push({ before: tracker, after: null });
      } else {
        const after = tracker.split(edit.find).join(edit.replace);
        if (after === tracker) kept.push(tracker);
        else if (!isTrackerAddress(after)) skip ??= `${after} would not be a tracker address`;
        else {
          kept.push(after);
          changes.push({ before: tracker, after });
        }
      }
    }
    if (!skip && changes.length === 0) continue;
    if (!skip && row.private && kept.length === 0) {
      skip = 'it is private, and this would leave it with no tracker';
    }
    plans.push(skip ? { row, changes: [], skip } : { row, trackers: [...new Set(kept)], changes });
  }
  return plans;
}

function checkEdit(edit: TrackerEdit) {
  if (!edit.find) throw new Error('Type the part of the tracker address to look for.');
  if (!edit.remove && !edit.replace) {
    throw new Error('Type what to put in its place, or choose to remove the tracker.');
  }
}

/** Whether a torrent's files are in a folder, or in its own folder inside it. */
function isIn(t: { name: string; output_folder: string }, folder: string): boolean {
  return t.output_folder === folder || t.output_folder === `${folder}/${t.name}`;
}

/** Set to pretend Greenhouse was installed from an rpm, which it updates itself. */
export const packaged = { rpm: false, installs: 0 };

/** Stands in for the channel a command reports progress on. */
export class Channel<T> {
  constructor(public onmessage: (message: T) => void = () => {}) {}
}

export async function invoke<T>(cmd: string, args?: Record<string, any>): Promise<T> {
  if (slow && (cmd === 'bootstrap' || cmd === 'list_torrents')) await delay(2500);
  switch (cmd) {
    case 'bootstrap':
      return {
        settings: state.settings,
        version: pkg.version,
        default_download_dir: '/home/you/Downloads',
        home_dir: '/home/you',
        settings_file: '/home/you/.config/greenhouse/settings.json',
        data_dir: '/home/you/.local/share/greenhouse',
        platform: 'linux',
        bound_interface: proxyInUse.only ? 'lo' : null,
        proxy: proxyInUse,
        proxy_only_supported: true,
        limits: limitsNow(),
        remote: remoteStatusOf(state.settings.remote, remoteKept),
        warnings: [],
        settings_problem: null,
        self_updates: true
      } as T;
    case 'take_launch_arguments':
      return [] as T;
    case 'activity_list':
      return activity as T;
    case 'clear_activity':
      return undefined as T;
    case 'feeds_status':
      return feedStatus as T;
    case 'check_feed':
      await delay(700);
      return (feedStatus[args?.id as keyof typeof feedStatus] ?? {
        checked_at: Math.floor(Date.now() / 1000),
        error: null,
        items: []
      }) as T;
    case 'add_feed_item':
      return undefined as T;
    case 'play_file':
      return { player: 'mpv', streaming: true } as T;
    case 'open_folder':
      return undefined as T;
    case 'blocklist_status':
      return { active: false, updated_at: null, loaded_at: null, bytes: 0 } as T;
    case 'refresh_blocklist':
      await delay(900);
      return {
        active: false,
        updated_at: Math.floor(Date.now() / 1000),
        loaded_at: null,
        bytes: 4_812_330
      } as T;
    case 'install_rpm_update':
      if (!packaged.rpm) return false as T;
      args?.onProgress.onmessage(1);
      packaged.installs += 1;
      return true as T;
    case 'quit':
      return undefined as T;
    case 'restart_engine':
      await delay(1200);
      useProxy(state.settings.proxy);
      return {
        bound_interface: proxyInUse.only ? 'lo' : state.settings.bind_interface || null,
        proxy: proxyInUse,
        blocklist_active: Boolean(state.settings.blocklist_url),
        warnings: []
      } as T;
    case 'free_space':
      return (String(args?.path).includes('small') ? 3.2 : 212) * 1024 ** 3 as T;
    case 'list_interfaces':
      return [
        { name: 'enp8s0', up: true },
        { name: 'wg0', up: true },
        { name: 'wlan0', up: false }
      ] as T;
    case 'save_settings': {
      checkProxy(args?.next.proxy);
      checkRemote(args?.next.remote, remoteKept);
      remoteKept = follow(args?.next.remote, remoteKept, state.settings.remote);
      const same = (a: SpeedSchedule, b: SpeedSchedule) => JSON.stringify(a) === JSON.stringify(b);
      // A schedule that was changed decides at once.
      if (!same(state.settings.speed_schedule, args?.next.speed_schedule)) position.held = null;
      state.settings = args?.next;
      // A label that is gone is taken off its torrents, as the engine does.
      const kept = new Set(state.settings.labels.map((label) => label.id));
      live = live.map((t) => (t.label && !kept.has(t.label) ? { ...t, label: null } : t));
      return state.settings as T;
    }
    case 'set_label': {
      const hashes: string[] = args?.infoHashes ?? [];
      const label: string | null = args?.label ?? null;
      live = live.map((t) => (hashes.includes(t.info_hash) ? { ...t, label } : t));
      return hashes.length as T;
    }
    case 'remote_status':
      return remoteStatusOf(state.settings.remote, remoteKept) as T;
    case 'set_remote_password':
      checkPassword(String(args?.password ?? ''));
      await delay(300);
      remoteKept = follow(state.settings.remote, { ...remoteKept, hasPassword: true });
      return remoteStatusOf(state.settings.remote, remoteKept) as T;
    case 'speed_limits':
      return limitsNow() as T;
    case 'set_slow_limits':
      position = byHand(state.settings.speed_schedule, Boolean(args?.slow), Date.now());
      return limitsNow() as T;
    case 'list_torrents':
      return shown() as T;
    case 'session_stats':
      return state.session as T;
    case 'torrent_detail': {
      const row = live.find((t) => t.id === args?.id);
      if (!row) throw new Error('no such torrent');
      const trackers = trackersNow(row);
      return {
        ...detail,
        id: row.id,
        ...detailOf(row),
        trackers,
        tracker_status: statusesOf(row, trackers, counted.has(row.id), proxyInUse.only)
      } as T;
    }
    case 'scrape_trackers': {
      const row = live.find((t) => t.id === args?.id);
      if (!row) throw new Error('that torrent is no longer in the session');
      if (!counted.has(row.id) || args?.force) await delay(900);
      counted.add(row.id);
      return statusesOf(row, trackersNow(row), true, proxyInUse.only) as T;
    }
    case 'preview_tracker_edit': {
      const edit = args?.edit as TrackerEdit;
      checkEdit(edit);
      const plans = planEdit(edit);
      const changing = plans.filter((plan) => plan.trackers);
      return {
        torrents: changing.length,
        trackers: changing.reduce((sum, plan) => sum + plan.changes.length, 0),
        private: changing.filter((plan) => plan.row.private).length,
        bare: changing.filter((plan) => plan.trackers!.length === 0).length,
        // One from each torrent first, as the engine picks them.
        examples: [
          ...changing.map((plan) => ({ name: plan.row.name, ...plan.changes[0] })),
          ...changing.flatMap((plan) =>
            plan.changes.slice(1).map((change) => ({ name: plan.row.name, ...change }))
          )
        ].slice(0, 5),
        skipped: plans
          .filter((plan) => plan.skip)
          .map((plan) => ({ name: plan.row.name, reason: plan.skip! }))
      } as T;
    }
    case 'edit_trackers': {
      const edit = args?.edit as TrackerEdit;
      checkEdit(edit);
      const plans = planEdit(edit);
      const changing = plans.filter((plan) => plan.trackers);
      let trackers = 0;
      for (const [index, plan] of changing.entries()) {
        await delay(EDIT_TAKES);
        setTrackers(plan.row.id, plan.trackers!);
        trackers += plan.changes.length;
        listeners.get('greenhouse://tracker-edit')?.({
          payload: { done: index + 1, total: changing.length }
        });
      }
      return {
        changed: changing.length,
        trackers,
        skipped: plans
          .filter((plan) => plan.skip)
          .map((plan) => ({ name: plan.row.name, reason: plan.skip! })),
        failed: []
      } as T;
    }
    case 'torrent_pieces': {
      const row = live.find((t) => t.id === args?.id);
      if (!row) throw new Error('no such torrent');
      return piecesOf(row) as T;
    }
    case 'set_file_selection':
      pickFiles(args?.id, args?.indices ?? []);
      return undefined as T;
    case 'stage_source':
      return {
        token: 'preview',
        kind: 'magnet',
        source: args?.request?.value ?? '',
        info_hash: '8c4adbf9ebe66f1d804fb6a4fb9b74966c3ab609',
        name: 'ubuntu-24.04.1-desktop-amd64.iso',
        total_bytes: 5.8 * 1024 ** 3,
        trackers: [
          'https://torrent.ubuntu.com/announce',
          'udp://tracker.opentrackr.org:1337/announce'
        ],
        files: detail.files,
        skipped: [],
        resolved: true,
        needs_resolve: false,
        private: false
      } as T;
    case 'commit_staged':
      return {
        id: 99,
        name: 'ubuntu-24.04.1-desktop-amd64.iso',
        tracker_count: 15,
        pending: false,
        already: false
      } as T;
    case 'apply_trackers': {
      const row = live.find((t) => t.id === args?.id);
      if (!row) throw new Error('that torrent is no longer in the session');
      const before = trackersNow(row);
      const asked: string[] = args?.trackers ?? [];
      const next = args?.replace ? asked : [...new Set([...before, ...asked])];
      setTrackers(row.id, next);
      return {
        id: row.id,
        tracker_count: next.length,
        added: Math.max(0, next.length - before.length)
      } as T;
    }
    case 'apply_trackers_to_all':
      return { changed: live.length, unchanged: 0, skipped_private: 0, failed: 0, error: null } as T;
    case 'apply_trackers_many':
      return {
        changed: args?.ids?.length ?? 0,
        unchanged: 0,
        skipped_private: 0,
        failed: 0,
        error: null
      } as T;
    case 'pause_all':
    case 'resume_all':
      return live.length as T;
    case 'magnet_link':
      return `magnet:?xt=urn:btih:${'0'.repeat(40)}&dn=preview` as T;
    case 'torrent_file_name':
      return `${live.find((t) => t.id === args?.id)?.name ?? 'torrent'}.torrent` as T;
    case 'save_torrent_file':
      return args?.path as T;
    case 'save_torrent_files':
      return {
        saved: (args?.ids ?? []).map(
          (id: number) => `${args?.folder}/${live.find((t) => t.id === id)?.name ?? id}.torrent`
        ),
        failed: 0,
        error: null
      } as T;
    case 'forget_torrent': {
      const gone = live.find((t) => t.id === args?.id);
      live = live.filter((t) => t.id !== args?.id);
      return {
        info_hash: gone?.info_hash ?? '',
        name: gone?.name ?? null,
        output_folder: gone?.output_folder ?? '',
        trackers: [],
        only_files: null,
        paused: false
      } as T;
    }
    case 'restore_torrent':
      return 0 as T;
    case 'torrents_elsewhere':
      return live
        .filter((t) => (args?.ids ?? []).includes(t.id) && t.has_metadata)
        .filter((t) => !isIn(t, String(args?.folder)))
        .map((t) => t.id) as T;
    case 'move_torrents': {
      const folder = String(args?.folder);
      const asked = live.filter((t) => (args?.ids ?? []).includes(t.id));
      const refused = asked
        .filter((t) => !t.has_metadata)
        .map((t) => ({
          name: t.name,
          reason: 'Its details have not arrived yet, so there is nothing to move.'
        }));
      const moving = asked.filter((t) => t.has_metadata && !isIn(t, folder));
      const was = new Map(moving.map((t) => [t.id, t]));
      live = live.map((t) =>
        was.has(t.id)
          ? {
              ...t,
              state: 'moving',
              output_folder: folder,
              download_speed: 0,
              upload_speed: 0,
              queued: false,
              waiting_for_space: false
            }
          : t
      );
      // Long enough to see the row say where its files are going.
      setTimeout(() => {
        live = live.map((t) =>
          was.has(t.id) && t.state === 'moving'
            ? { ...was.get(t.id)!, label: t.label, output_folder: folder }
            : t
        );
      }, MOVE_TAKES);
      return {
        moving: moving.length,
        later: 0,
        already: asked.length - moving.length - refused.length,
        refused
      } as T;
    }
    case 'test_notification':
      return undefined as T;
    case 'test_proxy':
      checkProxy({ ...args?.proxy, enabled: true });
      await delay(700);
      return tryProxy(args?.proxy) as T;
    case 'torrent_action':
      if (args?.action === 'delete' || args?.action === 'forget') {
        live = live.filter((t) => t.id !== args?.id);
      } else if (args?.action === 'pause' || args?.action === 'start') {
        live = live.map((t) =>
          t.id === args?.id
            ? {
                ...t,
                state: args.action === 'pause' ? 'paused' : 'downloading',
                stopped: args.action === 'pause',
                waiting_for_space: false,
                queued: false
              }
            : t
        );
      }
      return undefined as T;
    case 'fetch_tracker_list':
      return ['udp://tracker.opentrackr.org:1337/announce'] as T;
    case 'check_trackers': {
      await delay(1400);
      const misses = ['no reply', 'host not found', 'the reply was not from a tracker'];
      return (args?.trackers as string[]).map((url, i) => {
        if (/^wss?:/i.test(url)) {
          return { url, status: 'skipped', ms: null, reason: 'WebSocket trackers are not checked' };
        }
        if (proxyInUse.only && /^udp:/i.test(url)) {
          return { url, status: 'skipped', ms: null, reason: UDP_OFF };
        }
        // A fixed few miss, so the preview looks the same on every run.
        if (i % 4 === 2) {
          return { url, status: 'silent', ms: null, reason: misses[(i >> 2) % misses.length] };
        }
        return { url, status: 'answered', ms: 38 + ((i * 97) % 340), reason: null };
      }) as T;
    }
    default:
      return undefined as T;
  }
}

/** Drives the same tick the Rust side emits, so speeds and bars move. */
export function startTicker() {
  let phase = 0;
  setInterval(() => {
    phase += 1;
    live = live.map((t) => {
      if (t.state !== 'downloading' || t.total_bytes === 0) return t;
      const step = t.download_speed * 0.9;
      const progress_bytes = Math.min(t.total_bytes, t.progress_bytes + step);
      return { ...t, progress_bytes, progress: progress_bytes / t.total_bytes };
    });
    const wobble = 1 + Math.sin(phase / 3) * 0.28;
    const limits = limitsNow();
    const under = (speed: number, limitKbps: number) =>
      limitKbps > 0 ? Math.min(speed, limitKbps * 1024) : speed;
    state.session = {
      ...state.session,
      download_speed: idle
        ? 0
        : under(Math.round(session.download_speed * wobble), limits.download_kbps),
      upload_speed: idle
        ? 0
        : under(Math.round(session.upload_speed * (2 - wobble)), limits.upload_kbps),
      download_limit_kbps: limits.download_kbps,
      upload_limit_kbps: limits.upload_kbps
    };
    listeners.get('greenhouse://tick')?.({
      payload: { torrents: shown(), pending: [], session: state.session, limits }
    });
  }, 900);
}
