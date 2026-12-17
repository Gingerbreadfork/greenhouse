import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import App from './App.svelte';
import { api } from './lib/api';
import { store } from './lib/store.svelte';

describe('the torrent menu', () => {
  it('moves the files of what is selected to a folder you choose', async () => {
    // jsdom has no canvas for the piece map in the details panel.
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(null);
    render(App);
    await vi.waitFor(() => expect(store.torrents.length).toBeGreaterThan(0));
    const move = vi.spyOn(api, 'moveTorrents');
    const row = (id: number) => document.querySelector<HTMLElement>(`[data-row-id="${id}"]`)!;
    const sintel = store.torrents.find((t) => t.name.startsWith('Sintel'))!;
    const waiting = store.torrents.find((t) => !t.has_metadata)!;

    await fireEvent.contextMenu(row(sintel.id));
    await fireEvent.click(screen.getByRole('menuitem', { name: 'Move to…' }));
    // The folder the preview's picker hands back.
    await vi.waitFor(() =>
      expect(move).toHaveBeenLastCalledWith([sintel.id], '/home/you/Media/Open movies')
    );
    await vi.waitFor(() => expect(within(row(sintel.id)).getByText('Moving files')).toBeTruthy());

    // A link that is still waiting for its details has no files to move.
    await fireEvent.contextMenu(row(waiting.id));
    const item = screen.getByRole<HTMLButtonElement>('menuitem', { name: 'Move to…' });
    expect(item.disabled).toBe(true);
    await fireEvent.keyDown(window, { key: 'Escape' });

    // In a selection it is left out, and the rest are moved.
    const paused = store.torrents.filter((t) => t.state === 'paused' && t.id !== sintel.id);
    store.selection = [waiting.id, ...paused.map((t) => t.id)];
    await fireEvent.contextMenu(row(waiting.id));
    const many = `Move ${paused.length + 1} torrents to…`;
    await fireEvent.click(screen.getByRole('menuitem', { name: many }));
    await vi.waitFor(() => expect(move).toHaveBeenCalledTimes(2));
    expect(new Set(move.mock.lastCall?.[0])).toEqual(new Set(paused.map((t) => t.id)));
    move.mockRestore();
  });

  it('opens the sheet that replaces a tracker, for what is selected', async () => {
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(null);
    render(App);
    await vi.waitFor(() => expect(store.torrents.length).toBeGreaterThan(0));
    const row = (id: number) => document.querySelector<HTMLElement>(`[data-row-id="${id}"]`)!;
    const [first, second] = store.torrents;

    store.selection = [first.id, second.id];
    await fireEvent.contextMenu(row(first.id));
    await fireEvent.click(screen.getByRole('menuitem', { name: 'Replace a tracker in 2 torrents…' }));

    const sheet = screen.getByRole('dialog', { name: 'Replace a tracker address' });
    expect(within(sheet).getByText('In the 2 torrents selected')).toBeTruthy();
    await fireEvent.keyDown(window, { key: 'Escape' });
    expect(screen.queryByRole('dialog')).toBeNull();
    store.clearSelection();
  });
});

describe('the keyboard', () => {
  it('switches the slow limits with Ctrl L, and says what they are', async () => {
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(null);
    render(App);
    await vi.waitFor(() => expect(store.torrents.length).toBeGreaterThan(0));
    const button = () => screen.getByRole('button', { name: /^Slow limits/ });

    await fireEvent.keyDown(window, { key: 'l', ctrlKey: true });
    await vi.waitFor(() => expect(button().getAttribute('aria-pressed')).toBe('true'));
    await vi.waitFor(() => expect(screen.getByText('Slow limits on')).toBeTruthy());
    expect(screen.getByText('1.0 MB/s down, 256 KB/s up')).toBeTruthy();

    // Typing an L into the search bar is not the shortcut.
    const search = screen.getByPlaceholderText('Search downloads, or paste a magnet link');
    await fireEvent.keyDown(search, { key: 'l', ctrlKey: true });
    await new Promise((done) => setTimeout(done, 20));
    expect(store.limits.slow).toBe(true);

    await fireEvent.keyDown(window, { key: 'l', ctrlKey: true });
    await vi.waitFor(() => expect(button().getAttribute('aria-pressed')).toBe('false'));
    expect(screen.getByText('Slow limits off')).toBeTruthy();

    // The sheet of shortcuts lists it.
    await fireEvent.keyDown(window, { key: '?' });
    const sheet = screen.getByRole('dialog', { name: 'Keyboard shortcuts' });
    expect(within(sheet).getByText('Switch the slow speed limits on or off')).toBeTruthy();
    await fireEvent.keyDown(window, { key: 'Escape' });
  });
});
