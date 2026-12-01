import { beforeAll, describe, expect, it, vi } from 'vitest';
import pkg from '../../package.json';
import { api } from './api';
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
