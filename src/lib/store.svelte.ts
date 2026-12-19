import { listen } from '@tauri-apps/api/event';
import { api } from './api';
import { catchUpMarker } from './catchup';
import { NO_LABEL, trackerHostKey } from './labels';
import { nextChange, pairText } from './limits';
import { checkForUpdate, relaunch, type UpdateHandle } from './updates';
import type {
  ActivityEntry,
  CommitResult,
  Label,
  LimitsStatus,
  PendingAdd,
  ProxyInUse,
  RemoteStatus,
  SessionSummary,
  Settings,
  TorrentRow
} from './types';

export type View =
  | 'torrents'
  | 'trackers'
  | 'labels'
  | 'feeds'
  | 'activity'
  | 'stats'
  | 'settings'
  | 'about';
export type Filter = 'all' | 'downloading' | 'seeding' | 'paused' | 'finished' | 'issues';
export type SortKey =
  | 'added'
  | 'name'
  | 'label'
  | 'progress'
  | 'size'
  | 'down'
  | 'up'
  | 'ratio';

export interface Toast {
  id: number;
  tone: 'info' | 'good' | 'bad';
  text: string;
  detail?: string;
  action?: { label: string; run: () => void };
}

const EMPTY_SESSION: SessionSummary = {
  download_speed: 0,
  upload_speed: 0,
  peers_live: 0,
  peers_connecting: 0,
  peers_seen: 0,
  uptime_seconds: 0,
  dht_nodes: null,
  listen_port: null,
  download_limit_kbps: 0,
  upload_limit_kbps: 0,
  fetched_bytes: 0,
  uploaded_bytes: 0,
  blocked_incoming: 0,
  blocked_outgoing: 0,
  connect_tcp: 0,
  connect_utp: 0,
  connect_socks: 0,
  connect_errors: 0
};

const HISTORY = 90;
const UPDATE_EVERY = 6 * 60 * 60 * 1000;

class Store {
  ready = $state(false);
  version = $state('');
  homeDir = $state('');
  /** Where the settings file and the session data really live. */
  settingsFile = $state('');
  dataDir = $state('');
  platform = $state('');
  defaultDir = $state('');
  /** The interface traffic is tied to for this run, if any. */
  boundInterface = $state<string | null>(null);
  /** What the running engine does about the proxy. */
  proxy = $state.raw<ProxyInUse>({ active: false, only: false });
  /** Whether this system can turn off everything that goes around a proxy. */
  proxyOnlySupported = $state(false);
  /** Whether Greenhouse checks for and installs its own updates. */
  selfUpdates = $state(true);
  /** Whether remote control is listening, and where. */
  remote = $state.raw<RemoteStatus>({
    listening: false,
    since: null,
    problem: null,
    has_password: false,
    port: null,
    lan: false,
    addresses: []
  });

  /** A newer release the updater found, until it is installed. */
  update = $state<UpdateHandle | null>(null);
  /** Download progress from 0 to 1 while an update installs. */
  updateProgress = $state<number | null>(null);
  updateError = $state('');
  updateCheckedAt = $state<number | null>(null);
  private updateTimer: ReturnType<typeof setInterval> | null = null;
  private markCatchUp = catchUpMarker();

  torrents = $state.raw<TorrentRow[]>([]);
  pending = $state.raw<PendingAdd[]>([]);
  /** What Greenhouse has done, newest first. */
  activity = $state.raw<ActivityEntry[]>([]);
  /** Entries that arrived while the activity view was not open. */
  unseenActivity = $state(0);
  session = $state.raw<SessionSummary>(EMPTY_SESSION);
  /** Which pair of speed limits is in force. */
  limits = $state.raw<LimitsStatus>({ slow: false, download_kbps: 0, upload_kbps: 0, next: null });
  settings = $state<Settings | null>(null);
  /** The network settings the running engine was started with. */
  private appliedNetwork = $state('');
  /** Network settings have changed since the engine started. */
  engineStale = $derived(
    this.settings !== null && networkKey(this.settings) !== this.appliedNetwork
  );
  restartingEngine = $state(false);

