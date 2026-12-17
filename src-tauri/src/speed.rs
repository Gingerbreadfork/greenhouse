//! Two pairs of speed limits and the switch between them, which is flipped by
//! hand or by a weekly schedule in local time.

use std::num::NonZeroU32;
use std::path::PathBuf;

use chrono::{Datelike, Timelike};
use librqbit::limits::LimitsConfig;
use librqbit::Session;
use serde::{Deserialize, Serialize};

use crate::commands::AppState;
use crate::settings::{write_atomic, Settings};

const MINUTES_IN_DAY: u16 = 24 * 60;

/// A pair of limits in kilobytes per second. 0 means unlimited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub download_kbps: u32,
    pub upload_kbps: u32,
}

impl Limits {
    pub fn config(self) -> LimitsConfig {
        LimitsConfig {
            download_bps: bytes_per_second(self.download_kbps),
            upload_bps: bytes_per_second(self.upload_kbps),
        }
    }
}

fn bytes_per_second(kbps: u32) -> Option<NonZeroU32> {
    NonZeroU32::new(kbps.saturating_mul(1024))
}

/// The pair the settings give for one position of the switch.
pub fn in_force(settings: &Settings, slow: bool) -> Limits {
    if slow {
        Limits {
            download_kbps: settings.slow_download_limit_kbps,
            upload_kbps: settings.slow_upload_limit_kbps,
        }
    } else {
        Limits {
            download_kbps: settings.download_limit_kbps,
            upload_kbps: settings.upload_limit_kbps,
        }
    }
}

/// The weekly window in which the slow limits are in force, in local time.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Schedule {
    pub enabled: bool,
    /// The days a window starts on, from 0 for Sunday to 6 for Saturday.
    pub days: Vec<u8>,
    /// Minutes after midnight.
    pub from: u16,
    /// Minutes after midnight. At or before `from`, it is the next day's.
    pub to: u16,
}

impl Default for Schedule {
    fn default() -> Self {
        Self {
            enabled: false,
            days: vec![1, 2, 3, 4, 5],
            from: 9 * 60,
            to: 17 * 60,
        }
    }
}

impl Schedule {
    /// Puts the days in order, each once, and the times inside a day.
    pub fn tidy(&mut self) {
        self.days.retain(|day| *day < 7);
        self.days.sort_unstable();
        self.days.dedup();
        self.from %= MINUTES_IN_DAY;
        self.to %= MINUTES_IN_DAY;
    }

    fn active(&self) -> bool {
        self.enabled && self.days.iter().any(|day| *day < 7)
    }

    /// Whether a minute is inside a window. A window that runs past midnight
    /// belongs to the day it starts on.
    pub fn contains(&self, at: LocalTime) -> bool {
        if !self.active() {
            return false;
        }
        let (from, to) = (self.from % MINUTES_IN_DAY, self.to % MINUTES_IN_DAY);
        let today = self.days.contains(&at.weekday());
        if from < to {
            return today && (from..to).contains(&at.minute);
        }
        let yesterday = self.days.contains(&((at.weekday() + 6) % 7));
        (today && at.minute >= from) || (yesterday && at.minute < to)
    }

    /// The minutes on these days at which a window starts or ends, in order.
    /// Windows that run into each other have no turn between them.
    fn turns(&self, first_day: i64, last_day: i64) -> impl Iterator<Item = LocalTime> + '_ {
        let (from, to) = (self.from % MINUTES_IN_DAY, self.to % MINUTES_IN_DAY);
        let times = [from.min(to), from.max(to)];
        (first_day..=last_day)
            .flat_map(move |day| times.map(|minute| LocalTime { day, minute }))
            .filter(|at| self.contains(*at) != self.contains(at.minute_before()))
    }

    /// Whether a window started or ended after `since`, up to `now`.
    fn turned(&self, since: LocalTime, now: LocalTime) -> bool {
        // A week holds every window there is.
        let first_day = since.day.max(now.day - 7);
        self.turns(first_day, now.day).any(|at| at > since && at <= now)
    }

    /// The next minute after `now` at which the schedule turns to `slow`.
    fn next_turn(&self, now: LocalTime, slow: bool) -> Option<LocalTime> {
        self.turns(now.day, now.day + 7)
            .find(|at| *at > now && self.contains(*at) == slow)
    }
}

