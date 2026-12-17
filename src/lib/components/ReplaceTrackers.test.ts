import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { beforeAll, describe, expect, it, vi } from 'vitest';
import ReplaceTrackers from './ReplaceTrackers.svelte';
import { api } from '../api';
import { store } from '../store.svelte';

beforeAll(() => store.init());

const type = (label: string, text: string) =>
  fireEvent.input(screen.getByLabelText(label), { target: { value: text } });
const preview = () => document.querySelector('.preview')!.textContent!.replace(/\s+/g, ' ');
const apply = () => document.querySelector<HTMLButtonElement>('footer .btn:last-child')!;

describe('ReplaceTrackers', () => {
  it('shows what a new passkey would change before changing it', async () => {
    const edit = vi.spyOn(api, 'editTrackers');
    let closed = false;
    render(ReplaceTrackers, { torrents: null, onclose: () => (closed = true) });
    expect(preview()).toContain('Type what to look for');
    expect(apply().disabled).toBe(true);

    await type('Find', ' /9f2c41d07ab3/ ');
    // Nothing is asked for until there is something to put in its place.
    expect(apply().disabled).toBe(true);
    await type('Replace with', '/c0ffee/');

    await waitFor(() => expect(preview()).toContain('2 trackers in 1 torrent would change.'));
    expect(preview()).toContain('It is private.');
    expect(preview()).toContain('https://mirror.fernhouse.example/9f2c41d07ab3/announce');
    expect(preview()).toContain('https://mirror.fernhouse.example/c0ffee/announce');
    expect(preview()).toContain('https://tracker.fernhouse.example/c0ffee/announce');
    expect(preview()).not.toContain('more');
    expect(edit).not.toHaveBeenCalled();
    expect(apply().textContent).toContain('Change 1 torrent');

    await fireEvent.click(apply());
    expect(screen.getByRole('progressbar')).toBeTruthy();
    await waitFor(() => expect(closed).toBe(true));
    expect(edit).toHaveBeenCalledWith({
      ids: null,
      remove: false,
      find: '/9f2c41d07ab3/',
      replace: '/c0ffee/'
    });
    expect(store.toasts.at(-1)?.text).toBe('Tracker address changed in 1 torrent');

    const detail = await api.torrentDetail(13);
    expect(detail.trackers).toEqual([
      'https://mirror.fernhouse.example/c0ffee/announce',
      'https://tracker.fernhouse.example/c0ffee/announce'
    ]);
    edit.mockRestore();
  });

  it('says when nothing has the text, and when the result would not be an address', async () => {
    render(ReplaceTrackers, { torrents: null, onclose() {} });
    await type('Find', 'nowhere.example');
    await type('Replace with', 'elsewhere.example');
    await waitFor(() => expect(preview()).toContain('Nothing would change.'));
    expect(preview()).toContain('No tracker address contains that text.');
    expect(apply().disabled).toBe(true);

    await type('Find', 'udp://open.oldreel.example');
    await type('Replace with', 'ftp://open.oldreel.example');
    await waitFor(() => expect(preview()).toContain('No torrent can take this edit.'));
    expect(preview()).toContain('1 torrent with a match would be left as it is');
    expect(preview()).toContain('would not be a tracker address');
    expect(apply().disabled).toBe(true);
  });

  it('removes a tracker whole, but not the last one of a private torrent', async () => {
    let closed = false;
    render(ReplaceTrackers, { torrents: null, onclose: () => (closed = true) });
    await fireEvent.click(screen.getByRole('button', { name: 'Remove the tracker' }));
    expect(screen.queryByLabelText('Replace with')).toBeNull();

    await type('Trackers containing', 'archive.org');
    await waitFor(() => expect(preview()).toContain('would be removed.'));
    // The paused private torrent has no tracker anywhere else.
    expect(preview()).toContain('1 tracker in 1 torrent would be removed.');
    expect(preview()).toContain('1 torrent with a match would be left as it is');
    expect(preview()).toContain('it is private, and this would leave it with no tracker');

    await type('Trackers containing', 'oldreel.example');
    await waitFor(() => expect(preview()).toContain('3 trackers in 1 torrent would be removed.'));
    expect(preview()).toContain('1 torrent would be left with no tracker and rely on DHT.');

    await fireEvent.click(apply());
    await waitFor(() => expect(closed).toBe(true));
    expect(store.toasts.at(-1)?.text).toBe('Tracker removed from 1 torrent');
    await store.refresh();
    const freed = store.torrents.find((t) => t.name.startsWith('Tears of Steel'))!;
    expect(freed.tracker_count).toBe(0);
    expect(freed.tracker_problem).toBeNull();
  });

  it('looks only through the torrents it was opened for', async () => {
    const some = store.torrents.filter((t) => t.name.startsWith('ubuntu'));
    render(ReplaceTrackers, { torrents: some, onclose() {} });
    expect(screen.getByText(some[0].name)).toBeTruthy();
    await fireEvent.click(screen.getByRole('button', { name: 'Remove the tracker' }));
    await type('Trackers containing', 'opentrackr');
    await waitFor(() => expect(preview()).toContain('1 tracker in 1 torrent would be removed.'));
  });

  it('lists the torrents it left alone, and why, until that is dismissed', async () => {
    let closed = false;
    render(ReplaceTrackers, { torrents: null, onclose: () => (closed = true) });
    await fireEvent.click(screen.getByRole('button', { name: 'Remove the tracker' }));
    await type('Trackers containing', 'archive.org');
    await waitFor(() => expect(apply().textContent).toContain('Remove from 1 torrent'));
    const toasts = store.toasts.length;

    await fireEvent.click(apply());
    const report = await screen.findByRole('status');
    const said = report.textContent!.replace(/\s+/g, ' ');
    expect(said).toContain('Tracker removed from 1 torrent.');
    expect(said).toContain('1 torrent with a match was left alone');
    expect(said).toContain('Internet Archive');
    expect(said).toContain('it is private, and this would leave it with no tracker');
    expect(closed).toBe(false);
    expect(store.toasts).toHaveLength(toasts);

    await fireEvent.click(screen.getByRole('button', { name: 'Done' }));
    expect(closed).toBe(true);
  });
});
