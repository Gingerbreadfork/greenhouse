<script lang="ts">
  import { open } from '@tauri-apps/plugin-dialog';
  import Switch from './Switch.svelte';
  import Icon from './Icon.svelte';
  import { store } from '../store.svelte';
  import { api } from '../api';
  import { bytes, uptime } from '../format';
  import { portOf, proxyReady, proxyTestText } from '../proxy';
  import {
    REMOTE_PORT,
    hostsOf,
    remoteAddress,
    remoteLine,
    remoteReady,
    tooShort
  } from '../remote';
  import {
    DAY_NAMES,
    SLOW_LIMITS_KEYS,
    WEEK,
    minutesOf,
    nextChange,
    scheduleText,
    timeValue
  } from '../limits';
  import type {
    BlocklistStatus,
    NetInterface,
    ProxySettings,
    RemoteSettings,
    SpeedSchedule
  } from '../types';

  const settings = $derived(store.settings!);

  // Labels differ from the stored values.
  const themes = [
    { key: 'system', label: 'System' },
    { key: 'dark', label: 'Night' },
    { key: 'light', label: 'Day' }
  ] as const;

  const transports = [
    { key: 'tcp', label: 'TCP' },
    { key: 'utp', label: 'uTP' },
    { key: 'both', label: 'Both' }
  ] as const;

  // `light` is the swatch used on the paper theme.
  const accents = [
    { key: 'glass', label: 'Glass', swatch: '#4fc3b0', light: '#10796b', ink: '#fff' },
    { key: 'brass', label: 'Brass', swatch: '#e3a548', light: '#9d6614', ink: '#1a1408' },
    { key: 'bloom', label: 'Bloom', swatch: '#c98bc0', light: '#8d4f85', ink: '#1a0f18' },
    { key: 'purple', label: 'Purple', swatch: '#b08cf5', light: '#6b3fd0', ink: '#190f2b' },
    { key: 'pink', label: 'Hot pink', swatch: '#ff5fa2', light: '#c2185b', ink: '#2a0715' },
    { key: 'white', label: 'White', swatch: '#f4efe6', light: '#2b2820', ink: '#171511' }
  ];

  const isLight = $derived(store.resolvedTheme === 'light');

  const updateStatus = $derived.by(() => {
    if (store.updateProgress !== null) return 'Downloading and installing…';
    if (store.updateError) return `The last check failed: ${store.updateError}`;
    if (store.update) return store.update.notes.split('\n').find((l) => l.trim()) ?? '';
    if (store.updateCheckedAt) {
      return `Up to date, checked at ${new Date(store.updateCheckedAt).toLocaleTimeString()}.`;
    }
    return 'Not checked yet.';
  });

  let interfaces = $state<NetInterface[]>([]);
  api
    .listInterfaces()
    .then((list) => (interfaces = list))
    .catch(() => {});

  let blocklist = $state<BlocklistStatus | null>(null);
  let fetchingBlocklist = $state(false);
  api
    .blocklistStatus()
    .then((status) => (blocklist = status))
    .catch(() => {});

  const blocklistHint = $derived.by(() => {
    if (!settings.blocklist_url) return 'The address of a P2P-format list, plain or gzipped.';
    if (!blocklist?.updated_at) return 'Not downloaded yet.';
    const when = new Date(blocklist.updated_at * 1000).toLocaleDateString();
    if (!blocklist.active) return `Downloaded ${when}. Apply the network settings to start using it.`;
    if ((blocklist.loaded_at ?? 0) < blocklist.updated_at)
      return `Updated ${when}. Apply the network settings to start using the new copy.`;
    return `In use. Updated ${when}, ${bytes(blocklist.bytes)}.`;
  });

  /** A downloaded copy is waiting for the engine to restart and load it. */
  const blocklistWaiting = $derived(
    !!settings.blocklist_url &&
      !!blocklist?.updated_at &&
      (!blocklist.active || (blocklist.loaded_at ?? 0) < blocklist.updated_at)
  );

  async function updateBlocklist() {
    fetchingBlocklist = true;
    try {
      blocklist = await api.refreshBlocklist();
    } catch (e) {
      store.toast('Could not download the blocklist', 'bad', String(e));
    } finally {
      fetchingBlocklist = false;
    }
  }

  async function applyNetwork() {
    await store.restartEngine();
    blocklist = await api.blocklistStatus().catch(() => blocklist);
  }

  async function setBlocklistUrl(url: string) {
    if (await store.patchSettings({ blocklist_url: url.trim() })) await updateBlocklist();
  }

  /** The saved interface stays selectable even while it is unplugged. */
  const interfaceChoices = $derived(
    !settings.bind_interface || interfaces.some((i) => i.name === settings.bind_interface)
      ? interfaces
      : [...interfaces, { name: settings.bind_interface, up: false }]
  );

  const proxy = $derived(settings.proxy);
  /** Opened to take an address, before there is one to switch it on with. */
  let proxyOpen = $state(false);
  const proxyShown = $derived(proxy.enabled || proxyOpen);
  /** The login as typed. It is saved once it is whole, or empty. */
  let login = $state({
    username: store.settings?.proxy.username ?? '',
    password: store.settings?.proxy.password ?? ''
  });
  const halfLogin = $derived((login.username.trim() === '') !== (login.password === ''));
  let testing = $state(false);
  let tested = $state<{ text: string; tone: 'good' | 'bad' } | null>(null);

  /** The proxy is switched on as soon as it has an address to be saved with. */
  async function patchProxy(patch: Partial<ProxySettings>) {
    tested = null;
    const next = { ...proxy, ...patch };
    if (proxyOpen && proxyReady(next)) next.enabled = true;
    if ((await store.patchSettings({ proxy: next }, 'the proxy')) && next.enabled) {
      proxyOpen = false;
    }
  }

  function toggleProxy(on: boolean) {
    if (!on) {
      proxyOpen = false;
      void patchProxy({ enabled: false });
    } else if (proxyReady(proxy)) {
      void patchProxy({ enabled: true });
    } else {
      proxyOpen = true;
    }
  }

  function setLogin() {
    if (!halfLogin) void patchProxy({ username: login.username.trim(), password: login.password });
  }

  async function testProxy() {
    testing = true;
    tested = null;
    const trying = { ...proxy, username: login.username.trim(), password: login.password };
    try {
      tested = proxyTestText(await api.testProxy(trying), trying);
    } catch (e) {
      tested = { text: String(e), tone: 'bad' };
    } finally {
      testing = false;
    }
  }

  const remote = $derived(settings.remote);
  /** Opened to take a username and a password, before it can be switched on. */
  let remoteOpen = $state(false);
  const remoteShown = $derived(remote.enabled || remoteOpen);
  /** The new password as typed. What is kept is a hash, so there is none to show. */
  let remotePassword = $state('');
  const remoteStatus = $derived(remoteLine(remote, store.remote, remoteOpen));
  const remoteWhere = $derived(remoteAddress(remote, store.remote));

  /** Remote control is switched on as soon as it has a username and a password. */
  async function patchRemote(patch: Partial<RemoteSettings>) {
    const next = { ...remote, ...patch };
    if (remoteOpen && remoteReady(next, store.remote)) next.enabled = true;
    if ((await store.patchSettings({ remote: next }, 'remote control')) && next.enabled) {
      remoteOpen = false;
    }
  }

  function toggleRemote(on: boolean) {
    if (!on) {
      remoteOpen = false;
      void patchRemote({ enabled: false });
    } else if (remoteReady(remote, store.remote)) {
      void patchRemote({ enabled: true });
    } else {
      remoteOpen = true;
    }
  }

  async function setRemotePassword() {
    if (remotePassword === '' || tooShort(remotePassword)) return;
    if (!(await store.setRemotePassword(remotePassword))) return;
    remotePassword = '';
    if (remoteOpen) await patchRemote({});
  }

  async function copyRemoteAddress() {
    try {
      await navigator.clipboard.writeText(remoteWhere.address);
      store.toast('Address copied', 'good', remoteWhere.address);
    } catch {
      store.toast('Could not copy the address', 'bad');
    }
  }

  const schedule = $derived(settings.speed_schedule);
  const limitsChange = $derived(nextChange(store.limits));

  /** Changes part of the schedule, on top of a change that is still being saved. */
  function patchSchedule(change: (now: SpeedSchedule) => Partial<SpeedSchedule>) {
    return store.patchSettings(
      ({ speed_schedule: now }) => ({ speed_schedule: { ...now, ...change(now) } }),
      'the schedule'
    );
  }

  function toggleDay(day: number) {
    void patchSchedule(({ days }) => ({
      days: days.includes(day) ? days.filter((d) => d !== day) : [...days, day].sort()
    }));
  }

  /** Takes a time from its field, and puts the field back when it holds none. */
  function setTime(event: Event, edge: 'from' | 'to') {
    const field = event.currentTarget as HTMLInputElement;
    const minute = minutesOf(field.value);
    if (minute === null) field.value = timeValue(schedule[edge]);
    else void patchSchedule(() => ({ [edge]: minute }));
  }

  async function chooseFolder(title: string): Promise<string | null> {
    const picked = await open({
      directory: true,
      multiple: false,
      defaultPath: settings.download_dir || store.homeDir,
      title
    });
    return typeof picked === 'string' ? picked : null;
  }

  /** A positive number that may carry a fraction, or 0 when empty. */
  /** The most megabytes the setting can hold. */
  const MOST_MB = 0xffff_ffff;

  function decimal(event: Event): number {
    const value = Number((event.currentTarget as HTMLInputElement).value);
    return Number.isFinite(value) && value > 0 ? value : 0;
  }

  function number(event: Event): number {
    const value = Number((event.currentTarget as HTMLInputElement).value);
    return Number.isFinite(value) && value > 0 ? Math.floor(value) : 0;
  }