/// A minute of local time: the day, counted from 1 January 1970, and the
/// minute of that day.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct LocalTime {
    pub day: i64,
    pub minute: u16,
}

/// 1 January 1970, in days counted from the year 1.
const EPOCH_DAY: i64 = 719_163;

impl LocalTime {
    /// The time on the clock here, as the system gives it.
    pub fn now() -> Self {
        Self::of(&chrono::Local::now())
    }

    fn of(time: &(impl Datelike + Timelike)) -> Self {
        Self {
            day: i64::from(time.num_days_from_ce()) - EPOCH_DAY,
            minute: (time.hour() * 60 + time.minute()) as u16,
        }
    }

    /// From 0 for Sunday to 6 for Saturday.
    pub fn weekday(self) -> u8 {
        // 1 January 1970 was a Thursday.
        (self.day + 4).rem_euclid(7) as u8
    }

    fn minute_before(self) -> Self {
        match self.minute {
            0 => Self { day: self.day - 1, minute: MINUTES_IN_DAY - 1 },
            minute => Self { day: self.day, minute: minute - 1 },
        }
    }
}

/// Where the switch stands.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Position {
    /// Whether the slow limits are in force.
    pub slow: bool,
    /// When it was put against the schedule by hand. That choice holds until
    /// the schedule next turns.
    pub held_since: Option<LocalTime>,
}

/// Where the switch stands at `now`. The schedule flips it when a window
/// starts or ends, and a choice made by hand holds until the next time one
/// does. With no schedule it stays where it was put.
pub fn decide(schedule: &Schedule, position: Position, now: LocalTime) -> Position {
    if !schedule.active() {
        return Position { held_since: None, ..position };
    }
    match position.held_since {
        // The clock was set back, so the choice holds from here instead.
        Some(since) if now < since => Position { held_since: Some(now), ..position },
        Some(since) if !schedule.turned(since, now) => position,
        _ => Position { slow: schedule.contains(now), held_since: None },
    }
}

/// The switch as someone has just put it.
pub fn by_hand(schedule: &Schedule, slow: bool, now: LocalTime) -> Position {
    let against = schedule.active() && schedule.contains(now) != slow;
    Position { slow, held_since: against.then_some(now) }
}

/// When the schedule next flips the switch.
#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
pub struct Change {
    /// From 0 for Sunday to 6 for Saturday.
    pub weekday: u8,
    /// Minutes after midnight, local time.
    pub minute: u16,
    /// Less than a day away, so the time alone says when.
    pub within_a_day: bool,
}

/// What the window and the tray are told about the limits.
#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
pub struct Status {
    /// Whether the slow limits are in force.
    pub slow: bool,
    /// The limits in force, in kilobytes per second. 0 means unlimited.
    pub download_kbps: u32,
    pub upload_kbps: u32,
    /// When the schedule next flips the switch, if it ever will.
    pub next: Option<Change>,
}

impl Status {
    pub fn limits(&self) -> Limits {
        Limits { download_kbps: self.download_kbps, upload_kbps: self.upload_kbps }
    }
}

pub fn status(settings: &Settings, position: Position, now: LocalTime) -> Status {
    let limits = in_force(settings, position.slow);
    let next = settings.speed_schedule.next_turn(now, !position.slow);
    Status {
        slow: position.slow,
        download_kbps: limits.download_kbps,
        upload_kbps: limits.upload_kbps,
        next: next.map(|at| Change {
            weekday: at.weekday(),
            minute: at.minute,
            within_a_day: at.day == now.day || (at.day == now.day + 1 && at.minute <= now.minute),
        }),
    }
}

