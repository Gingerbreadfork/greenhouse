<script lang="ts">
  import { listen } from '@tauri-apps/api/event';
  import { open, save } from '@tauri-apps/plugin-dialog';
  import { revealItemInDir } from '@tauri-apps/plugin-opener';

  import TopBar from './lib/components/TopBar.svelte';
  import Sidebar from './lib/components/Sidebar.svelte';
  import TorrentList from './lib/components/TorrentList.svelte';
  import Inspector from './lib/components/Inspector.svelte';
  import TrackerPacks from './lib/components/TrackerPacks.svelte';
  import Labels from './lib/components/Labels.svelte';
  import Settings from './lib/components/Settings.svelte';
  import StatsView from './lib/components/StatsView.svelte';
  import AboutView from './lib/components/AboutView.svelte';
  import AddSheet from './lib/components/AddSheet.svelte';
  import Activity from './lib/components/Activity.svelte';
  import Feeds from './lib/components/Feeds.svelte';
  import BulkTrackers from './lib/components/BulkTrackers.svelte';
  import ReplaceTrackers from './lib/components/ReplaceTrackers.svelte';
  import RemoveDialog from './lib/components/RemoveDialog.svelte';
  import Shortcuts from './lib/components/Shortcuts.svelte';
  import ContextMenu, { type MenuItem } from './lib/components/ContextMenu.svelte';
  import Toasts from './lib/components/Toasts.svelte';
  import Icon from './lib/components/Icon.svelte';

  import { api } from './lib/api';
  import { canMove, store, toggleAction } from './lib/store.svelte';
  import type { RestoreToken, StagedInfo, TorrentRow } from './lib/types';

  let staged = $state<StagedInfo | null>(null);
  let staging = $state(false);
  let removing = $state<{ torrents: TorrentRow[]; withFiles: boolean } | null>(null);
  let bulkTrackers = $state<TorrentRow[] | null>(null);
  let replacing = $state<TorrentRow[] | null>(null);
  let shortcuts = $state(false);
  let dropping = $state(false);
  let inspectorTab = $state('overview');
  let menu = $state<{ x: number; y: number; items: (MenuItem | 'separator')[] } | null>(null);

  const ready = store.init();
  ready.catch((e) => store.toast('Greenhouse could not start its engine', 'bad', String(e)));
  // Whatever Greenhouse was launched with, such as a magnet link that was clicked.
  ready
    .then(() => api.takeLaunchArguments())
    .then(openAll)
    .catch(() => {});

  /** Opens magnet links and .torrent paths handed over from outside the window. */
  function openAll(args: string[]) {
    for (const arg of args) {
      enqueue(arg.toLowerCase().endsWith('.torrent') ? 'file' : 'text', arg);
    }
  }

  /** Sources waiting for the add sheet, which shows one at a time. */
  const waiting: { kind: 'text' | 'file'; value: string }[] = [];

  function enqueue(kind: 'text' | 'file', value: string) {
    waiting.push({ kind, value });
    void next();
  }

  async function next() {
    while (!staging && !staged && waiting.length > 0) {
      const { kind, value } = waiting.shift()!;
      await stage(kind, value);
    }
  }

  function closeSheet() {
    staged = null;
    void next();
  }

  async function stage(kind: 'text' | 'file', value: string) {
    staging = true;
    try {
      // The sheet reads the settings, which arrive with the engine.
      await ready;
      const info = await api.stageSource(kind, value);
      if (store.settings?.auto_add && !allSkipped(info)) {
        await addWithDefaults(info);
        return;
      }
      staged = info;
    } catch (e) {
      store.toast('That could not be opened', 'bad', String(e));
    } finally {
      staging = false;
    }
  }

  /** Every file is a type skipped by default, so the choice is left to the sheet. */
  function allSkipped(info: StagedInfo) {
    return info.files.length > 0 && info.files.every((f) => info.skipped.includes(f.index));
  }

  /** Adds a staged source with the saved defaults, for when the sheet is skipped. */
  async function addWithDefaults(info: StagedInfo) {
    const settings = store.settings!;
    try {
      // No folder and no label leaves both to the engine, which goes by the
      // trackers the torrent came with.
      const result = await api.commitStaged({
        token: info.token,
        download_dir: '',
        start_paused: settings.start_paused,
        use_auto_packs: settings.auto_apply_trackers,
        pack_ids: [],
        extra_trackers: [],
        selected_files:
          info.files.length > 1
            ? info.files.filter((f) => !info.skipped.includes(f.index)).map((f) => f.index)
            : null,
        label: null
      });
      store.announceAdd(result);
    } catch (e) {
      api.discardStaged(info.token).catch(() => {});
      store.toast(`Could not add ${info.name ?? 'that torrent'}`, 'bad', String(e));
    }
  }

  async function pickFiles() {
    const picked = await open({
      multiple: true,
      title: 'Choose torrent files',
      filters: [{ name: 'Torrent files', extensions: ['torrent'] }]
    });
    const list = Array.isArray(picked) ? picked : picked ? [picked] : [];
    for (const path of list) enqueue('file', path);
  }

  /** Asks first when the settings say to, and always before deleting files. */
  function askRemove(torrents: TorrentRow[], withFiles: boolean) {
    if (withFiles || store.settings?.confirm_remove) removing = { torrents, withFiles };
    else void remove(torrents, false);
  }

  async function act(id: number, action: 'pause' | 'start' | 'remove' | 'delete' | 'reveal') {
    const torrent = store.torrents.find((t) => t.id === id);
    if (!torrent) return;
    if (torrent.state === 'moving') {
      store.toast('Its files are still being moved', 'info');
      return;
    }

    if (action === 'reveal') {
      api.openFolder(id).catch((e) => store.toast('Could not open that folder', 'bad', String(e)));
      return;
    }

    if (action === 'remove' || action === 'delete') {
      askRemove([torrent], action === 'delete');
      return;
    }

    try {
      await api.torrentAction(id, action);
      await store.refresh();
    } catch (e) {
      store.toast(`Could not ${action} this torrent`, 'bad', String(e));
    }
  }

  async function bulk(action: 'pause' | 'start' | 'remove' | 'delete') {
    const chosen = store.selectedTorrents;
    if (chosen.length === 0) return;

    if (action === 'remove' || action === 'delete') {
      askRemove(chosen, action === 'delete');
      return;
    }

    // Only the ones not already there, and none whose files are being moved.
    const pausing = action === 'pause';
    const targets = chosen.filter((t) => t.state !== 'moving' && t.stopped !== pausing);
    const done = pausing ? 'paused' : 'resumed';
    if (targets.length === 0) {
      store.toast(pausing ? 'Nothing to pause' : 'Nothing to resume', 'info');
      return;
    }

    const results = await Promise.allSettled(
      targets.map((t) => api.torrentAction(t.id, action))
    );
    const failed = results.filter((r) => r.status === 'rejected').length;
    await store.refresh();
    if (failed > 0) {
      store.toast(`${failed} of ${targets.length} could not be ${done}`, 'bad');
    } else {
      store.toast(`${plural(targets.length)} ${done}`, 'good');
    }
  }

  function plural(count: number) {
    return count === 1 ? '1 torrent' : `${count} torrents`;
  }

  async function remove(torrents: TorrentRow[], deleteFiles: boolean) {
    removing = null;
    const many = torrents.length > 1;

    if (deleteFiles) {
      const results = await Promise.allSettled(
        torrents.map((t) => api.torrentAction(t.id, 'delete'))
      );
      const failed = results.filter((r) => r.status === 'rejected').length;
      store.clearSelection();
      await store.refresh();
      store.toast(
        failed > 0
          ? `${failed} could not be deleted`
          : many
            ? `${torrents.length} torrents and their files deleted`
            : 'Torrent and files deleted',
        failed > 0 ? 'bad' : 'good'
      );
      return;
    }

    // Removing without deleting is reversible, so offer it back.
    const tokens: RestoreToken[] = [];
    for (const t of torrents) {
      try {
        tokens.push(await api.forgetTorrent(t.id));
      } catch (e) {
        store.toast(`Could not remove ${t.name}`, 'bad', String(e));
      }
    }
    store.clearSelection();
    await store.refresh();
    if (tokens.length === 0) return;

    store.toast(
      many ? `${tokens.length} torrents removed` : 'Torrent removed',
      'good',
      'The files were left where they are.',
      {
        label: 'Undo',
        run: async () => {
          try {
            for (const token of tokens) await api.restoreTorrent(token);
            await store.refresh();
            store.toast(many ? 'Torrents restored' : 'Torrent restored', 'good');
          } catch (e) {
            store.toast('Could not put it back', 'bad', String(e));
          }
        }
      }
    );
  }

  function openTrackers(id: number) {
    store.selectOnly(id);
    inspectorTab = 'trackers';
  }

  async function copyMagnet(id: number) {
    try {
      const link = await api.magnetLink(id);
      await navigator.clipboard.writeText(link);
      store.toast('Magnet link copied', 'good');
    } catch (e) {
      store.toast('Could not copy the magnet link', 'bad', String(e));
    }
  }

  /** A toast button that shows files just saved in the file manager. */
  function showSaved(paths: string[]) {
    return {
      label: 'Show in folder',
      run: () => {
        revealItemInDir(paths).catch((e) =>
          store.toast('Could not open that folder', 'bad', String(e))
        );
      }
    };
  }

  async function saveTorrentFile(torrent: TorrentRow) {
    if (torrent.state === 'moving') {
      store.toast('Its files are still being moved', 'info');
      return;
    }
    try {
      const path = await save({
        title: 'Save torrent file',
        defaultPath: await api.torrentFileName(torrent.id),
        filters: [{ name: 'Torrent files', extensions: ['torrent'] }]
      });
      if (!path) return;
      const written = await api.saveTorrentFile(torrent.id, path);
      store.toast('Torrent file saved', 'good', written, showSaved([written]));
    } catch (e) {
      store.toast('Could not save the torrent file', 'bad', String(e));
    }
  }

  /** Saves one .torrent file for each torrent into a folder you pick. */
  async function saveTorrentFiles(torrents: TorrentRow[]) {
    const folder = await open({
      directory: true,
      multiple: false,
      title: `Choose where to save ${torrents.length} torrent files`
    });
    if (typeof folder !== 'string') return;
    try {
      const { saved, failed, error } = await api.saveTorrentFiles(
        torrents.map((t) => t.id),
        folder
      );
      const show = saved.length > 0 ? showSaved(saved) : undefined;
      if (failed > 0) {
        store.toast(
          `${failed} of ${torrents.length} torrent files could not be saved`,
          'bad',
          error ?? undefined,
          show
        );
      } else {
        store.toast(`${saved.length} torrent files saved`, 'good', folder, show);
      }
    } catch (e) {
      store.toast('Could not save the torrent files', 'bad', String(e));
    }
  }

  /** Asks for a folder and moves the files of each torrent into it. */
  async function moveFiles(torrents: TorrentRow[]) {
    const folder = await open({
      directory: true,
      multiple: false,
      title:
        torrents.length === 1
          ? `Choose where to move ${torrents[0].name}`
          : `Choose where to move ${torrents.length} torrents`
    });
    if (typeof folder !== 'string') return;
    await store.moveTo(torrents, folder);
  }

  function openMenu(event: MouseEvent, id: number) {
    event.preventDefault();
    if (!store.isSelected(id)) store.selectOnly(id);
    const chosen = store.selectedTorrents;
    if (chosen.length === 0) return;
    const many = chosen.length > 1;
    const subject = many ? `${chosen.length} torrents` : null;
    const first = chosen[0];
    const space = toggleAction(chosen);

    // One torrent offers what Space does. A mixed selection offers both, each
    // counting the torrents it would change.
    const free = chosen.filter((t) => t.state !== 'moving');
    const running = many ? free.filter((t) => !t.stopped).length : Number(space === 'pause');
    const stopped = many ? free.length - running : Number(space === 'start');
    const toggles: MenuItem[] = [];
    if (running > 0) {
      toggles.push({
        label: many ? `Pause ${plural(running)}` : 'Pause',
        icon: 'pause',
        hint: space === 'pause' ? 'Space' : undefined,
        run: () => (many ? bulk('pause') : act(first.id, 'pause'))
      });
    }
    if (stopped > 0) {
      toggles.push({
        label: many ? `Resume ${plural(stopped)}` : 'Resume',
        icon: 'play',
        hint: space === 'start' ? 'Space' : undefined,
        run: () => (many ? bulk('start') : act(first.id, 'start'))
      });
    }

    // One still waiting for its details has no files yet.
    const movable = chosen.filter(canMove);
    // One whose files are moving is out of the engine until they have.
    const editable = chosen.filter((t) => t.tracker_count > 0 && t.state !== 'moving');

    const carried = (id: string | null) =>
      chosen.every((t) => (store.labelOf(t)?.id ?? null) === id);
    const labels: (MenuItem | 'separator')[] = [
      { label: 'No label', checked: carried(null), run: () => store.setLabel(chosen, null) },
      ...store.labels.map((l) => ({
        label: l.name,
        checked: carried(l.id),
        run: () => store.setLabel(chosen, l.id)
      })),
      'separator',
      {
        label: store.labels.length > 0 ? 'Manage labels…' : 'Make a label…',
        icon: 'sliders',
        run: () => (store.view = 'labels')
      }
    ];

    menu = {
      x: event.clientX,
      y: event.clientY,
      items: [
        ...(toggles.length > 0 ? [...toggles, 'separator' as const] : []),
        {
          label: subject ? `Add trackers to ${subject}…` : 'Add trackers…',
          icon: 'link',
          run: () => (many ? (bulkTrackers = chosen) : openTrackers(first.id))
        },
        {
          label: subject ? `Replace a tracker in ${subject}…` : 'Replace a tracker…',
          icon: 'swap',
          disabled: editable.length === 0,
          run: () => (replacing = editable)
        },
        { label: subject ? `Label ${subject}` : 'Label', icon: 'tag', items: labels },
        {
          label: 'Copy magnet link',
          icon: 'magnet',
          disabled: many,
          run: () => copyMagnet(first.id)
        },
        {
          label: many ? `Save ${chosen.length} torrent files…` : 'Save torrent file…',
          icon: 'file',
          disabled: chosen.every((t) => !t.has_metadata),
          run: () => (many ? saveTorrentFiles(chosen) : saveTorrentFile(first))
        },
        {
          label: 'Open folder',
          icon: 'folder',
          disabled: many,
          run: () => act(first.id, 'reveal')
        },
        {
          label: subject ? `Move ${subject} to…` : 'Move to…',
          icon: 'move',
          disabled: movable.length === 0,
          run: () => moveFiles(movable)
        },
        'separator',
        {
          label: subject ? `Remove ${subject}…` : 'Remove…',
          icon: 'trash',
          danger: true,
          hint: 'Del',
          run: () => (many ? bulk('remove') : act(first.id, 'remove'))
        },
        {
          label: subject ? `Delete ${subject} and their files…` : 'Delete with files…',
          icon: 'trash',
          danger: true,
          hint: 'Shift Del',
          run: () => (many ? bulk('delete') : act(first.id, 'delete'))
        }
      ]
    };
  }

  // Dropping .torrent files anywhere in the window opens the add sheet.
  $effect(() => {
    const unlisten = [
      listen<{ paths: string[] }>('tauri://drag-drop', (e) => {
        dropping = false;
        const files = (e.payload.paths ?? []).filter((p) => p.toLowerCase().endsWith('.torrent'));
        if (files.length === 0) {
          store.toast('Only .torrent files can be dropped here', 'info');
          return;
        }
        for (const path of files) enqueue('file', path);
      }),
      listen('tauri://drag-enter', () => (dropping = true)),
      listen('tauri://drag-leave', () => (dropping = false)),
      listen<string[]>('greenhouse://open', (e) => openAll(e.payload))
    ];
    return () => {
      for (const p of unlisten) p.then((fn) => fn()).catch(() => {});
    };
  });

  const modalOpen = $derived(
    staged !== null ||
      removing !== null ||
      bulkTrackers !== null ||
      replacing !== null ||
      shortcuts
  );

  function onKey(event: KeyboardEvent) {
    const target = event.target as HTMLElement | null;
    const typing =
      target?.tagName === 'INPUT' ||
      target?.tagName === 'TEXTAREA' ||
      target?.isContentEditable === true;

    if (event.key === 'Escape' && !typing && !modalOpen && !menu && !event.defaultPrevented) {
      if (store.inspectorOpen) store.closeInspector();
      else store.clearSelection();
      return;
    }
    if (typing || modalOpen) return;

    if (event.key === 'q' && (event.ctrlKey || event.metaKey)) {
      event.preventDefault();
      api.quit();
    }
    if (event.key === 'o' && (event.ctrlKey || event.metaKey)) {
      event.preventDefault();
      pickFiles();
    }
    if (event.key === 'l' && (event.ctrlKey || event.metaKey)) {
      event.preventDefault();
      void store.setSlowLimits(!store.limits.slow, true);
    }
    if (event.key === '?' || (event.key === '/' && event.shiftKey)) {
      event.preventDefault();
      shortcuts = true;
    }
  }