  view = $state<View>('torrents');
  private shownFilter = $state<Filter>('all');
  /** A label id, NO_LABEL for torrents without one, or null for any. */
  private shownLabel = $state<string | null>(null);
  /** A tracker host, or null for any. */
  private shownTracker = $state<string | null>(null);
  /** Only torrents with a tracker problem are shown. */
  private shownTrouble = $state(false);
  private search = $state('');
  sortKey = $state<SortKey>('added');
  sortDir = $state<'asc' | 'desc'>('asc');

  /** Ids of every selected row. */
  selection = $state<number[]>([]);
  private picked = $derived(new Set(this.selection));
  /** The row that holds keyboard focus, and the one the inspector describes. */
  cursor = $state<number | null>(null);
  /** Where a shift-range selection started. */
  anchor = $state<number | null>(null);
  inspectorOpen = $state(false);

  downHistory = $state.raw<number[]>(new Array(HISTORY).fill(0));
  upHistory = $state.raw<number[]>(new Array(HISTORY).fill(0));
  /** How much of the history buffer holds real readings yet. */
  samples = $state(0);
  /** The graph waits for something to actually transfer before it starts. */
  recording = $state(false);
  readonly historySize = HISTORY;

  toasts = $state<Toast[]>([]);
  private toastSeq = 0;

  /** What the desktop is currently asking for. */
  systemDark = $state(prefersDark());
  /** The theme actually in use, once "system" has been resolved. */
  resolvedTheme = $derived<'dark' | 'light'>(
    !this.settings || this.settings.theme === 'system'
      ? this.systemDark
        ? 'dark'
        : 'light'
      : this.settings.theme
  );

  counts = $derived.by(() => {
    const c = { all: 0, downloading: 0, seeding: 0, paused: 0, finished: 0, issues: 0 };
    for (const t of this.torrents) {
      for (const key of FILTERS) if (inFilter(t, key)) c[key] += 1;
    }
    return c;
  });

  labels = $derived<Label[]>(this.settings?.labels ?? []);
  private labelsById = $derived(new Map(this.labels.map((label) => [label.id, label])));
  /** The label a torrent carries, while that label exists. */
  labelOf = (t: TorrentRow): Label | null =>
    (t.label && this.labelsById.get(t.label)) || null;

  /** How many torrents carry each label, by id, and NO_LABEL for the rest. */
  labelCounts = $derived.by(() => {
    const counts = new Map<string, number>();
    for (const t of this.torrents) {
      const key = this.labelOf(t)?.id ?? NO_LABEL;
      counts.set(key, (counts.get(key) ?? 0) + 1);
    }
    return counts;
  });

  /** How many running torrents have a problem with their trackers. */
  troubleCount = $derived(this.torrents.filter((t) => t.tracker_problem).length);

  /** The hosts of the trackers in the packs, which most torrents end up with. */
  private packHosts = $derived(
    new Set((this.settings?.packs ?? []).flatMap((pack) => pack.trackers.map(trackerHostKey)))
  );

  /**
   * Every tracker host in the list with how many torrents are on it. The
   * hosts torrents came with are first, the busiest leading, then the ones
   * from the packs.
   */
  trackerHosts = $derived.by(() => {
    const counts = new Map<string, number>();
    for (const t of this.torrents) {
      for (const host of t.tracker_hosts) counts.set(host, (counts.get(host) ?? 0) + 1);
    }
    // The one being filtered by stays listed after its last torrent goes.
    const shown = this.shownTracker;
    if (shown !== null && !counts.has(shown)) counts.set(shown, 0);
    const packs = this.packHosts;
    return [...counts]
      .map(([host, count]) => ({ host, count, fromPack: packs.has(host) }))
      .sort(
        (a, b) =>
          Number(a.fromPack) - Number(b.fromPack) ||
          b.count - a.count ||
          a.host.localeCompare(b.host)
      );
  });

