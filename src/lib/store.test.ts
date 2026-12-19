import { beforeAll, describe, expect, it, vi } from 'vitest';
import pkg from '../../package.json';
import { api } from './api';
import { NO_LABEL } from './labels';
import { store, toggleAction } from './store.svelte';
import { listeners, MOVE_TAKES, packaged } from '../../preview/mocks/core';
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

  it('takes the settings a remote client changed, so the next save keeps them', async () => {
    const before = store.settings!;
    const label = {
      id: 'label-remote',
      name: 'tv-sonarr',
      download_dir: '',
      seed_ratio_limit: null,
      seed_time_limit_minutes: null,
      tracker_hosts: []
    };
    listeners.get('greenhouse://settings')?.({
      payload: { ...before, labels: [...before.labels, label] }
    });
    expect(store.settings?.labels.at(-1)?.name).toBe('tv-sonarr');

    await store.patchSettings({ compact: !before.compact });
    expect(store.settings?.labels.at(-1)?.name).toBe('tv-sonarr');
    await store.patchSettings({ compact: before.compact, labels: before.labels });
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
    store.trackerFilter = null;
    expect(store.visible.length).toBe(store.labelCounts.get(NO_LABEL));
    expect(store.visible.every((t) => t.label === null)).toBe(true);

    store.clearFilters();
    expect(store.visible.length).toBe(store.torrents.length);
  });

  it('finds the torrents with tracker problems, alongside the other filters', () => {
    const troubled = store.torrents.filter((t) => t.tracker_problem);
    expect(troubled.map((t) => t.tracker_problem!.kind)).toEqual(['unregistered', 'unreachable']);
    expect(store.troubleCount).toBe(2);

    store.troubleFilter = true;
    expect(store.visible).toEqual(troubled);
    store.filter = 'seeding';
    expect(store.visible.map((t) => t.name)).toEqual([troubled[0].name]);
    store.filter = 'all';
    store.trackerFilter = 'tracker.oldreel.example';
    expect(store.visible.map((t) => t.name)).toEqual([troubled[1].name]);
    store.query = 'no torrent is called this';
    expect(store.visible).toEqual([]);
    store.query = '';

    // A selected torrent the filter hides is no longer acted on.
    store.trackerFilter = null;
    store.troubleFilter = false;
    const healthy = store.torrents.find((t) => !t.tracker_problem)!;
    store.selectOnly(healthy.id);
    store.toggleSelect(troubled[0].id);
    store.troubleFilter = true;
    expect(store.selection).toEqual([troubled[0].id]);

    store.clearFilters();
    expect(store.troubleFilter).toBe(false);
    expect(store.visible.length).toBe(store.torrents.length);
    store.clearSelection();
  });

  it('counts a torrent as troubled only while its row says so', () => {
    const tick = (torrents: typeof store.torrents) =>
      listeners.get('greenhouse://tick')?.({
        payload: { torrents, pending: [], session: store.session }
      });
    const before = store.torrents;
    tick(before.map((t) => ({ ...t, tracker_problem: null })));
    expect(store.troubleCount).toBe(0);
    tick(before);
    expect(store.troubleCount).toBe(2);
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
    expect(store.labelCounts.get(NO_LABEL)).toBe(6);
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
    // One of the two is a link still waiting for its details, with no files yet.
    expect(store.toasts.at(-1)?.detail).toBe('1 of them has files elsewhere.');
    expect(store.toasts.at(-1)?.action?.label).toBe('Move files there');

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
    expect(store.labelCounts.get(NO_LABEL)).toBe(8);
    expect(store.torrents.every((t) => store.labelOf(t)?.id !== archive.id)).toBe(true);
    await store.refresh();
    expect(store.torrents.every((t) => t.label !== archive.id)).toBe(true);

    await store.patchSettings({ labels: before });
    store.clearFilters();
  });

  it('offers to move files into the folder of a label, and moves nothing unasked', async () => {
    vi.useFakeTimers();
    const films = store.labels.find((l) => l.name === 'Open films')!;
    const archive = store.labels.find((l) => l.name === 'Archive')!;
    const move = vi.spyOn(api, 'moveTorrents');
    const sintel = () => store.torrents.find((t) => t.name.startsWith('Sintel'))!;
    const before = sintel().state;

    // A label with no folder of its own has nowhere to offer.
    await store.setLabel([sintel()], archive.id);
    expect(store.toasts.at(-1)?.detail).toBeUndefined();
    expect(store.toasts.at(-1)?.action).toBeUndefined();

    await store.setLabel([sintel()], films.id);
    expect(store.toasts.at(-1)?.detail).toBe('Its files are still where they were.');
    expect(move).not.toHaveBeenCalled();
    expect(sintel().output_folder).toBe('/home/you/Downloads');

    store.toasts.at(-1)?.action?.run();
    await vi.waitFor(() => expect(sintel().state).toBe('moving'));
    expect(move).toHaveBeenLastCalledWith([sintel().id], films.download_dir);
    expect(sintel().output_folder).toBe(films.download_dir);
    expect(store.toasts.at(-1)?.text).toBe(`Moving ${sintel().name}`);

    // Already there, giving the label again offers nothing.
    vi.advanceTimersByTime(MOVE_TAKES);
    await store.setLabel([sintel()], null);
    await store.setLabel([sintel()], films.id);
    expect(sintel().state).toBe(before);
    expect(store.toasts.at(-1)?.action).toBeUndefined();

    await store.setLabel([sintel()], null);
    move.mockRestore();
    vi.useRealTimers();
  });

  it('says what became of each torrent a move was asked for', async () => {
    const move = vi.spyOn(api, 'moveTorrents');
    const [one, two] = store.torrents.filter((t) => t.state === 'paused');
    const waiting = store.torrents.find((t) => !t.has_metadata)!;
    const said = () => [store.toasts.at(-1)?.text, store.toasts.at(-1)?.detail];

    // One with no details yet has no files, and is not asked for.
    await store.moveTo([waiting, { ...one, state: 'moving' }], '/films');
    expect(move).not.toHaveBeenCalled();

    move.mockResolvedValueOnce({ moving: 1, later: 1, already: 0, refused: [] });
    await store.moveTo([one, two, waiting], '/films');
    expect(move).toHaveBeenLastCalledWith([one.id, two.id], '/films');
    expect(said()).toEqual(['Moving 1 torrent', 'to /films. 1 more follows when it finishes.']);

    move.mockResolvedValueOnce({ moving: 0, later: 2, already: 0, refused: [] });
    await store.moveTo([one, two], '/films');
    expect(said()).toEqual(['2 torrents will move when they finish', 'to /films']);

    move.mockResolvedValueOnce({ moving: 0, later: 0, already: 1, refused: [] });
    await store.moveTo([one], '/films');
    expect(said()).toEqual([`${one.name} is already there`, undefined]);

    const refused = [
      { name: one.name, reason: '/films/a.bin is already there.' },
      { name: two.name, reason: 'There is not enough room in /films: 2.0 GB needed, 1.0 GB free.' }
    ];
    move.mockResolvedValueOnce({ moving: 0, later: 0, already: 0, refused: [refused[0]] });
    await store.moveTo([one], '/films');
    expect(said()).toEqual([`Could not move ${one.name}`, '/films/a.bin is already there.']);
    expect(store.toasts.at(-1)?.tone).toBe('bad');

    move.mockResolvedValueOnce({ moving: 0, later: 0, already: 0, refused });
    await store.moveTo([one, two], '/films');
    expect(said()).toEqual([
      '2 torrents could not be moved',
      `${one.name}: /films/a.bin is already there.`
    ]);

    move.mockRejectedValueOnce('Choose a folder to move them to.');
    await store.moveTo([one], 'films');
    expect(said()).toEqual(['Could not move the files', 'Choose a folder to move them to.']);
    move.mockRestore();
  });

  it('pauses a selection while any of it runs, and resumes it otherwise', () => {
    const running = store.torrents.find((t) => !t.stopped && t.state === 'downloading')!;
    const paused = store.torrents.find((t) => t.stopped && t.state === 'paused')!;
    expect(toggleAction([paused, running])).toBe('pause');
    expect(toggleAction([paused])).toBe('start');
    expect(toggleAction([{ ...running, state: 'moving' }])).toBe('start');
  });

  it('leaves the cursor where a drag ended and the anchor where it began', () => {
    const [first, second, third] = store.visible;
    store.selectOnly(first.id);
    store.inspectorOpen = false;

    store.selection = [second.id, third.id];
    store.settleDrag(second.id, third.id);
    expect(store.cursor).toBe(third.id);
    expect(store.anchor).toBe(second.id);
    expect(store.inspectorOpen).toBe(false);

    // A drag that reached no row leaves both where they were.
    store.settleDrag(null, null);
    expect(store.cursor).toBe(third.id);

    store.inspectorOpen = true;
    store.selection = [];
    store.settleDrag(null, null);
    expect(store.cursor).toBeNull();
    expect(store.inspectorOpen).toBe(false);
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

describe('speed limits', () => {
  const tick = (limits: typeof store.limits) =>
    listeners.get('greenhouse://tick')?.({
      payload: { torrents: store.torrents, pending: [], session: store.session, limits }
    });

  it('knows which pair is in force from the start', () => {
    expect(store.limits).toEqual({ slow: false, download_kbps: 0, upload_kbps: 4096, next: null });
  });

  it('switches the slow limits by hand, and says so when asked to', async () => {
    const before = store.toasts.length;
    await store.setSlowLimits(true);
    expect(store.limits).toEqual({ slow: true, download_kbps: 1024, upload_kbps: 256, next: null });
    expect(store.toasts.length).toBe(before);

    await store.setSlowLimits(false, true);
    expect(store.limits.slow).toBe(false);
    expect(store.toasts.at(-1)).toMatchObject({
      text: 'Slow limits off',
      detail: 'No limit down, 4.0 MB/s up'
    });
    await store.setSlowLimits(true, true);
    expect(store.toasts.at(-1)).toMatchObject({
      text: 'Slow limits on',
      detail: '1.0 MB/s down, 256 KB/s up'
    });

    vi.spyOn(api, 'setSlowLimits').mockRejectedValueOnce('the engine is gone');
    await store.setSlowLimits(false);
    expect(store.limits.slow).toBe(true);
    expect(store.toasts.at(-1)?.text).toBe('Could not switch the speed limits');
    await store.setSlowLimits(false);
  });

  it('follows the pair in force as its numbers are edited', async () => {
    await store.setSlowLimits(true);
    await store.patchSettings({ slow_download_limit_kbps: 300, slow_upload_limit_kbps: 0 });
    expect(store.limits).toMatchObject({ slow: true, download_kbps: 300, upload_kbps: 0 });

    // The other pair is not in force, so nothing changes yet.
    await store.patchSettings({ upload_limit_kbps: 2048 });
    expect(store.limits).toMatchObject({ slow: true, download_kbps: 300, upload_kbps: 0 });
    await store.setSlowLimits(false);
    expect(store.limits).toMatchObject({ slow: false, download_kbps: 0, upload_kbps: 2048 });

    await store.patchSettings({
      upload_limit_kbps: 4096,
      slow_download_limit_kbps: 1024,
      slow_upload_limit_kbps: 256
    });
  });

  it('hears from the engine when the tray or the schedule switched them', () => {
    const was = store.limits;
    const next = { weekday: 4, minute: 17 * 60, within_a_day: true };
    tick({ slow: true, download_kbps: 1024, upload_kbps: 256, next });
    expect(store.limits).toEqual({ slow: true, download_kbps: 1024, upload_kbps: 256, next });

    // An engine that says nothing about limits changes nothing.
    listeners.get('greenhouse://tick')?.({
      payload: { torrents: store.torrents, pending: [], session: store.session }
    });
    expect(store.limits.slow).toBe(true);
    tick(was);
  });

  it('goes slow at once when a schedule that covers now is switched on', async () => {
    const off = store.settings!.speed_schedule;
    await store.patchSettings({
      speed_schedule: { enabled: true, days: [0, 1, 2, 3, 4, 5, 6], from: 0, to: 0 }
    });
    expect(store.limits).toMatchObject({ slow: true, next: null });

    // With the schedule off again the switch stays where it is.
    await store.patchSettings({ speed_schedule: off });
    expect(store.limits.slow).toBe(true);
    await store.setSlowLimits(false);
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

  it('installs an rpm itself, and leaves the updater out of it', async () => {
    await store.patchSettings({ install_updates: false });
    packaged.rpm = true;
    offer('9.9.11');
    await store.checkForUpdate();
    await store.installUpdate();
    packaged.rpm = false;

    expect(packaged.installs).toBe(1);
    expect(installed).toEqual(['9.9.9', '9.9.10']);
    expect(restarts.count).toBe(3);
  });

  it('says so when a check by hand finds nothing', async () => {
    offer(null);
    await store.checkForUpdate(true);
    expect(store.update).toBeNull();
    expect(store.toasts.at(-1)?.text).toBe('Greenhouse is up to date');
  });
});