</script>

<section class="view">
  <h1>Settings</h1>

  <section class="group">
    <h2>Downloads</h2>
    <div class="field">
      <div class="field-text">
        <span class="label">Save files to</span>
        <span class="path">{settings.download_dir}</span>
      </div>
      <button
        class="btn"
        onclick={async () => {
          const dir = await chooseFolder('Choose the default download folder');
          if (dir) store.patchSettings({ download_dir: dir });
        }}>Choose…</button
      >
    </div>
    <div class="field">
      <div class="field-text">
        <span class="label">Keep unfinished downloads somewhere else</span>
        <span class="path">
          {settings.incomplete_dir || 'Off. Files download straight to their destination'}
        </span>
      </div>
      <div class="pair">
        {#if settings.incomplete_dir}
          <button class="btn" onclick={() => store.patchSettings({ incomplete_dir: '' })}>
            Turn off
          </button>
        {/if}
        <button
          class="btn"
          onclick={async () => {
            const dir = await chooseFolder('Choose a folder for unfinished downloads');
            if (dir) store.patchSettings({ incomplete_dir: dir });
          }}>Choose…</button
        >
      </div>
    </div>
    <div class="field">
      <div class="field-text">
        <span class="label">Add torrent files from a folder</span>
        <span class="path">
          {settings.watch_dir || 'Off. Pick a folder and .torrent files saved there are added'}
        </span>
      </div>
      <div class="pair">
        {#if settings.watch_dir}
          <button class="btn" onclick={() => store.patchSettings({ watch_dir: '' })}>
            Turn off
          </button>
        {/if}
        <button
          class="btn"
          onclick={async () => {
            const dir = await chooseFolder('Choose a folder to watch for torrent files');
            if (dir) store.patchSettings({ watch_dir: dir });
          }}>Choose…</button
        >
      </div>
    </div>
    <div class="field">
      <div class="field-text">
        <span class="label">Start new torrents paused</span>
        <span class="hint">Useful when you want to pick files before anything downloads.</span>
      </div>
      <Switch
        checked={settings.start_paused}
        onchange={(on) => store.patchSettings({ start_paused: on })}
      />
    </div>
    <div class="field">
      <div class="field-text">
        <span class="label">Play media with</span>
        <span class="hint">Leave empty to find mpv, VLC or another player.</span>
      </div>
      <input
        class="wide short"
        value={settings.player_command}
        spellcheck="false"
        placeholder="Automatic"
        aria-label="Media player command"
        onchange={(e) => store.patchSettings({ player_command: e.currentTarget.value.trim() })}
      />
    </div>
    <div class="field">
      <div class="field-text">
        <span class="label">Add new torrents without asking</span>
        <span class="hint">
          Skips the add sheet and uses the folder, tracker packs and file types set here.
        </span>
      </div>
      <Switch
        checked={settings.auto_add}
        onchange={(on) => store.patchSettings({ auto_add: on })}
      />
    </div>
  </section>

  <section class="group">
    <h2>File types</h2>
    <div class="field">
      <div class="field-text">
        <span class="label">Leave some file types unticked</span>
        <span class="hint">
          Files ending in these are added but not downloaded, unless you tick them yourself.
        </span>
      </div>
      <Switch
        checked={settings.skip_types_enabled}
        onchange={(on) => store.patchSettings({ skip_types_enabled: on })}
      />
    </div>
    {#if settings.skip_types_enabled}
      <div class="field stack">
        <span class="label">Extensions</span>
        <input
          class="wide"
          value={settings.skip_types.join(', ')}
          spellcheck="false"
          aria-label="File extensions to leave unticked"
          onchange={(e) =>
            store.patchSettings({
              skip_types: e.currentTarget.value
                .split(/[\s,;]+/)
                .map((t) => t.trim().replace(/^\./, '').toLowerCase())
                .filter(Boolean)
            })}
        />
      </div>
    {/if}
  </section>

  <section class="group">
    <h2>Queue</h2>
    <div class="field">
      <div class="field-text">
        <span class="label">Download at most</span>
        <span class="hint">The rest wait their turn. Leave empty for no limit.</span>
      </div>
      <div class="rate">
        <input
          type="number"
          min="0"
          value={settings.max_active_downloads || ''}
          placeholder="No limit"
          aria-label="Maximum torrents downloading at once"
          onchange={(e) => store.patchSettings({ max_active_downloads: number(e) })}
        />
        <span class="unit">at once</span>
      </div>
    </div>
    <div class="field">
      <div class="field-text">
        <span class="label">Seed at most</span>
        <span class="hint">Finished torrents beyond this are paused.</span>
      </div>
      <div class="rate">
        <input
          type="number"
          min="0"
          value={settings.max_active_seeds || ''}
          placeholder="No limit"
          aria-label="Maximum torrents seeding at once"
          onchange={(e) => store.patchSettings({ max_active_seeds: number(e) })}
        />
        <span class="unit">at once</span>
      </div>
    </div>
    <div class="field wrap">
      <div class="field-text">
        <span class="label">Stop seeding at ratio</span>
        <span class="hint">
          Pauses a torrent once it has uploaded this many times its size. A label can set its own.
        </span>
      </div>
      <div class="rate">
        <input
          type="number"
          min="0"
          step="0.1"
          value={settings.seed_ratio_limit || ''}
          placeholder="Never"
          aria-label="Upload ratio to stop seeding at"
          onchange={(e) =>
            store.patchSettings({ seed_ratio_limit: Math.round(decimal(e) * 100) / 100 })}
        />
        <span class="unit">ratio</span>
      </div>
    </div>
    <div class="field">
      <div class="field-text">
        <span class="label">Stop seeding after</span>
        <span class="hint">
          Whichever limit comes first. Resume a stopped torrent and it keeps seeding.
        </span>
      </div>
      <div class="rate">
        <input
          type="number"
          min="0"
          step="0.5"
          value={settings.seed_time_limit_minutes ? settings.seed_time_limit_minutes / 60 : ''}
          placeholder="Never"
          aria-label="Hours to seed for"
          onchange={(e) =>
            store.patchSettings({ seed_time_limit_minutes: Math.round(decimal(e) * 60) })}
        />
        <span class="unit">hours</span>
      </div>
    </div>
    <div class="field">
      <div class="field-text">
        <span class="label">Keep this much disk space free</span>
        <span class="hint">
          Downloads pause below this until there is room. Leave empty to turn it off.
        </span>
      </div>
      <div class="rate">
        <input
          type="number"
          min="0"
          max={MOST_MB / 1024}
          step="0.5"
          value={settings.min_free_space_mb ? +(settings.min_free_space_mb / 1024).toFixed(2) : ''}
          placeholder="Off"
          aria-label="Gigabytes of disk space to keep free"
          onchange={(e) =>
            store.patchSettings({
              min_free_space_mb: Math.min(Math.round(decimal(e) * 1024), MOST_MB)
            })}
        />
        <span class="unit">GB</span>
      </div>
    </div>
  </section>

  <section class="group">
    <h2>Speed</h2>
    <div class="field">
      <div class="field-text">
        <span class="label">Download limit</span>
        <span class="hint">For all torrents together. Leave empty for no limit.</span>
      </div>
      <div class="rate">
        <input
          type="number"
          min="0"
          step="64"
          value={settings.download_limit_kbps || ''}
          placeholder="Unlimited"
          aria-label="Download limit in kilobytes per second"
          onchange={(e) => store.patchSettings({ download_limit_kbps: number(e) })}
        />
        <span class="unit">KB/s</span>
      </div>
    </div>
    <div class="field">
      <div class="field-text">
        <span class="label">Upload limit</span>
        <span class="hint">
          {settings.upload_limit_kbps > 0
            ? 'Keeping some upload headroom usually speeds downloads up.'
            : 'Leave empty for no limit.'}
        </span>
      </div>
      <div class="rate">
        <input
          type="number"
          min="0"
          step="64"
          value={settings.upload_limit_kbps || ''}
          placeholder="Unlimited"
          aria-label="Upload limit in kilobytes per second"
          onchange={(e) => store.patchSettings({ upload_limit_kbps: number(e) })}
        />
        <span class="unit">KB/s</span>
      </div>
    </div>
    <div class="field wrap">
      <div class="field-text">
        <span class="label">Slow limits</span>
        <span class="hint">
          {#if store.limits.slow}
            In force now{limitsChange ? `, ${limitsChange}` : ''}.
          {:else}
            A second pair of limits, for when the connection is wanted for something
            else{limitsChange ? `. They come on ${limitsChange}` : ''}.
          {/if}
          Also switched from the top bar, the tray menu and with {SLOW_LIMITS_KEYS.join(' ')}.
        </span>
      </div>
      <Switch
        name="Slow limits"
        checked={store.limits.slow}
        onchange={(on) => store.setSlowLimits(on)}
      />
    </div>
    <div class="field">
      <div class="field-text">
        <span class="label">Slow download limit</span>
        <span class="hint">Leave empty to slow uploads only.</span>
      </div>
      <div class="rate">
        <input
          type="number"
          min="0"
          step="64"
          value={settings.slow_download_limit_kbps || ''}
          placeholder="Unlimited"
          aria-label="Slow download limit in kilobytes per second"
          onchange={(e) => store.patchSettings({ slow_download_limit_kbps: number(e) })}
        />
        <span class="unit">KB/s</span>
      </div>
    </div>
    <div class="field">
      <div class="field-text">
        <span class="label">Slow upload limit</span>
        <span class="hint">Leave empty to slow downloads only.</span>
      </div>
      <div class="rate">
        <input
          type="number"
          min="0"
          step="64"
          value={settings.slow_upload_limit_kbps || ''}
          placeholder="Unlimited"
          aria-label="Slow upload limit in kilobytes per second"
          onchange={(e) => store.patchSettings({ slow_upload_limit_kbps: number(e) })}
        />
        <span class="unit">KB/s</span>
      </div>
    </div>
    <div class="field wrap">
      <div class="field-text">
        <span class="label">Switch to the slow limits by the clock</span>
        <span class="hint">
          {#if schedule.enabled}
            {scheduleText(schedule)} Switch by hand in between and it stays that way until the
            next start or end.
          {:else}
            Turns them on and off at the same times each week.
          {/if}
        </span>
      </div>
      <Switch
        name="Switch to the slow limits by the clock"
        checked={schedule.enabled}
        onchange={(on) => patchSchedule(() => ({ enabled: on }))}
      />
    </div>
    {#if schedule.enabled}
      <div class="field">
        <div class="field-text">
          <span class="label">On these days</span>
          <span class="hint">A night counts as the day it starts on.</span>
        </div>
        <div class="segments" role="group" aria-label="Days the slow limits start on">
          {#each WEEK as day (day)}
            <button
              class={{ on: schedule.days.includes(day) }}
              aria-pressed={schedule.days.includes(day)}
              aria-label={DAY_NAMES[day]}
              onclick={() => toggleDay(day)}
            >
              {DAY_NAMES[day].slice(0, 3)}
            </button>
          {/each}
        </div>
      </div>
      <div class="field">
        <div class="field-text">
          <span class="label">From and until</span>
          <span class="hint">By this computer's clock.</span>
        </div>
        <div class="times">
          <input
            type="time"
            value={timeValue(schedule.from)}
            aria-label="Slow limits start at"
            onchange={(e) => setTime(e, 'from')}
          />
          <span class="unit">until</span>
          <input
            type="time"
            value={timeValue(schedule.to)}
            aria-label="Slow limits end at"
            onchange={(e) => setTime(e, 'to')}
          />
        </div>
      </div>
    {/if}
  </section>

  <section class="group">
    <h2>Network</h2>
    {#if store.engineStale || blocklistWaiting}
      <p class="banner">
        <Icon name="alert" size={13} />
        <span>Not in use yet. Applying restarts the engine, which pauses transfers for a moment.</span>
        <button class="btn" disabled={store.restartingEngine} onclick={applyNetwork}>
          {store.restartingEngine ? 'Applying…' : 'Apply now'}
        </button>
      </p>
    {/if}
    <div class="field">
      <div class="field-text">
        <span class="label">Incoming port</span>
        <span class="hint">
          {#if store.proxy.only}
            Not listening while nothing but the proxy is used.
          {:else if store.session.listen_port}
            Listening on {store.session.listen_port} right now.
          {:else}
            Leave empty to pick a free port each time.
          {/if}
        </span>
      </div>
      <div class="rate">
        <input
          type="number"
          min="0"
          max="65535"
          value={settings.listen_port || ''}
          placeholder="Any"
          aria-label="Incoming port"
          onchange={(e) => store.patchSettings({ listen_port: Math.min(65535, number(e)) })}
        />
        <span class="unit">port</span>
      </div>
    </div>
    <div class="field">
      <div class="field-text">
        <span class="label">Ask the router to forward that port</span>
        <span class="hint">
          {store.proxy.only
            ? 'Off while nothing but the proxy is used.'
            : 'Uses UPnP, if your router allows it.'}
        </span>
      </div>
      <Switch
        checked={settings.enable_upnp}
        onchange={(on) => store.patchSettings({ enable_upnp: on })}
      />
    </div>
    <div class="field">
      <div class="field-text">
        <span class="label">Connect over</span>
        <span class="hint">
          {#if store.proxy.only}
            Every connection goes out through the proxy, over TCP.
          {:else if store.proxy.active}
            Outgoing connections go through the proxy over TCP. This is for incoming ones.
          {:else}
            uTP is gentler on the rest of your connection.
          {/if}
        </span>
      </div>
      <div class="segments">
        {#each transports as t (t.key)}
          <button
            class:on={settings.transport === t.key}
            onclick={() => store.patchSettings({ transport: t.key })}
          >
            {t.label}
          </button>
        {/each}
      </div>
    </div>
    {#if store.platform === 'linux'}
      <div class={['field', { wrap: store.proxy.active || proxyShown }]}>
        <div class="field-text">
          <span class="label">Only use this network interface</span>
          <span class="hint">
            {#if store.proxy.only}
              Nothing but the proxy is in use, so there is nothing else to tie to an interface.
            {:else if store.boundInterface === 'lo' && settings.bind_interface}
              {settings.bind_interface} was missing at start, so
              {store.proxy.active
                ? 'everything that does not go through the proxy is blocked.'
                : 'torrent traffic is blocked.'}
            {:else if store.boundInterface}
              Tied to {store.boundInterface} right now. If it goes down, nothing is sent elsewhere.
            {:else}
              Pick your VPN's interface and torrents never fall back to your normal connection.
            {/if}
            {#if (store.proxy.active || proxyShown) && !store.proxy.only}
              Connections through the proxy are not tied to it: they go wherever the proxy is
              reached.
            {/if}
          </span>
        </div>
        <select
          class="picker"
          aria-label="Network interface"
          value={settings.bind_interface}
          onchange={(e) => store.patchSettings({ bind_interface: e.currentTarget.value })}
        >
          <option value="">Any</option>
          {#each interfaceChoices as i (i.name)}
            <option value={i.name}>{i.name}{i.up ? '' : ' (down)'}</option>
          {/each}
        </select>
      </div>
    {/if}
    <div class="field wrap">
      <div class="field-text">
        <span class="label">Use a SOCKS5 proxy</span>
        <span class="hint">
          Connections out to peers and to HTTP trackers go through it, and so do feeds, tracker
          lists and the blocklist. UDP trackers, DHT, local peer discovery and incoming
          connections do not, and names are looked up on this machine.
          {#if store.selfUpdates}Looking for a new version of Greenhouse does not use it.{/if}
          {#if settings.bind_interface}
            Connections to the proxy are not tied to {settings.bind_interface}.
          {/if}
        </span>
      </div>
      <Switch checked={proxyShown} onchange={toggleProxy} />
    </div>
    {#if proxyShown}
      <div class="field stack wrap">
        <div class="field-text">
          <span class="label">Proxy address</span>
          <span class={['hint', tested?.tone]} role="status">
            {#if tested}
              {tested.text}
            {:else if !proxyReady(proxy)}
              Give its address and the proxy is switched on.
            {:else}
              A host name or an IPv4 address. Test connects and logs in, and asks for nothing more.
            {/if}
          </span>
        </div>
        <div class="pair">
          <input
            class="wide"
            value={proxy.host}
            spellcheck="false"
            autocapitalize="off"
            placeholder="127.0.0.1"
            aria-label="Proxy host"
            onchange={(e) => patchProxy({ host: e.currentTarget.value.trim() })}
          />
          <div class="rate">
            <input
              type="number"
              min="1"
              max="65535"
              value={proxy.port || ''}
              placeholder="1080"
              aria-label="Proxy port"
              onchange={(e) => patchProxy({ port: portOf(e.currentTarget.value) })}
            />
            <span class="unit">port</span>
          </div>
          <button class="btn" disabled={testing || !proxyReady(proxy)} onclick={testProxy}>
            {testing ? 'Testing…' : 'Test'}
          </button>
        </div>
      </div>
      <div class="field stack wrap">
        <div class="field-text">
          <span class="label">Username and password</span>
          <span class="hint">
            {halfLogin
              ? 'A login needs both. Leave both empty for a proxy without one.'
              : 'Only if the proxy asks for them. Kept as plain text in the settings file.'}
          </span>
        </div>
        <div class="pair">
          <input
            class="wide"
            bind:value={login.username}
            spellcheck="false"
            autocapitalize="off"
            autocomplete="off"
            placeholder="Username"
            aria-label="Proxy username"
            onchange={setLogin}
          />
          <input
            class="wide"
            type="password"
            bind:value={login.password}
            autocomplete="off"
            placeholder="Password"
            aria-label="Proxy password"
            onchange={setLogin}
          />
        </div>
      </div>
      <div class="field wrap">
        <div class="field-text">
          <span class="label">Use nothing but the proxy</span>
          <span class="hint">
            {#if store.proxyOnlySupported}
              Turns off DHT, local peer discovery, UPnP, incoming connections and UDP trackers,
              so peers are found through HTTP trackers alone. A torrent with only UDP trackers,
              or a magnet link without an HTTP tracker, finds none. Names are still looked up on
              this machine{store.selfUpdates
                ? ', and looking for a new version of Greenhouse still connects directly.'
                : '.'}
            {:else}
              Only on Linux, where UDP trackers can be kept from sending around the proxy. Here
              they cannot, so there is no switch that would claim it.
            {/if}
          </span>
        </div>
        {#if store.proxyOnlySupported}
          <Switch checked={proxy.only} onchange={(on) => patchProxy({ only: on })} />
        {:else}
          <span class="absent">Linux only</span>
        {/if}
      </div>
    {/if}
    <div class="field stack">
      <div class="field-text">
        <span class="label">Block known bad peers</span>
        <span class="hint">{blocklistHint}</span>
      </div>
      <div class="pair">
        <input
          class="wide"
          value={settings.blocklist_url}
          spellcheck="false"
          placeholder="https://…"
          aria-label="Blocklist address"
          onchange={(e) => setBlocklistUrl(e.currentTarget.value)}
        />
        <button
          class="btn"
          disabled={!settings.blocklist_url || fetchingBlocklist}
          onclick={updateBlocklist}
        >
          {fetchingBlocklist ? 'Downloading…' : 'Update now'}
        </button>
      </div>
    </div>
    <div class="field">
      <div class="field-text">
        <span class="label">Peers per torrent</span>
        <span class="hint">Leave empty to let the engine decide.</span>
      </div>
      <div class="rate">
        <input
          type="number"
          min="0"
          value={settings.peer_limit_per_torrent || ''}
          placeholder="Automatic"
          aria-label="Maximum peers per torrent"
          onchange={(e) => store.patchSettings({ peer_limit_per_torrent: number(e) })}
        />
        <span class="unit">peers</span>
      </div>
    </div>
    <div class="field wrap">
      <div class="field-text">
        <span class="label">Protocol encryption</span>
        <span class="hint">
          The engine Greenhouse is built on does not implement it, so there is nothing here
          that would do anything.
        </span>
      </div>
      <span class="absent">Unsupported</span>
    </div>
  </section>

  <section class="group">
    <h2>Remote control</h2>
    <div class="field wrap">
      <div class="field-text">
        <span class="label">Let other programs control Greenhouse</span>
        <span class="hint">
          Sonarr, Radarr, autobrr, cross-seed and other tools that can drive qBittorrent can add,
          watch and remove torrents here, through the part of its Web API they use. No web page is
          served. This is a control port: it is not tied to your VPN interface and does not go
          through the proxy.
        </span>
        <span class={['hint', remoteStatus.tone]} role="status">{remoteStatus.text}</span>
      </div>
      <Switch checked={remoteShown} onchange={toggleRemote} />
    </div>
    {#if remoteShown}
      <div class="field stack wrap">
        <div class="field-text">
          <span class="label">Username and password</span>
          <span class={['hint', { bad: tooShort(remotePassword) }]}>
            {#if tooShort(remotePassword)}
              A password needs at least 8 characters.
            {:else if store.remote.has_password}
              Every client has to log in with these: there is no way in without them, from this
              computer or any other. The password is kept as a salted hash and is not shown
              again. Type a new one to change it, which logs every client out.
            {:else}
              Every client has to log in with these: there is no way in without them, from this
              computer or any other. The password is kept as a salted hash, not as you type it.
            {/if}
          </span>
        </div>
        <div class="pair">
          <input
            class="wide"
            value={remote.username}
            spellcheck="false"
            autocapitalize="off"
            autocomplete="off"
            placeholder="Username"
            aria-label="Remote control username"
            onchange={(e) => patchRemote({ username: e.currentTarget.value.trim() })}
          />
          <input
            class="wide"
            type="password"
            bind:value={remotePassword}
            autocomplete="new-password"
            placeholder={store.remote.has_password ? 'Password set. Type a new one to change it' : 'Password'}
            aria-label="Remote control password"
            onchange={setRemotePassword}
          />
        </div>
      </div>
      <div class="field wrap">
        <div class="field-text">
          <span class="label">Port</span>
          <span class="hint">
            {REMOTE_PORT} unless you choose another. qBittorrent's own is 8080, so the two can
            run side by side.
          </span>
        </div>
        <div class="rate">
          <input
            type="number"
            min="1"
            max="65535"
            value={remote.port || ''}
            placeholder={String(REMOTE_PORT)}
            aria-label="Remote control port"
            onchange={(e) => patchRemote({ port: portOf(e.currentTarget.value) || REMOTE_PORT })}
          />
          <span class="unit">port</span>
        </div>
      </div>
      <div class="field wrap">
        <div class="field-text">
          <span class="label">Address to give a client</span>
          <span class="path address">{remoteWhere.address}</span>
          <span class="hint">{remoteWhere.hint}</span>
        </div>
        <button class="btn" onclick={copyRemoteAddress}>Copy</button>
      </div>
      <div class="field wrap">
        <div class="field-text">
          <span class="label">Allow other devices on the network</span>
          <span class="hint">
            Off, only programs on this computer can connect. On, anything that can reach this
            computer can try to log in, and nothing is encrypted: the password and everything
            else cross the network as they are. That suits a home network you trust. For anything
            beyond it, keep this off and put a reverse proxy with HTTPS in front, or reach
            Greenhouse over a VPN.
          </span>
        </div>
        <Switch checked={remote.allow_lan} onchange={(on) => patchRemote({ allow_lan: on })} />
      </div>
      <div class="field stack wrap">
        <div class="field-text">
          <span class="label">Other names it answers to</span>
          <span class="hint">
            A request is answered only when it was sent to this computer's own address. If a
            client reaches Greenhouse by a name instead, such as one a reverse proxy gives it,
            list the name here. Separate several with commas.
          </span>
        </div>
        <input
          class="wide"
          value={remote.hosts.join(', ')}
          spellcheck="false"
          autocapitalize="off"
          placeholder="greenhouse.example.org"
          aria-label="Other host names remote control answers to"
          onchange={(e) => patchRemote({ hosts: hostsOf(e.currentTarget.value) })}
        />
      </div>
    {/if}
  </section>

  <section class="group">
    <h2>Background</h2>
    <div class="field wrap">
      <div class="field-text">
        <span class="label">Keep running when the window is closed</span>
        <span class="hint">
          Downloads, seeding, feeds and the watch folder carry on. Open Greenhouse again from
          your apps, or from its tray icon if your desktop shows one.
        </span>
      </div>
      <Switch
        checked={settings.close_to_background}
        onchange={(on) => store.patchSettings({ close_to_background: on })}
      />
    </div>
    <div class="field">
      <div class="field-text">
        <span class="label">Start when I log in</span>
        <span class="hint">Starts quietly, without opening the window.</span>
      </div>
      <Switch
        checked={settings.start_on_login}
        onchange={(on) =>
          store
            .patchSettings({ start_on_login: on })
            .catch((e) => store.toast('Could not change that', 'bad', String(e)))}
      />
    </div>
    {#if settings.close_to_background}
      <div class="field">
        <div class="field-text">
          <span class="label">Quit Greenhouse</span>
          <span class="hint">Closing the window no longer does. Ctrl+Q also quits.</span>
        </div>
        <button class="btn" onclick={() => api.quit()}>Quit</button>
      </div>
    {/if}
  </section>

  <section class="group">
    <h2>Updates</h2>
    {#if store.selfUpdates}
      <div class="field">
        <div class="field-text">
          <span class="label">Check for updates</span>
          <span class="hint">
            Looks at the releases on GitHub when Greenhouse starts and every six hours.
          </span>
        </div>
        <Switch
          checked={settings.check_updates}
          onchange={(on) => store.patchSettings({ check_updates: on })}
        />
      </div>
      <div class="field">
        <div class="field-text">
          <span class="label">Install updates automatically</span>
          <span class="hint">Downloads a new version as soon as it is found, then restarts.</span>
        </div>
        <Switch
          checked={settings.install_updates}
          onchange={(on) => store.patchSettings({ install_updates: on })}
        />
      </div>
      <div class="field">
        <div class="field-text">
          <span class="label">
            {#if store.update}
              Greenhouse {store.update.version} is available
            {:else}
              Version {store.version}
            {/if}
          </span>
          <span class="hint">{updateStatus}</span>
        </div>
        {#if store.update}
          <button
            class="btn"
            disabled={store.updateProgress !== null}
            onclick={() => store.installUpdate()}
          >
            {store.updateProgress === null ? 'Install' : `${Math.round(store.updateProgress * 100)}%`}
          </button>
        {:else}
          <button class="btn" onclick={() => store.checkForUpdate(true)}>Check now</button>
        {/if}
      </div>
    {:else}
      <div class="field">
        <div class="field-text">
          <span class="label">Version {store.version}</span>
          <span class="hint">Updates come from the app store Greenhouse was installed from.</span>
        </div>
      </div>
    {/if}
  </section>

  <section class="group">
    <h2>Notifications</h2>
    <div class="field">
      <div class="field-text">
        <span class="label">Tell me when a download finishes</span>
        <span class="hint">Uses your desktop's notifications.</span>
      </div>
      <Switch
        checked={settings.notify_on_done}
        onchange={(on) => store.patchSettings({ notify_on_done: on })}
      />
    </div>
    <div class="field">
      <div class="field-text">
        <span class="label">Check they reach you</span>
        <span class="hint">Sends one now, so you can see where it appears.</span>
      </div>
      <button
        class="btn"
        onclick={() =>
          api
            .testNotification()
            .catch((e) => store.toast('Could not send a notification', 'bad', String(e)))}
      >
        Send a test
      </button>
    </div>
  </section>

  <section class="group">
    <h2>Appearance</h2>
    <div class="field">
      <div class="field-text"><span class="label">Theme</span></div>
      <div class="segments">
        {#each themes as t (t.key)}
          <button
            class:on={settings.theme === t.key}
            onclick={() => store.patchSettings({ theme: t.key })}
          >
            {t.label}
          </button>
        {/each}
      </div>
    </div>
    <div class="field">
      <div class="field-text">
        <span class="label">Accent</span>
        <span class="hint">
          Download and upload keep their own colours, whichever you pick.
        </span>
      </div>
      <div class="swatches">
        {#each accents as a (a.key)}
          <button
            class="swatch"
            class:on={settings.accent === a.key}
            style:--c={isLight ? a.light : a.swatch}
            style:--ci={isLight ? '#fff' : a.ink}
            title={a.label}
            aria-label={a.label}
            onclick={() => store.patchSettings({ accent: a.key })}
          >
            {#if settings.accent === a.key}<Icon name="check" size={15} stroke={2.6} />{/if}
          </button>
        {/each}
      </div>
    </div>
    <div class="field">
      <div class="field-text">
        <span class="label">Compact rows</span>
        <span class="hint">Fits more torrents on screen.</span>
      </div>
      <Switch checked={settings.compact} onchange={(on) => store.patchSettings({ compact: on })} />
    </div>
    <div class="field">
      <div class="field-text">
        <span class="label">Reduce motion</span>
        <span class="hint">Turns off transitions and the progress easing.</span>
      </div>
      <Switch
        checked={settings.reduce_motion}
        onchange={(on) => store.patchSettings({ reduce_motion: on })}
      />
    </div>
  </section>

  <section class="group">
    <h2>Removing</h2>
    <div class="field">
      <div class="field-text">
        <span class="label">Ask before removing a torrent</span>
        <span class="hint">Deleting files always asks, whatever this is set to.</span>
      </div>
      <Switch
        checked={settings.confirm_remove}
        onchange={(on) => store.patchSettings({ confirm_remove: on })}
      />
    </div>
  </section>

  <footer class="about">
    <span>Greenhouse {store.version}</span>
    <span class="dot">·</span>
    <span>
      {store.proxy.only ? 'not listening' : `listening on port ${store.session.listen_port ?? '—'}`}
    </span>
    <span class="dot">·</span>
    <span>running for {uptime(store.session.uptime_seconds)}</span>
  </footer>
</section>

<style>
  .view {
    flex: 1;
    min-width: 0;
    overflow-y: auto;
    padding: 24px 28px 40px;
    background: var(--ground);
  }

  h1 {
    margin: 0 0 20px;
    font-size: 18px;
    font-weight: 600;
    letter-spacing: -0.01em;
  }

  .group {
    max-width: 640px;
    margin-bottom: 22px;
    border: 1px solid var(--line-soft);
    border-radius: var(--r-lg);
    background: var(--surface);
    overflow: hidden;
  }

  h2 {
    margin: 0;
    padding: 11px 15px 9px;
    font-size: 11.5px;
    font-weight: 600;
    color: var(--ink-faint);
    border-bottom: 1px solid var(--line-soft);
  }

  .banner {
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 0;
    padding: 8px 15px;
    border-bottom: 1px solid var(--line-soft);
    background: var(--heat-wash);
    color: var(--heat);
    font-size: 11.5px;
  }

  .banner span { flex: 1; }

  .field {
    display: flex;
    align-items: center;
    gap: 20px;
    padding: 12px 15px;
    border-bottom: 1px solid var(--line-soft);
  }

  .field:last-child { border-bottom: 0; }

  .field.stack {
    flex-direction: column;
    align-items: stretch;
    gap: 7px;
  }

  /* Wrapping variant, for hints too long for one line. */
  .field.wrap .hint {
    white-space: normal;
    overflow: visible;
    line-height: 1.5;
  }

  .field-text {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .label { font-size: 12.5px; color: var(--ink); }

  .hint, .path {
    font-size: 11.5px;
    color: var(--ink-faint);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .path { color: var(--ink-dim); }

  .path.address {
    font-variant-numeric: tabular-nums;
    -webkit-user-select: text;
    user-select: text;
  }

  .hint.good { color: var(--ink-dim); }
  .hint.bad { color: var(--alarm); }

  .pair { display: flex; gap: 6px; }

  .btn {
    flex: none;
    height: 28px;
    padding: 0 12px;
    border: 1px solid var(--line);
    border-radius: var(--r-md);
    background: var(--raised);
    color: var(--ink-dim);
    font-size: 12px;
    white-space: nowrap;
  }

  .btn:hover { color: var(--ink); }

  .absent {
    flex: none;
    padding: 2px 9px;
    border-radius: 99px;
    background: var(--ground);
    color: var(--ink-faint);
    font-size: 11px;
  }

  .rate {
    flex: none;
    display: flex;
    align-items: center;
    gap: 7px;
    height: 28px;
    padding: 0 10px 0 4px;
    border: 1px solid var(--line);
    border-radius: var(--r-md);
    background: var(--ground);
  }

  .rate:focus-within { border-color: var(--accent); }

  .rate input {
    width: 92px;
    height: 100%;
    border: 0;
    background: transparent;
    text-align: right;
    font-size: 12.5px;
    font-variant-numeric: tabular-nums;
    -webkit-user-select: text;
    user-select: text;
  }

  .rate input:focus { outline: none; }
  .rate input::-webkit-outer-spin-button,
  .rate input::-webkit-inner-spin-button { appearance: none; margin: 0; }

  .unit { font-size: 11.5px; color: var(--ink-faint); }

  .times {
    flex: none;
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .times input {
    height: 28px;
    padding: 0 8px;
    border: 1px solid var(--line);
    border-radius: var(--r-md);
    background: var(--ground);
    color: var(--ink);
    font-size: 12.5px;
    font-variant-numeric: tabular-nums;
  }

  .times input:focus { outline: none; border-color: var(--accent); }

  .picker {
    flex: none;
    height: 28px;
    min-width: 132px;
    padding: 0 8px;
    border: 1px solid var(--line);
    border-radius: var(--r-md);
    background: var(--ground);
    color: var(--ink);
    font-size: 12.5px;
  }

  .picker:focus { outline: none; border-color: var(--accent); }

  .wide {
    width: 100%;
    height: 28px;
    padding: 0 10px;
    border: 1px solid var(--line);
    border-radius: var(--r-md);
    background: var(--ground);
    font-size: 12px;
    -webkit-user-select: text;
    user-select: text;
  }

  .wide:focus { outline: none; border-color: var(--accent); }

  .wide.short { flex: none; width: 160px; }

  .segments {
    display: flex;
    gap: 2px;
    padding: 2px;
    border-radius: var(--r-md);
    background: var(--ground);
  }

  .segments button {
    height: 24px;
    padding: 0 11px;
    border: 0;
    border-radius: var(--r-sm);
    background: transparent;
    color: var(--ink-faint);
    font-size: 12px;
  }

  .segments button.on {
    background: var(--raised);
    color: var(--ink);
  }

  .swatches { display: flex; gap: 6px; }

  .swatch {
    display: grid;
    place-items: center;
    width: 22px;
    height: 22px;
    padding: 0;
    line-height: 0;
    border-radius: 50%;
    border: 2px solid transparent;
    background: var(--c);
    color: var(--ci);
  }

  .swatch.on { border-color: var(--ink); }

  /* Optical centring for the tick. */
  .swatch :global(svg) { transform: translate(0.4px, -0.8px); }

  .about {
    display: flex;
    align-items: center;
    gap: 6px;
    max-width: 640px;
    font-size: 11px;
    color: var(--ink-faint);
  }

  .dot { opacity: 0.5; }
</style>