  visible = $derived.by(() => {
    const q = this.query.trim().toLowerCase();
    const isSearch = q.length > 0 && !looksLikeSource(q);
    const filter = this.filter;
    const label = this.labelFilter;
    const tracker = this.trackerFilter;
    let list = this.torrents.filter((t) => inFilter(t, filter));
    if (label !== null) list = list.filter((t) => (this.labelOf(t)?.id ?? NO_LABEL) === label);
    if (tracker !== null) list = list.filter((t) => t.tracker_hosts.includes(tracker));
    if (this.troubleFilter) list = list.filter((t) => t.tracker_problem);
    if (isSearch) list = list.filter((t) => t.name.toLowerCase().includes(q));

    const dir = this.sortDir === 'asc' ? 1 : -1;
    const key = this.sortKey;
    return [...list].sort((a, b) => {
      switch (key) {
        case 'name':
          return a.name.localeCompare(b.name, undefined, { numeric: true }) * dir;
        case 'label': {
          const [la, lb] = [this.labelOf(a)?.name, this.labelOf(b)?.name];
          // Torrents without a label come last, whichever way the rest run.
          if (la === undefined || lb === undefined) {
            return la === lb ? a.id - b.id : la === undefined ? 1 : -1;
          }
          return la.localeCompare(lb, undefined, { numeric: true }) * dir || a.id - b.id;
        }
        case 'progress':
          return (a.progress - b.progress) * dir;
        case 'size':
          return (a.total_bytes - b.total_bytes) * dir;
        case 'down':
          return (a.download_speed - b.download_speed) * dir;
        case 'up':
          return (a.upload_speed - b.upload_speed) * dir;
        case 'ratio':
          return (a.ratio - b.ratio) * dir;
        default:
          return (a.id - b.id) * dir;
      }
    });
  });

  selected = $derived(this.torrents.find((t) => t.id === this.cursor) ?? null);
  /** The cursor row is in the list on screen, so keys can act on it. */
  cursorShown = $derived(this.cursor !== null && this.visible.some((t) => t.id === this.cursor));
  /** Selected torrents in view order. One that has left the view is not acted on. */
  selectedTorrents = $derived(this.visible.filter((t) => this.picked.has(t.id)));
  isSelected = (id: number) => this.picked.has(id);

  get filter() {
    return this.shownFilter;
  }

  set filter(next: Filter) {
    if (next === this.shownFilter) return;
    this.shownFilter = next;
    this.keepSelectionIn(this.visible);
  }

  /** A label that has been deleted no longer filters anything. */
  get labelFilter() {
    const label = this.shownLabel;
    return label === null || label === NO_LABEL || this.labelsById.has(label) ? label : null;
  }

  set labelFilter(next: string | null) {
    if (next === this.shownLabel) return;
    this.shownLabel = next;
    this.keepSelectionIn(this.visible);
  }

  get trackerFilter() {
    return this.shownTracker;
  }

  set trackerFilter(next: string | null) {
    if (next === this.shownTracker) return;
    this.shownTracker = next;
    this.keepSelectionIn(this.visible);
  }

  get troubleFilter() {
    return this.shownTrouble;
  }

  set troubleFilter(next: boolean) {
    if (next === this.shownTrouble) return;
    this.shownTrouble = next;
    this.keepSelectionIn(this.visible);
  }

  /** Back to every torrent, with any search left as it is. */
  clearFilters() {
    this.filter = 'all';
    this.labelFilter = null;
    this.trackerFilter = null;
    this.troubleFilter = false;
  }

