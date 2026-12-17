import { beforeAll, describe, expect, it, vi } from 'vitest';
import pkg from '../../package.json';
import { api } from './api';
import { NO_LABEL } from './labels';
import { store, toggleAction } from './store.svelte';
import { listeners } from '../../preview/mocks/core';
import { restarts } from '../../preview/mocks/process';
import { installed, offer } from '../../preview/mocks/updater';

beforeAll(() => store.init());

describe('store', () => {
  it('takes the app facts from the bootstrap payload', () => {
    expect(store.ready).toBe(true);
    expect(store.platform).toBe('linux');
    expect(store.version).toBe(pkg.version);
    expect(store.homeDir).toBe('/home/you');
    expect(store.settings?.download_dir).toBe('/home/you/Downloads');
    expect(store.torrents.length).toBeGreaterThan(0);
  });

  it('counts a download waiting for disk space as needing attention', () => {
    const waiting = store.torrents.filter((t) => t.waiting_for_space);
    const failed = store.torrents.filter((t) => t.state === 'error');
    expect(waiting.length).toBe(1);
    expect(store.counts.issues).toBe(failed.length + 1);

    store.filter = 'issues';
    expect(store.visible).toContain(waiting[0]);
    store.filter = 'all';
  });

  it('keeps a selection on a torrent the engine gives a new id', () => {
    const tick = (torrents: typeof store.torrents) =>
      listeners.get('greenhouse://tick')?.({
        payload: { torrents, pending: [], session: store.session }
      });
    const before = store.torrents;
    const [first, second] = before;
    store.selectOnly(first.id);
    store.toggleSelect(second.id);

    const renamed = before.map((t) => (t.id === second.id ? { ...t, id: 500 } : t));
    tick(renamed);
    expect(store.selection).toEqual([first.id, 500]);
    expect(store.cursor).toBe(500);
    expect(store.inspectorOpen).toBe(true);

    // A snapshot taken before the change can still arrive late.
    tick(before);
    expect(store.cursor).toBe(second.id);
    tick(renamed);
    expect(store.cursor).toBe(500);

    tick(renamed.filter((t) => t.id !== 500));
    expect(store.selection).toEqual([first.id]);
    expect(store.cursor).toBe(first.id);

    tick(before);
    store.clearSelection();
  });

  it('drops selected torrents a new filter or search hides', () => {
    const seed = store.torrents.find((t) => t.state === 'seeding')!;
    const download = store.torrents.find((t) => t.state === 'downloading')!;
    store.selectOnly(download.id);
    store.toggleSelect(seed.id);

    store.filter = 'seeding';
    expect(store.selection).toEqual([seed.id]);
    expect(store.cursor).toBe(seed.id);
    expect(store.selectedTorrents).toEqual([seed]);

    store.query = 'no torrent is called this';
    expect(store.selection).toEqual([]);
    expect(store.cursor).toBeNull();
    expect(store.inspectorOpen).toBe(false);
    expect(store.cursorShown).toBe(false);

    store.query = '';
    store.filter = 'all';
  });

  it('files a queued torrent with the ones waiting for the same slot', () => {
    const queued = store.torrents.find((t) => t.queued)!;
    expect(queued.finished).toBe(false);

    store.filter = 'downloading';
    expect(store.visible).toContain(queued);
    store.filter = 'paused';
    expect(store.visible).not.toContain(queued);
    store.filter = 'issues';
    expect(store.visible).not.toContain(queued);
    store.filter = 'all';
  });

  it('narrows the list by state, label, tracker and search together', () => {
    const linux = store.labels.find((l) => l.name === 'Linux ISOs')!;
    const names = () => store.visible.map((t) => t.name);

    store.labelFilter = linux.id;
    expect(names()).toEqual([
      'ubuntu-24.04.1-desktop-amd64.iso',
      'debian-13.1.0-amd64-netinst.iso',
      'fedora-workstation-44-x86_64.iso'
    ]);

    store.filter = 'downloading';
    expect(names()).toEqual(['ubuntu-24.04.1-desktop-amd64.iso']);

    store.filter = 'all';
    store.trackerFilter = 'bttracker.debian.org';
    expect(names()).toEqual(['debian-13.1.0-amd64-netinst.iso']);

    store.trackerFilter = 'tracker.opentrackr.org';
    store.query = 'FEDORA';
    expect(names()).toEqual(['fedora-workstation-44-x86_64.iso']);

    store.labelFilter = NO_LABEL;
    expect(names()).toEqual([]);
    store.query = '';
    expect(store.visible.length).toBe(store.labelCounts.get(NO_LABEL));
    expect(store.visible.every((t) => t.label === null)).toBe(true);

    store.clearFilters();
    expect(store.visible.length).toBe(store.torrents.length);
  });

  it('drops selected torrents a label or tracker filter hides', () => {
    const films = store.labels.find((l) => l.name === 'Open films')!;
    const film = store.torrents.find((t) => t.label === films.id)!;
    const other = store.torrents.find((t) => t.label === null)!;
    store.selectOnly(other.id);
    store.toggleSelect(film.id);

    store.labelFilter = films.id;
    expect(store.selection).toEqual([film.id]);
    store.trackerFilter = 'bt1.archive.org';
    expect(store.selection).toEqual([]);
    store.clearFilters();
  });

  it('counts the torrents under each label and the ones with none', () => {
    const count = (name: string) =>
      store.labelCounts.get(store.labels.find((l) => l.name === name)!.id);
    expect(count('Linux ISOs')).toBe(3);
    expect(count('Open films')).toBe(3);
    expect(count('Archive')).toBe(2);
    expect(store.labelCounts.get(NO_LABEL)).toBe(4);
  });

  it('lists the trackers torrents came with ahead of the ones from packs', () => {
    const hosts = store.trackerHosts;
    expect(hosts[0]).toEqual({ host: 'tracker.blender.example', count: 3, fromPack: false });
    const firstFromPack = hosts.findIndex((h) => h.fromPack);
    expect(firstFromPack).toBeGreaterThan(0);
    expect(hosts.slice(firstFromPack).every((h) => h.fromPack)).toBe(true);
    expect(new Set(hosts.map((h) => h.host)).size).toBe(hosts.length);

    // A host being filtered by stays listed once no torrent is on it.
    store.trackerFilter = 'gone.example';
    expect(store.trackerHosts).toContainEqual({ host: 'gone.example', count: 0, fromPack: false });
    store.trackerFilter = null;
  });

  it('sorts by label, with torrents that have none last either way', () => {
    store.sortKey = 'label';
    for (const dir of ['asc', 'desc'] as const) {
      store.sortDir = dir;
      const labels = store.visible.map((t) => store.labelOf(t)?.name ?? null);
      const named = labels.filter((name) => name !== null);
      expect(labels.slice(named.length).every((name) => name === null)).toBe(true);
      expect(named[0]).toBe(dir === 'asc' ? 'Archive' : 'Open films');
    }
    store.sortKey = 'added';
    store.sortDir = 'asc';
  });

  it('gives torrents a label and takes it away again', async () => {
    const films = store.labels.find((l) => l.name === 'Open films')!;
    const hashes = store.torrents.filter((t) => t.label === null).slice(0, 2).map((t) => t.info_hash);
    const chosen = () => store.torrents.filter((t) => hashes.includes(t.info_hash));
    const send = vi.spyOn(api, 'setLabel');

    expect(await store.setLabel(chosen(), films.id)).toBe(true);
    expect(send).toHaveBeenLastCalledWith(hashes, films.id);
    expect(chosen().every((t) => t.label === films.id)).toBe(true);
    expect(store.labelCounts.get(films.id)).toBe(5);
    expect(store.toasts.at(-1)?.text).toBe('2 torrents labelled Open films');
    expect(store.toasts.at(-1)?.detail).toBe('Their files stay where they are.');

    // Nothing is sent for torrents that carry the label already.
    send.mockClear();
    await store.setLabel(chosen(), films.id);
    expect(send).not.toHaveBeenCalled();

    await store.setLabel(chosen(), null);
    expect(chosen().every((t) => t.label === null)).toBe(true);
    expect(store.toasts.at(-1)?.text).toBe('Label removed from 2 torrents');

    send.mockRejectedValueOnce('That label no longer exists.');
    expect(await store.setLabel(chosen(), films.id)).toBe(false);
    expect(store.toasts.at(-1)?.text).toBe('Could not change the label');
    send.mockRestore();
  });

  it('stops filtering by a label that is deleted, and frees its torrents', async () => {
    const before = store.labels;
    const archive = before.find((l) => l.name === 'Archive')!;
    store.labelFilter = archive.id;
    expect(store.visible.length).toBe(2);

    await store.patchSettings({ labels: before.filter((l) => l.id !== archive.id) });
    expect(store.labelFilter).toBeNull();
    // Rows that still name the deleted label count as having none.
    expect(store.labelCounts.get(NO_LABEL)).toBe(6);
    expect(store.torrents.every((t) => store.labelOf(t)?.id !== archive.id)).toBe(true);
    await store.refresh();
    expect(store.torrents.every((t) => t.label !== archive.id)).toBe(true);

    await store.patchSettings({ labels: before });
    store.clearFilters();
  });

  it('pauses a selection while any of it runs, and resumes it otherwise', () => {
    const running = store.torrents.find((t) => !t.stopped && t.state === 'downloading')!;
    const paused = store.torrents.find((t) => t.stopped && t.state === 'paused')!;
    expect(toggleAction([paused, running])).toBe('pause');
    expect(toggleAction([paused])).toBe('start');
    expect(toggleAction([{ ...running, state: 'moving' }])).toBe('start');
  });

  it('applies a settings patch and the chrome that goes with it', async () => {
    await store.patchSettings({ accent: 'brass', compact: true });
    expect(store.settings?.accent).toBe('brass');
    expect(document.documentElement.dataset.accent).toBe('brass');
    expect(document.documentElement.dataset.density).toBe('compact');
  });

  it('keeps both of two settings changed in quick succession', async () => {
    const first = store.patchSettings({ compact: false });
    const second = store.patchSettings({ accent: 'glass' });
    await Promise.all([first, second]);
    expect(store.settings?.compact).toBe(false);
    expect(store.settings?.accent).toBe('glass');
  });

  it('undoes and reports a setting that could not be saved', async () => {
    const save = vi.spyOn(api, 'saveSettings').mockRejectedValueOnce('the disk is full');
    const saved = await store.patchSettings({ accent: 'brass' });
    save.mockRestore();

    expect(saved).toBe(false);
    expect(store.settings?.accent).toBe('glass');
    expect(store.toasts.at(-1)?.text).toBe('Could not save that setting');
    expect(store.toasts.at(-1)?.detail).toBe('the disk is full');
  });
});

describe('updates', () => {
  it('offers a newer release and installs it on request', async () => {
    offer('9.9.9');
    await store.checkForUpdate();
    expect(store.update?.version).toBe('9.9.9');
    expect(store.toasts.at(-1)?.text).toBe('Greenhouse 9.9.9 is available');

    await store.installUpdate();
    expect(installed).toEqual(['9.9.9']);
    expect(restarts.count).toBe(1);
  });

  it('installs on its own when asked to', async () => {
    await store.patchSettings({ install_updates: true });
    offer('9.9.10');
    await store.checkForUpdate();
    expect(installed).toEqual(['9.9.9', '9.9.10']);
    expect(restarts.count).toBe(2);
  });

  it('says so when a check by hand finds nothing', async () => {
    offer(null);
    await store.checkForUpdate(true);
    expect(store.update).toBeNull();
    expect(store.toasts.at(-1)?.text).toBe('Greenhouse is up to date');
  });
});
