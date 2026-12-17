//! Moving one torrent's files out of a folder it may share with other
//! torrents and with files that are nothing to do with Greenhouse.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use anyhow::{bail, ensure, Result};

use crate::settings::{self, MoveFailed};
use crate::supervisor::size;

/// One torrent's files and where they are to go.
pub struct Plan {
    pub from: PathBuf,
    pub to: PathBuf,
    /// The torrent's files, each relative to its folder.
    pub files: Vec<PathBuf>,
    /// `from` holds this torrent alone, so it goes once it is empty.
    pub own_folder: bool,
}

/// The files and the room that moves checked together have spoken for.
#[derive(Default)]
pub struct Batch {
    claimed: HashSet<PathBuf>,
    room: HashMap<PathBuf, u64>,
}

/// Says why a move cannot go ahead, before anything is touched: a file is in
/// the way, or the destination volume is short of room.
pub fn check(plan: &Plan, batch: &mut Batch) -> Result<(), String> {
    check_on(plan, batch, |folder| {
        Some((settings::volume_root(folder)?, settings::free_space(folder)?))
    })
}

/// `check`, with `volume` giving the volume a folder is on and the room there.
fn check_on(
    plan: &Plan,
    batch: &mut Batch,
    volume: impl Fn(&Path) -> Option<(PathBuf, u64)>,
) -> Result<(), String> {
    let to = plan.to.display();
    if plan.to.exists() && !plan.to.is_dir() {
        return Err(format!("{to} is a file, not a folder."));
    }
    let mut bytes = 0;
    for file in &plan.files {
        if !stays_inside(file) {
            return Err(format!("{} is not a path inside the torrent.", file.display()));
        }
        if let Some(taken) = in_the_way(&plan.to, file, &batch.claimed) {
            return Err(format!("{} is already there.", taken.display()));
        }
        if let Ok(found) = std::fs::symlink_metadata(plan.from.join(file)) {
            bytes += found.len();
        }
    }

    // A rename within one volume needs no room.
    if let (Some((here, _)), Some((there, free))) = (volume(&plan.from), volume(&plan.to)) {
        if here != there {
            let spoken_for = batch.room.get(&there).copied().unwrap_or(0);
            let left = free.saturating_sub(spoken_for);
            if left < bytes {
                return Err(format!(
                    "There is not enough room in {to}: {} needed, {} free.",
                    size(bytes),
                    size(left)
                ));
            }
            batch.room.insert(there, spoken_for + bytes);
        }
    }
    batch.claimed.extend(plan.files.iter().map(|file| plan.to.join(file)));
    Ok(())
}

/// Whether a path names something below the folder it is joined to.
fn stays_inside(file: &Path) -> bool {
    file.components().all(|part| matches!(part, Component::Normal(_)))
        && file.file_name().is_some()
}

/// What already has the place `file` would take under `to`: the file itself,
/// a file where one of its folders would be, or another move's file.
fn in_the_way(to: &Path, file: &Path, claimed: &HashSet<PathBuf>) -> Option<PathBuf> {
    let target = to.join(file);
    if std::fs::symlink_metadata(&target).is_ok() || claimed.contains(&target) {
        return Some(target);
    }
    file.ancestors()
        .skip(1)
        .filter(|folder| !folder.as_os_str().is_empty())
        .map(|folder| to.join(folder))
        .find(|folder| std::fs::symlink_metadata(folder).is_ok_and(|m| !m.is_dir()))
}

/// Moves the plan's files, by renaming where the destination is on the same
/// volume and by copying otherwise. True when every file was there to move.
/// When one fails, the ones already moved are put back. A move that is
/// `resumed` carries on with whatever an earlier try left behind.
pub fn run(plan: &Plan, resumed: bool) -> Result<bool, MoveFailed> {
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut made = Vec::new();
    let mut missing = false;
    // Files an earlier try took across, which this one cannot put back.
    let mut across = false;

    let failed = plan.files.iter().find_map(|file| {
        if !stays_inside(file) {
            return Some(anyhow::anyhow!("{} is not a path inside the torrent", file.display()));
        }
        let (source, target) = (plan.from.join(file), plan.to.join(file));
        match move_file(&source, &target, resumed, &mut made) {
            Ok(true) => moved.push((source, target)),
            Ok(false) if std::fs::symlink_metadata(&target).is_ok() => across = true,
            Ok(false) => missing = true,
            Err(e) => return Some(e),
        }
        None
    });

    let Some(e) = failed else {
        remove_emptied(plan);
        return Ok(!missing);
    };
    let mut undone = !across;
    for (source, target) in moved.iter().rev() {
        undone &= matches!(move_file(target, source, false, &mut Vec::new()), Ok(true));
    }
    for folder in made.iter().rev() {
        let _ = std::fs::remove_dir(folder);
    }
    Err(if undone { MoveFailed::Stayed(e) } else { MoveFailed::Split(e) })
}

