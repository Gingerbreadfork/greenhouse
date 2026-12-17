import type { LimitsStatus, SpeedSchedule } from './types';
import { speed } from './format';

/** Day names, in the order the schedule numbers them. */
export const DAY_NAMES = ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday'];

/** The days in the order they are offered, Monday first. */
export const WEEK = [1, 2, 3, 4, 5, 6, 0];

/** The keys that switch the slow limits over. */
export const SLOW_LIMITS_KEYS = ['Ctrl', 'L'];

/** Minutes after midnight as a time field holds them, such as "09:00". */
export function timeValue(minute: number): string {
  const two = (n: number) => String(n).padStart(2, '0');
  return `${two(Math.floor(minute / 60))}:${two(minute % 60)}`;
}

/** The minutes after midnight a time field holds, or null when it holds no time. */
export function minutesOf(value: string): number | null {
  const match = /^(\d{1,2}):(\d{2})/.exec(value.trim());
  if (!match) return null;
  const [hours, minutes] = [Number(match[1]), Number(match[2])];
  return hours < 24 && minutes < 60 ? hours * 60 + minutes : null;
}

/** A time of day the way this desktop writes one. */
export function clock(minute: number): string {
  return new Date(2001, 0, 1, Math.floor(minute / 60), minute % 60).toLocaleTimeString([], {
    hour: 'numeric',
    minute: '2-digit'
  });
}

/** A limit in words. */
export function limitText(kbps: number): string {
  return kbps > 0 ? speed(kbps * 1024) : 'no limit';
}

/** A pair of limits in words, such as "1.0 MB/s down, no limit up". */
export function pairText(downloadKbps: number, uploadKbps: number): string {
  if (downloadKbps <= 0 && uploadKbps <= 0) return 'no limits';
  return `${limitText(downloadKbps)} down, ${limitText(uploadKbps)} up`;
}

/** When the switch next changes by itself, such as "until 17:00", or null if it will not. */
export function nextChange(status: LimitsStatus): string | null {
  const next = status.next;
  if (!next) return null;
  const when = next.within_a_day
    ? clock(next.minute)
    : `${DAY_NAMES[next.weekday]} ${clock(next.minute)}`;
  return `${status.slow ? 'until' : 'from'} ${when}`;
}

/** The days in words: "every day", "Monday to Friday", "Saturday and Sunday". */
export function daysText(days: number[]): string {
  const picked = WEEK.filter((day) => days.includes(day));
  if (picked.length === 7) return 'every day';
  const names = picked.map((day) => DAY_NAMES[day]);
  if (names.length <= 1) return names[0] ?? 'no day';
  const from = WEEK.indexOf(picked[0]);
  const run = picked.every((day, i) => WEEK.indexOf(day) === from + i);
  if (run && names.length > 2) return `${names[0]} to ${names.at(-1)}`;
  return `${names.slice(0, -1).join(', ')} and ${names.at(-1)}`;
}

/** What a schedule comes to, in a sentence. */
export function scheduleText(schedule: SpeedSchedule): string {
  if (schedule.days.length === 0) return 'Pick at least one day.';
  const days = daysText(schedule.days);
  const on = days[0].toUpperCase() + days.slice(1);
  const [from, to] = [clock(schedule.from), clock(schedule.to)];
  if (schedule.from === schedule.to) return `${on}, for a whole day from ${from}.`;
  if (schedule.to < schedule.from) return `${on}, from ${from} until ${to} the next day.`;
  return `${on}, from ${from} until ${to}.`;
}
