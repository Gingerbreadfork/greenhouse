import { describe, expect, it } from 'vitest';
import {
  bulkSummary,
  countsText,
  editSummary,
  healthSummary,
  parseTrackerBlob,
  problemAdvice,
  problemLabel,
  problemText,
  statusText,
  uniqueTrackers
} from './trackers';
import type { TrackerHealth, TrackerStatus } from './types';

describe('bulkSummary', () => {
  const none = { changed: 0, unchanged: 0, skipped_private: 0, failed: 0, error: null };

  it('says how many torrents were changed', () => {
    expect(bulkSummary({ ...none, changed: 1 })).toEqual({
      text: 'Trackers added to 1 torrent',
      tone: 'good',
      detail: undefined
    });
  });

  it('does not let one success hide the failures', () => {
    const said = bulkSummary({
      changed: 1,
      unchanged: 2,
      skipped_private: 1,
      failed: 3,
      error: 'no longer in the session'
    });
    expect(said.tone).toBe('bad');
    expect(said.detail).toBe(
      '2 torrents already had them · 1 private torrent keeps its own trackers · ' +
        '3 torrents could not be changed: no longer in the session'
    );
  });
});

describe('healthSummary', () => {
  const result = (status: TrackerHealth['status'], n: number): TrackerHealth[] =>
    Array.from({ length: n }, (_, i) => ({
      url: `udp://${status}${i}.example:1/announce`,
      status,
      ms: status === 'answered' ? 80 : null,
      reason: status === 'answered' ? null : 'no reply'
    }));

  it('has nothing to warn about when every tracker answered', () => {
    expect(healthSummary(result('answered', 4))).toEqual({ text: 'All 4 answered', removable: 0 });
    expect(healthSummary(result('answered', 1)).text).toBe('It answered');
  });

  it('counts the ones that did not answer and urges a second check', () => {
    const said = healthSummary([...result('answered', 8), ...result('silent', 2)]);
    expect(said.text).toBe('8 answered, 2 did not');
    expect(said.hint).toContain('before removing them');
    expect(said.removable).toBe(2);
    expect(healthSummary([...result('answered', 8), ...result('silent', 1)]).hint).toContain(
      'before removing it'
    );
  });

  it('points at the connection when nothing answered, and offers none for removal', () => {
    const said = healthSummary(result('silent', 5));
    expect(said.text).toBe('None answered');
    expect(said.hint).toContain('connection');
    expect(said.removable).toBe(0);
  });

  it('keeps trackers that were not checked out of both counts', () => {
    const mixed = [...result('answered', 3), ...result('skipped', 2)];
    expect(healthSummary(mixed)).toEqual({
      text: 'All 3 answered · 2 not checked',
      removable: 0
    });
    expect(healthSummary(result('skipped', 2)).text).toBe('None of these could be checked');
  });
});

describe('parseTrackerBlob', () => {
  it('keeps tracker URLs and drops comments, other schemes and duplicates', () => {
    const blob = `
      udp://a.example:1337/announce, https://b.example/announce
      # a comment
      ftp://nope.example
      UDP://A.EXAMPLE:1337/announce wss://c.example
    `;
    expect(parseTrackerBlob(blob)).toEqual([
      'udp://a.example:1337/announce',
      'https://b.example/announce',
      'wss://c.example'
    ]);
  });

  it('returns nothing for an empty paste', () => {
    expect(parseTrackerBlob('')).toEqual([]);
  });
});

describe('uniqueTrackers', () => {
  it('merges lists without repeating a tracker in a different case', () => {
    expect(
      uniqueTrackers(['udp://a.example', ' udp://b.example '], ['UDP://A.EXAMPLE', ''])
    ).toEqual(['udp://a.example', 'udp://b.example']);
  });
});