  /**
   * Gives torrents a label, or with null takes theirs away. False when it
   * could not. Files are left where they are, with an offer to move the ones
   * that are not in the label's folder.
   */
  async setLabel(torrents: TorrentRow[], labelId: string | null): Promise<boolean> {
    const changing = torrents.filter((t) => (this.labelOf(t)?.id ?? null) !== labelId);
    if (changing.length === 0) return true;
    const label = labelId === null ? null : (this.labelsById.get(labelId) ?? null);
    const subject = changing.length === 1 ? changing[0].name : `${changing.length} torrents`;
    try {
      await api.setLabel(
        changing.map((t) => t.info_hash),
        labelId
      );
      await this.refresh();
      if (label) {
        const folder = label.download_dir;
        const elsewhere = folder ? await this.elsewhere(changing, folder) : [];
        const some = `${elsewhere.length} of them ${elsewhere.length === 1 ? 'has' : 'have'}`;
        const stayed =
          elsewhere.length === 0
            ? undefined
            : changing.length === 1
              ? 'Its files are still where they were.'
              : elsewhere.length === changing.length
                ? 'Their files are still where they were.'
                : `${some} files elsewhere.`;
        const move = { label: 'Move files there', run: () => void this.moveTo(elsewhere, folder) };
        this.toast(`${subject} labelled ${label.name}`, 'good', stayed, stayed ? move : undefined);
      } else {
        this.toast(`Label removed from ${subject}`, 'good');
      }
      return true;
    } catch (e) {
      this.toast('Could not change the label', 'bad', String(e));
      return false;
    }
  }

  /** The torrents among these whose files are not in a folder. None if that cannot be told. */
  private async elsewhere(torrents: TorrentRow[], folder: string): Promise<TorrentRow[]> {
    try {
      const ids = new Set(
        await api.torrentsElsewhere(
          torrents.map((t) => t.id),
          folder
        )
      );
      return torrents.filter((t) => ids.has(t.id));
    } catch {
      return [];
    }
  }

  /**
   * Moves the files of these torrents into a folder and says what became of
   * them. The move itself carries on in the background, one torrent at a time.
   */
  async moveTo(torrents: TorrentRow[], folder: string) {
    const movable = torrents.filter((t) => canMove(t));
    if (movable.length === 0) return;
    const named = (count: number) =>
      movable.length === 1 ? movable[0].name : count === 1 ? '1 torrent' : `${count} torrents`;
    try {
      const { moving, later, already, refused } = await api.moveTorrents(
        movable.map((t) => t.id),
        folder
      );
      await this.refresh();
      if (moving > 0) {
        const follow =
          later === 1 ? '1 more follows when it finishes' : `${later} more follow when they finish`;
        const where = later > 0 ? `to ${folder}. ${follow}.` : `to ${folder}`;
        this.toast(`Moving ${named(moving)}`, 'info', where);
      } else if (later > 0) {
        const when = later === 1 ? 'it finishes' : 'they finish';
        this.toast(`${named(later)} will move when ${when}`, 'info', `to ${folder}`);
      } else if (already > 0 && refused.length === 0) {
        this.toast(`${named(already)} ${already === 1 ? 'is' : 'are'} already there`, 'info');
      }
      if (refused.length === 1) {
        this.toast(`Could not move ${refused[0].name}`, 'bad', refused[0].reason);
      } else if (refused.length > 1) {
        this.toast(
          `${refused.length} torrents could not be moved`,
          'bad',
          `${refused[0].name}: ${refused[0].reason}`
        );
      }
    } catch (e) {
      this.toast('Could not move the files', 'bad', String(e));
    }
  }

  get query() {
    return this.search;
  }

  set query(next: string) {
    if (next === this.search) return;
    this.search = next;
    this.keepSelectionIn(this.visible);
  }

