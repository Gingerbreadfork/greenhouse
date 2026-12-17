//! Rewriting or removing a tracker address across many torrents, and the
//! note kept on disk while a torrent is out of the session for it.

use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::commands::RestoreToken;
use crate::settings;
use crate::torrentsrc;

/// A change to make to every tracker address that contains some text.
#[derive(Deserialize, Clone, Debug)]
pub struct TrackerEdit {
    /// The torrents to look through. None is every torrent.
    pub ids: Option<Vec<usize>>,
    /// Take the matching trackers off, rather than rewrite them.
    pub remove: bool,
    pub find: String,
    /// What takes the place of `find`. Not used when removing.
    #[serde(default)]
    pub replace: String,
}

impl TrackerEdit {
    /// Why this cannot be carried out as written, if it cannot.
    pub fn check(&self) -> Result<(), String> {
        if self.find.is_empty() {
            return Err("Type the part of the tracker address to look for.".into());
        }
        if !self.remove && self.replace.is_empty() {
            return Err("Type what to put in its place, or choose to remove the tracker.".into());
        }
        Ok(())
    }
}

/// One tracker address before and after. None after means it is removed.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Change {
    pub before: String,
    pub after: Option<String>,
}

/// What an edit comes to for one torrent.
#[derive(Debug, PartialEq)]
pub enum Planned {
    /// None of its trackers match, or the edit would leave them as they are.
    Untouched,
    Change {
        /// Every tracker it would have afterwards.
        trackers: Vec<String>,
        changes: Vec<Change>,
    },
    /// It matches, but the edit cannot be made to it.
    Skip(String),
}

/// Works out what an edit does to a torrent's trackers. The match is on the
/// plain text of each address, case and all.
pub fn plan(edit: &TrackerEdit, trackers: &[String], private: bool) -> Planned {
    let mut sorted: Vec<&String> = trackers.iter().collect();
    sorted.sort();

    let mut kept = Vec::new();
    let mut changes = Vec::new();
    for tracker in sorted {
        if !tracker.contains(&edit.find) {
            kept.push(tracker.clone());
            continue;
        }
        if edit.remove {
            changes.push(Change { before: tracker.clone(), after: None });
            continue;
        }
        let after = tracker.replace(&edit.find, &edit.replace);
        if after == *tracker {
            kept.push(after);
            continue;
        }
        if !is_tracker_address(&after) {
            return Planned::Skip(format!("{after} would not be a tracker address"));
        }
        kept.push(after.clone());
        changes.push(Change { before: tracker.clone(), after: Some(after) });
    }

    if changes.is_empty() {
        return Planned::Untouched;
    }
    let trackers = torrentsrc::merge_trackers(&[&kept]);
    if private && trackers.is_empty() {
        return Planned::Skip("it is private, and this would leave it with no tracker".into());
    }
    Planned::Change { trackers, changes }
}

/// Whether text is one tracker address, by the rules a pasted list is read
/// with, and one the engine can make sense of.
pub fn is_tracker_address(text: &str) -> bool {
    // The engine would read past a missing host and take the path for one.
    let names_a_host = text.split_once("://").is_some_and(|(_, rest)| !rest.starts_with('/'));
    names_a_host
        && torrentsrc::parse_tracker_blob(text) == [text]
        && url::Url::parse(text).is_ok_and(|url| url.host_str().is_some_and(|h| !h.is_empty()))
}

/// The hosts of the trackers that changed, as a short phrase.
pub fn hosts_phrase(changes: &[Change]) -> String {
    let mut hosts: Vec<String> = changes
        .iter()
        .filter_map(|change| torrentsrc::tracker_host(&change.before))
        .collect();
    hosts.sort();
    hosts.dedup();
    match hosts.as_slice() {
        [] => "its trackers".into(),
        [one] => one.clone(),
        [one, two] => format!("{one} and {two}"),
        [one, rest @ ..] => format!("{one} and {} more", rest.len()),
    }
}

