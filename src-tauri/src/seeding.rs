//! Running totals of what each torrent has uploaded and how long it has
//! seeded. The engine's own counters start again on every pause and launch.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::engine::TorrentRow;

/// When a torrent stops seeding. Zero in either place means never.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SeedLimits {
    pub ratio: f64,
    pub minutes: u32,
}

#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct SeedRecord {
    pub uploaded: u64,
    pub seeded_ms: u64,
    /// Seeding limits have already stopped this torrent once, so resuming it
    /// by hand is left alone.
    pub done: bool,
}

#[derive(Default)]
pub struct SeedLedger {
    records: HashMap<String, SeedRecord>,
    /// The engine's upload counter for each torrent at the last reading.
    last_seen: HashMap<String, u64>,
    dirty: bool,
}

impl SeedLedger {
    pub fn load(file: &Path) -> Self {
        let records = std::fs::read_to_string(file)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Self {
            records,
            ..Default::default()
        }
    }

    pub fn save_if_dirty(&mut self, file: &Path) {
        if !self.dirty {
            return;
        }
        if let Ok(text) = serde_json::to_string(&self.records) {
            if crate::settings::write_atomic(file, text).is_ok() {
                self.dirty = false;
            }
        }
    }

    /// Folds one reading of the engine's counters into the totals.
    pub fn record(&mut self, row: &TorrentRow, elapsed_ms: u64) {
        let last = self
            .last_seen
            .insert(row.info_hash.clone(), row.uploaded_bytes)
            .unwrap_or(0);
        // A counter below the last reading means the engine started it again.
        let gained = if row.uploaded_bytes >= last {
            row.uploaded_bytes - last
        } else {
            row.uploaded_bytes
        };
        let seeding = row.state == "seeding";
        if gained == 0 && !seeding {
            return;
        }
        let record = self.records.entry(row.info_hash.clone()).or_default();
        record.uploaded += gained;
        if seeding {
            record.seeded_ms += elapsed_ms;
        }
        self.dirty = true;
    }

    /// Replaces the engine's per-run upload figures with the running totals.
    pub fn overlay(&self, rows: &mut [TorrentRow]) {
        for row in rows {
            if let Some(record) = self.records.get(&row.info_hash) {
                row.uploaded_bytes = row.uploaded_bytes.max(record.uploaded);
                row.ratio = ratio(row.uploaded_bytes, row.progress_bytes);
            }
        }
    }

    /// The limit a seeding torrent has reached, if any, in words.
    pub fn limit_reached(&self, row: &TorrentRow, limits: SeedLimits) -> Option<String> {
        if row.state != "seeding" {
            return None;
        }
        let record = self.records.get(&row.info_hash).filter(|r| !r.done)?;
        over_limit(record, row, limits)
    }

    /// Puts a torrent the limits stopped back under them once it is short of
    /// every limit again, as it is after a limit is raised.
    pub fn rearm(&mut self, row: &TorrentRow, limits: SeedLimits) {
        if limits.ratio <= 0.0 && limits.minutes == 0 {
            return;
        }
        let Some(record) = self.records.get_mut(&row.info_hash).filter(|r| r.done) else {
            return;
        };
        if over_limit(record, row, limits).is_none() {
            record.done = false;
            self.dirty = true;
        }
    }

    pub fn mark_done(&mut self, info_hash: &str) {
        self.records.entry(info_hash.to_string()).or_default().done = true;
        self.dirty = true;
    }

    /// How long a torrent has seeded in all, in seconds.
    pub fn seeded_seconds(&self, info_hash: &str) -> u64 {
        self.records.get(info_hash).map_or(0, |record| record.seeded_ms / 1000)
    }

    /// Forgets a torrent that has been deleted, so adding it again starts
    /// from nothing.
    pub fn forget(&mut self, info_hash: &str) {
        self.last_seen.remove(info_hash);
        self.dirty |= self.records.remove(info_hash).is_some();
    }

    /// Forgets torrents that are no longer in the session.
    pub fn retain(&mut self, live: &HashSet<&str>) {
        let before = self.records.len();
        self.records.retain(|hash, _| live.contains(hash.as_str()));
        self.dirty |= self.records.len() != before;
    }
}

/// The limit a torrent's totals have reached, if any, in words.
fn over_limit(record: &SeedRecord, row: &TorrentRow, limits: SeedLimits) -> Option<String> {
    if limits.ratio > 0.0 && ratio(record.uploaded, row.progress_bytes) >= limits.ratio {
        return Some(format!("Reached a ratio of {}", limits.ratio));
    }
    let minutes = limits.minutes;
    if minutes > 0 && record.seeded_ms >= u64::from(minutes) * 60_000 {
        return Some(format!("Seeded for {}", span(minutes)));
    }
    None
}