  async init() {
    watchSystemTheme((dark) => {
      this.systemDark = dark;
      this.applyChrome();
    });
    const boot = await api.bootstrap();
    this.settings = boot.settings;
    this.version = boot.version;
    this.homeDir = boot.home_dir;
    this.settingsFile = boot.settings_file ?? '';
    this.dataDir = boot.data_dir ?? '';
    this.platform = boot.platform;
    this.defaultDir = boot.default_download_dir;
    this.boundInterface = boot.bound_interface;
    this.proxy = boot.proxy;
    this.proxyOnlySupported = boot.proxy_only_supported;
    this.limits = boot.limits;
    this.remote = boot.remote ?? this.remote;
    this.selfUpdates = boot.self_updates;
    this.appliedNetwork = networkKey(boot.settings);
    for (const warning of boot.warnings) this.toast('Check your network settings', 'bad', warning);
    if (boot.settings_problem) {
      this.toast('Your settings could not be read', 'bad', boot.settings_problem);
    }
    this.applyChrome();
    this.take(await api.listTorrents());
    this.ready = true;

    await listen<{
      torrents: TorrentRow[];
      pending: PendingAdd[];
      session: SessionSummary;
      limits?: LimitsStatus;
    }>(
      'greenhouse://tick',
      (event) => {
        this.markCatchUp();
        this.take(event.payload.torrents);
        this.pending = event.payload.pending;
        this.session = event.payload.session;
        if (event.payload.limits) this.limits = event.payload.limits;
        this.recordActivity(
          event.payload.session.download_speed,
          event.payload.session.upload_speed
        );
      }
    );
    // A remote client can change the labels, which are part of the settings.
    await listen<Settings>('greenhouse://settings', (event) => {
      this.settings = event.payload;
      this.applyChrome();
    });
    await this.watchPendingAdds();
    this.activity = await api.activityList();
    await listen<ActivityEntry>('greenhouse://activity', (event) => {
      this.activity = [event.payload, ...this.activity];
      if (this.view !== 'activity') this.unseenActivity += 1;
    });
    this.scheduleUpdateChecks();
  }

  /** Checks for a newer release now and every few hours, while the setting is on. */
  scheduleUpdateChecks() {
    if (this.updateTimer) clearInterval(this.updateTimer);
    this.updateTimer = null;
    if (!this.selfUpdates || !this.settings?.check_updates) return;
    void this.checkForUpdate();
    this.updateTimer = setInterval(() => void this.checkForUpdate(), UPDATE_EVERY);
  }

  /** Looks for a newer release. A check asked for by hand always reports back. */
  async checkForUpdate(byHand = false) {
    try {
      const found = await checkForUpdate();
      this.updateCheckedAt = Date.now();
      this.updateError = '';
      if (!found) {
        this.update = null;
        if (byHand) this.toast('Greenhouse is up to date', 'good');
        return;
      }
      const fresh = this.update?.version !== found.version;
      this.update = found;
      if (this.settings?.install_updates) {
        await this.installUpdate();
      } else if (fresh || byHand) {
        this.toast(`Greenhouse ${found.version} is available`, 'info', undefined, {
          label: 'Install',
          run: () => void this.installUpdate()
        });
      }
    } catch (e) {
      this.updateError = String(e);
      if (byHand) this.toast('Could not check for updates', 'bad', String(e));
    }
  }

  /** Downloads and installs the release found, then restarts. */
  async installUpdate() {
    const update = this.update;
    if (!update || this.updateProgress !== null) return;
    this.updateProgress = 0;
    try {
      await update.install((fraction) => (this.updateProgress = fraction));
      this.toast(`Greenhouse ${update.version} is installed`, 'good', 'Restarting…');
      await relaunch();
      this.updateProgress = null;
    } catch (e) {
      this.updateProgress = null;
      this.updateError = String(e);
      this.toast('The update could not be installed', 'bad', String(e));
    }
  }

  /** Restarts the engine so changed network settings take effect now. */
  async restartEngine() {
    if (!this.settings || this.restartingEngine) return;
    this.restartingEngine = true;
    const wanted = networkKey(this.settings);
    try {
      const info = await api.restartEngine();
      this.boundInterface = info.bound_interface;
      this.proxy = info.proxy;
      if (info.warnings.length === 0) this.appliedNetwork = wanted;
      for (const warning of info.warnings) this.toast('Check your network settings', 'bad', warning);
      if (info.warnings.length === 0) this.toast('Network settings applied', 'good');
      await this.refresh();
    } catch (e) {
      this.toast('The engine could not be restarted', 'bad', String(e));
    } finally {
      this.restartingEngine = false;
    }
  }

  openActivity() {
    this.view = 'activity';
    this.unseenActivity = 0;
  }

  async clearActivity() {
    await api.clearActivity();
    this.activity = [];
  }