</script>

<svelte:window onkeydown={onKey} />

<div class="app">
  <TopBar onadd={(text) => enqueue('text', text)} onpick={pickFiles} />

  <div class="body">
    <Sidebar onshortcuts={() => (shortcuts = true)} />

    {#if store.view === 'torrents'}
      <TorrentList
        onaction={act}
        ontrackers={openTrackers}
        onbulktrackers={() => (bulkTrackers = store.selectedTorrents)}
        onbulk={bulk}
        oncontext={openMenu}
        onpick={pickFiles}
      />
      {#if store.inspectorOpen && store.selected}
        {#key store.selected.info_hash}
          <Inspector torrent={store.selected} bind:tab={inspectorTab} />
        {/key}
      {/if}
    {:else if store.view === 'trackers'}
      {#if store.settings}<TrackerPacks />{/if}
    {:else if store.view === 'labels'}
      {#if store.settings}<Labels />{/if}
    {:else if store.view === 'feeds'}
      {#if store.settings}<Feeds />{/if}
    {:else if store.view === 'activity'}
      <Activity />
    {:else if store.view === 'stats'}
      <StatsView />
    {:else if store.view === 'settings'}
      {#if store.settings}<Settings />{/if}
    {:else if store.view === 'about'}
      <AboutView />
    {/if}
  </div>
</div>

{#if menu}
  <ContextMenu x={menu.x} y={menu.y} items={menu.items} onclose={() => (menu = null)} />
{/if}

{#if staged}
  {#key staged.token}
    <AddSheet
      {staged}
      onclose={closeSheet}
      ondone={(result) => {
        closeSheet();
        store.announceAdd(result);
      }}
    />
  {/key}
{/if}

{#if bulkTrackers}
  <BulkTrackers
    torrents={bulkTrackers}
    onclose={() => {
      bulkTrackers = null;
      store.refresh();
    }}
  />
{/if}

{#if replacing}
  <ReplaceTrackers
    torrents={replacing}
    onclose={() => {
      replacing = null;
      store.refresh();
    }}
  />
{/if}

{#if removing}
  <RemoveDialog
    torrents={removing.torrents}
    withFiles={removing.withFiles}
    onclose={() => (removing = null)}
    onconfirm={(deleteFiles) => remove(removing!.torrents, deleteFiles)}
  />
{/if}

{#if shortcuts}
  <Shortcuts onclose={() => (shortcuts = false)} />
{/if}

{#if dropping}
  <div class="drop">
    <div class="drop-card">
      <Icon name="inbox" size={26} stroke={1.4} />
      <p>Drop .torrent files to add them</p>
    </div>
  </div>
{/if}

{#if staging}
  <div class="working">Reading torrent…</div>
{/if}

<div
  class="toast-anchor"
  style:--rail={store.view === 'torrents' && store.inspectorOpen && store.selected
    ? 'var(--inspector-w)'
    : '0px'}
>
  <Toasts />
</div>

<style>
  .app {
    height: 100%;
    display: flex;
    flex-direction: column;
    background: var(--ground);
    border-radius: var(--window-radius);
    overflow: hidden;
  }

  .body {
    flex: 1;
    min-height: 0;
    display: flex;
  }

  .drop {
    position: fixed;
    inset: 0;
    z-index: 250;
    display: grid;
    place-items: center;
    padding: 20px;
    background: color-mix(in srgb, var(--ground-sunk) 82%, transparent);
    will-change: transform;
  }

  .drop-card {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 12px;
    padding: 36px 52px;
    border: 2px dashed var(--accent);
    border-radius: var(--r-lg);
    color: var(--accent);
    background: var(--surface);
  }

  .drop-card p {
    margin: 0;
    font-size: 13px;
    color: var(--ink);
  }

  .toast-anchor { display: contents; }

  .working {
    position: fixed;
    left: 50%;
    bottom: 22px;
    transform: translateX(-50%);
    z-index: 260;
    padding: 7px 14px;
    border-radius: 99px;
    background: var(--raised);
    box-shadow: var(--shadow-pop);
    font-size: 12px;
    color: var(--ink-dim);
    will-change: transform;
  }
</style>
