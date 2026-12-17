//! What the engine had verified of a torrent, kept while the torrent is out
//! of the session so that adding it again does not hash every file.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use librqbit::api::TorrentIdOrHash;
use librqbit::TorrentMetadata;
use serde::{Deserialize, Serialize};

use crate::commands::AppState;
use crate::engine;
use crate::settings::{self, Paths};

/// A torrent's verified pieces as they were when it left the session.
#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct Kept {
    info_hash: String,
    only_files: Option<Vec<usize>>,
    /// The engine's record of the pieces it has, in hex.
    pieces: String,
    /// Each file holding a verified piece, and how long it must be to hold
    /// the last of them.
    files: Vec<(String, u64)>,
}

/// Notes what the engine has verified of a torrent that is about to leave the
/// session. False when it can vouch for nothing, as during a file check.
pub fn keep(state: &AppState, id: usize) -> bool {
    let Some(kept) = snapshot(state, id) else {
        return false;
    };
    let Some(file) = record_file(&state.paths, &kept.info_hash) else {
        return false;
    };
    let Ok(json) = serde_json::to_vec(&kept) else {
        return false;
    };
    std::fs::create_dir_all(state.paths.resume_dir()).is_ok()
        && settings::write_atomic(&file, json).is_ok()
}

fn snapshot(state: &AppState, id: usize) -> Option<Kept> {
    // Without its session folder the engine keeps no record to hand back to.
    if !state.paths.session_dir().is_dir() {
        return None;
    }
    let handle = state.session().get(id.into())?;
    // Only a torrent whose files have been checked has pieces to list.
    let (have, _) = state.api().api_dump_haves(id.into()).ok()?;
    let have = have.as_raw_slice();
    let files = handle.with_metadata(|m| needed_lengths(m, have)).ok()??;
    Some(Kept {
        info_hash: handle.info_hash().as_string(),
        only_files: handle.only_files(),
        pieces: hex(have),
        files,
    })
}

/// How long each file must be to hold the pieces `have` says are in it. None
/// when the record is not the size this torrent's would be.
fn needed_lengths(metadata: &TorrentMetadata, have: &[u8]) -> Option<Vec<(String, u64)>> {
    let lengths = metadata.lengths();
    if have.len() != lengths.piece_bitfield_bytes() {
        return None;
    }
    let piece = u64::from(lengths.default_piece_length());
    let has = |index: u32| have[index as usize / 8] & (0x80 >> (index % 8)) != 0;
    let files = metadata
        .file_infos
        .iter()
        .filter(|file| !file.attrs.padding)
        .filter_map(|file| {
            let last = file.piece_range.clone().rev().find(|&index| has(index))?;
            let end = ((u64::from(last) + 1) * piece).min(lengths.total_length());
            let needed = end.saturating_sub(file.offset_in_torrent).min(file.len);
            let name = file.relative_filename.to_string_lossy().into_owned();
            (needed > 0).then_some((name, needed))
        })
        .collect();
    Some(files)
}

/// Hands the engine what was kept for a torrent, so that adding it again in
/// `folder` takes its files as verified. False leaves the engine to check
/// them, which it must whenever the files may not be the ones that were kept.
pub async fn put_back(
    state: &AppState,
    info_hash: &str,
    only_files: &Option<Vec<usize>>,
    folder: &Path,
) -> bool {
    let Some(kept) = read(&state.paths, info_hash) else {
        return false;
    };
    let (Some(have), Some(file)) = (unhex(&kept.pieces), engine_file(&state.paths, info_hash))
    else {
        return false;
    };
    // The engine reads the record for whichever torrent has this info hash.
    if !unclaimed(state, info_hash) {
        return false;
    }
    let cleared = gone(&file).await;
    let same = kept.info_hash == info_hash && &kept.only_files == only_files;
    let whole = kept.files.iter().all(|(file, needed)| {
        std::fs::metadata(folder.join(file)).is_ok_and(|m| m.is_file() && m.len() >= *needed)
    });
    cleared && same && whole && settings::write_atomic(&file, &have).is_ok()
}