/// A length of time in the largest unit that reads naturally.
fn span(minutes: u32) -> String {
    let plural = |n: u32, unit: &str| format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
    match (minutes / 60, minutes % 60) {
        (0, m) => plural(m, "minute"),
        (h, 0) => plural(h, "hour"),
        (_, _) => format!("{:.1} hours", f64::from(minutes) / 60.0),
    }
}

pub fn ratio(uploaded: u64, downloaded: u64) -> f64 {
    if downloaded == 0 {
        0.0
    } else {
        uploaded as f64 / downloaded as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(state: &str, uploaded: u64) -> TorrentRow {
        TorrentRow {
            id: 1,
            info_hash: "abc".into(),
            name: "t".into(),
            state: state.into(),
            error: None,
            progress: 1.0,
            progress_bytes: 1000,
            total_bytes: 1000,
            uploaded_bytes: uploaded,
            download_speed: 0,
            upload_speed: 0,
            eta_seconds: None,
            peers_live: 0,
            peers_connecting: 0,
            peers_queued: 0,
            peers_seen: 0,
            finished: true,
            output_folder: String::new(),
            tracker_count: 0,
            ratio: 0.0,
            has_metadata: true,
            private: false,
            stopped: state != "seeding",
            waiting_for_space: false,
            queued: false,
            label: None,
            tracker_hosts: Vec::new(),
            tracker_problem: None,
            downloaded_now: 0,
        }
    }

    fn limits(ratio: f64, minutes: u32) -> SeedLimits {
        SeedLimits { ratio, minutes }
    }

    #[test]
    fn upload_carries_across_engine_counter_resets() {
        let mut ledger = SeedLedger::default();
        ledger.record(&row("seeding", 400), 900);
        ledger.record(&row("seeding", 700), 900);
        // Paused and resumed: the engine counts from zero again.
        ledger.record(&row("seeding", 50), 900);
        assert_eq!(ledger.records["abc"].uploaded, 750);
        assert_eq!(ledger.records["abc"].seeded_ms, 2700);

        let mut rows = vec![row("seeding", 50)];
        ledger.overlay(&mut rows);
        assert_eq!(rows[0].uploaded_bytes, 750);
        assert_eq!(rows[0].ratio, 0.75);
    }

    #[test]
    fn time_only_counts_while_seeding() {
        let mut ledger = SeedLedger::default();
        ledger.record(&row("complete", 0), 900);
        assert!(ledger.records.is_empty());
    }

    #[test]
    fn limits_stop_a_torrent_once() {
        let mut ledger = SeedLedger::default();
        ledger.record(&row("seeding", 1500), 60_000);
        let seeding = row("seeding", 1500);

        assert_eq!(ledger.limit_reached(&seeding, limits(0.0, 0)), None);
        assert_eq!(ledger.limit_reached(&seeding, limits(2.0, 5)), None);
        assert_eq!(
            ledger.limit_reached(&seeding, limits(1.5, 0)).as_deref(),
            Some("Reached a ratio of 1.5")
        );
        assert_eq!(
            ledger.limit_reached(&seeding, limits(0.0, 1)).as_deref(),
            Some("Seeded for 1 minute")
        );
        assert_eq!(span(45), "45 minutes");
        assert_eq!(span(120), "2 hours");
        assert_eq!(span(90), "1.5 hours");
        assert_eq!(ledger.limit_reached(&row("complete", 1500), limits(1.5, 0)), None);

        ledger.mark_done("abc");
        assert_eq!(ledger.limit_reached(&seeding, limits(1.5, 1)), None);
    }

    /// Resumed by hand it is left alone, until a limit is raised past it.
    #[test]
    fn a_raised_limit_applies_to_a_torrent_stopped_by_the_old_one() {
        let mut ledger = SeedLedger::default();
        ledger.record(&row("seeding", 1500), 60_000);
        ledger.mark_done("abc");
        let seeding = row("seeding", 1500);

        for same in [limits(1.5, 0), limits(0.0, 1), limits(3.0, 1), limits(0.0, 0)] {
            ledger.rearm(&seeding, same);
            assert!(ledger.records["abc"].done);
        }

        ledger.rearm(&seeding, limits(2.0, 0));
        assert!(!ledger.records["abc"].done);
        assert_eq!(ledger.limit_reached(&seeding, limits(2.0, 0)), None);
        ledger.record(&row("seeding", 2000), 900);
        assert!(ledger.limit_reached(&row("seeding", 2000), limits(2.0, 0)).is_some());
    }

    #[test]
    fn totals_survive_a_restart() {
        let file = std::env::temp_dir().join(format!("gh-seeding-{}.json", std::process::id()));
        let mut ledger = SeedLedger::default();
        ledger.record(&row("seeding", 640), 900);
        ledger.save_if_dirty(&file);

        let reloaded = SeedLedger::load(&file);
        assert_eq!(reloaded.records, ledger.records);
        let _ = std::fs::remove_file(file);
    }
}
