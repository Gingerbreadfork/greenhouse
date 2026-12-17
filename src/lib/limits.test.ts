import { describe, expect, it } from 'vitest';
import {
  clock,
  daysText,
  minutesOf,
  nextChange,
  pairText,
  scheduleText,
  timeValue
} from './limits';
import type { LimitsStatus, SpeedSchedule } from './types';

const status = (slow: boolean, next: LimitsStatus['next']): LimitsStatus => ({
  slow,
  download_kbps: 1024,
  upload_kbps: 256,
  next
});

const schedule = (days: number[], from: number, to: number): SpeedSchedule => ({
  enabled: true,
  days,
  from,
  to
});

describe('speed limits in words', () => {
  it('reads and writes the times a time field holds', () => {
    expect(timeValue(0)).toBe('00:00');
    expect(timeValue(9 * 60 + 5)).toBe('09:05');
    expect(timeValue(23 * 60 + 59)).toBe('23:59');

    expect(minutesOf('09:05')).toBe(545);
    expect(minutesOf('22:00:00')).toBe(1320);
    expect(minutesOf('7:30')).toBe(450);
    expect(minutesOf('')).toBeNull();
    expect(minutesOf('24:00')).toBeNull();
    expect(minutesOf('12:60')).toBeNull();
    expect(minutesOf('soon')).toBeNull();
  });

  it('names a pair of limits, either of which may be none', () => {
    expect(pairText(1024, 256)).toBe('1.0 MB/s down, 256 KB/s up');
    expect(pairText(0, 256)).toBe('no limit down, 256 KB/s up');
    expect(pairText(512, 0)).toBe('512 KB/s down, no limit up');
    expect(pairText(0, 0)).toBe('no limits');
  });

  it('says when the switch next changes by itself', () => {
    const five = { weekday: 1, minute: 17 * 60, within_a_day: true };
    expect(nextChange(status(true, five))).toBe(`until ${clock(17 * 60)}`);
    expect(nextChange(status(false, five))).toBe(`from ${clock(17 * 60)}`);

    // Further off than a day, the time alone would not say which day.
    const monday = { weekday: 1, minute: 9 * 60, within_a_day: false };
    expect(nextChange(status(false, monday))).toBe(`from Monday ${clock(9 * 60)}`);
    expect(nextChange(status(true, null))).toBeNull();
  });

  it('names the days, Monday first', () => {
    expect(daysText([0, 1, 2, 3, 4, 5, 6])).toBe('every day');
    expect(daysText([5, 4, 3, 2, 1])).toBe('Monday to Friday');
    expect(daysText([0, 6])).toBe('Saturday and Sunday');
    expect(daysText([5, 6, 0])).toBe('Friday to Sunday');
    expect(daysText([1, 3, 5])).toBe('Monday, Wednesday and Friday');
    expect(daysText([1, 2])).toBe('Monday and Tuesday');
    expect(daysText([3])).toBe('Wednesday');
  });

  it('puts a schedule in a sentence', () => {
    const [nine, five] = [clock(9 * 60), clock(17 * 60)];
    const [ten, seven] = [clock(22 * 60), clock(7 * 60)];
    expect(scheduleText(schedule([1, 2, 3, 4, 5], 540, 1020))).toBe(
      `Monday to Friday, from ${nine} until ${five}.`
    );
    expect(scheduleText(schedule([0, 1, 2, 3, 4, 5, 6], 1320, 420))).toBe(
      `Every day, from ${ten} until ${seven} the next day.`
    );
    expect(scheduleText(schedule([6], 540, 540))).toBe(`Saturday, for a whole day from ${nine}.`);
    expect(scheduleText(schedule([], 540, 1020))).toBe('Pick at least one day.');
  });
});