describe('tracker problems', () => {
  it('quotes a refusal as the tracker gave it, and names the tracker', () => {
    const gone = {
      kind: 'unregistered' as const,
      message: 'Unregistered torrent',
      tracker: 'tracker.example'
    };
    expect(problemLabel(gone)).toBe('not registered');
    expect(problemText(gone)).toBe('tracker.example says: Unregistered torrent');

    const refused = { kind: 'rejected' as const, message: 'Invalid passkey', tracker: null };
    expect(problemLabel(refused)).toBe('tracker refused');
    expect(problemText(refused)).toBe('Its tracker says: Invalid passkey');
  });

  it('says whether one tracker or all of them gave no answer', () => {
    const one = { kind: 'unreachable' as const, message: 'no reply', tracker: 'tracker.example' };
    expect(problemLabel(one)).toBe('tracker not answering');
    expect(problemText(one)).toBe('tracker.example does not answer: no reply');

    const all = {
      kind: 'unreachable' as const,
      message: 'none of its 3 trackers answered',
      tracker: null
    };
    expect(problemLabel(all)).toBe('no tracker answering');
    expect(problemText(all)).toBe('None of its 3 trackers answered');
  });
});

describe('a torrent with no tracker it may use', () => {
  it('is told what leaves its trackers out, and what to do about it', () => {
    const unused = {
      kind: 'unused' as const,
      message:
        'it is only announced to UDP trackers, which are off while nothing but the proxy is used',
      tracker: null
    };
    expect(problemLabel(unused)).toBe('no usable tracker');
    expect(problemText(unused)).toBe(
      'It is only announced to UDP trackers, which are off while nothing but the proxy is used'
    );
    expect(problemAdvice(unused)).toMatch(/HTTP tracker/);
  });
});

describe('tracker status', () => {
  const status = (patch: Partial<TrackerStatus>): TrackerStatus => ({
    url: 'https://tracker.example/announce',
    status: 'waiting',
    message: null,
    unregistered: false,
    at: null,
    seeders: null,
    leechers: null,
    counted_at: null,
    ...patch
  });

  it('puts each outcome in a few words', () => {
    expect(statusText(status({}))).toBe('Not tried yet');
    expect(statusText(status({ status: 'working' }))).toBe('Working');
    expect(statusText(status({ status: 'silent', message: 'host not found' }))).toBe(
      'Host not found'
    );
    expect(statusText(status({ status: 'unused', message: 'Left out' }))).toBe('Not used');
  });

  it('shows a refusal word for word, and says when it means not registered', () => {
    const refused = status({ status: 'rejected', message: 'Invalid passkey' });
    expect(statusText(refused)).toBe('Invalid passkey');
    const gone = status({ status: 'rejected', message: 'Torrent not found', unregistered: true });
    expect(statusText(gone)).toBe('Not registered here: Torrent not found');
  });

  it('gives counts only when a tracker gave them', () => {
    expect(countsText(status({ counted_at: 5 }))).toBeNull();
    expect(countsText(status({ seeders: 1, leechers: 0 }))).toBe('1 seeder · 0 leechers');
    expect(countsText(status({ seeders: 120, leechers: 1 }))).toBe('120 seeders · 1 leecher');
  });
});

describe('editSummary', () => {
  const none = { changed: 0, trackers: 0, skipped: [], failed: [] };

  it('says how many torrents were changed, and how', () => {
    expect(editSummary({ ...none, changed: 3, trackers: 4 }, false)).toEqual({
      text: 'Tracker address changed in 3 torrents',
      tone: 'good',
      detail: undefined
    });
    expect(editSummary({ ...none, changed: 1, trackers: 1 }, true).text).toBe(
      'Tracker removed from 1 torrent'
    );
    expect(editSummary(none, false)).toMatchObject({ text: 'No trackers were changed', tone: 'info' });
  });

  it('does not let the changes hide what was skipped or failed', () => {
    const said = editSummary(
      {
        changed: 2,
        trackers: 2,
        skipped: [{ name: 'A', reason: 'it is private, and this would leave it with no tracker' }],
        failed: [
          { name: 'B', reason: 'the engine would not take it' },
          { name: 'C', reason: 'the engine would not take it' }
        ]
      },
      true
    );
    expect(said.tone).toBe('bad');
    expect(said.detail).toBe(
      '1 torrent left alone: A, it is private, and this would leave it with no tracker · ' +
        '2 torrents keep their trackers: B, the engine would not take it'
    );
  });
});
