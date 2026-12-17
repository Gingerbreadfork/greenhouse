import { render, screen } from '@testing-library/svelte';
import { describe, expect, it } from 'vitest';
import TorrentRow from './TorrentRow.svelte';
import { torrents } from '../../../preview/fixtures';
import type { TorrentRow as Row } from '../types';

const show = (torrent: Row, label: string | null = null) =>
  render(TorrentRow, {
    torrent,
    label,
    selected: false,
    isCursor: false,
    bulkMode: false,
    onselect() {},
    oncontext() {},
    onaction() {},
    ontrackers() {}
  });

const first = (state: Row['state']) => torrents.find((t) => t.state === state)!;

describe('TorrentRow', () => {
  it('offers to resume a torrent that stopped on an error', () => {
    const failed = first('error');
    show(failed);
    expect(screen.queryByLabelText(`Resume ${failed.name}`)).not.toBeNull();
    expect(screen.queryByLabelText(`Pause ${failed.name}`)).toBeNull();
  });

  it('offers to resume a file check that is being held', () => {
    const checking = first('checking');
    const running = show(checking);
    expect(screen.queryByLabelText(`Pause ${checking.name}`)).not.toBeNull();
    running.unmount();

    show({ ...checking, stopped: true });
    expect(screen.queryByLabelText(`Resume ${checking.name}`)).not.toBeNull();
  });

  it('says when a download is waiting for disk space', () => {
    const paused = { ...first('paused'), waiting_for_space: false };
    const plain = show(paused);
    expect(plain.container.textContent).toContain('Paused');
    expect(plain.container.querySelector('.row.waiting')).toBeNull();
    plain.unmount();

    const { container } = show({ ...paused, waiting_for_space: true });
    expect(container.textContent).toContain('Waiting for disk space');
    expect(container.textContent).toContain('carries on when there is room');
    expect(container.textContent).not.toContain('Paused');
    expect(container.querySelector('.row.waiting')).not.toBeNull();
    expect(screen.queryByLabelText(`Resume ${paused.name}`)).not.toBeNull();
  });

  it('tells a queued torrent from one paused by hand', () => {
    const paused = { ...first('paused'), waiting_for_space: false, queued: false };
    const queued = show({ ...paused, queued: true });
    expect(queued.container.textContent).toContain('Queued');
    expect(queued.container.textContent).toContain('starts when a slot frees up');
    expect(queued.container.textContent).not.toContain('Paused');
    queued.unmount();

    const seed = show({ ...first('complete'), queued: true });
    expect(seed.container.textContent).toContain('seeds when a slot frees up');
  });

  it('names the label it carries, and nothing when it has none', () => {
    const plain = show(first('seeding'));
    expect(plain.container.querySelector('.tag')).toBeNull();
    plain.unmount();

    const { container } = show(first('seeding'), 'Open films');
    expect(container.querySelector('.tag')?.textContent).toBe('Open films');
    expect(screen.queryByTitle('Label: Open films')).not.toBeNull();
  });

  it('has nothing to press while its files are moved', () => {
    const { container } = show({ ...first('seeding'), state: 'moving', output_folder: '/films' });
    expect(container.querySelector<HTMLElement>('.actions')?.hidden).toBe(true);
    expect(container.textContent).toContain('Moving files');
    expect(container.textContent).toContain('to /films');
  });
});
