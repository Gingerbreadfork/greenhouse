import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { beforeAll, describe, expect, it } from 'vitest';
import Sidebar from './Sidebar.svelte';
import { NO_LABEL } from '../labels';
import { store } from '../store.svelte';
import { listeners } from '../../../preview/mocks/core';

beforeAll(() => store.init());

const show = () => render(Sidebar, { onshortcuts() {} });

describe('Sidebar', () => {
  it('filters by a label, and stops when the label is pressed again', async () => {
    show();
    const labels = within(screen.getByRole('region', { name: 'Labels' }));
    const linux = labels.getByRole('button', { name: 'Linux ISOs 3' });
    expect(linux.getAttribute('aria-pressed')).toBe('false');

    await fireEvent.click(linux);
    expect(store.visible).toHaveLength(3);
    expect(linux.getAttribute('aria-pressed')).toBe('true');

    await fireEvent.click(labels.getByRole('button', { name: 'No label 6' }));
    expect(store.labelFilter).toBe(NO_LABEL);
    expect(store.visible).toHaveLength(6);

    await fireEvent.click(labels.getByRole('button', { name: 'No label 6' }));
    expect(store.labelFilter).toBeNull();
  });

  it('keeps a state filter while a tracker is picked', async () => {
    show();
    await fireEvent.click(screen.getByRole('button', { name: 'Seeding 3' }));
    await fireEvent.click(screen.getByRole('button', { name: 'tracker.blender.example 3' }));
    expect(store.visible.map((t) => t.name)).toEqual([
      'Cosmos Laundromat — open movie source files'
    ]);
    store.clearFilters();
  });

  it('lists a few trackers until asked for the rest', async () => {
    show();
    const trackers = within(screen.getByRole('region', { name: 'Trackers' }));
    const total = store.trackerHosts.length;
    const hosts = () =>
      trackers
        .getAllByRole('button', { pressed: false })
        .filter((button) => !button.textContent?.includes('Tracker problems')).length;
    expect(total).toBeGreaterThan(5);
    expect(hosts()).toBe(5);

    await fireEvent.click(trackers.getByRole('button', { name: `Show all ${total}` }));
    expect(hosts()).toBe(total);
    await fireEvent.click(trackers.getByRole('button', { name: 'Show fewer' }));
    expect(hosts()).toBe(5);

    // The one being filtered by is listed even when it is not among the first.
    store.trackerFilter = store.trackerHosts[total - 1].host;
    await waitFor(() => expect(trackers.getAllByRole('button', { pressed: true })).toHaveLength(1));
    expect(hosts()).toBe(5);
    store.trackerFilter = null;
  });

  it('finds the torrents with tracker problems, while there are any', async () => {
    show();
    const trackers = within(screen.getByRole('region', { name: 'Trackers' }));
    const problems = trackers.getByRole('button', { name: 'Tracker problems 2' });
    expect(problems.getAttribute('aria-pressed')).toBe('false');

    await fireEvent.click(problems);
    expect(store.visible.map((t) => t.tracker_problem?.kind)).toEqual([
      'unregistered',
      'unreachable'
    ]);
    expect(problems.getAttribute('aria-pressed')).toBe('true');

    // It narrows what the other filters leave.
    await fireEvent.click(screen.getByRole('button', { name: 'Seeding 3' }));
    expect(store.visible).toHaveLength(1);
    store.filter = 'all';

    await fireEvent.click(problems);
    expect(store.troubleFilter).toBe(false);

    const tick = (torrents: typeof store.torrents) =>
      listeners.get('greenhouse://tick')?.({
        payload: { torrents, pending: [], session: store.session }
      });
    const before = store.torrents;
    tick(before.map((t) => ({ ...t, tracker_problem: null })));
    await waitFor(() => expect(trackers.queryByRole('button', { name: /Tracker problems/ })).toBeNull());
    tick(before);
    await waitFor(() =>
      expect(trackers.queryByRole('button', { name: 'Tracker problems 2' })).not.toBeNull()
    );
  });

  it('says on a folded group that there are tracker problems inside', async () => {
    show();
    const fold = screen.getByRole('button', { name: 'Trackers' });
    expect(screen.queryByTitle('Torrents with tracker problems')).toBeNull();
    await fireEvent.click(fold);
    await waitFor(() => expect(store.settings?.sidebar_folded).toEqual(['trackers']));
    expect(screen.getByTitle('Torrents with tracker problems').textContent).toContain('2');
    await fireEvent.click(screen.getByRole('button', { name: /^Trackers/ }));
    await waitFor(() => expect(store.settings?.sidebar_folded).toEqual([]));
  });

  it('remembers a group that is folded away', async () => {
    show();
    const fold = screen.getByRole('button', { name: 'Trackers' });
    expect(fold.getAttribute('aria-expanded')).toBe('true');

    await fireEvent.click(fold);
    await waitFor(() => expect(store.settings?.sidebar_folded).toEqual(['trackers']));
    expect(fold.getAttribute('aria-expanded')).toBe('false');
    expect(screen.queryByRole('button', { name: 'tracker.blender.example 3' })).toBeNull();
    expect(screen.queryByRole('button', { name: 'Linux ISOs 3' })).not.toBeNull();

    await fireEvent.click(fold);
    await waitFor(() => expect(store.settings?.sidebar_folded).toEqual([]));
  });

  it('offers to make a label when there are none', async () => {
    const before = store.labels;
    await store.patchSettings({ labels: [] });
    show();
    expect(screen.queryByRole('button', { name: /No label/ })).toBeNull();
    await fireEvent.click(screen.getByRole('button', { name: 'Make a label' }));
    expect(store.view).toBe('labels');

    store.view = 'torrents';
    await store.patchSettings({ labels: before });
  });
});
