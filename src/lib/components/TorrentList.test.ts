import { fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { beforeAll, describe, expect, it } from 'vitest';
import TorrentList from './TorrentList.svelte';
import { store } from '../store.svelte';

beforeAll(() => store.init());

const ROW = 50;

function renderList() {
  return render(TorrentList, {
    onaction() {},
    ontrackers() {},
    onbulktrackers() {},
    onbulk() {},
    oncontext() {},
    onpick() {}
  });
}

/** Gives the list and its rows a size, which jsdom leaves at nothing. */
function layOut() {
  const grid = screen.getByRole('grid');
  Object.defineProperty(grid, 'clientWidth', { value: 600 });
  Object.defineProperty(grid, 'clientHeight', { value: 4000 });
  grid.querySelectorAll<HTMLElement>('[data-row-id]').forEach((row, index) => {
    const box = { top: index * ROW, bottom: (index + 1) * ROW, left: 0, right: 600 };
    row.getBoundingClientRect = () => box as DOMRect;
  });
  return grid;
}

/** The middle of a row, counting from the top of the list. */
const at = (row: number) => ({ clientX: 200, clientY: row * ROW + ROW / 2, buttons: 1 });

/** Presses on one row, drags to another and lets go there. */
async function drag(grid: HTMLElement, from: number, to: number, keys = {}) {
  await fireEvent.mouseDown(grid, { ...at(from), ...keys });
  await fireEvent.mouseMove(window, at(to));
  await fireEvent.mouseUp(window, { ...at(to), buttons: 0 });
}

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

  it('selects the rows a drag crosses, without opening the details', async () => {
    renderList();
    const grid = layOut();
    const ids = store.visible.map((t) => t.id);

    await drag(grid, 1, 3);
    expect(store.selection).toEqual(ids.slice(1, 4));
    expect(store.cursor).toBe(ids[3]);
    expect(store.anchor).toBe(ids[1]);
    expect(store.inspectorOpen).toBe(false);
    expect(screen.getByRole('toolbar')).toBeTruthy();

    // Dragged upwards, the cursor ends on the highest row.
    await drag(grid, 4, 2);
    expect(store.selection).toEqual(ids.slice(2, 5));
    expect(store.cursor).toBe(ids[2]);
    expect(store.anchor).toBe(ids[4]);
    store.clearSelection();
  });

  it('adds to the selection with Shift and flips it with Ctrl', async () => {
    renderList();
    const grid = layOut();
    const ids = store.visible.map((t) => t.id);

    await drag(grid, 0, 1);
    await drag(grid, 3, 4, { shiftKey: true });
    expect(store.selection).toEqual([ids[0], ids[1], ids[3], ids[4]]);

    await drag(grid, 1, 2, { ctrlKey: true });
    expect(store.selection).toEqual([ids[0], ids[3], ids[4], ids[2]]);
    store.clearSelection();
  });

  it('shows the selection as it grows, and holds the bulk bar until the drag ends', async () => {
    const { container } = renderList();
    const grid = layOut();
    const ids = store.visible.map((t) => t.id);

    await fireEvent.mouseDown(grid, at(0));
    await fireEvent.mouseMove(window, at(2));
    expect(store.selection).toEqual(ids.slice(0, 3));
    expect(container.querySelector('.band')).not.toBeNull();
    expect(screen.queryByRole('toolbar')).toBeNull();

    await fireEvent.mouseMove(window, at(1));
    expect(store.selection).toEqual(ids.slice(0, 2));

    await fireEvent.mouseUp(window, { ...at(1), buttons: 0 });
    expect(container.querySelector('.band')).toBeNull();
    expect(screen.getByRole('toolbar')).toBeTruthy();
    store.clearSelection();
  });

  it('puts the selection back when Escape ends a drag', async () => {
    renderList();
    const grid = layOut();
    const ids = store.visible.map((t) => t.id);
    store.selectOnly(ids[5]);
    store.toggleSelect(ids[6]);

    await fireEvent.mouseDown(grid, at(0));
    await fireEvent.mouseMove(window, at(2));
    expect(store.selection).toEqual(ids.slice(0, 3));

    const passed = await fireEvent.keyDown(grid, { key: 'Escape' });
    expect(passed).toBe(false);
    expect(store.selection).toEqual([ids[5], ids[6]]);

    // The button coming up afterwards selects nothing.
    await fireEvent.mouseUp(window, { ...at(2), buttons: 0 });
    await fireEvent.click(grid);
    expect(store.selection).toEqual([ids[5], ids[6]]);
    store.clearSelection();
  });

  it('treats a press that barely moves as a click', async () => {
    const { container } = renderList();
    const grid = layOut();
    const rows = container.querySelectorAll<HTMLElement>('[data-row-id]');

    await fireEvent.mouseDown(rows[2], at(2));
    await fireEvent.mouseMove(window, { ...at(2), clientX: 202 });
    expect(container.querySelector('.band')).toBeNull();
    await fireEvent.mouseUp(window, { ...at(2), buttons: 0 });
    await fireEvent.click(rows[2]);

    expect(store.selection).toEqual([store.visible[2].id]);
    expect(store.inspectorOpen).toBe(true);
    expect(grid.classList.contains('dragging')).toBe(false);
    store.clearSelection();
  });

  it('opens the details for one row dragged over on its own', async () => {
    renderList();
    const grid = layOut();

    await fireEvent.mouseDown(grid, at(2));
    await fireEvent.mouseMove(window, { ...at(2), clientX: 260 });
    await fireEvent.mouseUp(window, { ...at(2), buttons: 0 });

    expect(store.selection).toEqual([store.visible[2].id]);
    expect(store.inspectorOpen).toBe(true);
    store.clearSelection();
  });

  it('swallows the click that ends a drag', async () => {
    renderList();
    const grid = layOut();
    const ids = store.visible.map((t) => t.id);

    await drag(grid, 0, 2);
    await fireEvent.click(grid);
    expect(store.selection).toEqual(ids.slice(0, 3));
    store.clearSelection();
  });

  it('lets go of the selection on a click below the rows', async () => {
    renderList();
    const grid = layOut();
    const ids = store.visible.map((t) => t.id);
    store.selectOnly(ids[0]);
    store.toggleSelect(ids[1]);

    await fireEvent.click(grid, { ctrlKey: true });
    expect(store.selection).toEqual([ids[0], ids[1]]);

    // The scrollbar is past the width the rows are laid out in.
    await fireEvent.click(grid, { clientX: 605 });
    expect(store.selection).toEqual([ids[0], ids[1]]);

    await fireEvent.click(grid, { clientX: 200 });
    expect(store.selection).toEqual([]);
    expect(store.inspectorOpen).toBe(false);
  });

  it('leaves a press on a row button alone', async () => {
    const { container } = renderList();
    layOut();
    const torrent = store.visible[0];

    await fireEvent.mouseDown(screen.getByLabelText(`Remove ${torrent.name}`), at(0));
    await fireEvent.mouseMove(window, at(3));
    await fireEvent.mouseUp(window, { ...at(3), buttons: 0 });

    expect(container.querySelector('.band')).toBeNull();
    expect(store.selection).toEqual([]);
  });
});
