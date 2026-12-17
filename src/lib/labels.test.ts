import { describe, expect, it } from 'vitest';
import {
  checkLabelName,
  freeLabelName,
  labelForTrackers,
  limitNotes,
  parseHosts,
  trackerHostKey
} from './labels';
import type { Label } from './types';

const label = (id: string, name: string, patch: Partial<Label> = {}): Label => ({
  id,
  name,
  download_dir: '',
  seed_ratio_limit: null,
  seed_time_limit_minutes: null,
  tracker_hosts: [],
  ...patch
});

describe('tracker hosts', () => {
  it('ignores scheme, port, path and case', () => {
    for (const written of [
      'udp://Tracker.Example.org:6969/announce',
      'https://tracker.example.org/announce?passkey=abc',
      'http://user@TRACKER.example.org:80',
      'tracker.example.org',
      ' tracker.example.org:1337 ',
      'tracker.example.org./announce',
      'tracker.example.org/announce?from=http://elsewhere.example'
    ]) {
      expect(trackerHostKey(written), written).toBe('tracker.example.org');
    }
    expect(trackerHostKey('udp://[2001:DB8::1]:6969/announce')).toBe('2001:db8::1');
    expect(trackerHostKey('2001:db8::1')).toBe('2001:db8::1');
    expect(trackerHostKey('')).toBeNull();
    expect(trackerHostKey('udp://:6969/announce')).toBeNull();
  });

  it('reads a typed list of hosts, each once', () => {
    expect(parseHosts('Tracker.example.org, udp://other.example:80/announce\ntracker.example.org')).toEqual([
      'tracker.example.org',
      'other.example'
    ]);
    expect(parseHosts('  ,  ')).toEqual([]);
  });
});

describe('labels', () => {
  it('picks the first label that lists a tracker the torrent came with', () => {
    const labels = [
      label('films', 'Films', { tracker_hosts: ['tracker.films.example'] }),
      label('linux', 'Linux', { tracker_hosts: ['tracker.linux.example', 'mirror.example'] }),
      label('also', 'Also', { tracker_hosts: ['mirror.example'] })
    ];
    const picked = (...trackers: string[]) => labelForTrackers(labels, trackers)?.id ?? null;

    expect(picked('udp://TRACKER.linux.example:6969/announce')).toBe('linux');
    expect(picked('https://mirror.example/announce')).toBe('linux');
    expect(picked('udp://linux.example:6969/announce')).toBeNull();
    expect(picked()).toBeNull();
  });

  it('refuses a name that is empty or taken, whatever its case', () => {
    const labels = [label('a', 'Films'), label('b', 'Music')];
    expect(checkLabelName(labels, 'b', '  ')).toEqual({ problem: 'A label needs a name.' });
    expect(checkLabelName(labels, 'b', ' films ')).toEqual({
      problem: 'There is already a label called films.'
    });
    expect(checkLabelName(labels, 'a', ' FILMS ')).toEqual({ name: 'FILMS' });
    expect(checkLabelName(labels, 'b', ' Books ')).toEqual({ name: 'Books' });
  });

  it('numbers a new label when the plain name is taken', () => {
    expect(freeLabelName([])).toBe('New label');
    expect(freeLabelName([label('a', 'new label'), label('b', 'New label 2')])).toBe('New label 3');
  });

  it('says only the limits a label sets itself', () => {
    expect(limitNotes(label('a', 'A'))).toEqual([]);
    expect(limitNotes(label('a', 'A', { seed_ratio_limit: 0, seed_time_limit_minutes: 90 }))).toEqual([
      'no ratio limit',
      'seeds for 1.5 hours'
    ]);
    expect(limitNotes(label('a', 'A', { seed_ratio_limit: 2.5, seed_time_limit_minutes: 0 }))).toEqual([
      'seeds to ratio 2.5',
      'no time limit'
    ]);
  });
});
