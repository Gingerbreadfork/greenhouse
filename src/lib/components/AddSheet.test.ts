import { fireEvent, render, screen } from '@testing-library/svelte';
import { beforeAll, describe, expect, it } from 'vitest';
import AddSheet from './AddSheet.svelte';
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
});
