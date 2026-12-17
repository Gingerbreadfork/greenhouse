import pkg from '../../package.json';
import { activity, detail, feedStatus, session, settings, torrents } from '../fixtures';
import { detailOf, pickFiles, piecesOf } from '../pieces';

const empty = typeof location !== 'undefined' && location.search.includes('empty');
let live = empty ? [] : torrents.map((t) => ({ ...t }));
const state = { settings: { ...settings }, session: { ...session } };

export const listeners = new Map<string, (e: { payload: unknown }) => void>();

const slow = typeof location !== 'undefined' && location.search.includes('slow');
const idle = typeof location !== 'undefined' && location.search.includes('idle');
const delay = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** How long a move asked for in the preview shows as under way. */
export const MOVE_TAKES = 6000;

/** Whether a torrent's files are in a folder, or in its own folder inside it. */
function isIn(t: { name: string; output_folder: string }, folder: string): boolean {
  return t.output_folder === folder || t.output_folder === `${folder}/${t.name}`;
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
        bound_interface: null,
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
    case 'quit':
      return undefined as T;
    case 'restart_engine':
      await delay(1200);
      return {
        bound_interface: state.settings.bind_interface || null,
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
    case 'list_torrents':
      return live as T;
    case 'session_stats':
      return state.session as T;
    case 'torrent_detail': {
      const row = live.find((t) => t.id === args?.id);
      if (!row) throw new Error('no such torrent');
      return { ...detail, id: row.id, ...detailOf(row) } as T;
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
    case 'apply_trackers':
      return { id: args?.id, tracker_count: 20, added: 6 } as T;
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
    state.session = {
      ...state.session,
      download_speed: idle ? 0 : Math.round(session.download_speed * wobble),
      upload_speed: idle ? 0 : Math.round(session.upload_speed * (2 - wobble))
    };
    listeners.get('greenhouse://tick')?.({
      payload: { torrents: live, pending: [], session: state.session }
    });
  }, 900);
}
