use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::seeding::SeedLimits;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct TrackerPack {
    pub id: String,
    pub name: String,
    pub description: String,
    /// When true, this pack is injected into every new torrent and magnet.
    pub enabled: bool,
    pub source_url: Option<String>,
    pub updated_at: Option<String>,
    pub trackers: Vec<String>,
}

impl Default for TrackerPack {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: "Untitled pack".into(),
            description: String::new(),
            enabled: false,
            source_url: None,
            updated_at: None,
            trackers: Vec::new(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Settings {
    pub download_dir: String,
    pub start_paused: bool,
    /// Add new torrents with the defaults, without showing the add sheet.
    pub auto_add: bool,
    /// Master switch for injecting enabled packs into every new torrent.
    pub auto_apply_trackers: bool,
    pub theme: String,
    pub accent: String,
    pub compact: bool,
    pub reduce_motion: bool,
    pub confirm_remove: bool,
    pub download_limit_kbps: u32,
    pub upload_limit_kbps: u32,
    /// The limits in force while the slow limits are switched on. 0 means
    /// unlimited.
    pub slow_download_limit_kbps: u32,
    pub slow_upload_limit_kbps: u32,
    /// When the slow limits come on by themselves.
    pub speed_schedule: crate::speed::Schedule,

    // Network. These are fixed when the session starts, so changing them
    // takes effect the next time Greenhouse runs.
    pub listen_port: u16,
    pub enable_upnp: bool,
    pub transport: String,
    pub peer_limit_per_torrent: u32,
    /// Network interface all traffic is tied to. Empty means any.
    pub bind_interface: String,
    /// Where the peer blocklist comes from. Empty means no blocklist.
    pub blocklist_url: String,
    /// The SOCKS5 proxy outgoing connections go through, when it is on.
    pub proxy: crate::proxy::Proxy,
    /// The listener other programs control Greenhouse through, when it is on.
    pub remote: crate::remote::RemoteSettings,

    // Files
    pub incomplete_dir: String,
    /// Folder whose .torrent files are added automatically. Empty means off.
    pub watch_dir: String,
    pub skip_types_enabled: bool,
    pub skip_types: Vec<String>,

    // Queue. 0 means no limit.
    pub max_active_downloads: u32,
    pub max_active_seeds: u32,
    /// Stop seeding at this upload ratio. 0 means never.
    pub seed_ratio_limit: f64,
    /// Stop seeding after this long. 0 means never.
    pub seed_time_limit_minutes: u32,
    /// Megabytes to keep free where a download is written. Downloads pause
    /// below this. 0 means off.
    pub min_free_space_mb: u32,

    pub notify_on_done: bool,
    /// Closing the window hides it and Greenhouse carries on.
    pub close_to_background: bool,
    /// Start quietly when you log in.
    pub start_on_login: bool,
    /// Look for a newer release at launch and every few hours.
    pub check_updates: bool,
    /// Install a newer release as soon as it is found, then restart.
    pub install_updates: bool,
    /// Program that plays media files. Empty means find one.
    pub player_command: String,
    pub packs: Vec<TrackerPack>,
    pub labels: Vec<crate::labels::Label>,
    /// Groups in the sidebar that are folded away: "labels" or "trackers".
    pub sidebar_folded: Vec<String>,
    pub feeds: Vec<crate::feeds::Feed>,
    /// How often feeds are checked.
    pub feed_interval_minutes: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            download_dir: default_download_dir(),
            start_paused: false,
            auto_add: false,
            auto_apply_trackers: true,
            theme: "system".into(),
            accent: "glass".into(),
            compact: false,
            reduce_motion: false,
            confirm_remove: true,
            download_limit_kbps: 0,
            upload_limit_kbps: 0,
            slow_download_limit_kbps: 1024,
            slow_upload_limit_kbps: 256,
            speed_schedule: Default::default(),
            listen_port: 0,
            enable_upnp: true,
            transport: "tcp".into(),
            peer_limit_per_torrent: 0,
            bind_interface: String::new(),
            blocklist_url: String::new(),
            proxy: Default::default(),
            remote: Default::default(),
            incomplete_dir: String::new(),
            watch_dir: String::new(),
            skip_types_enabled: true,
            skip_types: default_skip_types(),
            max_active_downloads: 0,
            max_active_seeds: 0,
            seed_ratio_limit: 0.0,
            seed_time_limit_minutes: 0,
            min_free_space_mb: 1024,
            notify_on_done: true,
            close_to_background: false,
            start_on_login: false,
            check_updates: true,
            install_updates: false,
            player_command: String::new(),
            packs: vec![starter_pack()],
            labels: Vec::new(),
            sidebar_folded: Vec::new(),
            feeds: Vec::new(),
            feed_interval_minutes: 30,
        }
    }
}