  /** Adds that finish in the background report back here. */
  private async watchPendingAdds() {
    await listen<CommitResult>('greenhouse://added', (event) => this.announceAdd(event.payload));
    await listen<{ name: string | null; error: string }>('greenhouse://add-failed', (event) => {
      this.toast(
        `Could not add ${event.payload.name ?? 'that magnet link'}`,
        'bad',
        event.payload.error
      );
    });
  }

  /** Says what became of an add: queued, already here, or added. */
  announceAdd(result: CommitResult) {
    if (result.pending) {
      this.toast(
        `Looking for ${result.name}`,
        'info',
        'It will be added as soon as a peer sends its details'
      );
      return;
    }
    this.refresh();
    if (result.already) {
      this.toast(`${result.name} is already in your list`, 'info');
      return;
    }
    this.toast(`Added ${result.name}`, 'good', trackerNote(result.tracker_count, this.proxy.only));
  }

  async cancelPending(token: string) {
    this.pending = this.pending.filter((p) => p.token !== token);
    await api.discardStaged(token);
  }

  /** Recording starts at the first byte transferred. */
  private recordActivity(down: number, up: number) {
    if (!this.recording) {
      if (down <= 0 && up <= 0) return;
      this.recording = true;
    }
    this.downHistory = push(this.downHistory, down);
    this.upHistory = push(this.upHistory, up);
    if (this.samples < HISTORY) this.samples += 1;
  }

  /** Theme and motion live on the root element so CSS can key off them. */
  applyChrome() {
    const s = this.settings;
    if (!s) return;
    const root = document.documentElement;
    root.dataset.theme = this.resolvedTheme;
    root.dataset.accent = s.accent;
    root.dataset.motion = s.reduce_motion ? 'off' : 'on';
    root.dataset.density = s.compact ? 'compact' : 'roomy';
  }

  /** The settings change being saved, which the next one waits for. */
  private saving: Promise<unknown> = Promise.resolve();

  /**
   * Changes some settings and says whether they were saved. Changes are saved
   * one after another, so one made while another is on its way is not lost.
   * A change given as a function is worked out from the settings as they are
   * when its turn comes. A change that cannot be saved is undone and reported.
   */
  patchSettings(
    change: Partial<Settings> | ((now: Settings) => Partial<Settings>),
    what = 'that setting'
  ): Promise<boolean> {
    const done = this.saving.then(() => this.savePatch(change, what));
    this.saving = done.catch(() => {});
    return done;
  }

  private async savePatch(
    change: Partial<Settings> | ((now: Settings) => Partial<Settings>),
    what: string
  ): Promise<boolean> {
    const before = this.settings;
    if (!before) return false;
    const patch = typeof change === 'function' ? change(before) : change;
    // Shown at once, and put back if the save fails.
    this.settings = { ...before, ...patch };
    try {
      this.settings = await api.saveSettings(this.settings);
    } catch (e) {
      this.settings = before;
      this.toast(`Could not save ${what}`, 'bad', String(e));
      return false;
    }
    this.applyChrome();
    if ('check_updates' in patch) this.scheduleUpdateChecks();
    if (LIMIT_SETTINGS.some((key) => key in patch)) {
      this.limits = await api.speedLimits().catch(() => this.limits);
    }
    if ('remote' in patch) this.remote = await api.remoteStatus().catch(() => this.remote);
    return true;
  }

  /**
   * Sets the password remote control asks for. It is kept as a hash, so it
   * cannot be shown again, and whoever was logged in has to log in again.
   */
  async setRemotePassword(password: string): Promise<boolean> {
    try {
      this.remote = await api.setRemotePassword(password);
      return true;
    } catch (e) {
      this.toast('Could not set the password', 'bad', String(e));
      return false;
    }
  }