/// Removes any record the engine still holds for a torrent that is not in
/// the session, so that it checks the files when the torrent is added.
pub async fn clear_unclaimed(state: &AppState, info_hash: &str) {
    if !unclaimed(state, info_hash) {
        return;
    }
    if let Some(file) = engine_file(&state.paths, info_hash) {
        gone(&file).await;
    }
}

fn unclaimed(state: &AppState, info_hash: &str) -> bool {
    TorrentIdOrHash::parse(info_hash).is_ok_and(|hash| state.session().get(hash).is_none())
}

/// Removes a record of the engine's and waits until it is really gone. On
/// Windows a file removed while still open can keep its name until closed.
async fn gone(file: &Path) -> bool {
    for _ in 0..50 {
        let missing = |e: &std::io::Error| e.kind() == std::io::ErrorKind::NotFound;
        if std::fs::symlink_metadata(file).is_err_and(|e| missing(&e)) {
            return true;
        }
        let _ = std::fs::remove_file(file);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

/// Takes back what `put_back` handed the engine, after an add that failed.
pub fn withdraw(paths: &Paths, info_hash: &str) {
    if let Some(file) = engine_file(paths, info_hash) {
        let _ = std::fs::remove_file(file);
    }
}

/// Forgets what was kept for a torrent.
pub fn discard(paths: &Paths, info_hash: &str) {
    if let Some(file) = record_file(paths, info_hash) {
        let _ = std::fs::remove_file(file);
    }
}

/// Clears what a run that stopped part way left behind. A record handed to
/// the engine for a torrent that never made it back would be trusted by the
/// next torrent added with that info hash, so it goes too.
pub fn clear_leftovers(state: &AppState) {
    let Ok(entries) = std::fs::read_dir(state.paths.resume_dir()) else {
        return;
    };
    let live: HashSet<String> = engine::collect_rows(&state.session())
        .into_iter()
        .map(|row| row.info_hash)
        .collect();
    for path in entries.flatten().map(|entry| entry.path()) {
        if let Some(hash) = path.file_stem().and_then(|stem| stem.to_str()) {
            if !live.contains(hash) {
                withdraw(&state.paths, hash);
            }
        }
        let _ = std::fs::remove_file(&path);
    }
}

fn read(paths: &Paths, info_hash: &str) -> Option<Kept> {
    let bytes = std::fs::read(record_file(paths, info_hash)?).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Where Greenhouse keeps a torrent's record while it is out of the session.
fn record_file(paths: &Paths, info_hash: &str) -> Option<PathBuf> {
    is_info_hash(info_hash).then(|| paths.resume_dir().join(format!("{info_hash}.json")))
}

/// Where the engine looks for a torrent's record when the torrent is added.
fn engine_file(paths: &Paths, info_hash: &str) -> Option<PathBuf> {
    is_info_hash(info_hash).then(|| paths.session_dir().join(format!("{info_hash}.bitv")))
}

/// Forty lowercase hex digits, so it is safe to build a file name from.
fn is_info_hash(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_survives_being_written_as_hex() {
        let bytes = [0x00, 0x0f, 0xa5, 0xff];
        assert_eq!(hex(&bytes), "000fa5ff");
        assert_eq!(unhex("000fa5ff"), Some(bytes.to_vec()));
        assert_eq!(unhex("0"), None);
        assert_eq!(unhex("zz"), None);
        assert_eq!(unhex("é0"), None);
    }

    #[test]
    fn only_an_info_hash_names_a_file() {
        assert!(is_info_hash("cab507494d02ebb1178b38f2e9d7be299c86b862"));
        assert!(!is_info_hash("CAB507494D02EBB1178B38F2E9D7BE299C86B862"));
        assert!(!is_info_hash("../../../../../../../../../../../../etc/pw"));
        assert!(!is_info_hash("cab5"));
    }
}