/// Moves one file, leaving it in exactly one place whatever happens. False
/// when there was no file to move.
fn move_file(
    source: &Path,
    target: &Path,
    resumed: bool,
    made: &mut Vec<PathBuf>,
) -> Result<bool> {
    let Ok(found) = std::fs::symlink_metadata(source) else {
        return Ok(false);
    };
    if let Ok(there) = std::fs::symlink_metadata(target) {
        // An earlier try copied it and stopped before removing the original.
        if resumed && there.is_file() && there.len() == found.len() {
            std::fs::remove_file(source)?;
            return Ok(true);
        }
        bail!("{} is already there", target.display());
    }
    if let Some(folder) = target.parent() {
        make_folders(folder, made)?;
    }
    if std::fs::rename(source, target).is_ok() {
        if resumed {
            let _ = std::fs::remove_file(part_file(target));
        }
        return Ok(true);
    }
    copy_across(source, target, found.len())?;
    Ok(true)
}

/// Moves a file to another volume: copied, then the original removed. The
/// copy goes under another name first, so one cut short is never taken for
/// the file.
fn copy_across(source: &Path, target: &Path, length: u64) -> Result<()> {
    let part = part_file(target);
    let copied = std::fs::copy(source, &part)
        .map_err(anyhow::Error::from)
        .and_then(|bytes| {
            ensure!(bytes == length, "only part of {} was copied", source.display());
            Ok(std::fs::rename(&part, target)?)
        });
    if let Err(e) = copied {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    // Kept in one place only, so without the original gone the copy goes.
    if let Err(e) = std::fs::remove_file(source) {
        let _ = std::fs::remove_file(target);
        return Err(e.into());
    }
    Ok(())
}

/// The name a file is copied under until all of it has arrived.
fn part_file(target: &Path) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_os_string();
    name.push(".greenhouse-part");
    target.with_file_name(name)
}

/// Creates a folder and the ones above it, noting each one it had to make.
fn make_folders(folder: &Path, made: &mut Vec<PathBuf>) -> Result<()> {
    let mut absent: Vec<&Path> = folder
        .ancestors()
        .take_while(|f| !f.as_os_str().is_empty() && !f.exists())
        .collect();
    absent.reverse();
    for folder in absent {
        std::fs::create_dir(folder)?;
        made.push(folder.to_path_buf());
    }
    Ok(())
}

