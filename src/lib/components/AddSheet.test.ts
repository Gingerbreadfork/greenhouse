import { fireEvent, render, screen } from '@testing-library/svelte';
import { beforeAll, describe, expect, it, vi } from 'vitest';
import AddSheet from './AddSheet.svelte';
import { api } from '../api';
import { store } from '../store.svelte';
import type { StagedInfo } from '../types';

beforeAll(() => store.init());

const files = Array.from({ length: 20 }, (_, index) => ({
  index,
  name: `Season 1/Episode ${String(index + 1).padStart(2, '0')}.mkv`,
  components: ['Season 1', `Episode ${String(index + 1).padStart(2, '0')}.mkv`],
  length: 1000
}));

const staged: StagedInfo = {
  token: 'test',
  kind: 'file',
  source: '/tmp/show.torrent',
  info_hash: null,
  name: 'A show',
  total_bytes: 20_000,
  trackers: [],
  files,
  skipped: [],
  resolved: true,
  needs_resolve: false,
  private: false
};

describe('AddSheet', () => {
  it('unticks every file at once and filters a long list', async () => {
    render(AddSheet, { staged, onclose() {}, ondone() {} });
    const all = screen.getByText('20 of 20 files');
    await fireEvent.click(all);
    expect(screen.getByText('0 of 20 files')).toBeTruthy();
    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Add torrent' }).disabled).toBe(
      true
    );

    await fireEvent.input(screen.getByLabelText('Filter files'), { target: { value: '07' } });
    expect(screen.getAllByText(/Episode \d\d\.mkv/)).toHaveLength(1);
    await fireEvent.click(screen.getByText(/Episode 07\.mkv/));
    expect(screen.getByText('1 of 20 files')).toBeTruthy();

    await fireEvent.input(screen.getByLabelText('Filter files'), { target: { value: 'nothing' } });
    expect(screen.getByText('No files match “nothing”.')).toBeTruthy();
  });

  const idOf = (name: string) => store.labels.find((l) => l.name === name)!.id;
  const sent = () => {
    const commit = vi.spyOn(api, 'commitStaged');
    return async () => {
      await fireEvent.click(screen.getByRole('button', { name: 'Add torrent' }));
      const request = commit.mock.lastCall![0];
      commit.mockRestore();
      return request;
    };
  };

  it('picks the label of a tracker the torrent came with, and its folder', async () => {
    const own = { ...staged, trackers: ['udp://Torrent.Ubuntu.com:6969/announce'] };
    render(AddSheet, { staged: own, onclose() {}, ondone() {} });
    const picker = screen.getByLabelText<HTMLSelectElement>('Label');
    const folder = screen.getByLabelText<HTMLInputElement>('Download folder');
    expect(picker.value).toBe(idOf('Linux ISOs'));
    expect(folder.value).toBe('/home/you/Downloads/ISOs');
    expect(screen.getByText(/comes with a tracker on torrent\.ubuntu\.com/)).toBeTruthy();

    // Another label takes its folder along, and one without a folder the usual one.
    await fireEvent.change(picker, { target: { value: idOf('Open films') } });
    expect(folder.value).toBe('/home/you/Media/Open movies');
    await fireEvent.change(picker, { target: { value: idOf('Archive') } });
    expect(folder.value).toBe('/home/you/Downloads');

    const add = sent();
    const request = await add();
    expect(request.label).toBe(idOf('Archive'));
    expect(request.download_dir).toBe('/home/you/Downloads');
  });

  it('keeps a folder picked by hand when the label changes', async () => {
    render(AddSheet, { staged, onclose() {}, ondone() {} });
    const picker = screen.getByLabelText<HTMLSelectElement>('Label');
    const folder = screen.getByLabelText<HTMLInputElement>('Download folder');
    expect(picker.value).toBe('');

    await fireEvent.input(folder, { target: { value: '/mnt/elsewhere' } });
    await fireEvent.change(picker, { target: { value: idOf('Open films') } });
    expect(folder.value).toBe('/mnt/elsewhere');

    await fireEvent.click(screen.getByRole('button', { name: 'Save there' }));
    expect(folder.value).toBe('/home/you/Media/Open movies');
  });

  it('leaves the label to the trackers unless one was picked or turned down', async () => {
    const first = render(AddSheet, { staged, onclose() {}, ondone() {} });
    expect((await sent()()).label).toBeNull();
    first.unmount();

    const own = { ...staged, trackers: ['https://bt1.archive.org/announce'] };
    render(AddSheet, { staged: own, onclose() {}, ondone() {} });
    const picker = screen.getByLabelText<HTMLSelectElement>('Label');
    expect(picker.value).toBe(idOf('Archive'));
    await fireEvent.change(picker, { target: { value: '' } });
    expect((await sent()()).label).toBe('');
  });
});