  /**
   * Switches the slow limits on or off by hand. Against a schedule the choice
   * holds until the schedule next turns. `announce` says what came of it, for
   * when it was not done from the switch itself.
   */
  async setSlowLimits(slow: boolean, announce = false) {
    try {
      const limits = await api.setSlowLimits(slow);
      this.limits = limits;
      if (!announce) return;
      const pair = pairText(limits.download_kbps, limits.upload_kbps);
      const detail = [pair[0].toUpperCase() + pair.slice(1), nextChange(limits)];
      this.toast(`Slow limits ${limits.slow ? 'on' : 'off'}`, 'info', detail.filter(Boolean).join(', '));
    } catch (e) {
      this.toast('Could not switch the speed limits', 'bad', String(e));
    }
  }

  toast(
    text: string,
    tone: Toast['tone'] = 'info',
    detail?: string,
    action?: Toast['action']
  ) {
    const id = ++this.toastSeq;
    this.toasts = [...this.toasts, { id, tone, text, detail, action }];
    const life = tone === 'bad' ? 7000 : action ? 8000 : 4200;
    setTimeout(() => this.dismiss(id), life);
  }

  dismiss(id: number) {
    this.toasts = this.toasts.filter((t) => t.id !== id);
  }

  async refresh() {
    this.take(await api.listTorrents());
  }

  /** Takes a new snapshot of the list, keeping the selection on the same torrents. */
  private take(next: TorrentRow[]) {
    const before = this.torrents;
    this.torrents = next;
    this.followIds(before, next);
    this.keepSelectionIn(next);
  }

  /**
   * The engine can give a torrent a new id when it adds it again, as after a
   * tracker change or a move, so selected ids follow the info hash.
   */
  private followIds(before: TorrentRow[], next: TorrentRow[]) {
    const hashOf = new Map(before.map((t) => [t.id, t.info_hash]));
    const idOf = new Map(next.map((t) => [t.info_hash, t.id]));
    const follow = (id: number) => {
      const hash = hashOf.get(id);
      return hash === undefined ? id : (idOf.get(hash) ?? id);
    };
    if (this.selection.some((id) => follow(id) !== id)) {
      this.selection = [...new Set(this.selection.map(follow))];
    }
    if (this.cursor !== null) this.cursor = follow(this.cursor);
    if (this.anchor !== null) this.anchor = follow(this.anchor);
  }

  // ------------------------------------------------------------- selection

  selectOnly(id: number) {
    this.selection = [id];
    this.cursor = id;
    this.anchor = id;
    this.inspectorOpen = true;
  }

  toggleSelect(id: number) {
    this.selection = this.selection.includes(id)
      ? this.selection.filter((s) => s !== id)
      : [...this.selection, id];
    this.cursor = id;
    this.anchor = id;
    if (this.selection.length === 0) this.inspectorOpen = false;
  }

  /** Selects everything between the shift anchor and `id`, in view order. */
  extendTo(id: number) {
    const ids = this.visible.map((t) => t.id);
    const from = ids.indexOf(this.anchor ?? id);
    const to = ids.indexOf(id);
    if (from === -1 || to === -1) return this.selectOnly(id);
    const [lo, hi] = from < to ? [from, to] : [to, from];
    this.selection = ids.slice(lo, hi + 1);
    this.cursor = id;
  }

  moveCursor(delta: number, extend = false) {
    const ids = this.visible.map((t) => t.id);
    if (ids.length === 0) return;
    const at = this.cursor === null ? -1 : ids.indexOf(this.cursor);
    const next = ids[Math.min(ids.length - 1, Math.max(0, at + delta))] ?? ids[0];
    if (extend) this.extendTo(next);
    else this.selectOnly(next);
  }

  cursorTo(index: number, extend = false) {
    const ids = this.visible.map((t) => t.id);
    const id = ids.at(index);
    if (id === undefined) return;
    if (extend) this.extendTo(id);
    else this.selectOnly(id);
  }

  selectAllVisible() {
    const ids = this.visible.map((t) => t.id);
    this.selection = ids;
    if (this.cursor === null && ids.length) this.cursor = ids[0];
  }

