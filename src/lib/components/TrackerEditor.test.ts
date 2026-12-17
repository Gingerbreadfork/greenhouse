import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { beforeAll, describe, expect, it, vi } from 'vitest';
import TrackerEditor from './TrackerEditor.svelte';
import { api } from '../api';
import { store } from '../store.svelte';
import type { TrackerStatus } from '../types';

beforeAll(() => store.init());

const of = (name: string) => store.torrents.find((t) => t.name.startsWith(name))!;

/** Shows the Trackers tab of a fixture torrent as the details panel does. */
async function show(name: string) {
  const torrent = of(name);
  const detail = await api.torrentDetail(torrent.id);
  let counted: TrackerStatus[] | null = null;
  const shown = render(TrackerEditor, {
    torrentId: torrent.id,
    isPrivate: torrent.private,
    trackers: detail.trackers,
    statuses: detail.tracker_status,
    problem: torrent.tracker_problem,
    onapplied() {},
    oncounted: (statuses: TrackerStatus[]) => (counted = statuses)
  });
  return { ...shown, torrent, detail, counted: () => counted };
}

describe('TrackerEditor', () => {
  it('asks for counts once when the tab opens, and again only when told to', async () => {
    const scrape = vi.spyOn(api, 'scrapeTrackers');
    const { torrent, counted, rerender } = await show('debian');
    expect(scrape).toHaveBeenCalledTimes(1);
    expect(scrape).toHaveBeenLastCalledWith(torrent.id, false);
    expect(document.body.textContent).not.toContain('seeders');

    await waitFor(() => expect(counted()).not.toBeNull(), { timeout: 3000 });
    await rerender({ statuses: counted()! });
    const working = counted()!.find((s) => s.seeders !== null)!;
    expect(document.body.textContent).toContain(`${working.seeders} seeders`);
    expect(document.body.textContent).toContain('Working');
    expect(document.body.textContent).toContain('min ago');

    await fireEvent.click(screen.getByRole('button', { name: 'Ask for counts' }));
    expect(scrape).toHaveBeenLastCalledWith(torrent.id, true);
    await waitFor(() => expect(screen.queryByRole('button', { name: 'Ask for counts' })).not.toBeNull(), {
      timeout: 3000
    });
    scrape.mockRestore();
  });

  it('shows a refusal in the words of the tracker, and which tracker is left unused', async () => {
    const { container } = await show('Fernhouse');
    const said = screen.getByRole('status').textContent!.replace(/\s+/g, ' ');
    expect(said).toContain('tracker.fernhouse.example says: Unregistered torrent');
    expect(said).toContain('The tracker does not know this torrent.');

    const rejected = container.querySelector('li.rejected')!;
    expect(rejected.textContent).toContain('tracker.fernhouse.example');
    expect(rejected.textContent).toContain('Not registered here: Unregistered torrent');
    const unused = container.querySelector('li.unused')!;
    expect(unused.textContent).toContain('mirror.fernhouse.example');
    expect(unused.textContent).toContain('Not used');
    expect(unused.querySelector('.state')?.getAttribute('title')).toContain(
      'one of its trackers only'
    );
    expect(container.textContent).toContain('the engine announces it to one');
  });

  it('lists why each tracker of a stranded torrent gave no answer', async () => {
    const { container } = await show('Tears of Steel');
    expect(screen.getByRole('status').textContent).toContain('None of its 3 trackers answered');
    const silent = [...container.querySelectorAll('li.silent')].map((li) =>
      li.querySelector('.outcome')?.textContent
    );
    expect(silent).toEqual(['No reply', 'Host not found', 'Refused the connection']);
  });
});