/// Torrents that are out of the session while their trackers change, by info
/// hash, kept on disk so that one cut short is put back at the next launch.
pub struct EditJournal {
    open: HashMap<String, RestoreToken>,
    file: PathBuf,
}

impl EditJournal {
    pub fn load(file: PathBuf) -> Self {
        let open = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self { open, file }
    }

    /// Notes how a torrent is to go back, with the trackers it is to have.
    pub fn insert(&mut self, token: RestoreToken) {
        self.open.insert(token.info_hash.clone(), token);
        self.save();
    }

    pub fn remove(&mut self, info_hash: &str) {
        if self.open.remove(info_hash).is_some() {
            self.save();
        }
    }

    pub fn tokens(&self) -> Vec<RestoreToken> {
        self.open.values().cloned().collect()
    }

    fn save(&self) {
        if let Ok(json) = serde_json::to_vec(&self.open) {
            let _ = settings::write_atomic(&self.file, json);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replacing(find: &str, replace: &str) -> TrackerEdit {
        TrackerEdit { ids: None, remove: false, find: find.into(), replace: replace.into() }
    }

    fn removing(find: &str) -> TrackerEdit {
        TrackerEdit { ids: None, remove: true, find: find.into(), replace: String::new() }
    }

    fn list(trackers: &[&str]) -> Vec<String> {
        trackers.iter().map(|t| t.to_string()).collect()
    }

    const KEYED: &str = "https://tracker.example/oldkey/announce";
    const OPEN: &str = "udp://open.example:6969/announce";

    #[test]
    fn a_passkey_or_a_host_is_rewritten_where_it_appears() {
        let trackers = list(&[OPEN, KEYED]);

        let planned = plan(&replacing("/oldkey/", "/newkey/"), &trackers, true);
        let after = "https://tracker.example/newkey/announce";
        assert_eq!(
            planned,
            Planned::Change {
                trackers: list(&[after, OPEN]),
                changes: vec![Change { before: KEYED.into(), after: Some(after.into()) }],
            }
        );

        let planned = plan(&replacing("tracker.example", "tracker.example.net"), &trackers, false);
        let Planned::Change { trackers: moved, .. } = planned else {
            panic!("the host was not changed");
        };
        assert_eq!(moved, list(&["https://tracker.example.net/oldkey/announce", OPEN]));
    }

    #[test]
    fn a_torrent_without_the_text_is_left_alone() {
        let trackers = list(&[OPEN, KEYED]);
        assert_eq!(plan(&replacing("nowhere", "x"), &trackers, false), Planned::Untouched);
        assert_eq!(plan(&removing("nowhere"), &trackers, false), Planned::Untouched);
        // The match is on the text as written, case included.
        assert_eq!(plan(&replacing("OLDKEY", "x"), &trackers, false), Planned::Untouched);
        assert!(matches!(
            plan(&replacing("oldkey", "OLDKEY"), &trackers, false),
            Planned::Change { .. }
        ));
        assert_eq!(plan(&replacing("oldkey", "oldkey"), &trackers, false), Planned::Untouched);
        assert_eq!(plan(&removing("announce"), &[], false), Planned::Untouched);
    }

    #[test]
    fn a_result_that_is_not_a_tracker_address_is_refused() {
        let trackers = list(&[KEYED]);
        for (find, replace) in [
            ("https://", "ftp://"),
            ("https://tracker.example", ""),
            ("oldkey", "new key"),
            ("tracker.example", ""),
            ("oldkey", "a,b"),
        ] {
            let planned = plan(&replacing(find, replace), &trackers, false);
            assert!(matches!(planned, Planned::Skip(_)), "{find} to {replace}: {planned:?}");
        }
        let Planned::Skip(why) = plan(&replacing("https://", "ftp://"), &trackers, false) else {
            unreachable!();
        };
        assert_eq!(why, "ftp://tracker.example/oldkey/announce would not be a tracker address");
    }

    #[test]
    fn a_tracker_is_removed_whole() {
        let trackers = list(&[OPEN, KEYED]);
        let planned = plan(&removing("tracker.example"), &trackers, true);
        assert_eq!(
            planned,
            Planned::Change {
                trackers: list(&[OPEN]),
                changes: vec![Change { before: KEYED.into(), after: None }],
            }
        );

        // Every tracker goes, which a public torrent can do without.
        let Planned::Change { trackers: left, changes } = plan(&removing("announce"), &trackers, false)
        else {
            panic!("nothing was removed");
        };
        assert!(left.is_empty());
        assert_eq!(changes.len(), 2);
    }

    #[test]
    fn a_private_torrent_is_never_left_without_a_tracker() {
        let planned = plan(&removing("tracker.example"), &list(&[KEYED]), true);
        let Planned::Skip(why) = planned else {
            panic!("its only tracker was removed");
        };
        assert!(why.contains("private"), "{why}");
        assert!(matches!(plan(&removing("tracker.example"), &list(&[KEYED]), false), Planned::Change { .. }));
    }

    #[test]
    fn two_trackers_rewritten_to_the_same_address_become_one() {
        let trackers = list(&["http://a.example/announce", "http://b.example/announce"]);
        let planned = plan(&replacing("b.example", "a.example"), &trackers, false);
        let Planned::Change { trackers: left, changes } = planned else {
            panic!("nothing changed");
        };
        assert_eq!(left, list(&["http://a.example/announce"]));
        assert_eq!(changes.len(), 1);
    }

    #[test]
    fn an_edit_has_to_say_what_to_find_and_what_to_do() {
        assert!(replacing("", "x").check().is_err());
        assert!(removing("").check().is_err());
        assert!(replacing("x", "").check().unwrap_err().contains("remove"));
        assert!(replacing("x", "y").check().is_ok());
        assert!(removing("x").check().is_ok());
    }

    /// The exact payload `src/lib/api.ts` sends.
    #[test]
    fn an_edit_matches_the_frontend_payload() {
        let json = serde_json::json!({ "ids": [1, 2], "remove": false, "find": "a", "replace": "b" });
        let edit: TrackerEdit = serde_json::from_value(json).unwrap();
        assert_eq!(edit.ids, Some(vec![1, 2]));
        let all = serde_json::json!({ "ids": null, "remove": true, "find": "a", "replace": "" });
        let edit: TrackerEdit = serde_json::from_value(all).unwrap();
        assert!(edit.remove && edit.ids.is_none());
    }

    #[test]
    fn the_changed_hosts_are_named_briefly() {
        let change = |before: &str| Change { before: before.into(), after: None };
        assert_eq!(hosts_phrase(&[change(KEYED), change(KEYED)]), "tracker.example");
        assert_eq!(hosts_phrase(&[change(KEYED), change(OPEN)]), "open.example and tracker.example");
        let many = [change(KEYED), change(OPEN), change("udp://z.example:1/a")];
        assert_eq!(hosts_phrase(&many), "open.example and 2 more");
    }

    #[test]
    fn a_change_under_way_is_kept_between_runs() {
        let file = std::env::temp_dir().join(format!("gh-tracker-edits-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let token = RestoreToken {
            info_hash: "cab507494d02ebb1178b38f2e9d7be299c86b862".into(),
            name: Some("a".into()),
            output_folder: "/dl".into(),
            trackers: list(&[OPEN]),
            only_files: None,
            paused: true,
            id: Some(3),
        };
        EditJournal::load(file.clone()).insert(token.clone());

        let mut again = EditJournal::load(file.clone());
        let kept = again.tokens();
        assert_eq!(kept.len(), 1);
        assert_eq!((kept[0].trackers.clone(), kept[0].id), (list(&[OPEN]), Some(3)));

        again.remove(&token.info_hash);
        assert!(EditJournal::load(file.clone()).tokens().is_empty());
        let _ = std::fs::remove_file(file);
    }
}