  /**
   * Leaves the cursor where a drag selection ended and the shift anchor where
   * it began. A drag that left nothing selected clears the selection.
   */
  settleDrag(from: number | null, to: number | null) {
    if (this.selection.length === 0) return this.clearSelection();
    if (to === null) return;
    this.cursor = to;
    this.anchor = from ?? to;
  }

  clearSelection() {
    this.selection = [];
    this.cursor = null;
    this.anchor = null;
    this.inspectorOpen = false;
  }

  closeInspector() {
    this.inspectorOpen = false;
  }

  /** Drops selected ids that are not among these torrents. */
  private keepSelectionIn(torrents: TorrentRow[]) {
    const kept = new Set(torrents.map((t) => t.id));
    if (this.selection.some((id) => !kept.has(id))) {
      this.selection = this.selection.filter((id) => kept.has(id));
    }
    if (this.cursor !== null && !kept.has(this.cursor)) {
      this.cursor = this.selection.at(-1) ?? null;
      if (this.cursor === null) this.inspectorOpen = false;
    }
    if (this.anchor !== null && !kept.has(this.anchor)) this.anchor = this.cursor;
  }
}

/** The settings that decide which speed limits are in force. */
const LIMIT_SETTINGS: (keyof Settings)[] = [
  'download_limit_kbps',
  'upload_limit_kbps',
  'slow_download_limit_kbps',
  'slow_upload_limit_kbps',
  'speed_schedule'
];

const FILTERS: Filter[] = ['all', 'downloading', 'seeding', 'paused', 'finished', 'issues'];

/** A queued torrent counts with the ones waiting for the same kind of slot. */
export function inFilter(t: TorrentRow, filter: Filter): boolean {
  switch (filter) {
    case 'downloading':
      return t.state === 'downloading' || t.state === 'checking' || (t.queued && !t.finished);
    case 'seeding':
      return t.state === 'seeding' || (t.queued && t.finished);
    case 'paused':
      return (t.state === 'paused' || t.state === 'complete') && !t.queued;
    case 'finished':
      return t.finished;
    case 'issues':
      return t.state === 'error' || t.waiting_for_space;
    default:
      return true;
  }
}

/** A torrent's files can be moved once it has its details and no move is under way. */
export function canMove(t: TorrentRow): boolean {
  return t.has_metadata && t.state !== 'moving';
}

/** What Space does to a selection: pause it while any of it runs, otherwise resume. */
export function toggleAction(torrents: TorrentRow[]): 'pause' | 'start' {
  return torrents.some((t) => !t.stopped && t.state !== 'moving') ? 'pause' : 'start';
}

/** The desktop's current preference, defaulting to dark where unknown. */
export function prefersDark(): boolean {
  try {
    return !window.matchMedia('(prefers-color-scheme: light)').matches;
  } catch {
    return true;
  }
}

function watchSystemTheme(onChange: (dark: boolean) => void) {
  try {
    const media = window.matchMedia('(prefers-color-scheme: dark)');
    media.addEventListener('change', (e) => onChange(e.matches));
  } catch {
    // Nothing to follow; the stored theme still applies.
  }
}

function push(series: number[], value: number): number[] {
  const next = series.slice(1);
  next.push(value);
  return next;
}

/** The settings that only take effect when the engine starts. */
function networkKey(s: Settings): string {
  return JSON.stringify([
    s.listen_port,
    s.enable_upnp,
    s.transport,
    s.peer_limit_per_torrent,
    s.bind_interface,
    s.blocklist_url,
    s.proxy
  ]);
}

function trackerNote(count: number, proxyOnly: boolean): string {
  if (count > 0) return `${count} trackers attached`;
  return proxyOnly
    ? 'No trackers attached, and DHT is off, so it has no way to find peers'
    : 'No trackers attached, so it will rely on DHT';
}

export function looksLikeSource(text: string): boolean {
  const t = text.trim().toLowerCase();
  return (
    t.startsWith('magnet:') ||
    t.startsWith('http://') ||
    t.startsWith('https://') ||
    /^[0-9a-f]{40}$/.test(t)
  );
}

export const store = new Store();