/// Removes the folders the torrent's files were in, where they are now empty.
fn remove_emptied(plan: &Plan) {
    let mut folders: Vec<PathBuf> = plan
        .files
        .iter()
        .flat_map(|file| file.ancestors().skip(1))
        .filter(|folder| !folder.as_os_str().is_empty())
        .map(|folder| plan.from.join(folder))
        .collect();
    // Deepest first, so a folder is empty by the time its turn comes.
    folders.sort_by_key(|folder| std::cmp::Reverse(folder.components().count()));
    folders.dedup();
    for folder in folders {
        let _ = std::fs::remove_dir(folder);
    }
    if plan.own_folder {
        let _ = std::fs::remove_dir(&plan.from);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gh-relocate-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: PathBuf, contents: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    fn plan(from: &Path, to: &Path, files: &[&str], own_folder: bool) -> Plan {
        Plan {
            from: from.to_path_buf(),
            to: to.to_path_buf(),
            files: files.iter().map(PathBuf::from).collect(),
            own_folder,
        }
    }

    fn read(path: PathBuf) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn one_file_leaves_a_shared_folder_and_nothing_else_does() {
        let root = scratch("single");
        let (downloads, films) = (root.join("downloads"), root.join("films"));
        write(downloads.join("film.mkv"), "film");
        write(downloads.join("notes.txt"), "mine");
        write(downloads.join("Other torrent/a.bin"), "theirs");

        let plan = plan(&downloads, &films, &["film.mkv"], false);
        check(&plan, &mut Batch::default()).unwrap();
        assert!(run(&plan, false).unwrap());

        assert_eq!(read(films.join("film.mkv")), "film");
        assert!(!downloads.join("film.mkv").exists());
        assert_eq!(read(downloads.join("notes.txt")), "mine");
        assert_eq!(read(downloads.join("Other torrent/a.bin")), "theirs");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_folder_goes_only_once_the_move_has_emptied_it() {
        let root = scratch("multi");
        let (from, to) = (root.join("downloads/Release"), root.join("films/Release"));
        write(from.join("a.bin"), "a");
        write(from.join("extras/b.bin"), "b");
        write(from.join("extras/deep/c.bin"), "c");
        write(from.join("subs/kept.srt"), "not the torrent's");

        let files = ["a.bin", "extras/b.bin", "extras/deep/c.bin", "subs/skipped.srt"];
        let plan = plan(&from, &to, &files, true);
        check(&plan, &mut Batch::default()).unwrap();
        // One of its files was never there, which the caller is told.
        assert!(!run(&plan, false).unwrap());

        assert_eq!(read(to.join("a.bin")), "a");
        assert_eq!(read(to.join("extras/deep/c.bin")), "c");
        assert!(!from.join("extras").exists(), "an emptied folder was left behind");
        assert_eq!(read(from.join("subs/kept.srt")), "not the torrent's");

        // With nothing else in it, the torrent's own folder goes too.
        let (again, back) = (root.join("films/Release"), root.join("back/Release"));
        let returning = self::plan(&again, &back, &files[..3], true);
        assert!(run(&returning, false).unwrap());
        assert!(!again.exists());
        assert!(root.join("films").exists(), "a folder that was not the torrent's went");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_file_in_the_way_stops_the_move_before_it_starts() {
        let root = scratch("conflict");
        let (from, to) = (root.join("from"), root.join("to"));
        write(from.join("a.bin"), "new");
        write(from.join("sub/b.bin"), "new");
        write(to.join("sub/b.bin"), "old");

        let plan = plan(&from, &to, &["a.bin", "sub/b.bin"], false);
        let why = check(&plan, &mut Batch::default()).unwrap_err();
        assert!(why.contains("b.bin") && why.contains("already there"), "{why}");
        assert_eq!(read(to.join("sub/b.bin")), "old");
        assert!(!to.join("a.bin").exists());

        // A file where one of its folders would go is in the way too.
        std::fs::remove_dir_all(to.join("sub")).unwrap();
        write(to.join("sub"), "a file");
        assert!(check(&plan, &mut Batch::default()).is_err());

        // So is the same file of another torrent checked in the same batch.
        std::fs::remove_file(to.join("sub")).unwrap();
        let mut batch = Batch::default();
        check(&plan, &mut batch).unwrap();
        let other = self::plan(&root.join("elsewhere"), &to, &["a.bin"], false);
        assert!(check(&other, &mut batch).is_err());

        let outside = self::plan(&from, &to, &["../a.bin"], false);
        assert!(check(&outside, &mut Batch::default()).is_err());
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A move that fails part way leaves every file where it started.
    #[test]
    fn a_failed_move_puts_back_what_it_moved() {
        let root = scratch("undo");
        let (from, to) = (root.join("from"), root.join("to"));
        write(from.join("a.bin"), "a");
        write(from.join("sub/b.bin"), "b");
        write(from.join("sub/c.bin"), "c");
        let plan = plan(&from, &to, &["a.bin", "sub/b.bin", "sub/c.bin"], true);
        check(&plan, &mut Batch::default()).unwrap();
        // Appears after the check, as another program's file could.
        write(to.join("sub/c.bin"), "in the way");

        let outcome = run(&plan, false);
        assert!(matches!(outcome, Err(MoveFailed::Stayed(_))), "{outcome:?}");
        assert_eq!(read(from.join("a.bin")), "a");
        assert_eq!(read(from.join("sub/b.bin")), "b");
        assert_eq!(read(from.join("sub/c.bin")), "c");
        assert!(!to.join("a.bin").exists() && !to.join("sub/b.bin").exists());
        assert_eq!(read(to.join("sub/c.bin")), "in the way");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Picking up a move that stopped part way finishes it, and a copy that
    /// was complete but still had its original is not made twice.
    #[test]
    fn a_move_cut_short_is_carried_on() {
        let root = scratch("resume");
        let (from, to) = (root.join("from"), root.join("to"));
        write(to.join("a.bin"), "moved");
        write(from.join("b.bin"), "copied");
        write(to.join("b.bin"), "copied");
        write(to.join("c.bin.greenhouse-part"), "hal");
        write(from.join("c.bin"), "waiting");

        let plan = plan(&from, &to, &["a.bin", "b.bin", "c.bin"], true);
        assert!(run(&plan, true).unwrap());
        assert_eq!(read(to.join("a.bin")), "moved");
        assert_eq!(read(to.join("b.bin")), "copied");
        assert_eq!(read(to.join("c.bin")), "waiting");
        assert!(!to.join("c.bin.greenhouse-part").exists());
        assert!(!from.exists());

        // A different file of the same name is not taken for the copy.
        write(from.join("b.bin"), "something longer");
        let outcome = run(&plan, true);
        assert!(matches!(outcome, Err(MoveFailed::Split(_))), "{outcome:?}");
        assert_eq!(read(from.join("b.bin")), "something longer");
        assert_eq!(read(to.join("b.bin")), "copied");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_copy_is_made_whole_before_it_takes_the_name() {
        let root = scratch("copy");
        let (source, target) = (root.join("a.bin"), root.join("there/a.bin"));
        write(source.clone(), "contents");
        std::fs::create_dir_all(root.join("there")).unwrap();
        let part = root.join("there/a.bin.greenhouse-part");
        assert_eq!(part_file(&target), part);

        // A copy that comes up short leaves the original and nothing else.
        assert!(copy_across(&source, &target, 99).is_err());
        assert_eq!(read(source.clone()), "contents");
        assert!(!target.exists() && !part.exists());

        // One left over from an earlier try is written over.
        write(part.clone(), "half");
        copy_across(&source, &target, 8).unwrap();
        assert_eq!(read(target.clone()), "contents");
        assert!(!source.exists() && !part.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn folders_made_for_a_move_are_noted() {
        let root = scratch("made");
        let (source, target) = (root.join("a.bin"), root.join("one/two/a.bin"));
        write(source.clone(), "contents");
        let mut made = Vec::new();
        assert!(move_file(&source, &target, false, &mut made).unwrap());
        assert_eq!(made, [root.join("one"), root.join("one/two")]);
        assert!(!move_file(&source, &target, false, &mut made).unwrap());
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Room is only asked for on another volume, where the files are copied.
    #[test]
    fn a_volume_short_of_room_stops_the_move_before_it_starts() {
        let root = scratch("room");
        let (from, to) = (root.join("from"), root.join("to"));
        write(from.join("a.bin"), "sixteen bytes...");
        let plan = plan(&from, &to, &["a.bin", "never-written.bin"], false);
        let on = |free: u64| {
            let from = from.clone();
            move |folder: &Path| {
                let name = if folder == from { "here" } else { "there" };
                Some((PathBuf::from(name), free))
            }
        };

        let why = check_on(&plan, &mut Batch::default(), on(15)).unwrap_err();
        assert!(why.contains("not enough room") && why.contains("16 B needed, 15 B free"), "{why}");
        assert!(from.join("a.bin").exists() && !to.exists());

        // Two that each fit do not both fit.
        let mut batch = Batch::default();
        check_on(&plan, &mut batch, on(20)).unwrap();
        let second = self::plan(&from, &root.join("to/b"), &["a.bin"], false);
        let why = check_on(&second, &mut batch, on(20)).unwrap_err();
        assert!(why.contains("16 B needed, 4 B free"), "{why}");

        let same = |_: &Path| Some((PathBuf::from("here"), 0));
        check_on(&plan, &mut Batch::default(), same).unwrap();
        // A volume that cannot be read is no reason to refuse.
        check_on(&plan, &mut Batch::default(), |_| None).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }
}
