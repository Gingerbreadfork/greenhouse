//! The tags remote clients give torrents. Greenhouse does nothing with them
//! itself: it keeps them so a client that reads its own tags back finds them.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// The most tags that are kept, and the most one torrent carries.
const MOST_TAGS: usize = 256;
const MOST_PER_TORRENT: usize = 32;
const LONGEST: usize = 64;

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Kept {
    /// Every tag there is, whether or not a torrent carries it.
    tags: BTreeSet<String>,
    /// The tags of each torrent, by info hash.
    torrents: HashMap<String, BTreeSet<String>>,
}

pub struct Tags {
    kept: Kept,
    file: PathBuf,
}

/// The tags in a comma-separated list, each trimmed, without the empty ones
/// and the ones that are too long to keep.
pub fn names(list: &str) -> Vec<String> {
    list.split(',')
        .map(str::trim)
        .filter(|tag| !tag.is_empty() && tag.chars().count() <= LONGEST)
        .filter(|tag| !tag.chars().any(char::is_control))
        .map(str::to_string)
        .collect()
}

impl Tags {
    pub fn load(file: PathBuf) -> Self {
        let kept = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self { kept, file }
    }

    fn save(&self) {
        if let Ok(json) = serde_json::to_vec(&self.kept) {
            let _ = crate::settings::write_atomic(&self.file, json);
        }
    }

    /// Every tag, in order.
    pub fn all(&self) -> Vec<String> {
        self.kept.tags.iter().cloned().collect()
    }

    /// A torrent's tags, in order.
    pub fn of(&self, info_hash: &str) -> Vec<String> {
        self.kept
            .torrents
            .get(info_hash)
            .map(|tags| tags.iter().cloned().collect())
            .unwrap_or_default()
    }

    fn know(&mut self, tags: &[String]) {
        for tag in tags {
            if self.kept.tags.len() >= MOST_TAGS {
                break;
            }
            self.kept.tags.insert(tag.clone());
        }
    }

    pub fn create(&mut self, tags: &[String]) {
        self.know(tags);
        self.save();
    }

    /// Deletes tags, taking them off every torrent that carries them.
    pub fn delete(&mut self, tags: &[String]) {
        for tag in tags {
            self.kept.tags.remove(tag);
        }
        for carried in self.kept.torrents.values_mut() {
            carried.retain(|tag| !tags.contains(tag));
        }
        self.kept.torrents.retain(|_, carried| !carried.is_empty());
        self.save();
    }

    /// Gives torrents tags on top of the ones they have.
    pub fn add(&mut self, info_hashes: &[String], tags: &[String]) {
        if tags.is_empty() {
            return;
        }
        self.know(tags);
        for hash in info_hashes {
            let carried = self.kept.torrents.entry(hash.clone()).or_default();
            for tag in tags {
                if carried.len() < MOST_PER_TORRENT && self.kept.tags.contains(tag) {
                    carried.insert(tag.clone());
                }
            }
        }
        self.kept.torrents.retain(|_, carried| !carried.is_empty());
        self.save();
    }

    /// Takes tags off torrents. With no tags named, all of theirs go.
    pub fn remove(&mut self, info_hashes: &[String], tags: &[String]) {
        for hash in info_hashes {
            if tags.is_empty() {
                self.kept.torrents.remove(hash);
            } else if let Some(carried) = self.kept.torrents.get_mut(hash) {
                carried.retain(|tag| !tags.contains(tag));
            }
        }
        self.kept.torrents.retain(|_, carried| !carried.is_empty());
        self.save();
    }

    /// Forgets the tags of a torrent that is gone.
    pub fn forget(&mut self, info_hash: &str) {
        if self.kept.torrents.remove(info_hash).is_some() {
            self.save();
        }
    }

    /// Forgets the tags of torrents that are no longer there.
    pub fn retain(&mut self, live: &HashSet<&str>) {
        let before = self.kept.torrents.len();
        self.kept.torrents.retain(|hash, _| live.contains(hash.as_str()));
        if self.kept.torrents.len() != before {
            self.save();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(tags: &[&str]) -> Vec<String> {
        tags.iter().map(|tag| tag.to_string()).collect()
    }

    #[test]
    fn a_list_of_tags_is_split_on_commas() {
        assert_eq!(names("cross-seed, tv ,,films"), list(&["cross-seed", "tv", "films"]));
        assert!(names("").is_empty());
        assert!(names(&"x".repeat(LONGEST + 1)).is_empty());
    }

    #[test]
    fn tags_are_kept_per_torrent_across_restarts() {
        let file = std::env::temp_dir().join(format!("gh-remote-tags-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let mut tags = Tags::load(file.clone());
        tags.create(&list(&["spare"]));
        tags.add(&list(&["aaa", "bbb"]), &list(&["tv", "cross-seed"]));
        tags.remove(&list(&["bbb"]), &list(&["tv"]));

        let mut again = Tags::load(file.clone());
        assert_eq!(again.all(), list(&["cross-seed", "spare", "tv"]));
        assert_eq!(again.of("aaa"), list(&["cross-seed", "tv"]));
        assert_eq!(again.of("bbb"), list(&["cross-seed"]));
        assert!(again.of("ccc").is_empty());

        again.delete(&list(&["cross-seed"]));
        assert_eq!(again.all(), list(&["spare", "tv"]));
        assert_eq!(again.of("aaa"), list(&["tv"]));
        assert!(again.of("bbb").is_empty());

        again.add(&list(&["bbb"]), &list(&["tv"]));
        again.remove(&list(&["aaa"]), &[]);
        assert!(again.of("aaa").is_empty());
        again.retain(&HashSet::from(["zzz"]));
        assert!(Tags::load(file.clone()).of("bbb").is_empty());
        let _ = std::fs::remove_file(file);
    }
}
