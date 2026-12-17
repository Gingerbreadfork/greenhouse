//! Labels: named groups a torrent can carry, each with an optional folder,
//! seeding limits and tracker hosts, and the record of which torrent carries
//! which.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::commands::AppState;
use crate::torrentsrc::tracker_host;

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Label {
    pub id: String,
    pub name: String,
    /// Where torrents added with this label are saved. Empty means the usual
    /// folder.
    pub download_dir: String,
    /// Ratio to stop seeding at. None follows the general limit, 0 is never.
    pub seed_ratio_limit: Option<f64>,
    /// Minutes to seed for. None follows the general limit, 0 is never.
    pub seed_time_limit_minutes: Option<u32>,
    /// A new torrent with a tracker on one of these hosts gets this label.
    pub tracker_hosts: Vec<String>,
}

/// Puts labels in the form they are kept in: names trimmed, hosts reduced to
/// the host alone. A label with no name, or a name another has, is refused.
pub fn tidy(labels: &mut [Label]) -> Result<(), String> {
    let mut names = HashSet::new();
    let mut ids = HashSet::new();
    for label in labels.iter_mut() {
        label.name = label.name.trim().to_string();
        if label.name.is_empty() {
            return Err("A label needs a name.".into());
        }
        if !names.insert(label.name.to_lowercase()) {
            return Err(format!("There is already a label called {}.", label.name));
        }
        if label.id.trim().is_empty() || !ids.insert(label.id.clone()) {
            label.id = format!("label-{}", uuid::Uuid::new_v4());
            ids.insert(label.id.clone());
        }
        label.download_dir = label.download_dir.trim().to_string();
        label.seed_ratio_limit = label
            .seed_ratio_limit
            .filter(|ratio| ratio.is_finite())
            .map(|ratio| ratio.max(0.0));
        let mut seen = HashSet::new();
        label.tracker_hosts = label
            .tracker_hosts
            .iter()
            .filter_map(|host| tracker_host(host))
            .filter(|host| seen.insert(host.clone()))
            .collect();
    }
    Ok(())
}

/// Drops the labels a settings file edited by hand got wrong, so the rest
/// can still be saved.
pub fn repair(labels: &mut Vec<Label>) {
    let mut kept: Vec<Label> = Vec::new();
    for label in labels.drain(..) {
        kept.push(label);
        if tidy(&mut kept).is_err() {
            kept.pop();
        }
    }
    *labels = kept;
}

/// The first label that lists the host of one of these trackers.
pub fn matching<'a>(labels: &'a [Label], trackers: &[String]) -> Option<&'a Label> {
    let hosts: HashSet<String> = trackers.iter().filter_map(|t| tracker_host(t)).collect();
    labels.iter().find(|label| {
        label
            .tracker_hosts
            .iter()
            .filter_map(|host| tracker_host(host))
            .any(|host| hosts.contains(&host))
    })
}

/// The label a new torrent starts with. One that was asked for wins, and an
/// empty one asks for none. Otherwise it is the label that lists a tracker
/// the torrent came with.
pub fn for_new<'a>(
    labels: &'a [Label],
    asked: Option<&str>,
    own_trackers: &[String],
) -> Option<&'a Label> {
    match asked {
        Some(id) => labels.iter().find(|label| label.id == id),
        None => matching(labels, own_trackers),
    }
}

/// Which label each torrent carries, by info hash, kept on disk.
pub struct Assigned {
    labels: HashMap<String, String>,
    file: PathBuf,
}

impl Assigned {
    pub fn load(file: PathBuf) -> Self {
        let labels = std::fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Self { labels, file }
    }

    /// The id of the label a torrent carries.
    pub fn get(&self, info_hash: &str) -> Option<&String> {
        self.labels.get(info_hash)
    }

    /// Gives a torrent a label, or with None takes its label away.
    pub fn set(&mut self, info_hash: &str, label: Option<&str>) {
        if self.put(info_hash, label) {
            self.save();
        }
    }

    /// Gives several torrents a label, or with None takes theirs away.
    pub fn set_many(&mut self, info_hashes: &[String], label: Option<&str>) {
        let mut changed = false;
        for hash in info_hashes {
            changed |= self.put(hash, label);
        }
        if changed {
            self.save();
        }
    }

    fn put(&mut self, info_hash: &str, label: Option<&str>) -> bool {
        match label {
            Some(id) => {
                self.labels.insert(info_hash.to_string(), id.to_string()).as_deref() != Some(id)
            }
            None => self.labels.remove(info_hash).is_some(),
        }
    }

    /// Forgets the labels of torrents that are no longer in the list.
    pub fn retain(&mut self, live: &HashSet<&str>) {
        let before = self.labels.len();
        self.labels.retain(|hash, _| live.contains(hash.as_str()));
        if self.labels.len() != before {
            self.save();
        }
    }

    /// Takes labels that no longer exist off the torrents carrying them.
    pub fn keep_only(&mut self, labels: &[Label]) {
        let before = self.labels.len();
        self.labels.retain(|_, id| labels.iter().any(|label| &label.id == id));
        if self.labels.len() != before {
            self.save();
        }
    }

    fn save(&self) {
        if let Ok(json) = serde_json::to_vec(&self.labels) {
            let _ = crate::settings::write_atomic(&self.file, json);
        }
    }
}

