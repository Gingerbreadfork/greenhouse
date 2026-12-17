import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { beforeAll, describe, expect, it } from 'vitest';
import Labels from './Labels.svelte';
import { store } from '../store.svelte';

beforeAll(() => store.init());

const card = (name: string) => {
  const field = screen
    .getAllByLabelText<HTMLInputElement>('Label name')
    .find((input) => input.value === name)!;
  return within(field.closest('li')!);
};
const named = (name: string) => store.labels.find((l) => l.name === name);

describe('Labels', () => {
  it('makes a label under a free name and opens it for editing', async () => {
    render(Labels);
    await fireEvent.click(screen.getByRole('button', { name: 'New label' }));
    await waitFor(() => expect(named('New label')).toBeTruthy());
    expect(await screen.findByRole('button', { name: 'Save label' })).toBeTruthy();

    await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    await fireEvent.click(screen.getByRole('button', { name: 'New label' }));
    await waitFor(() => expect(named('New label 2')).toBeTruthy());
  });

  it('renames a label, but not to nothing or to a name that is taken', async () => {
    render(Labels);
    const field = screen
      .getAllByLabelText<HTMLInputElement>('Label name')
      .find((input) => input.value === 'Archive')!;

    await fireEvent.change(field, { target: { value: ' open FILMS ' } });
    expect(field.value).toBe('Archive');
    expect(store.toasts.at(-1)?.detail).toBe('There is already a label called open FILMS.');

    await fireEvent.change(field, { target: { value: '   ' } });
    expect(field.value).toBe('Archive');
    expect(store.toasts.at(-1)?.detail).toBe('A label needs a name.');

    const id = named('Archive')!.id;
    await fireEvent.change(field, { target: { value: '  Archives ' } });
    await waitFor(() => expect(named('Archives')?.id).toBe(id));
    // Its torrents follow, since they carry the label and not its name.
    expect(store.labelCounts.get(id)).toBe(2);
  });

  it('sets a folder note, limits and tracker hosts from the editor', async () => {
    render(Labels);
    const linux = card('Linux ISOs');
    await fireEvent.click(linux.getByRole('button', { name: 'Edit' }));
    expect(linux.getByText(/leaves its files where they are, and offers to move/)).toBeTruthy();

    // Never is its own choice, apart from following the general limit.
    const ratio = within(linux.getByRole('group', { name: 'Ratio limit' }));
    expect(ratio.getByRole('button', { name: 'As usual' }).getAttribute('aria-pressed')).toBe('true');
    await fireEvent.click(ratio.getByRole('button', { name: 'Never' }));

    const time = within(linux.getByRole('group', { name: 'Time limit' }));
    await fireEvent.click(time.getByRole('button', { name: 'After' }));
    const save = linux.getByRole<HTMLButtonElement>('button', { name: 'Save label' });
    expect(save.disabled).toBe(true);
    expect(linux.getByText('Say how many hours to seed for.')).toBeTruthy();
    await fireEvent.input(linux.getByLabelText('Hours to seed for'), { target: { value: '36' } });
    expect(save.disabled).toBe(false);

    await fireEvent.input(linux.getByPlaceholderText(/tracker\.example\.org/), {
      target: { value: 'udp://Torrent.Ubuntu.com:6969/announce, mirror.example' }
    });
    await fireEvent.click(save);

    await waitFor(() => expect(named('Linux ISOs')?.seed_ratio_limit).toBe(0));
    expect(named('Linux ISOs')).toMatchObject({
      seed_time_limit_minutes: 2160,
      tracker_hosts: ['torrent.ubuntu.com', 'mirror.example'],
      download_dir: '/home/you/Downloads/ISOs'
    });
    expect(screen.queryByRole('button', { name: 'Save label' })).toBeNull();
  });

  it('deletes a label without touching its torrents, and can put it back', async () => {
    render(Labels);
    const films = named('Open films')!;
    const carried = store.torrents.filter((t) => t.label === films.id).map((t) => t.info_hash);
    const listed = store.torrents.length;
    expect(carried).toHaveLength(3);

    await fireEvent.click(screen.getByRole('button', { name: 'Delete the label Open films' }));
    await waitFor(() => expect(named('Open films')).toBeUndefined());
    await waitFor(() => expect(store.toasts.at(-1)?.text).toBe('Open films deleted'));
    expect(store.toasts.at(-1)?.detail).toBe(
      '3 torrents no longer carry it. No files were touched.'
    );
    expect(store.torrents).toHaveLength(listed);
    expect(store.torrents.some((t) => t.label === films.id)).toBe(false);

    store.toasts.at(-1)!.action!.run();
    await waitFor(() => expect(named('Open films')?.id).toBe(films.id));
    await waitFor(() =>
      expect(store.torrents.filter((t) => t.label === films.id).map((t) => t.info_hash)).toEqual(
        carried
      )
    );
  });
});
