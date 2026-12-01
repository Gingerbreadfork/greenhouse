import { fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { beforeAll, describe, expect, it } from 'vitest';
import TorrentList from './TorrentList.svelte';
import { store } from '../store.svelte';

beforeAll(() => store.init());

describe('TorrentList', () => {
  it('leaves Space and Enter to a focused row button', async () => {
    const actions: string[] = [];
    render(TorrentList, {
      onaction: (_id: number, action: string) => actions.push(action),
      ontrackers() {},
      onbulktrackers() {},
      onbulk() {},
      oncontext() {},
      onpick() {}
    });
    const torrent = store.torrents[0];
    store.selectOnly(torrent.id);
    const inspecting = store.inspectorOpen;

    const remove = screen.getByLabelText(`Remove ${torrent.name}`);
    const untouched = await fireEvent.keyDown(remove, { key: ' ' });
    await fireEvent.keyDown(remove, { key: 'Enter' });

    expect(untouched).toBe(true);
    expect(actions).toEqual([]);
    expect(store.inspectorOpen).toBe(inspecting);

    await fireEvent.keyDown(screen.getByRole('grid'), { key: ' ' });
    expect(actions).toEqual([torrent.stopped ? 'start' : 'pause']);
  });

  it('pauses a mixed selection with Space, whichever row has the cursor', async () => {
    const bulk: string[] = [];
    render(TorrentList, {
      onaction() {},
      ontrackers() {},
      onbulktrackers() {},
      onbulk: (action: string) => bulk.push(action),
      oncontext() {},
      onpick() {}
    });
    const paused = store.torrents.find((t) => t.state === 'paused')!;
    const running = store.torrents.find((t) => t.state === 'downloading')!;

    // The cursor ends on the paused one.
    store.selectOnly(running.id);
    store.toggleSelect(paused.id);
    await fireEvent.keyDown(screen.getByRole('grid'), { key: ' ' });
    await fireEvent.keyDown(screen.getByRole('grid'), { key: 'Delete', shiftKey: true });
    expect(bulk).toEqual(['pause', 'delete']);
    store.clearSelection();
  });

  it('keeps the list reachable when the cursor row is filtered out', async () => {
    const { container } = render(TorrentList, {
      onaction() {},
      ontrackers() {},
      onbulktrackers() {},
      onbulk() {},
      oncontext() {},
      onpick() {}
    });
    const seed = store.torrents.find((t) => t.state === 'seeding')!;
    store.selectOnly(seed.id);
    // A state change can take the row out of view without touching the selection.
    store.filter = 'downloading';
    store.selectOnly(seed.id);
    await tick();

    const rows = container.querySelectorAll<HTMLElement>('[role="row"]');
    expect(rows[0].tabIndex).toBe(0);
    expect(store.selectedTorrents).toEqual([]);
    store.filter = 'all';
    store.clearSelection();
  });
});