/// Gives the torrents with these info hashes a label, by its id, or with None
/// takes theirs away. Their files stay where they are. Returns how many
/// torrents that was.
pub fn assign(state: &AppState, info_hashes: &[String], label: Option<&str>) -> Result<usize, String> {
    // Held so the label cannot be deleted between the check and the change.
    let settings = state.settings.read();
    if let Some(id) = label {
        if settings.label(id).is_none() {
            return Err("That label no longer exists.".into());
        }
    }
    let hashes: Vec<String> = info_hashes.iter().map(|h| h.trim().to_ascii_lowercase()).collect();
    state.labels.lock().set_many(&hashes, label);
    Ok(hashes.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn label(id: &str, name: &str, hosts: &[&str]) -> Label {
        Label {
            id: id.into(),
            name: name.into(),
            tracker_hosts: hosts.iter().map(|h| h.to_string()).collect(),
            ..Default::default()
        }
    }

    fn trackers(list: &[&str]) -> Vec<String> {
        list.iter().map(|t| t.to_string()).collect()
    }

    #[test]
    fn names_are_trimmed_and_must_be_there_and_differ() {
        let mut labels = vec![label("a", "  Films ", &[]), label("b", "Music", &[])];
        tidy(&mut labels).unwrap();
        assert_eq!(labels[0].name, "Films");

        let mut nameless = vec![label("a", "   ", &[])];
        assert_eq!(tidy(&mut nameless).unwrap_err(), "A label needs a name.");

        let mut twice = vec![label("a", "Films", &[]), label("b", " films", &[])];
        assert_eq!(tidy(&mut twice).unwrap_err(), "There is already a label called films.");
    }

    #[test]
    fn hosts_are_kept_as_the_host_alone() {
        let mut labels = vec![label(
            "a",
            "Films",
            &["https://Tracker.Example.org:443/announce", "tracker.example.org", "", "other.example:80"],
        )];
        tidy(&mut labels).unwrap();
        assert_eq!(labels[0].tracker_hosts, ["tracker.example.org", "other.example"]);
    }

    #[test]
    fn a_label_without_an_id_of_its_own_is_given_one() {
        let mut labels = vec![label("", "Films", &[]), label("x", "Music", &[]), label("x", "Books", &[])];
        tidy(&mut labels).unwrap();
        let ids: HashSet<&str> = labels.iter().map(|l| l.id.as_str()).collect();
        assert_eq!(ids.len(), 3);
        assert!(!ids.contains(""));
        assert_eq!(labels[1].id, "x");
    }

    #[test]
    fn a_limit_below_zero_or_not_a_number_is_not_kept() {
        let mut labels = vec![
            Label { seed_ratio_limit: Some(-1.0), ..label("a", "A", &[]) },
            Label { seed_ratio_limit: Some(f64::NAN), ..label("b", "B", &[]) },
            Label { seed_ratio_limit: Some(1.5), ..label("c", "C", &[]) },
        ];
        tidy(&mut labels).unwrap();
        let limits: Vec<Option<f64>> = labels.iter().map(|l| l.seed_ratio_limit).collect();
        assert_eq!(limits, [Some(0.0), None, Some(1.5)]);
    }

    #[test]
    fn a_hand_edited_file_loses_only_its_broken_labels() {
        let mut labels = vec![
            label("a", "Films", &[]),
            label("b", "", &[]),
            label("c", "FILMS", &[]),
            label("d", "Music", &[]),
        ];
        repair(&mut labels);
        let names: Vec<&str> = labels.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["Films", "Music"]);
    }

    #[test]
    fn a_tracker_on_a_listed_host_picks_the_label() {
        let labels = [
            label("films", "Films", &["tracker.films.example"]),
            label("linux", "Linux", &["Tracker.Linux.example", "mirror.linux.example"]),
            label("also", "Also Linux", &["mirror.linux.example"]),
        ];
        let found = |list: &[&str]| matching(&labels, &trackers(list)).map(|l| l.id.as_str());

        assert_eq!(found(&["udp://tracker.linux.example:6969/announce"]), Some("linux"));
        assert_eq!(found(&["HTTPS://TRACKER.FILMS.EXAMPLE/announce?key=1"]), Some("films"));
        // The first label in the list wins when two name the host.
        assert_eq!(found(&["http://mirror.linux.example:80/a"]), Some("linux"));
        // A different host on the same domain is a different tracker.
        assert_eq!(found(&["udp://linux.example:6969/announce"]), None);
        assert_eq!(found(&["udp://other.example:1/announce", "not a url"]), None);
        assert_eq!(found(&[]), None);
    }

    #[test]
    fn a_label_that_was_asked_for_wins_over_the_trackers() {
        let labels = [label("films", "Films", &[]), label("linux", "Linux", &["tracker.linux.example"])];
        let own = trackers(&["udp://tracker.linux.example:6969/announce"]);
        let chosen = |asked| for_new(&labels, asked, &own).map(|l| l.id.as_str());

        assert_eq!(chosen(None), Some("linux"));
        assert_eq!(chosen(Some("films")), Some("films"));
        assert_eq!(chosen(Some("")), None);
        assert_eq!(chosen(Some("deleted")), None);
    }

    #[test]
    fn labels_stay_on_their_torrents_between_runs() {
        let file = std::env::temp_dir().join(format!("gh-labels-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let mut assigned = Assigned::load(file.clone());
        assigned.set("aaa", Some("films"));
        assigned.set_many(&["bbb".to_string(), "ccc".to_string()], Some("linux"));
        assigned.set("ccc", None);

        let mut again = Assigned::load(file.clone());
        assert_eq!(again.get("aaa").map(String::as_str), Some("films"));
        assert_eq!(again.get("bbb").map(String::as_str), Some("linux"));
        assert_eq!(again.get("ccc"), None);

        // Deleting a label clears it from the torrents that carried it.
        again.keep_only(&[label("linux", "Linux", &[])]);
        again.retain(&HashSet::from(["bbb", "zzz"]));
        let last = Assigned::load(file.clone());
        assert_eq!(last.get("aaa"), None);
        assert_eq!(last.get("bbb").map(String::as_str), Some("linux"));
        std::fs::remove_file(&file).ok();
    }
}