/// Extensions left unticked when a torrent is added, unless you pick them.
pub fn default_skip_types() -> Vec<String> {
    ["exe", "msi", "bat", "cmd", "com", "scr", "vbs", "ps1"]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

pub fn default_download_dir() -> String {
    dirs::download_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
        .to_string_lossy()
        .into_owned()
}

/// A small, well-known set of open trackers so the feature is useful on first run.
fn starter_pack() -> TrackerPack {
    TrackerPack {
        id: "starter".into(),
        name: "Open trackers".into(),
        description: "A starter set of public open trackers.".into(),
        enabled: true,
        source_url: Some("https://raw.githubusercontent.com/ngosang/trackerslist/master/trackers_best.txt".into()),
        updated_at: None,
        trackers: vec![
            "udp://tracker.opentrackr.org:1337/announce".into(),
            "udp://open.demonii.com:1337/announce".into(),
            "udp://open.stealth.si:80/announce".into(),
            "udp://tracker.torrent.eu.org:451/announce".into(),
            "udp://exodus.desync.com:6969/announce".into(),
            "udp://tracker.openbittorrent.com:6969/announce".into(),
            "http://tracker.openbittorrent.com:80/announce".into(),
            "udp://explodie.org:6969/announce".into(),
            "udp://tracker1.bt.moack.co.kr:80/announce".into(),
            "udp://tracker.tiny-vps.com:6969/announce".into(),
        ],
    }
}

#[derive(Clone)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    /// Where the DHT keeps its state. None means the engine's usual place.
    pub dht_file: Option<PathBuf>,
}

impl Paths {
    pub fn resolve() -> Self {
        let config_dir = dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("greenhouse");
        let data_dir = dirs::data_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("greenhouse");
        let _ = std::fs::create_dir_all(&config_dir);
        let _ = std::fs::create_dir_all(data_dir.join("session"));
        let _ = std::fs::create_dir_all(data_dir.join("sources"));
        Self {
            config_dir,
            data_dir,
            dht_file: None,
        }
    }

    pub fn settings_file(&self) -> PathBuf {
        self.config_dir.join("settings.json")
    }

    pub fn session_dir(&self) -> PathBuf {
        self.data_dir.join("session")
    }

    /// Where we keep a copy of each torrent's original source, so trackers can
    /// be re-applied later without re-fetching metadata from the swarm.
    pub fn source_file(&self, info_hash: &str) -> PathBuf {
        self.sources_dir().join(format!("{info_hash}.torrent"))
    }

    pub fn sources_dir(&self) -> PathBuf {
        self.data_dir.join("sources")
    }

    /// Torrents downloading into the incomplete folder, and where each one
    /// should end up once it finishes.
    pub fn pending_moves_file(&self) -> PathBuf {
        self.data_dir.join("incomplete.json")
    }

    /// Moves that have taken their torrent out of the session.
    pub fn moving_file(&self) -> PathBuf {
        self.data_dir.join("moving.json")
    }

    /// Tracker changes that have taken their torrent out of the session.
    pub fn tracker_edits_file(&self) -> PathBuf {
        self.data_dir.join("tracker-edits.json")
    }

    /// What the engine had verified of torrents that are out of the session
    /// for a moment, by info hash.
    pub fn resume_dir(&self) -> PathBuf {
        self.data_dir.join("resume")
    }

