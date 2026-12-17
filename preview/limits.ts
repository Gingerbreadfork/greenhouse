import type { LimitsStatus, Settings, SpeedSchedule } from '../src/lib/types';

/** Where the preview's switch stands, and since when it has been held by hand. */
export interface Position {
  slow: boolean;
  held: number | null;
}

const MINUTE = 60_000;
const WEEK = 8 * 24 * 60;

const active = (schedule: SpeedSchedule) => schedule.enabled && schedule.days.length > 0;

/** Whether a moment is inside a window, as the engine works it out. */
function inside(schedule: SpeedSchedule, at: number): boolean {
  if (!active(schedule)) return false;
  const date = new Date(at);
  const minute = date.getHours() * 60 + date.getMinutes();
  const today = schedule.days.includes(date.getDay());
  if (schedule.from < schedule.to) return today && minute >= schedule.from && minute < schedule.to;
  const yesterday = schedule.days.includes((date.getDay() + 6) % 7);
  return (today && minute >= schedule.from) || (yesterday && minute < schedule.to);
}

/** The first minute after `since`, up to `until`, at which a window starts or ends. */
function turn(schedule: SpeedSchedule, since: number, until: number, to?: boolean): number | null {
  if (!active(schedule)) return null;
  let at = Math.floor(since / MINUTE) * MINUTE + MINUTE;
  for (let i = 0; i < WEEK && at <= until; i += 1, at += MINUTE) {
    const now = inside(schedule, at);
    if (now !== inside(schedule, at - MINUTE) && (to === undefined || now === to)) return at;
  }
  return null;
}

/** Where the switch stands now: the schedule flips it unless a choice by hand still holds. */
export function decide(schedule: SpeedSchedule, position: Position, now: number): Position {
  if (!active(schedule)) return { slow: position.slow, held: null };
  if (position.held !== null && turn(schedule, position.held, now) === null) return position;
  return { slow: inside(schedule, now), held: null };
}

export function byHand(schedule: SpeedSchedule, slow: boolean, now: number): Position {
  const against = active(schedule) && inside(schedule, now) !== slow;
  return { slow, held: against ? now : null };
}

export function statusOf(settings: Settings, position: Position, now: number): LimitsStatus {
  const next = turn(settings.speed_schedule, now, now + WEEK * MINUTE, !position.slow);
  const at = next === null ? null : new Date(next);
  return {
    slow: position.slow,
    download_kbps: position.slow ? settings.slow_download_limit_kbps : settings.download_limit_kbps,
    upload_kbps: position.slow ? settings.slow_upload_limit_kbps : settings.upload_limit_kbps,
    next: at && {
      weekday: at.getDay(),
      minute: at.getHours() * 60 + at.getMinutes(),
      within_a_day: next! - now <= 24 * 60 * MINUTE
    }
  };
}

/** A window that started an hour ago and ends on the hour after next, every day. */
export function scheduleAround(now: number): SpeedSchedule {
  const hour = new Date(now).getHours();
  return {
    enabled: true,
    days: [0, 1, 2, 3, 4, 5, 6],
    from: ((hour + 23) % 24) * 60,
    to: ((hour + 2) % 24) * 60
  };
}