/// The switch as the app holds it, kept on disk so it is where it was left.
pub struct Switch {
    position: Position,
    status: Status,
    file: PathBuf,
}

impl Switch {
    /// Reads where the switch was left and lets the schedule have its say.
    pub fn load(file: PathBuf, settings: &Settings, now: LocalTime) -> Self {
        let left: Position = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let mut switch = Self { position: left, status: status(settings, left, now), file };
        switch.put(decide(&settings.speed_schedule, left, now), settings, now);
        switch
    }

    fn save(&self) {
        if let Ok(json) = serde_json::to_vec_pretty(&self.position) {
            let _ = write_atomic(&self.file, json);
        }
    }

    pub fn status(&self) -> Status {
        self.status
    }

    fn put(&mut self, position: Position, settings: &Settings, now: LocalTime) -> Status {
        if position != self.position {
            self.position = position;
            self.save();
        }
        self.status = status(settings, position, now);
        self.status
    }

    /// Lets go of a choice made by hand, so the schedule decides again.
    pub fn release(&mut self) {
        if self.position.held_since.take().is_some() {
            self.save();
        }
    }
}

/// Gives the engine the pair in force. Every change to the limits, the
/// switch, the schedule or the engine itself ends here.
pub fn apply(state: &AppState) -> Status {
    apply_at(state, LocalTime::now())
}

pub fn apply_at(state: &AppState, now: LocalTime) -> Status {
    let settings = state.settings.read();
    let mut switch = state.speed.lock();
    let position = decide(&settings.speed_schedule, switch.position, now);
    let status = switch.put(position, &settings, now);
    give(&state.session(), status.limits());
    status
}

/// Puts the switch where someone asked for it.
pub fn set_by_hand(state: &AppState, slow: bool) -> Status {
    set_by_hand_at(state, slow, LocalTime::now())
}

pub fn set_by_hand_at(state: &AppState, slow: bool, now: LocalTime) -> Status {
    let settings = state.settings.read();
    let mut switch = state.speed.lock();
    let position = by_hand(&settings.speed_schedule, slow, now);
    let status = switch.put(position, &settings, now);
    give(&state.session(), status.limits());
    status
}

/// Changes only what differs, since setting a limit starts its count afresh.
fn give(session: &Session, limits: Limits) {
    let wanted = limits.config();
    let current = session.ratelimits.get_config();
    if current.download_bps != wanted.download_bps {
        session.ratelimits.set_download_bps(wanted.download_bps);
    }
    if current.upload_bps != wanted.upload_bps {
        session.ratelimits.set_upload_bps(wanted.upload_bps);
    }
}