    /// The record of what Greenhouse has done.
    pub fn activity_file(&self) -> PathBuf {
        self.data_dir.join("activity.json")
    }

    /// Feed items that have already been dealt with.
    pub fn feeds_file(&self) -> PathBuf {
        self.data_dir.join("feeds.json")
    }

    /// Magnets that were confirmed but had no metadata yet when we last quit.
    pub fn queued_file(&self) -> PathBuf {
        self.data_dir.join("queued.json")
    }

    /// Torrents the queue paused, as opposed to ones you paused.
    pub fn queue_paused_file(&self) -> PathBuf {
        self.data_dir.join("queue-paused.json")
    }

    /// Downloads paused because their disk was nearly full.
    pub fn disk_paused_file(&self) -> PathBuf {
        self.data_dir.join("disk-paused.json")
    }

    /// Running upload and seeding-time totals for each torrent.
    pub fn seeding_file(&self) -> PathBuf {
        self.data_dir.join("seeding.json")
    }

    /// Which label each torrent carries.
    pub fn labels_file(&self) -> PathBuf {
        self.data_dir.join("labels.json")
    }

    /// Whether the slow speed limits were left switched on.
    pub fn speed_file(&self) -> PathBuf {
        self.data_dir.join("speed-limits.json")
    }

    /// The remote control password, as a salted hash.
    pub fn remote_password_file(&self) -> PathBuf {
        self.config_dir.join("remote-password.json")
    }

    /// The tags remote clients have given torrents.
    pub fn remote_tags_file(&self) -> PathBuf {
        self.data_dir.join("remote-tags.json")
    }

    /// The downloaded copy of the peer blocklist the engine reads at launch.
    pub fn blocklist_file(&self) -> PathBuf {
        self.data_dir.join("blocklist")
    }
}

/// When a file was last changed, in seconds since 1970.
pub fn modified_secs(path: &Path) -> Option<u64> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    Some(modified.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs())
}

/// Where each torrent in the incomplete folder goes once it finishes, by
/// info hash. Kept on disk so a move is still due after a restart.
pub struct PendingMoves {
    moves: HashMap<String, String>,
    file: PathBuf,
}

impl PendingMoves {
    pub fn load(file: PathBuf) -> Self {
        let moves = std::fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Self { moves, file }
    }

    pub fn is_empty(&self) -> bool {
        self.moves.is_empty()
    }

    pub fn get(&self, info_hash: &str) -> Option<&String> {
        self.moves.get(info_hash)
    }

    pub fn insert(&mut self, info_hash: String, destination: String) {
        self.moves.insert(info_hash, destination);
        self.save();
    }

    pub fn remove(&mut self, info_hash: &str) {
        if self.moves.remove(info_hash).is_some() {
            self.save();
        }
    }

    /// Forgets the moves of torrents that are no longer in the list.
    pub fn retain(&mut self, live: &HashSet<&str>) {
        let before = self.moves.len();
        self.moves.retain(|hash, _| live.contains(hash.as_str()));
        if self.moves.len() != before {
            self.save();
        }
    }

    fn save(&self) {
        if let Ok(json) = serde_json::to_vec_pretty(&self.moves) {
            let _ = write_atomic(&self.file, json);
        }
    }
}

/// Why a move did not finish.
#[derive(Debug)]
pub enum MoveFailed {
    /// Everything is back where it started.
    Stayed(anyhow::Error),
    /// Some entries reached the destination and could not be put back.
    Split(anyhow::Error),
}

/// Moves everything inside `from` into `to`, falling back to copy-and-delete
/// when the two are on different filesystems. When one entry fails, the ones
/// already moved are put back.
pub fn move_contents(from: &Path, to: &Path) -> std::result::Result<(), MoveFailed> {
    let mut moved = Vec::new();
    match move_each(from, to, &mut moved) {
        Ok(()) => {
            let _ = std::fs::remove_dir(from);
            Ok(())
        }
        Err(e) => {
            let mut undone = true;
            for (source, target, merged) in moved.iter().rev() {
                undone &= !merged && move_entry(target, source).is_ok();
            }
            Err(if undone { MoveFailed::Stayed(e) } else { MoveFailed::Split(e) })
        }
    }
}

/// Moves each entry, noting where it went and whether it was merged into a
/// folder already there, which cannot be undone without taking that along.
fn move_each(from: &Path, to: &Path, moved: &mut Vec<(PathBuf, PathBuf, bool)>) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let source = entry?.path();
        let target = to.join(source.file_name().unwrap_or_default());
        if std::fs::rename(&source, &target).is_ok() {
            moved.push((source, target, false));
            continue;
        }
        let existed = target.exists();
        if let Err(e) = copy_recursive(&source, &target) {
            if !existed {
                let _ = remove_entry(&target);
            }
            return Err(e);
        }
        moved.push((source.clone(), target.clone(), target.is_dir() && existed));
        remove_entry(&source)?;
    }
    Ok(())
}

fn move_entry(source: &Path, target: &Path) -> Result<()> {
    if std::fs::rename(source, target).is_err() {
        copy_recursive(source, target)?;
        remove_entry(source)?;
    }
    Ok(())
}

fn remove_entry(path: &Path) -> std::io::Result<()> {
    if path.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

fn copy_recursive(from: &Path, to: &Path) -> Result<()> {
    if from.is_dir() {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_recursive(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else {
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(from, to)?;
    }
    Ok(())
}

/// Reads the settings, with a note when the file could not be understood.
/// Such a file is kept beside the real one, since the defaults used in its
/// place are written over it by the next change.
pub fn load(path: &Path) -> (Settings, Option<String>) {
    let Ok(bytes) = std::fs::read(path) else {
        return (Settings::default(), None);
    };
    match serde_json::from_slice::<Settings>(&bytes) {
        Ok(mut settings) => {
            crate::labels::repair(&mut settings.labels);
            (settings, None)
        }
        Err(e) => {
            let kept = path.with_extension("bad.json");
            let note = match std::fs::copy(path, &kept) {
                Ok(_) => format!(
                    "The settings file has a mistake in it, so the defaults are in use. \
                     Your file was kept as {}. ({e})",
                    kept.display()
                ),
                Err(_) => format!(
                    "The settings file has a mistake in it, so the defaults are in use. ({e})"
                ),
            };
            (Settings::default(), Some(note))
        }
    }
}

pub fn save(path: &Path, settings: &Settings) -> Result<()> {
    write_atomic(path, serde_json::to_vec_pretty(settings)?)?;
    Ok(())
}

/// Writes a file through a temporary one beside it, so being cut off partway
/// leaves the old contents whole.
pub fn write_atomic(path: &Path, contents: impl AsRef<[u8]>) -> std::io::Result<()> {
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(".tmp");
    std::fs::write(&tmp, contents)?;
    std::fs::rename(&tmp, path)
}

/// Every tracker in these packs, de-duplicated, order preserved.
fn trackers_of<'a>(packs: impl Iterator<Item = &'a TrackerPack>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for pack in packs {
        for t in &pack.trackers {
            let t = t.trim();
            if !t.is_empty() && seen.insert(t.to_ascii_lowercase()) {
                out.push(t.to_string());
            }
        }
    }
    out
}

impl Settings {
    /// The trackers of every enabled pack.
    pub fn pack_trackers(&self) -> Vec<String> {
        trackers_of(self.packs.iter().filter(|p| p.enabled))
    }

    /// The trackers attached to a new torrent without being asked for: the
    /// enabled packs, or none when that is switched off.
    pub fn active_trackers(&self) -> Vec<String> {
        if self.auto_apply_trackers {
            self.pack_trackers()
        } else {
            Vec::new()
        }
    }

    /// True when this filename's extension is one the user skips by default.
    pub fn is_skipped(&self, filename: &str) -> bool {
        if !self.skip_types_enabled {
            return false;
        }
        let ext = match filename.rsplit_once('.') {
            Some((_, ext)) if !ext.is_empty() => ext.to_ascii_lowercase(),
            _ => return false,
        };
        self.skip_types
            .iter()
            .any(|s| s.trim().trim_start_matches('.').eq_ignore_ascii_case(&ext))
    }

    pub fn trackers_in_packs(&self, ids: &[String]) -> Vec<String> {
        trackers_of(self.packs.iter().filter(|p| ids.contains(&p.id)))
    }

    pub fn label(&self, id: &str) -> Option<&crate::labels::Label> {
        self.labels.iter().find(|label| label.id == id)
    }

    /// When a torrent stops seeding. A limit its label sets wins over the
    /// general one, and the label can set either without the other.
    pub fn seed_limits(&self, label: Option<&crate::labels::Label>) -> SeedLimits {
        SeedLimits {
            ratio: label
                .and_then(|l| l.seed_ratio_limit)
                .unwrap_or(self.seed_ratio_limit),
            minutes: label
                .and_then(|l| l.seed_time_limit_minutes)
                .unwrap_or(self.seed_time_limit_minutes),
        }
    }
}

/// Bytes free to us on the volume that holds `path`, measured at the nearest
/// folder that already exists.
#[cfg(unix)]
pub fn free_space(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let existing = path.ancestors().find(|p| p.exists())?;
    let c_path = std::ffi::CString::new(existing.as_os_str().as_bytes()).ok()?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    if unsafe { libc::statvfs(c_path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return None;
    }
    let stat = unsafe { stat.assume_init() };
    // Both are narrower than 64 bits on some systems.
    #[allow(clippy::unnecessary_cast)]
    Some(stat.f_bavail as u64 * stat.f_frsize as u64)
}

/// Bytes free to us on the volume that holds `path`, measured at the nearest
/// folder that already exists.
#[cfg(windows)]
pub fn free_space(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let existing = path.ancestors().find(|p| p.exists())?;
    let wide: Vec<u16> = existing
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut available: u64 = 0;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(available)
}

/// A volume, and the room left on it.
#[derive(Clone, Debug, PartialEq)]
pub struct Volume {
    /// Where it is mounted, which also tells one volume from another.
    pub root: String,
    pub free: u64,
}

/// Where the volume that holds `path` is mounted, found from the nearest
/// folder that already exists.
#[cfg(unix)]
pub fn volume_root(path: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let existing = path.ancestors().find(|p| p.exists())?.canonicalize().ok()?;
    let device = existing.metadata().ok()?.dev();
    existing
        .ancestors()
        .take_while(|p| p.metadata().is_ok_and(|m| m.dev() == device))
        .last()
        .map(Path::to_path_buf)
}

/// The drive or share that holds `path`.
#[cfg(windows)]
pub fn volume_root(path: &Path) -> Option<PathBuf> {
    let existing = path.ancestors().find(|p| p.exists())?;
    existing.ancestors().last().map(Path::to_path_buf)
}

/// The volume that holds `path`, with the room left where `path` is.
pub fn volume_of(path: &Path) -> Option<Volume> {
    let root = volume_root(path)?.to_string_lossy().into_owned();
    Some(Volume { root, free: free_space(path)? })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> Settings {
        Settings {
            skip_types_enabled: true,
            skip_types: vec!["exe".into(), ".MSI".into()],
            ..Default::default()
        }
    }

    #[test]
    fn skips_by_extension_case_and_dot_insensitively() {
        let s = settings();
        assert!(s.is_skipped("setup.exe"));
        assert!(s.is_skipped("Setup.EXE"));
        assert!(s.is_skipped("installer.msi"));
        assert!(!s.is_skipped("movie.mkv"));
        assert!(!s.is_skipped("noextension"));
        // a name that merely contains the text is not a match
        assert!(!s.is_skipped("exe"));
        assert!(!s.is_skipped("readme.exec"));
    }

    #[test]
    fn a_settings_file_with_a_mistake_is_kept_not_lost() {
        let dir = std::env::temp_dir().join(format!("gh-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings.json");

        std::fs::write(&file, r#"{ "download_dir": "/films", "compact": true }"#).unwrap();
        let (read, note) = load(&file);
        assert_eq!((read.download_dir.as_str(), read.compact, note), ("/films", true, None));

        let broken = r#"{ "download_dir": "/films", "seed_ratio_limit": null }"#;
        std::fs::write(&file, broken).unwrap();
        let (read, note) = load(&file);
        assert_eq!(read.download_dir, default_download_dir());
        assert!(note.unwrap().contains("settings.bad.json"));
        assert_eq!(std::fs::read_to_string(dir.join("settings.bad.json")).unwrap(), broken);

        assert!(load(&dir.join("missing.json")).1.is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn settings_saved_before_labels_existed_still_load() {
        let dir = std::env::temp_dir().join(format!("gh-settings-old-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings.json");
        let old = r#"{ "download_dir": "/films", "feeds": [{ "id": "f", "name": "Shows" }] }"#;
        std::fs::write(&file, old).unwrap();

        let (read, note) = load(&file);
        assert_eq!(note, None);
        assert!(read.labels.is_empty());
        assert!(read.sidebar_folded.is_empty());
        assert_eq!(read.feeds[0].label, "");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn settings_saved_before_the_proxy_existed_load_with_it_off() {
        let dir = std::env::temp_dir().join(format!("gh-settings-proxy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings.json");
        let old = r#"{ "download_dir": "/films", "listen_port": 4242, "bind_interface": "wg0" }"#;
        std::fs::write(&file, old).unwrap();

        let (read, note) = load(&file);
        assert_eq!(note, None);
        assert_eq!(read.proxy, crate::proxy::Proxy::default());
        assert!(!read.proxy.enabled && !read.proxy.only);
        assert_eq!((read.listen_port, read.bind_interface.as_str()), (4242, "wg0"));

        // A proxy that was only half written keeps what it has.
        let partial = r#"{ "proxy": { "enabled": true, "host": "10.8.0.1" } }"#;
        std::fs::write(&file, partial).unwrap();
        let (read, note) = load(&file);
        assert_eq!(note, None);
        assert_eq!((read.proxy.host.as_str(), read.proxy.port), ("10.8.0.1", 1080));
        assert!(read.proxy.enabled && read.proxy.password.is_empty());

        let proxy = crate::proxy::Proxy {
            enabled: true,
            host: "proxy.example".into(),
            port: 9050,
            username: "ada".into(),
            password: "s3cret".into(),
            only: true,
        };
        let saved = Settings { proxy, ..Default::default() };
        save(&file, &saved).unwrap();
        assert_eq!(load(&file).0.proxy, saved.proxy);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn settings_saved_before_the_slow_limits_existed_load_with_them_ready() {
        let dir = std::env::temp_dir().join(format!("gh-settings-speed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings.json");
        let old = r#"{ "download_dir": "/films", "download_limit_kbps": 0, "upload_limit_kbps": 4096 }"#;
        std::fs::write(&file, old).unwrap();

        let (read, note) = load(&file);
        assert_eq!(note, None);
        assert_eq!((read.download_limit_kbps, read.upload_limit_kbps), (0, 4096));
        assert_eq!((read.slow_download_limit_kbps, read.slow_upload_limit_kbps), (1024, 256));
        assert_eq!(read.speed_schedule, crate::speed::Schedule::default());
        assert!(!read.speed_schedule.enabled);

        // A schedule that was only half written keeps what it has.
        let partial = r#"{ "slow_upload_limit_kbps": 0, "speed_schedule": { "enabled": true, "from": 1320 } }"#;
        std::fs::write(&file, partial).unwrap();
        let (read, note) = load(&file);
        assert_eq!(note, None);
        assert_eq!((read.slow_download_limit_kbps, read.slow_upload_limit_kbps), (1024, 0));
        let schedule = &read.speed_schedule;
        assert!(schedule.enabled);
        assert_eq!((schedule.days.as_slice(), schedule.from, schedule.to), (&[1, 2, 3, 4, 5][..], 1320, 1020));

        let saved = Settings {
            speed_schedule: crate::speed::Schedule { enabled: true, days: vec![0, 6], from: 60, to: 30 },
            ..Default::default()
        };
        save(&file, &saved).unwrap();
        assert_eq!(load(&file).0.speed_schedule, saved.speed_schedule);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_label_limit_wins_over_the_general_one() {
        use crate::labels::Label;
        let settings = Settings {
            seed_ratio_limit: 2.0,
            seed_time_limit_minutes: 600,
            ..Default::default()
        };
        let general = SeedLimits { ratio: 2.0, minutes: 600 };
        assert_eq!(settings.seed_limits(None), general);
        assert_eq!(settings.seed_limits(Some(&Label::default())), general);

        // Either limit can be set without the other.
        let longer = Label { seed_time_limit_minutes: Some(10_080), ..Default::default() };
        assert_eq!(settings.seed_limits(Some(&longer)), SeedLimits { ratio: 2.0, minutes: 10_080 });

        // Zero is never, even though there is a general limit.
        let forever = Label {
            seed_ratio_limit: Some(0.0),
            seed_time_limit_minutes: Some(0),
            ..Default::default()
        };
        assert_eq!(settings.seed_limits(Some(&forever)), SeedLimits { ratio: 0.0, minutes: 0 });

        // A label can also bring a limit where there is none.
        let strict = Label { seed_ratio_limit: Some(1.0), ..Default::default() };
        let limits = Settings::default().seed_limits(Some(&strict));
        assert_eq!(limits, SeedLimits { ratio: 1.0, minutes: 0 });
    }

    #[test]
    fn skipping_can_be_turned_off() {
        let s = Settings { skip_types_enabled: false, ..settings() };
        assert!(!s.is_skipped("setup.exe"));
    }

    #[test]
    fn free_space_is_measured_where_a_new_folder_would_go() {
        let tmp = std::env::temp_dir();
        let here = free_space(&tmp).unwrap();
        assert!(here > 0);
        assert!(free_space(&tmp.join("not/made/yet")).is_some());
        assert_eq!(free_space(Path::new("")), None);
    }

    #[test]
    fn a_folder_not_made_yet_is_on_the_volume_it_would_go_on() {
        let tmp = std::env::temp_dir();
        let here = volume_of(&tmp).unwrap();
        let deeper = volume_of(&tmp.join("not/made/yet")).unwrap();

        assert_eq!(here.root, deeper.root);
        assert!(here.free > 0);
        assert!(Path::new(&here.root).is_absolute());
        assert_eq!(volume_of(Path::new("")), None);
    }

    #[test]
    fn moves_a_finished_download_into_place() {
        let root = std::env::temp_dir().join(format!("gh-move-{}", std::process::id()));
        let from = root.join("incomplete/Some Release");
        let to = root.join("done/Some Release");
        std::fs::create_dir_all(from.join("sub")).unwrap();
        std::fs::write(from.join("a.bin"), b"one").unwrap();
        std::fs::write(from.join("sub/b.bin"), b"two").unwrap();

        move_contents(&from, &to).unwrap();

        assert_eq!(std::fs::read(to.join("a.bin")).unwrap(), b"one");
        assert_eq!(std::fs::read(to.join("sub/b.bin")).unwrap(), b"two");
        assert!(!from.exists(), "the staging folder should be cleaned up");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_failed_move_puts_back_what_it_moved() {
        let root = std::env::temp_dir().join(format!("gh-move-fail-{}", std::process::id()));
        let from = root.join("incomplete/Some Release");
        let to = root.join("done/Some Release");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        for name in ["a.bin", "b.bin", "c.bin"] {
            std::fs::write(from.join(name), name).unwrap();
        }
        // A file cannot replace a folder that has something in it.
        std::fs::create_dir_all(to.join("b.bin/inside")).unwrap();

        let outcome = move_contents(&from, &to);

        assert!(matches!(outcome, Err(MoveFailed::Stayed(_))), "{outcome:?}");
        for name in ["a.bin", "b.bin", "c.bin"] {
            assert_eq!(std::fs::read(from.join(name)).unwrap(), name.as_bytes());
        }
        assert!(!to.join("a.bin").exists());
        assert!(!to.join("c.bin").exists());
        std::fs::remove_dir_all(&root).ok();
    }
}