/// A minute written as "2026-03-09 17:00", for tests.
#[cfg(test)]
pub fn at(text: &str) -> LocalTime {
    LocalTime::of(&chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    const WEEKDAYS: [u8; 5] = [1, 2, 3, 4, 5];

    fn window(days: &[u8], from: &str, to: &str) -> Schedule {
        let minutes = |text: &str| at(&format!("2026-03-09 {text}")).minute;
        Schedule { enabled: true, days: days.to_vec(), from: minutes(from), to: minutes(to) }
    }

    fn slow() -> Position {
        Position { slow: true, held_since: None }
    }

    fn fast() -> Position {
        Position::default()
    }

    /// Where the switch ends up when the clock is looked at each minute.
    fn watched(schedule: &Schedule, mut position: Position, from: &str, to: &str) -> Position {
        let (mut now, end) = (at(from), at(to));
        while now <= end {
            position = decide(schedule, position, now);
            now = match now.minute + 1 {
                MINUTES_IN_DAY => LocalTime { day: now.day + 1, minute: 0 },
                minute => LocalTime { minute, ..now },
            };
        }
        position
    }

    #[test]
    fn a_minute_knows_its_day_of_the_week() {
        assert_eq!(at("1970-01-01 00:00"), LocalTime { day: 0, minute: 0 });
        assert_eq!(at("1970-01-01 00:00").weekday(), 4);
        assert_eq!(at("1969-12-28 23:59").weekday(), 0);
        // 9 March 2026 is a Monday.
        assert_eq!(at("2026-03-09 13:05").weekday(), 1);
        assert_eq!(at("2026-03-09 13:05").minute, 785);
        assert_eq!(at("2026-03-15 00:00").weekday(), 0);
        assert_eq!(at("2026-03-10 00:00").minute_before(), at("2026-03-09 23:59"));
        assert!(at("2026-03-09 23:59") < at("2026-03-10 00:00"));
    }

    #[test]
    fn a_window_within_a_day_holds_from_its_start_until_its_end() {
        let office = window(&WEEKDAYS, "09:00", "17:00");
        assert!(!office.contains(at("2026-03-09 08:59")));
        assert!(office.contains(at("2026-03-09 09:00")));
        assert!(office.contains(at("2026-03-09 16:59")));
        assert!(!office.contains(at("2026-03-09 17:00")));
        assert!(office.contains(at("2026-03-13 12:00")));

        // Saturday and Sunday are not picked.
        assert!(!office.contains(at("2026-03-14 12:00")));
        assert!(!office.contains(at("2026-03-15 12:00")));

        assert_eq!(decide(&office, fast(), at("2026-03-09 08:59")), fast());
        assert_eq!(decide(&office, fast(), at("2026-03-09 09:00")), slow());
        assert_eq!(decide(&office, slow(), at("2026-03-09 16:59")), slow());
        assert_eq!(decide(&office, slow(), at("2026-03-09 17:00")), fast());
        assert_eq!(decide(&office, slow(), at("2026-03-14 12:00")), fast());
    }

    #[test]
    fn a_window_over_midnight_belongs_to_the_day_it_starts_on() {
        let nights = window(&WEEKDAYS, "22:00", "07:00");
        assert!(!nights.contains(at("2026-03-09 21:59")));
        assert!(nights.contains(at("2026-03-09 22:00")));
        assert!(nights.contains(at("2026-03-10 00:00")));
        assert!(nights.contains(at("2026-03-10 06:59")));
        assert!(!nights.contains(at("2026-03-10 07:00")));

        // Friday's window runs into Saturday morning, and Saturday has none.
        assert!(nights.contains(at("2026-03-14 03:00")));
        assert!(!nights.contains(at("2026-03-14 07:00")));
        assert!(!nights.contains(at("2026-03-14 23:00")));
        // Sunday has none, so Monday morning is outside.
        assert!(!nights.contains(at("2026-03-16 03:00")));

        assert_eq!(decide(&nights, fast(), at("2026-03-09 22:00")), slow());
        assert_eq!(decide(&nights, slow(), at("2026-03-10 06:59")), slow());
        assert_eq!(decide(&nights, slow(), at("2026-03-10 07:00")), fast());
    }

    #[test]
    fn the_same_time_twice_is_a_whole_day() {
        let monday = window(&[1], "09:00", "09:00");
        assert!(!monday.contains(at("2026-03-09 08:59")));
        assert!(monday.contains(at("2026-03-09 09:00")));
        assert!(monday.contains(at("2026-03-10 08:59")));
        assert!(!monday.contains(at("2026-03-10 09:00")));

        // Every day, all day, never turns.
        let always = window(&[0, 1, 2, 3, 4, 5, 6], "00:00", "00:00");
        assert!(always.contains(at("2026-03-09 00:00")));
        assert!(always.turns(at("2026-03-09 00:00").day, at("2026-03-16 00:00").day).next().is_none());
    }

    #[test]
    fn a_schedule_that_is_off_or_has_no_days_leaves_the_switch_alone() {
        let off = Schedule { enabled: false, ..window(&WEEKDAYS, "09:00", "17:00") };
        let no_days = window(&[], "09:00", "17:00");
        let noon = at("2026-03-09 12:00");
        for schedule in [&off, &no_days] {
            assert!(!schedule.contains(noon));
            assert_eq!(decide(schedule, slow(), noon), slow());
            assert_eq!(decide(schedule, fast(), noon), fast());
            assert_eq!(by_hand(schedule, true, noon), slow());
        }
    }

    #[test]
    fn the_switch_follows_the_schedule_through_a_week() {
        let office = window(&WEEKDAYS, "09:00", "17:00");
        let week = |until| watched(&office, fast(), "2026-03-09 00:00", until);
        assert_eq!(week("2026-03-09 08:59"), fast());
        assert_eq!(week("2026-03-09 09:00"), slow());
        assert_eq!(week("2026-03-09 17:00"), fast());
        assert_eq!(week("2026-03-13 16:59"), slow());
        assert_eq!(week("2026-03-15 23:59"), fast());
        assert_eq!(week("2026-03-16 09:00"), slow());
    }

    #[test]
    fn a_choice_by_hand_holds_until_the_schedule_next_turns() {
        let office = window(&WEEKDAYS, "09:00", "17:00");

        // Switched off inside the window.
        let off = by_hand(&office, false, at("2026-03-09 10:00"));
        assert_eq!(off, Position { slow: false, held_since: Some(at("2026-03-09 10:00")) });
        assert_eq!(watched(&office, off, "2026-03-09 10:00", "2026-03-09 16:59"), off);
        assert_eq!(watched(&office, off, "2026-03-09 10:00", "2026-03-09 17:00"), fast());
        assert_eq!(watched(&office, off, "2026-03-09 10:00", "2026-03-10 09:00"), slow());

        // Switched on outside it.
        let on = by_hand(&office, true, at("2026-03-09 20:00"));
        assert_eq!(on.held_since, Some(at("2026-03-09 20:00")));
        assert_eq!(watched(&office, on, "2026-03-09 20:00", "2026-03-10 08:59"), on);
        assert_eq!(watched(&office, on, "2026-03-09 20:00", "2026-03-10 09:00"), slow());
        assert_eq!(watched(&office, on, "2026-03-09 20:00", "2026-03-10 17:00"), fast());

        // Put back the way the schedule has it, there is nothing left to hold.
        assert_eq!(by_hand(&office, true, at("2026-03-09 10:30")), slow());
        assert_eq!(by_hand(&office, false, at("2026-03-09 20:30")), fast());
    }

    #[test]
    fn a_turn_nobody_was_watching_still_ends_a_choice_by_hand() {
        let office = window(&WEEKDAYS, "09:00", "17:00");
        let off = by_hand(&office, false, at("2026-03-09 10:00"));
        assert_eq!(decide(&office, off, at("2026-03-09 18:30")), fast());
        // A whole window went by overnight and the next has started.
        assert_eq!(decide(&office, off, at("2026-03-10 10:00")), slow());

        let on = by_hand(&office, true, at("2026-03-09 20:00"));
        // One started and ended while the machine slept.
        assert_eq!(decide(&office, on, at("2026-03-10 20:00")), fast());
        assert_eq!(decide(&office, on, at("2026-06-01 20:00")), fast());
        // Over a weekend nothing turns, so the choice still holds.
        let friday = by_hand(&office, true, at("2026-03-13 18:00"));
        assert_eq!(decide(&office, friday, at("2026-03-16 08:59")), friday);
    }

    #[test]
    fn starting_inside_a_window_starts_slow() {
        let nights = window(&WEEKDAYS, "22:00", "07:00");
        assert_eq!(decide(&nights, fast(), at("2026-03-10 02:00")), slow());
        assert_eq!(decide(&nights, slow(), at("2026-03-10 12:00")), fast());

        let dir = std::env::temp_dir().join(format!("gh-speed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("speed-limits.json");
        let settings = Settings { speed_schedule: nights, ..Default::default() };

        let started = Switch::load(file.clone(), &settings, at("2026-03-10 02:00"));
        assert!(started.status().slow);
        assert_eq!(started.status().limits(), Limits { download_kbps: 1024, upload_kbps: 256 });

        // Left on by hand with no schedule, it comes back on.
        let plain = Settings::default();
        let mut left = Switch::load(file.clone(), &plain, at("2026-03-10 12:00"));
        assert!(left.status().slow);
        left.put(by_hand(&plain.speed_schedule, false, at("2026-03-10 12:01")), &plain, at("2026-03-10 12:01"));
        assert!(!Switch::load(file.clone(), &plain, at("2026-03-10 12:02")).status().slow);

        // A choice by hand is kept across a restart inside the same window.
        let mut held = Switch::load(file.clone(), &settings, at("2026-03-10 23:00"));
        assert!(held.status().slow);
        let off = by_hand(&settings.speed_schedule, false, at("2026-03-10 23:05"));
        held.put(off, &settings, at("2026-03-10 23:05"));
        assert!(!Switch::load(file.clone(), &settings, at("2026-03-11 06:00")).status().slow);
        assert!(Switch::load(file.clone(), &settings, at("2026-03-11 23:00")).status().slow);

        // A file that cannot be read is the switch off.
        std::fs::write(&file, b"not json").unwrap();
        assert!(!Switch::load(file, &plain, at("2026-03-10 12:00")).status().slow);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The clock goes from 01:59 straight to 03:00.
    #[test]
    fn a_window_edge_the_clock_skips_in_spring_still_turns_the_switch() {
        let (before, after) = (at("2026-03-29 01:59"), at("2026-03-29 03:00"));
        let every_day = [0, 1, 2, 3, 4, 5, 6];

        let starts_in_the_gap = window(&every_day, "02:30", "06:00");
        assert_eq!(decide(&starts_in_the_gap, fast(), before), fast());
        assert_eq!(decide(&starts_in_the_gap, fast(), after), slow());

        let ends_in_the_gap = window(&every_day, "22:00", "02:30");
        assert_eq!(decide(&ends_in_the_gap, slow(), before), slow());
        assert_eq!(decide(&ends_in_the_gap, slow(), after), fast());

        // A window that is all inside the gap does not happen that night,
        // and a choice by hand does not outlast it.
        let all_in_the_gap = window(&every_day, "02:15", "02:45");
        assert_eq!(decide(&all_in_the_gap, fast(), after), fast());
        let on = by_hand(&all_in_the_gap, true, at("2026-03-29 01:50"));
        assert_eq!(decide(&all_in_the_gap, on, before), on);
        assert_eq!(decide(&all_in_the_gap, on, after), fast());
    }

    /// The clock goes from 02:59 back to 02:00.
    #[test]
    fn an_hour_the_clock_repeats_in_autumn_is_read_as_the_clock_shows_it() {
        let nights = window(&[0, 1, 2, 3, 4, 5, 6], "22:00", "02:30");
        let first = watched(&nights, slow(), "2026-10-25 02:00", "2026-10-25 02:59");
        assert_eq!(first, fast());
        // 02:00 comes round again, inside the window, until 02:30 does too.
        assert_eq!(decide(&nights, first, at("2026-10-25 02:00")), slow());
        assert_eq!(watched(&nights, first, "2026-10-25 02:00", "2026-10-25 02:30"), fast());

        // A choice made in the first pass holds into the second, to its turn.
        let on = by_hand(&nights, true, at("2026-10-25 02:40"));
        let again = decide(&nights, on, at("2026-10-25 02:00"));
        assert_eq!(again, Position { slow: true, held_since: Some(at("2026-10-25 02:00")) });
        assert_eq!(watched(&nights, again, "2026-10-25 02:01", "2026-10-25 02:29"), again);
        assert_eq!(decide(&nights, again, at("2026-10-25 02:30")), fast());
    }

    #[test]
    fn a_clock_that_is_set_does_not_leave_the_switch_stuck() {
        let office = window(&WEEKDAYS, "09:00", "17:00");

        // Set back a long way, a choice by hand lasts to the next turn only.
        let off = by_hand(&office, false, at("2027-01-04 10:00"));
        let back = decide(&office, off, at("2026-03-09 10:00"));
        assert_eq!(back, Position { slow: false, held_since: Some(at("2026-03-09 10:00")) });
        assert_eq!(decide(&office, back, at("2026-03-09 17:00")), fast());
        assert_eq!(decide(&office, back, at("2026-03-10 09:00")), slow());

        // Set forward, it has long been over.
        assert_eq!(decide(&office, off, at("2028-01-03 10:00")), slow());

        // With no choice by hand the clock alone decides, whichever way it went.
        assert_eq!(decide(&office, slow(), at("2026-03-08 12:00")), fast());
        assert_eq!(decide(&office, fast(), at("2030-03-11 12:00")), slow());
    }

    #[test]
    fn the_status_says_when_the_switch_next_changes_by_itself() {
        let settings = Settings {
            speed_schedule: window(&WEEKDAYS, "09:00", "17:00"),
            ..Default::default()
        };
        let next = |position, now| status(&settings, position, at(now)).next;
        let change = |weekday, minute, within_a_day| Some(Change { weekday, minute, within_a_day });

        assert_eq!(next(slow(), "2026-03-09 10:00"), change(1, 17 * 60, true));
        assert_eq!(next(fast(), "2026-03-09 18:00"), change(2, 9 * 60, true));
        assert_eq!(next(fast(), "2026-03-09 08:00"), change(1, 9 * 60, true));
        // From Friday evening the next one is Monday morning.
        assert_eq!(next(fast(), "2026-03-13 18:00"), change(1, 9 * 60, false));
        assert_eq!(next(fast(), "2026-03-15 09:00"), change(1, 9 * 60, true));
        assert_eq!(next(fast(), "2026-03-15 08:59"), change(1, 9 * 60, false));

        // Held off inside the window, it comes on when the next one starts.
        let off = by_hand(&settings.speed_schedule, false, at("2026-03-09 10:00"));
        assert_eq!(next(off, "2026-03-09 10:00"), change(2, 9 * 60, true));
        // Held on outside it, it goes off when the next one ends.
        let on = by_hand(&settings.speed_schedule, true, at("2026-03-09 20:00"));
        assert_eq!(next(on, "2026-03-09 20:00"), change(2, 17 * 60, true));

        let plain = Settings::default();
        assert_eq!(status(&plain, slow(), at("2026-03-09 10:00")).next, None);
        let always = Settings {
            speed_schedule: window(&[0, 1, 2, 3, 4, 5, 6], "00:00", "00:00"),
            ..Default::default()
        };
        assert_eq!(status(&always, slow(), at("2026-03-09 10:00")).next, None);
    }

    #[test]
    fn each_position_of_the_switch_has_its_own_pair() {
        let settings = Settings {
            download_limit_kbps: 0,
            upload_limit_kbps: 4096,
            slow_download_limit_kbps: 512,
            slow_upload_limit_kbps: 0,
            ..Default::default()
        };
        let usual = in_force(&settings, false);
        let slowed = in_force(&settings, true);
        assert_eq!(usual, Limits { download_kbps: 0, upload_kbps: 4096 });
        assert_eq!(slowed, Limits { download_kbps: 512, upload_kbps: 0 });

        let bps = |limit: Option<NonZeroU32>| limit.map(NonZeroU32::get);
        assert_eq!(bps(usual.config().download_bps), None);
        assert_eq!(bps(usual.config().upload_bps), Some(4096 * 1024));
        assert_eq!(bps(slowed.config().download_bps), Some(512 * 1024));
        assert_eq!(bps(slowed.config().upload_bps), None);
        let huge = Limits { download_kbps: u32::MAX, upload_kbps: 1 };
        assert_eq!(bps(huge.config().download_bps), Some(u32::MAX));

        let reported = status(&settings, slow(), at("2026-03-09 10:00"));
        assert_eq!((reported.slow, reported.limits()), (true, slowed));
    }

    #[test]
    fn a_schedule_is_put_in_order_before_it_is_saved() {
        let mut schedule = Schedule { enabled: true, days: vec![5, 1, 9, 1, 0], from: 1500, to: 1440 };
        schedule.tidy();
        assert_eq!(schedule, Schedule { enabled: true, days: vec![0, 1, 5], from: 60, to: 0 });
    }

    /// The window reads this as `LimitsStatus` in `src/lib/types.ts`.
    #[test]
    fn the_status_is_told_in_the_agreed_shape() {
        let settings = Settings {
            speed_schedule: window(&WEEKDAYS, "09:00", "17:00"),
            ..Default::default()
        };
        let told = serde_json::to_value(status(&settings, slow(), at("2026-03-09 10:00"))).unwrap();
        assert_eq!(
            told,
            serde_json::json!({
                "slow": true,
                "download_kbps": 1024,
                "upload_kbps": 256,
                "next": { "weekday": 1, "minute": 1020, "within_a_day": true }
            })
        );
        let kept = serde_json::to_value(by_hand(&settings.speed_schedule, false, at("1970-01-02 09:30")));
        assert_eq!(
            kept.unwrap(),
            serde_json::json!({ "slow": false, "held_since": { "day": 1, "minute": 570 } })
        );
    }

    /// Local time is worked out the way the system does it, summer and
    /// winter: every quarter of an hour for a year either side of now.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_clock_read_is_the_one_the_system_shows() {
        use chrono::TimeZone;
        use std::io::Write;

        let now = chrono::Utc::now().timestamp();
        let instants: Vec<i64> = (-35_040..=35_040).map(|quarter| now + quarter * 900).collect();
        let mut date = std::process::Command::new("date")
            .args(["-f", "-", "+%Y-%m-%d %H:%M %w"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let asked: String = instants.iter().map(|secs| format!("@{secs}\n")).collect();
        let mut stdin = date.stdin.take().unwrap();
        let writing = std::thread::spawn(move || stdin.write_all(asked.as_bytes()).unwrap());
        let said = String::from_utf8(date.wait_with_output().unwrap().stdout).unwrap();
        writing.join().unwrap();

        let lines: Vec<&str> = said.lines().collect();
        assert_eq!(lines.len(), instants.len());
        for (secs, line) in instants.iter().zip(lines) {
            let ours = LocalTime::of(&chrono::Local.timestamp_opt(*secs, 0).unwrap());
            let (minute, weekday) = line.rsplit_once(' ').unwrap();
            assert_eq!((ours, ours.weekday()), (at(minute), weekday.parse().unwrap()), "at {secs}");
        }
    }

    /// Local time is a whole number of quarter hours from UTC, at most 14
    /// hours either way.
    #[test]
    fn the_clock_read_is_a_plausible_local_time() {
        let utc = LocalTime::of(&chrono::Utc::now());
        let local = LocalTime::now();
        let ahead = (local.day - utc.day) * 1440 + i64::from(local.minute) - i64::from(utc.minute);
        assert!((-14 * 60..=14 * 60 + 1).contains(&ahead), "{ahead} minutes from UTC");
        assert!(ahead.rem_euclid(15) <= 1, "{ahead} minutes from UTC");
    }
}
