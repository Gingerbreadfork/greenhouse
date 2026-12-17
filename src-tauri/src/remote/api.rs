//! The calls of qBittorrent's Web API that Greenhouse answers, each over the
//! function the app's own interface uses for the same thing.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::http::StatusCode;
use axum::response::Response;
use serde::Serialize;
use serde_json::{json, Map, Value};
use tauri::{Emitter, Manager, Runtime};

use super::http::{json as reply, text, Form, Refused};
use super::tags;
use crate::activity;
use crate::commands::{self, AddChoices, AppState};
use crate::engine::{self, TorrentRow};
use crate::labels::{self, Label};
use crate::proxy;
use crate::settings::Settings;
use crate::torrentsrc;

/// The qBittorrent release Greenhouse answers as, and its Web API version.
/// It is the last one before pausing was renamed to stopping, which every
/// client still speaks.
pub const QBITTORRENT: &str = "v4.6.7";
pub const WEB_API: &str = "2.9.3";

/// What qBittorrent gives as the time left when there is no telling.
const NO_ETA: u64 = 8_640_000;
/// The most links one call may add.
const MOST_LINKS: usize = 64;
const LONGEST_CATEGORY: usize = 100;
const LONGEST_PATH: usize = 4096;

#[derive(Clone, Copy)]
pub enum Call {
    Version,
    WebApiVersion,
    Preferences,
    DefaultSavePath,
    TransferInfo,
    Info,
    Properties,
    Files,
    Trackers,
    Categories,
    CreateCategory,
    EditCategory,
    RemoveCategories,
    SetCategory,
    Tags,
    CreateTags,
    DeleteTags,
    AddTags,
    RemoveTags,
    Add,
    Delete,
    Pause,
    Resume,
    SetForceStart,
    SetLocation,
    /// Taken and answered, with nothing done. Greenhouse has no such thing,
    /// and the clients that ask go on without it.
    NoEffect,
}

/// The call a path under `/api/v2/` names, and whether it changes anything.
/// The names qBittorrent 5 gave pausing and resuming are taken as well.
pub fn call(name: &str) -> Option<(bool, Call)> {
    Some(match name {
        "app/version" => (false, Call::Version),
        "app/webapiVersion" => (false, Call::WebApiVersion),
        "app/preferences" => (false, Call::Preferences),
        "app/defaultSavePath" => (false, Call::DefaultSavePath),
        "transfer/info" => (false, Call::TransferInfo),
        "torrents/info" => (false, Call::Info),
        "torrents/properties" => (false, Call::Properties),
        "torrents/files" => (false, Call::Files),
        "torrents/trackers" => (false, Call::Trackers),
        "torrents/categories" => (false, Call::Categories),
        "torrents/tags" => (false, Call::Tags),
        "torrents/createCategory" => (true, Call::CreateCategory),
        "torrents/editCategory" => (true, Call::EditCategory),
        "torrents/removeCategories" => (true, Call::RemoveCategories),
        "torrents/setCategory" => (true, Call::SetCategory),
        "torrents/createTags" => (true, Call::CreateTags),
        "torrents/deleteTags" => (true, Call::DeleteTags),
        "torrents/addTags" => (true, Call::AddTags),
        "torrents/removeTags" => (true, Call::RemoveTags),
        "torrents/add" => (true, Call::Add),
        "torrents/delete" => (true, Call::Delete),
        "torrents/pause" | "torrents/stop" => (true, Call::Pause),
        "torrents/resume" | "torrents/start" => (true, Call::Resume),
        "torrents/setForceStart" => (true, Call::SetForceStart),
        "torrents/setLocation" => (true, Call::SetLocation),
        "torrents/recheck"
        | "torrents/reannounce"
        | "torrents/setShareLimits"
        | "torrents/topPrio"
        | "torrents/bottomPrio"
        | "app/setPreferences" => (true, Call::NoEffect),
        _ => return None,
    })
}

fn done() -> Response {
    text(StatusCode::OK, "")
}

fn not_found() -> Response {
    text(StatusCode::NOT_FOUND, "Not Found")
}

/// An error as it may be told to a client: no proxy login, and no address
/// past its host.
fn told(error: impl std::fmt::Display) -> String {
    torrentsrc::without_secrets(&proxy::scrub(&error.to_string()))
}

pub async fn run<R: Runtime>(
    call: Call,
    app: &tauri::AppHandle<R>,
    form: &Form,
    client: &str,
    port: u16,
) -> Response {
    let state = app.state::<AppState>();
    match call {
        Call::Version => text(StatusCode::OK, QBITTORRENT),
        Call::WebApiVersion => text(StatusCode::OK, WEB_API),
        Call::Preferences => reply(&preferences(&state, port)),
        Call::DefaultSavePath => text(StatusCode::OK, state.settings.read().download_dir.clone()),
        Call::TransferInfo => reply(&transfer_info(&state)),
        Call::Info => info(&state, form),
        Call::Properties => properties(&state, form),
        Call::Files => files(&state, form),
        Call::Trackers => trackers(&state, form),
        Call::Categories => reply(&categories(&state.settings.read())),
        Call::CreateCategory => create_category(app, &state, form),
        Call::EditCategory => edit_category(app, &state, form),
        Call::RemoveCategories => remove_categories(app, &state, form),
        Call::SetCategory => set_category(&state, form),
        Call::Tags => reply(&json!(state.remote.tags.lock().all())),
        Call::CreateTags => {
            let named = tags::names(form.get("tags").unwrap_or_default());
            state.remote.tags.lock().create(&named);
            done()
        }
        Call::DeleteTags => {
            let named = tags::names(form.get("tags").unwrap_or_default());
            state.remote.tags.lock().delete(&named);
            done()
        }
        Call::AddTags | Call::RemoveTags => {
            let hashes: Vec<String> =
                named(&state, form).into_iter().map(|entry| entry.hash).collect();
            let named = tags::names(form.get("tags").unwrap_or_default());
            let mut kept = state.remote.tags.lock();
            match call {
                Call::AddTags => kept.add(&hashes, &named),
                _ => kept.remove(&hashes, &named),
            }
            done()
        }
        Call::Add => add(app, &state, form, client).await,
        Call::Delete => delete(app, &state, form, client).await,
        Call::Pause => pause(&state, form).await,
        Call::Resume => resume(&state, form).await,
        // Forcing a start past the queue is not something the queue allows,
        // so asking for it starts the torrent in its turn.
        Call::SetForceStart if form.flag("value") == Some(true) => resume(&state, form).await,
        Call::SetForceStart => done(),
        Call::SetLocation => set_location(app, &state, form).await,
        Call::NoEffect => done(),
    }
}

// ------------------------------------------------------------- the list

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs() as i64)
}

/// What the API calls the state a torrent is in. `moving` is whether its
/// files are being moved, and `missing` whether they are gone from the disk.
///
/// | In Greenhouse                                   | In the API     |
/// | ----------------------------------------------- | -------------- |
/// | Waiting for its details                         | `metaDL`       |
/// | Files being moved                               | `moving`       |
/// | Stopped by an error, files gone                 | `missingFiles` |
/// | Stopped by an error                             | `error`        |
/// | Checking files, not known to be complete        | `checkingDL`   |
/// | Checking files, complete                        | `checkingUP`   |
/// | Download waiting its turn in the queue          | `queuedDL`     |
/// | Download paused, or waiting for disk space      | `pausedDL`     |
/// | Complete, waiting its turn to seed              | `queuedUP`     |
/// | Complete and paused, or stopped by a seed limit | `pausedUP`     |
/// | Downloading, data arriving                      | `downloading`  |
/// | Downloading, nothing arriving                   | `stalledDL`    |
/// | Seeding, data going out                         | `uploading`    |
/// | Seeding, nothing going out                      | `stalledUP`    |
pub fn state_name(row: &TorrentRow, moving: bool, missing: bool) -> &'static str {
    if moving || row.state == "moving" {
        return "moving";
    }
    if !row.has_metadata {
        return "metaDL";
    }
    match row.state.as_str() {
        "error" if missing => "missingFiles",
        "error" => "error",
        "checking" if row.finished => "checkingUP",
        "checking" => "checkingDL",
        "paused" if row.queued => "queuedDL",
        "paused" => "pausedDL",
        "complete" if row.queued => "queuedUP",
        "complete" => "pausedUP",
        "downloading" if row.download_speed > 0 => "downloading",
        "downloading" => "stalledDL",
        "seeding" if row.upload_speed > 0 => "uploading",
        "seeding" => "stalledUP",
        _ => "unknown",
    }
}

/// Where a torrent's files are, as qBittorrent names it: the folder they are
/// saved in, then the folder or the one file that is its content. A torrent
/// of several files has its output folder to itself, so that folder is the
/// content. `first` is the path of its first file inside the output folder.
pub fn places(output_folder: &Path, files: usize, first: Option<&Path>) -> (PathBuf, PathBuf) {
    if files > 1 {
        return match output_folder.parent() {
            Some(parent) => (parent.to_path_buf(), output_folder.to_path_buf()),
            None => (output_folder.to_path_buf(), output_folder.to_path_buf()),
        };
    }
    let content = first.map_or_else(|| output_folder.to_path_buf(), |file| output_folder.join(file));
    (output_folder.to_path_buf(), content)
}

/// A folder a client named, as it will be used: a full path, written the
/// short way, with nothing in it that climbs back out of a folder.
pub fn folder(named: &str) -> Result<String, &'static str> {
    let named = named.trim();
    if named.is_empty() {
        return Err("Save path is empty");
    }
    if named.contains('\0') || named.len() > LONGEST_PATH {
        return Err("That save path cannot be used.");
    }
    let path = Path::new(named);
    if !path.is_absolute() {
        return Err("A save path has to be a full path.");
    }
    let mut clean = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => return Err("A save path cannot have .. in it."),
            Component::CurDir => {}
            #[cfg(windows)]
            Component::Prefix(prefix) => match prefix.kind() {
                std::path::Prefix::Disk(_) | std::path::Prefix::UNC(..) => clean.push(part),
                _ => return Err("That save path cannot be used."),
            },
            _ => clean.push(part),
        }
    }
    clean.into_os_string().into_string().map_err(|_| "That save path cannot be used.")
}

fn shown(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// What a torrent's metadata says of its files.
struct Layout {
    /// How many files it has, padding included, as the app counts them.
    files: usize,
    /// The first real file, as a path inside the output folder.
    first: Option<PathBuf>,
    total: u64,
    piece_size: u64,
    pieces: u32,
}

fn layout(handle: &librqbit::ManagedTorrent) -> Option<Layout> {
    handle
        .with_metadata(|metadata| Layout {
            files: metadata.file_infos.len(),
            first: metadata
                .file_infos
                .iter()
                .find(|file| !file.attrs.padding)
                .map(|file| file.relative_filename.clone()),
            total: metadata.info.lengths().total_length(),
            piece_size: u64::from(metadata.info.info().piece_length),
            pieces: metadata.info.lengths().total_pieces(),
        })
        .ok()
}

/// The limits a torrent stops seeding at, as the API spells them: its own
/// when its label sets one, -2 when it follows the general one, and what is
/// in force either way. -1 is no limit.
#[derive(Debug, PartialEq)]
struct ShareLimits {
    ratio_limit: f64,
    seeding_time_limit: i64,
    max_ratio: f64,
    max_seeding_time: i64,
}

fn share_limits(settings: &Settings, label: Option<&Label>) -> ShareLimits {
    let in_force = settings.seed_limits(label);
    let ratio = |ratio: f64| if ratio > 0.0 { ratio } else { -1.0 };
    let minutes = |minutes: u32| if minutes > 0 { i64::from(minutes) } else { -1 };
    ShareLimits {
        ratio_limit: label.and_then(|label| label.seed_ratio_limit).map_or(-2.0, ratio),
        seeding_time_limit: label
            .and_then(|label| label.seed_time_limit_minutes)
            .map_or(-2, minutes),
        max_ratio: ratio(in_force.ratio),
        max_seeding_time: minutes(in_force.minutes),
    }
}

/// A torrent as `torrents/info` gives it. Whole numbers stay whole, since
/// some clients refuse a fraction where they expect a count.
#[derive(Serialize, Clone)]
struct Listing {
    added_on: i64,
    amount_left: u64,
    auto_tmm: bool,
    availability: f64,
    category: String,
    completed: u64,
    completion_on: i64,
    content_path: String,
    dl_limit: i64,
    dlspeed: u64,
    downloaded: u64,
    downloaded_session: u64,
    eta: u64,
    f_l_piece_prio: bool,
    force_start: bool,
    hash: String,
    inactive_seeding_time_limit: i64,
    infohash_v1: String,
    infohash_v2: String,
    last_activity: i64,
    magnet_uri: String,
    max_inactive_seeding_time: i64,
    max_ratio: f64,
    max_seeding_time: i64,
    name: String,
    num_complete: i64,
    num_incomplete: i64,
    num_leechs: u32,
    num_seeds: u32,
    priority: i64,
    progress: f64,
    ratio: f64,
    ratio_limit: f64,
    save_path: String,
    seeding_time: u64,
    seeding_time_limit: i64,
    seen_complete: i64,
    seq_dl: bool,
    size: u64,
    state: &'static str,
    super_seeding: bool,
    tags: String,
    time_active: u64,
    total_size: u64,
    tracker: String,
    trackers_count: usize,
    up_limit: i64,
    uploaded: u64,
    uploaded_session: u64,
    upspeed: u64,
}

impl Listing {
    /// A torrent with nothing known of it but what is given here.
    fn bare(hash: &str, name: &str, state: &'static str, limits: ShareLimits) -> Self {
        Self {
            added_on: 0,
            amount_left: 0,
            auto_tmm: false,
            availability: -1.0,
            category: String::new(),
            completed: 0,
            completion_on: -1,
            content_path: String::new(),
            dl_limit: -1,
            dlspeed: 0,
            downloaded: 0,
            downloaded_session: 0,
            eta: NO_ETA,
            f_l_piece_prio: false,
            force_start: false,
            hash: hash.to_string(),
            inactive_seeding_time_limit: -1,
            infohash_v1: hash.to_string(),
            infohash_v2: String::new(),
            last_activity: 0,
            magnet_uri: String::new(),
            max_inactive_seeding_time: -1,
            max_ratio: limits.max_ratio,
            max_seeding_time: limits.max_seeding_time,
            name: name.to_string(),
            num_complete: -1,
            num_incomplete: -1,
            num_leechs: 0,
            num_seeds: 0,
            priority: -1,
            progress: 0.0,
            ratio: 0.0,
            ratio_limit: limits.ratio_limit,
            save_path: String::new(),
            seeding_time: 0,
            seeding_time_limit: limits.seeding_time_limit,
            seen_complete: -1,
            seq_dl: false,
            size: 0,
            state,
            super_seeding: false,
            tags: String::new(),
            time_active: 0,
            total_size: 0,
            tracker: String::new(),
            trackers_count: 0,
            up_limit: -1,
            uploaded: 0,
            uploaded_session: 0,
            upspeed: 0,
        }
    }
}

/// A torrent the API can name: one in the list, or one that is still
/// waiting for its details.
struct Entry {
    hash: String,
    name: String,
    /// Its place in the engine's list, unless it is out of it for now.
    id: Option<usize>,
    /// The add it still is, while it waits for its details.
    token: Option<String>,
    state: &'static str,
    /// Not running, whoever stopped it.
    stopped: bool,
    finished: bool,
    tags: Vec<String>,
    listing: Listing,
}

/// Every torrent, in the order of the list, then the ones still waiting for
/// their details.
fn entries(state: &AppState) -> Vec<Entry> {
    let running = state.engine.get();
    let settings = state.settings.read().clone();
    let rows = commands::rows_with_totals(state);
    let moving: HashSet<String> = state.moving.lock().keys().cloned().collect();
    let queued = settings.max_active_downloads > 0 || settings.max_active_seeds > 0;
    let mut list: Vec<Entry> = rows
        .iter()
        .enumerate()
        .map(|(place, row)| {
            let priority = if queued { place as i64 + 1 } else { -1 };
            let moving = moving.contains(&row.info_hash);
            listed(state, &running, &settings, row, moving, priority)
        })
        .collect();

    let known: HashSet<String> = list.iter().map(|entry| entry.hash.clone()).collect();
    let mut waiting: Vec<Entry> = state
        .staged
        .lock()
        .iter()
        .filter_map(|(token, staged)| waiting_entry(state, &settings, token, staged))
        .filter(|entry| !known.contains(&entry.hash))
        .collect();
    waiting.sort_by(|a, b| a.hash.cmp(&b.hash));
    list.extend(waiting);
    list
}

/// One torrent of the list as the API describes it.
fn listed(
    state: &AppState,
    running: &engine::Running,
    settings: &Settings,
    row: &TorrentRow,
    moving: bool,
    priority: i64,
) -> Entry {
    let handle = (!moving)
        .then(|| state.session().get(row.id.into()))
        .flatten()
        .filter(|handle| handle.info_hash().as_string() == row.info_hash);
    let layout = handle.as_deref().and_then(layout);
    let folder = Path::new(&row.output_folder);
    let (save_path, content_path) = match &layout {
        Some(layout) => places(folder, layout.files, layout.first.as_deref()),
        None => (folder.to_path_buf(), folder.to_path_buf()),
    };
    let missing = row.state == "error" && !content_path.exists();
    let state_name = state_name(row, moving, missing);

    let label = row.label.as_deref().and_then(|id| settings.label(id));
    let category = label.map(|label| label.name.clone()).unwrap_or_default();
    let tags = state.remote.tags.lock().of(&row.info_hash);
    let statuses = handle
        .as_deref()
        .map(|handle| engine::tracker_statuses(handle, running.proxy_only()))
        .unwrap_or_default();
    let working = statuses.iter().find(|tracker| tracker.status == "working");
    let all_trackers: Vec<String> = statuses.iter().map(|tracker| tracker.url.clone()).collect();

    let total = layout.as_ref().map_or(row.total_bytes, |layout| layout.total);
    let left = if row.finished { 0 } else { row.total_bytes.saturating_sub(row.progress_bytes) };
    let active = row.download_speed > 0 || row.upload_speed > 0;
    let seeded = state.seeding.lock().seeded_seconds(&row.info_hash);
    let added = state.remote.added_on(&state.paths.source_file(&row.info_hash), &row.info_hash);

    let listing = Listing {
        added_on: added,
        amount_left: left,
        category,
        completed: row.progress_bytes,
        content_path: shown(&content_path),
        dlspeed: row.download_speed,
        downloaded: row.progress_bytes,
        downloaded_session: row.downloaded_now,
        eta: row.eta_seconds.unwrap_or(NO_ETA).min(NO_ETA),
        last_activity: if active { now() } else { 0 },
        magnet_uri: commands::magnet_for(&row.info_hash, Some(&row.name), &all_trackers),
        num_leechs: row.peers_live,
        priority,
        progress: if row.finished { 1.0 } else { row.progress },
        ratio: row.ratio,
        save_path: shown(&save_path),
        seeding_time: seeded,
        size: row.total_bytes,
        tags: tags.join(", "),
        time_active: seeded,
        total_size: total,
        tracker: working.map(|tracker| tracker.url.clone()).unwrap_or_default(),
        trackers_count: row.tracker_count,
        uploaded: row.uploaded_bytes,
        uploaded_session: row.uploaded_bytes,
        upspeed: row.upload_speed,
        ..Listing::bare(&row.info_hash, &row.name, state_name, share_limits(settings, label))
    };

    Entry {
        hash: row.info_hash.clone(),
        name: row.name.clone(),
        id: handle.is_some().then_some(row.id),
        token: None,
        state: state_name,
        stopped: row.stopped,
        finished: row.finished,
        tags,
        listing,
    }
}

/// An add that is still waiting for its details, as the API describes it.
/// One whose link carries no info hash cannot be named, and is left out.
fn waiting_entry(
    state: &AppState,
    settings: &Settings,
    token: &str,
    staged: &commands::Staged,
) -> Option<Entry> {
    let queued = staged.queued.as_ref()?;
    let hash = staged.info_hash.clone()?;
    let name = staged.name.clone().unwrap_or_else(|| hash.clone());
    let label = queued.request.label.as_deref().and_then(|id| settings.label(id));
    let category = label.map(|label| label.name.clone()).unwrap_or_default();
    let folder = match (queued.request.download_dir.trim(), label) {
        ("", Some(label)) if !label.download_dir.is_empty() => label.download_dir.clone(),
        ("", _) => settings.download_dir.clone(),
        (chosen, _) => chosen.to_string(),
    };
    let tags = state.remote.tags.lock().of(&hash);
    let since = queued.since.duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs());

    let listing = Listing {
        added_on: since as i64,
        amount_left: staged.total_bytes,
        category,
        content_path: folder.clone(),
        magnet_uri: commands::magnet_for(&hash, staged.name.as_deref(), &staged.trackers),
        save_path: folder,
        size: staged.total_bytes,
        tags: tags.join(", "),
        total_size: staged.total_bytes,
        trackers_count: staged.trackers.len(),
        ..Listing::bare(&hash, &name, "metaDL", share_limits(settings, label))
    };

    Some(Entry {
        hash,
        name,
        id: None,
        token: Some(token.to_string()),
        state: "metaDL",
        stopped: false,
        finished: false,
        tags,
        listing,
    })
}

/// The hashes in a list separated by bars, in lower case.
fn hashes_in(list: &str) -> HashSet<String> {
    list.split('|')
        .map(|hash| hash.trim().to_ascii_lowercase())
        .filter(|hash| !hash.is_empty())
        .collect()
}

/// The torrents a call names with `hashes`: the ones listed, or with "all"
/// every one.
fn named(state: &AppState, form: &Form) -> Vec<Entry> {
    let wanted = form.get("hashes").unwrap_or_default();
    let all = entries(state);
    if wanted.trim().eq_ignore_ascii_case("all") {
        return all;
    }
    let hashes = hashes_in(wanted);
    all.into_iter().filter(|entry| hashes.contains(&entry.hash)).collect()
}

/// The torrent a call names with `hash`.
fn one(state: &AppState, form: &Form) -> Option<Entry> {
    let hash = form.get("hash")?.trim().to_ascii_lowercase();
    entries(state).into_iter().find(|entry| entry.hash == hash)
}

/// Whether a torrent passes one of the API's state filters. A filter that
/// is not known passes everything, as it does in qBittorrent.
fn passes(filter: &str, entry: &Entry) -> bool {
    let active = entry.listing.dlspeed > 0 || entry.listing.upspeed > 0;
    let paused = matches!(entry.state, "pausedDL" | "pausedUP");
    match filter {
        "downloading" => !entry.finished,
        "seeding" => matches!(entry.state, "uploading" | "stalledUP" | "queuedUP" | "checkingUP"),
        "completed" => entry.finished,
        "paused" | "stopped" => paused,
        "resumed" | "running" => !paused,
        "active" => active,
        "inactive" => !active,
        "stalled" => matches!(entry.state, "stalledDL" | "stalledUP"),
        "stalled_uploading" => entry.state == "stalledUP",
        "stalled_downloading" => entry.state == "stalledDL",
        "checking" => matches!(entry.state, "checkingDL" | "checkingUP"),
        "moving" => entry.state == "moving",
        "errored" => matches!(entry.state, "error" | "missingFiles"),
        _ => true,
    }
}

/// The order of two values of the same field.
fn in_order(a: Option<&Value>, b: Option<&Value>) -> std::cmp::Ordering {
    match (a, b) {
        (Some(Value::String(a)), Some(Value::String(b))) => a.to_lowercase().cmp(&b.to_lowercase()),
        (Some(Value::Bool(a)), Some(Value::Bool(b))) => a.cmp(b),
        (Some(a), Some(b)) => {
            let (a, b) = (a.as_f64().unwrap_or(0.0), b.as_f64().unwrap_or(0.0));
            a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal)
        }
        _ => std::cmp::Ordering::Equal,
    }
}

fn info(state: &AppState, form: &Form) -> Response {
    let mut list = entries(state);
    if let Some(wanted) = form.get("hashes") {
        let hashes = hashes_in(wanted);
        list.retain(|entry| hashes.contains(&entry.hash));
    }
    if let Some(filter) = form.get("filter") {
        list.retain(|entry| passes(filter, entry));
    }
    // An empty category or tag asks for the torrents that have none.
    if let Some(category) = form.get("category") {
        let category = category.trim().to_lowercase();
        list.retain(|entry| entry.listing.category.to_lowercase() == category);
    }
    if let Some(tag) = form.get("tag") {
        let tag = tag.trim();
        list.retain(|entry| {
            if tag.is_empty() { entry.tags.is_empty() } else { entry.tags.iter().any(|t| t == tag) }
        });
    }
    let mut list: Vec<Value> = list
        .into_iter()
        .filter_map(|entry| serde_json::to_value(entry.listing).ok())
        .collect();
    if let Some(key) = form.get("sort") {
        list.sort_by(|a, b| in_order(a.get(key), b.get(key)));
    }
    if form.flag("reverse") == Some(true) {
        list.reverse();
    }
    let number = |name| form.get(name).and_then(|value| value.trim().parse::<i64>().ok());
    let offset = match number("offset").unwrap_or(0) {
        from_end if from_end < 0 => list.len().saturating_sub(from_end.unsigned_abs() as usize),
        offset => (offset as usize).min(list.len()),
    };
    let limit = number("limit").filter(|limit| *limit > 0).map_or(usize::MAX, |limit| limit as usize);
    reply(&Value::Array(list.into_iter().skip(offset).take(limit).collect()))
}

fn properties(state: &AppState, form: &Form) -> Response {
    let Some(entry) = one(state, form) else {
        return not_found();
    };
    let handle = entry.id.and_then(|id| state.session().get(id.into()));
    let layout = handle.as_deref().and_then(layout);
    let row = entry.id.and_then(|id| {
        engine::rows_of(&state.engine.get()).into_iter().find(|row| row.id == id)
    });
    let listing = &entry.listing;
    let piece_size = layout.as_ref().map_or(0, |layout| layout.piece_size);
    let pieces = layout.as_ref().map_or(0, |layout| layout.pieces);
    let have = match piece_size {
        0 => 0,
        size => (listing.completed / size).min(u64::from(pieces)),
    };
    let peer_limit = match state.settings.read().peer_limit_per_torrent {
        0 => -1,
        limit => i64::from(limit),
    };
    let mut all = Map::new();
    for part in [
        json!({
            "addition_date": listing.added_on,
            "comment": "",
            "completion_date": -1,
            "created_by": "",
            "creation_date": -1,
            "dl_limit": -1,
            "dl_speed": listing.dlspeed,
            "dl_speed_avg": 0,
            "download_path": "",
            "eta": listing.eta,
            "hash": entry.hash,
            "infohash_v1": entry.hash,
            "infohash_v2": "",
            "is_private": row.as_ref().is_some_and(|row| row.private),
            "last_seen": -1,
            "name": entry.name,
            "nb_connections": listing.num_leechs,
            "nb_connections_limit": peer_limit,
            "peers": listing.num_leechs,
            "peers_total": row.as_ref().map_or(0, |row| row.peers_seen),
        }),
        json!({
            "piece_size": piece_size,
            "pieces_have": have,
            "pieces_num": pieces,
            "reannounce": 0,
            "save_path": listing.save_path,
            "seeding_time": listing.seeding_time,
            "seeds": 0,
            "seeds_total": 0,
            "share_ratio": listing.ratio,
            "time_elapsed": listing.time_active,
            "total_downloaded": listing.downloaded,
            "total_downloaded_session": listing.downloaded_session,
            "total_size": listing.total_size,
            "total_uploaded": listing.uploaded,
            "total_uploaded_session": listing.uploaded_session,
            "total_wasted": 0,
            "up_limit": -1,
            "up_speed": listing.upspeed,
            "up_speed_avg": 0,
        }),
    ] {
        if let Value::Object(part) = part {
            all.extend(part);
        }
    }
    reply(&Value::Object(all))
}

/// A torrent's files. Each is named by its path under the save path, with
/// forward slashes, so a torrent of several files leads with its folder.
fn files(state: &AppState, form: &Form) -> Response {
    let Some(entry) = one(state, form) else {
        return not_found();
    };
    let Some(handle) = entry.id.and_then(|id| state.session().get(id.into())) else {
        return reply(&json!([]));
    };
    let listed: Vec<(PathBuf, u64, std::ops::Range<u32>)> = handle
        .with_metadata(|metadata| {
            metadata
                .file_infos
                .iter()
                .map(|file| (file.relative_filename.clone(), file.len, file.piece_range.clone()))
                .collect()
        })
        .unwrap_or_default();
    let root = (listed.len() > 1)
        .then(|| handle.output_folder().file_name().map(|name| name.to_string_lossy().into_owned()))
        .flatten();
    let stats = handle.stats();
    let included = handle.only_files();
    let wanted: Option<HashSet<usize>> = form.get("indexes").map(|list| {
        list.split('|').filter_map(|index| index.trim().parse().ok()).collect()
    });

    let files: Vec<Value> = listed
        .iter()
        .enumerate()
        .filter(|(index, _)| wanted.as_ref().is_none_or(|wanted| wanted.contains(index)))
        .map(|(index, (path, length, pieces))| {
            let inside: Vec<String> =
                path.iter().map(|part| part.to_string_lossy().into_owned()).collect();
            let name = root.iter().cloned().chain(inside).collect::<Vec<_>>().join("/");
            let have = stats.file_progress.get(index).copied().unwrap_or(0);
            let whole = have >= *length;
            let progress = if *length == 0 || entry.finished && whole {
                1.0
            } else {
                (have as f64 / *length as f64).clamp(0.0, 1.0)
            };
            let skipped = included.as_ref().is_some_and(|only| !only.contains(&index));
            json!({
                "availability": if whole { 1 } else { -1 },
                "index": index,
                "is_seed": entry.finished,
                "name": name,
                "piece_range": [pieces.start, pieces.end.saturating_sub(1).max(pieces.start)],
                "priority": if skipped { 0 } else { 1 },
                "progress": progress,
                "size": length,
            })
        })
        .collect();
    reply(&Value::Array(files))
}

/// A torrent's trackers, after the three entries qBittorrent leads with for
/// the ways of finding peers that need no tracker.
fn trackers(state: &AppState, form: &Form) -> Response {
    let Some(entry) = one(state, form) else {
        return not_found();
    };
    let running = state.engine.get();
    let Some(handle) = entry.id.and_then(|id| state.session().get(id.into())) else {
        return reply(&json!([]));
    };
    let private = engine::is_private(&handle);
    let trackerless = |name: &str, on: bool| {
        json!({
            "url": format!("** [{name}] **"),
            "status": if on && !private { 2 } else { 0 },
            "tier": "",
            "num_peers": 0,
            "num_seeds": 0,
            "num_leeches": 0,
            "num_downloaded": 0,
            "msg": if private { "This torrent is private" } else { "" },
        })
    };
    let direct = !running.proxy_only();
    let mut list = vec![
        trackerless("DHT", running.session.get_dht().is_some()),
        trackerless("PeX", true),
        trackerless("LSD", direct),
    ];
    let statuses = engine::tracker_statuses(&handle, running.proxy_only());
    list.extend(statuses.iter().enumerate().map(|(tier, tracker)| {
        let status = match tracker.status {
            "working" => 2,
            "rejected" | "silent" => 4,
            "unused" => 0,
            _ if entry.stopped => 1,
            _ => 3,
        };
        let count = |n: Option<u32>| n.map_or(-1, i64::from);
        json!({
            "url": tracker.url,
            "status": status,
            "tier": tier,
            "num_peers": -1,
            "num_seeds": count(tracker.seeders),
            "num_leeches": count(tracker.leechers),
            "num_downloaded": -1,
            "msg": tracker.message.clone().unwrap_or_default(),
        })
    }));
    reply(&Value::Array(list))
}

// --------------------------------------------------- the app as a whole

fn preferences(state: &AppState, port: u16) -> Value {
    let running = state.engine.get();
    let settings = state.settings.read();
    let summary = engine::session_summary(&running.session);
    let count = |limit: u32| if limit > 0 { i64::from(limit) } else { -1 };
    let bytes = |kbps: u32| u64::from(kbps) * 1024;
    let direct = !running.proxy_only();
    json!({
        "save_path": settings.download_dir,
        "temp_path": settings.incomplete_dir,
        "temp_path_enabled": !settings.incomplete_dir.trim().is_empty(),
        "auto_tmm_enabled": false,
        "start_paused_enabled": settings.start_paused,
        "torrent_content_layout": "Original",
        "max_ratio_enabled": settings.seed_ratio_limit > 0.0,
        "max_ratio": if settings.seed_ratio_limit > 0.0 { json!(settings.seed_ratio_limit) } else { json!(-1) },
        "max_seeding_time_enabled": settings.seed_time_limit_minutes > 0,
        "max_seeding_time": count(settings.seed_time_limit_minutes),
        "max_inactive_seeding_time_enabled": false,
        "max_inactive_seeding_time": -1,
        // Pausing is all Greenhouse does to a torrent that reaches its limit.
        "max_ratio_act": 0,
        "queueing_enabled": settings.max_active_downloads > 0 || settings.max_active_seeds > 0,
        "max_active_downloads": count(settings.max_active_downloads),
        "max_active_uploads": count(settings.max_active_seeds),
        "max_active_torrents": -1,
        "dht": running.session.get_dht().is_some(),
        "pex": true,
        "lsd": direct,
        "listen_port": summary.listen_port.unwrap_or(0),
        "upnp": direct && settings.enable_upnp,
        "dl_limit": bytes(summary.download_limit_kbps),
        "up_limit": bytes(summary.upload_limit_kbps),
        "alt_dl_limit": bytes(settings.slow_download_limit_kbps),
        "alt_up_limit": bytes(settings.slow_upload_limit_kbps),
        "max_connec_per_torrent": count(settings.peer_limit_per_torrent),
        "web_ui_port": port,
        "bypass_local_auth": false,
        "bypass_auth_subnet_whitelist_enabled": false,
    })
}

fn transfer_info(state: &AppState) -> Value {
    let summary = engine::session_summary(&state.session());
    let reachable = summary.listen_port.is_some() || summary.peers_live > 0;
    json!({
        "connection_status": if reachable { "connected" } else { "disconnected" },
        "dht_nodes": summary.dht_nodes.unwrap_or(0),
        "dl_info_data": summary.fetched_bytes,
        "dl_info_speed": summary.download_speed,
        "dl_rate_limit": u64::from(summary.download_limit_kbps) * 1024,
        "up_info_data": summary.uploaded_bytes,
        "up_info_speed": summary.upload_speed,
        "up_rate_limit": u64::from(summary.upload_limit_kbps) * 1024,
    })
}

// ------------------------------------------------- categories are labels

fn categories(settings: &Settings) -> Value {
    let all = settings.labels.iter().map(|label| {
        (label.name.clone(), json!({ "name": label.name, "savePath": label.download_dir }))
    });
    Value::Object(all.collect())
}

/// The label a category name means. Labels are told apart without regard to
/// case, so a category is matched the same way.
fn label_named<'a>(settings: &'a Settings, name: &str) -> Option<&'a Label> {
    let name = name.trim().to_lowercase();
    settings.labels.iter().find(|label| label.name.to_lowercase() == name)
}

/// Whether a name can be a category's, by qBittorrent's rules and with a
/// length a label can carry.
fn category_name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= LONGEST_CATEGORY
        && !name.chars().any(char::is_control)
        && !name.contains('\\')
        && !name.contains("//")
        && !name.starts_with('/')
        && !name.ends_with('/')
}

/// Saves changed settings and tells the window, which keeps a copy.
fn save_settings<R: Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    next: Settings,
) -> Result<Settings, String> {
    let saved = commands::store_settings(state, next)?;
    let _ = app.emit("greenhouse://settings", &saved);
    Ok(saved)
}

/// The id of the label a category name means, made if there is none yet.
fn label_for<R: Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    name: &str,
    folder: &str,
) -> Result<String, Refused> {
    let refused = |why: String| Box::new(text(StatusCode::CONFLICT, why));
    let mut next = state.settings.read().clone();
    if let Some(label) = label_named(&next, name) {
        return Ok(label.id.clone());
    }
    if !category_name_ok(name) {
        return Err(refused("Incorrect category name".into()));
    }
    next.labels.push(Label {
        name: name.to_string(),
        download_dir: folder.to_string(),
        ..Default::default()
    });
    let saved = save_settings(app, state, next).map_err(|e| refused(told(e)))?;
    label_named(&saved, name)
        .map(|label| label.id.clone())
        .ok_or_else(|| refused("Unable to create category".into()))
}

/// The folder a category call names, empty for none.
fn category_folder(form: &Form) -> Result<String, Refused> {
    match form.get("savePath").map(str::trim).filter(|path| !path.is_empty()) {
        Some(path) => folder(path).map_err(|why| Box::new(text(StatusCode::BAD_REQUEST, why))),
        None => Ok(String::new()),
    }
}

/// Makes a label for a category. One that is there already, whatever the
/// case of its name, is left as it is.
fn create_category<R: Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    form: &Form,
) -> Response {
    let name = form.get("category").unwrap_or_default().trim();
    if name.is_empty() {
        return text(StatusCode::BAD_REQUEST, "Category name is empty");
    }
    let made = category_folder(form).and_then(|folder| label_for(app, state, name, &folder));
    made.map_or_else(|refused| *refused, |_| done())
}

fn edit_category<R: Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    form: &Form,
) -> Response {
    let name = form.get("category").unwrap_or_default();
    let folder = match category_folder(form) {
        Ok(folder) => folder,
        Err(refused) => return *refused,
    };
    let mut next = state.settings.read().clone();
    let Some(id) = label_named(&next, name).map(|label| label.id.clone()) else {
        return text(StatusCode::CONFLICT, "Incorrect category name");
    };
    for label in next.labels.iter_mut().filter(|label| label.id == id) {
        label.download_dir = folder.clone();
    }
    match save_settings(app, state, next) {
        Ok(_) => done(),
        Err(e) => text(StatusCode::CONFLICT, told(e)),
    }
}

/// Deletes the labels of the categories named, one to a line. Their
/// torrents lose the label and keep their files.
fn remove_categories<R: Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    form: &Form,
) -> Response {
    let mut next = state.settings.read().clone();
    let gone: HashSet<String> = form
        .get("categories")
        .unwrap_or_default()
        .lines()
        .filter_map(|name| label_named(&next, name).map(|label| label.id.clone()))
        .collect();
    if gone.is_empty() {
        return done();
    }
    next.labels.retain(|label| !gone.contains(&label.id));
    match save_settings(app, state, next) {
        Ok(_) => done(),
        Err(e) => text(StatusCode::CONFLICT, told(e)),
    }
}

/// Gives torrents the label a category means, or with no category takes
/// theirs away. Files stay where they are.
fn set_category(state: &AppState, form: &Form) -> Response {
    let name = form.get("category").unwrap_or_default().trim();
    let label = match name {
        "" => None,
        name => match label_named(&state.settings.read(), name) {
            Some(label) => Some(label.id.clone()),
            None => return text(StatusCode::CONFLICT, "Incorrect category name"),
        },
    };
    let entries = named(state, form);
    let (waiting, there): (Vec<&Entry>, Vec<&Entry>) =
        entries.iter().partition(|entry| entry.token.is_some());
    let hashes: Vec<String> = there.iter().map(|entry| entry.hash.clone()).collect();
    if labels::assign(state, &hashes, label.as_deref()).is_err() {
        return text(StatusCode::CONFLICT, "Incorrect category name");
    }
    for token in waiting.iter().filter_map(|entry| entry.token.as_deref()) {
        commands::relabel_pending(state, token, label.as_deref().unwrap_or_default());
    }
    done()
}

// ------------------------------------------------------ adding and removing

/// The info hash a link names, when it names one.
fn hash_of(link: &str) -> Option<String> {
    torrentsrc::parse_magnet(link).info_hash.filter(|hash| !hash.is_empty())
}

fn is_bare_hash(link: &str) -> bool {
    link.len() == 40 && link.chars().all(|c| c.is_ascii_hexdigit())
}

/// Adds the links and files of one call, the way the watch folder and the
/// feeds add theirs. The answer is qBittorrent's: "Ok." when something new
/// was added, "Fails." when nothing was.
async fn add<R: Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    form: &Form,
    client: &str,
) -> Response {
    let links: Vec<String> = form
        .get("urls")
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|link| !link.is_empty())
        .map(|link| match is_bare_hash(link) {
            true => format!("magnet:?xt=urn:btih:{}", link.to_ascii_lowercase()),
            false => link.to_string(),
        })
        .collect();
    if links.is_empty() && form.files.is_empty() {
        return text(StatusCode::BAD_REQUEST, "No URL or torrent file was given.");
    }
    if links.len() > MOST_LINKS {
        return text(StatusCode::BAD_REQUEST, "That is too many links for one request.");
    }
    if form.files.iter().any(|file| torrentsrc::top_level_entries(file).is_none()) {
        return text(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Torrent file is not valid.");
    }
    let download_dir = match form.get("savepath").map(str::trim).filter(|path| !path.is_empty()) {
        Some(path) => match folder(path) {
            Ok(path) => Some(path),
            Err(why) => return text(StatusCode::BAD_REQUEST, why),
        },
        None => None,
    };
    let label = match form.get("category").map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => match label_for(app, state, name, "") {
            Ok(id) => Some(id),
            Err(refused) => return *refused,
        },
        None => None,
    };
    let start_paused = match (form.flag("stopped"), form.flag("paused")) {
        (None, None) => None,
        (stopped, paused) => Some(stopped == Some(true) || paused == Some(true)),
    };
    let tagged = tags::names(form.get("tags").unwrap_or_default());
    let via = format!("Added by {client} through remote control");
    let choices = |origin| AddChoices {
        name: None,
        download_dir: download_dir.clone(),
        label: label.clone(),
        start_paused,
        origin,
        feed_item: None,
    };

    let mut added = 0;
    for file in &form.files {
        match commands::add_file(state, "remote control".into(), file.clone(), &choices(None)).await {
            Ok(result) if result.already => {}
            Ok(result) => {
                added += 1;
                let hash = result
                    .id
                    .and_then(|id| state.session().get(id.into()))
                    .map(|handle| handle.info_hash().as_string());
                if let Some(hash) = hash {
                    state.remote.tags.lock().add(&[hash], &tagged);
                }
                commands::record_add(app, &result, via.clone());
                let _ = app.emit("greenhouse://added", result);
            }
            Err(error) => {
                let title = format!("A torrent from {client}");
                activity::record(app, "failed", title, Some(told(error)));
            }
        }
    }
    for link in links {
        if !torrentsrc::looks_like_source(&link) {
            continue;
        }
        let hash = hash_of(&link);
        let there = hash.as_deref().is_some_and(|hash| {
            entries(state).iter().any(|entry| entry.hash == hash)
        });
        if there || commands::queue_add(app, link, choices(Some(via.clone()))).is_err() {
            continue;
        }
        added += 1;
        if let Some(hash) = hash {
            state.remote.tags.lock().add(&[hash], &tagged);
        }
    }
    text(StatusCode::OK, if added > 0 { "Ok." } else { "Fails." })
}

/// Removes torrents. Files are deleted only when asked, and then by the
/// engine, which deletes a torrent's own files and nothing beside them.
async fn delete<R: Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    form: &Form,
    client: &str,
) -> Response {
    let with_files = form.flag("deleteFiles") == Some(true);
    for entry in named(state, form) {
        match (&entry.token, entry.id) {
            (Some(token), _) => commands::discard_inner(state, token),
            (None, Some(id)) => {
                let action = if with_files { "delete" } else { "forget" };
                if commands::torrent_action_inner(state, id, action).await.is_err() {
                    continue;
                }
                // There is no undo for a client, so nothing is kept for one.
                state.seeding.lock().forget(&entry.hash);
                state.labels.lock().set(&entry.hash, None);
                let _ = tokio::fs::remove_file(state.paths.source_file(&entry.hash)).await;
            }
            // Out of the list while its files move. It can be removed after.
            (None, None) => continue,
        }
        state.remote.forget(&entry.hash);
        let files = if with_files { "and its files deleted" } else { "its files kept" };
        let detail = format!("By {client} through remote control, {files}");
        activity::record(app, "removed", entry.name, Some(detail));
    }
    done()
}

/// Pauses torrents as if you had. One the queue or a full disk is holding
/// stays stopped, and is no longer started again by either.
async fn pause(state: &AppState, form: &Form) -> Response {
    for entry in named(state, form) {
        let Some(id) = entry.id else {
            continue;
        };
        if entry.stopped {
            state.queue_paused.lock().remove(&entry.hash);
            state.disk_paused.lock().remove(&entry.hash);
        } else {
            let _ = commands::torrent_action_inner(state, id, "pause").await;
        }
    }
    done()
}

async fn resume(state: &AppState, form: &Form) -> Response {
    for entry in named(state, form) {
        if let Some(id) = entry.id.filter(|_| entry.stopped) {
            let _ = commands::torrent_action_inner(state, id, "start").await;
        }
    }
    done()
}

/// Moves torrents to another folder, as "Move to…" does.
async fn set_location<R: Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    form: &Form,
) -> Response {
    let location = match folder(form.get("location").unwrap_or_default()) {
        Ok(location) => location,
        Err(why) => return text(StatusCode::BAD_REQUEST, why),
    };
    let ids: Vec<usize> = named(state, form).iter().filter_map(|entry| entry.id).collect();
    match commands::move_torrents_inner(app, state, ids, location).await {
        Ok(started) if started.moving + started.later + started.already > 0 => done(),
        Ok(started) => match started.refused.first() {
            Some(refused) => text(StatusCode::CONFLICT, told(&refused.reason)),
            None => done(),
        },
        Err(why) => text(StatusCode::CONFLICT, told(why)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(state: &str) -> TorrentRow {
        serde_json::from_value(json!({
            "id": 1,
            "info_hash": "aa",
            "name": "t",
            "state": state,
            "error": null,
            "progress": 0.5,
            "progress_bytes": 5,
            "total_bytes": 10,
            "uploaded_bytes": 0,
            "download_speed": 0,
            "upload_speed": 0,
            "eta_seconds": null,
            "peers_live": 0,
            "peers_connecting": 0,
            "peers_queued": 0,
            "peers_seen": 0,
            "finished": matches!(state, "complete" | "seeding"),
            "output_folder": "",
            "tracker_count": 0,
            "ratio": 0.0,
            "has_metadata": true,
            "private": false,
            "stopped": !matches!(state, "downloading" | "seeding" | "checking"),
            "waiting_for_space": false,
        }))
        .unwrap()
    }

    #[test]
    fn every_state_has_its_name_in_the_api() {
        let named = |row: &TorrentRow| state_name(row, false, false);
        assert_eq!(named(&row("paused")), "pausedDL");
        assert_eq!(named(&TorrentRow { queued: true, ..row("paused") }), "queuedDL");
        assert_eq!(named(&TorrentRow { waiting_for_space: true, ..row("paused") }), "pausedDL");
        assert_eq!(named(&row("complete")), "pausedUP");
        assert_eq!(named(&TorrentRow { queued: true, ..row("complete") }), "queuedUP");
        assert_eq!(named(&row("downloading")), "stalledDL");
        assert_eq!(named(&TorrentRow { download_speed: 1, ..row("downloading") }), "downloading");
        assert_eq!(named(&row("seeding")), "stalledUP");
        assert_eq!(named(&TorrentRow { upload_speed: 1, ..row("seeding") }), "uploading");
        assert_eq!(named(&row("checking")), "checkingDL");
        assert_eq!(named(&TorrentRow { finished: true, ..row("checking") }), "checkingUP");
        assert_eq!(named(&row("error")), "error");
        assert_eq!(state_name(&row("error"), false, true), "missingFiles");
        // Files that are gone only matter to a torrent an error has stopped.
        assert_eq!(state_name(&row("seeding"), false, true), "stalledUP");
        assert_eq!(named(&TorrentRow { has_metadata: false, ..row("paused") }), "metaDL");
        assert_eq!(state_name(&row("complete"), true, false), "moving");
        assert_eq!(named(&row("moving")), "moving");
        assert_eq!(named(&row("something new")), "unknown");
    }

    /// Sonarr imports from the content path, and takes it for wrong when it
    /// is the save path itself.
    #[cfg(unix)]
    #[test]
    fn the_content_is_a_folder_for_several_files_and_the_file_for_one() {
        let file = Path::new("film.mkv");
        assert_eq!(
            places(Path::new("/data/Films/Some.Film"), 3, Some(Path::new("a/b.mkv"))),
            (PathBuf::from("/data/Films"), PathBuf::from("/data/Films/Some.Film"))
        );
        assert_eq!(
            places(Path::new("/data/Films"), 1, Some(file)),
            (PathBuf::from("/data/Films"), PathBuf::from("/data/Films/film.mkv"))
        );
        // In the incomplete folder every torrent has a folder of its own.
        assert_eq!(
            places(Path::new("/tmp/incomplete/film (abcd1234)"), 1, Some(file)),
            (
                PathBuf::from("/tmp/incomplete/film (abcd1234)"),
                PathBuf::from("/tmp/incomplete/film (abcd1234)/film.mkv")
            )
        );
        assert_eq!(
            places(Path::new("/tmp/incomplete/Some.Film (abcd1234)"), 3, Some(file)),
            (
                PathBuf::from("/tmp/incomplete"),
                PathBuf::from("/tmp/incomplete/Some.Film (abcd1234)")
            )
        );
        assert_eq!(places(Path::new("/"), 3, None), (PathBuf::from("/"), PathBuf::from("/")));
        assert_eq!(
            places(Path::new("/data"), 0, None),
            (PathBuf::from("/data"), PathBuf::from("/data"))
        );
    }

    #[cfg(windows)]
    #[test]
    fn the_content_is_a_folder_for_several_files_and_the_file_for_one() {
        let file = Path::new("film.mkv");
        assert_eq!(
            places(Path::new(r"D:\Films\Some.Film"), 3, Some(file)),
            (PathBuf::from(r"D:\Films"), PathBuf::from(r"D:\Films\Some.Film"))
        );
        assert_eq!(
            places(Path::new(r"D:\Films"), 1, Some(file)),
            (PathBuf::from(r"D:\Films"), PathBuf::from(r"D:\Films\film.mkv"))
        );
        assert_eq!(
            places(Path::new(r"\\nas\media\Some.Film"), 2, Some(file)),
            (PathBuf::from(r"\\nas\media"), PathBuf::from(r"\\nas\media\Some.Film"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_from_a_client_has_to_be_a_full_plain_path() {
        assert_eq!(folder("/data/tv").as_deref(), Ok("/data/tv"));
        assert_eq!(folder(" /data//tv/./shows/ ").as_deref(), Ok("/data/tv/shows"));
        assert_eq!(folder("/").as_deref(), Ok("/"));
        for bad in ["", "  ", "data/tv", "./tv", "../tv", "/data/../etc", "/data/tv/..", "~/tv", "/a\0b"]
        {
            assert!(folder(bad).is_err(), "{bad:?}");
        }
        assert!(folder(&format!("/{}", "a".repeat(LONGEST_PATH))).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn a_folder_from_a_client_has_to_be_a_full_plain_path() {
        assert_eq!(folder(r"D:\Films").as_deref(), Ok(r"D:\Films"));
        assert_eq!(folder("D:/Films//New/./").as_deref(), Ok(r"D:\Films\New"));
        assert_eq!(folder(r"\\nas\media\tv").as_deref(), Ok(r"\\nas\media\tv"));
        for bad in ["", "Films", r"\Films", "/data/tv", r"D:Films", r"D:\Films\..\Windows", r"\\.\C:\x", r"\\?\C:\x", "D:\\a\0b"]
        {
            assert!(folder(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn share_limits_say_what_is_in_force() {
        let mut settings = Settings { seed_ratio_limit: 1.5, ..Default::default() };
        assert_eq!(
            share_limits(&settings, None),
            ShareLimits { ratio_limit: -2.0, seeding_time_limit: -2, max_ratio: 1.5, max_seeding_time: -1 }
        );

        let own = Label {
            seed_ratio_limit: Some(0.0),
            seed_time_limit_minutes: Some(90),
            ..Default::default()
        };
        assert_eq!(
            share_limits(&settings, Some(&own)),
            ShareLimits { ratio_limit: -1.0, seeding_time_limit: 90, max_ratio: -1.0, max_seeding_time: 90 }
        );

        settings.seed_ratio_limit = 0.0;
        let none = share_limits(&settings, Some(&Label::default()));
        assert_eq!((none.ratio_limit, none.max_ratio), (-2.0, -1.0));
    }

    /// Clients written in Go refuse a fraction where they expect a count.
    #[test]
    fn counts_are_written_as_whole_numbers() {
        let limits = share_limits(&Settings::default(), None);
        let listing = Listing::bare("aa", "t", "pausedDL", limits);
        let json = serde_json::to_value(listing).unwrap();
        for (key, value) in json.as_object().unwrap() {
            let fraction = matches!(
                key.as_str(),
                "availability" | "progress" | "ratio" | "ratio_limit" | "max_ratio"
            );
            if let Value::Number(number) = value {
                assert_eq!(number.is_f64(), fraction, "{key}");
            }
        }
        assert_eq!(json["tags"], json!(""));
        assert_eq!(json["tracker"], json!(""));
        assert_eq!(json["eta"], json!(NO_ETA));
    }

    #[test]
    fn a_category_name_follows_qbittorrents_rules() {
        for good in ["tv", "TV Shows", "tv/hd", "sonarr.cross-seed"] {
            assert!(category_name_ok(good), "{good}");
        }
        for bad in ["", "/tv", "tv/", "tv//hd", r"tv\hd", "tv\nhd"] {
            assert!(!category_name_ok(bad), "{bad:?}");
        }
        assert!(!category_name_ok(&"x".repeat(LONGEST_CATEGORY + 1)));
    }

    #[test]
    fn calls_qbittorrent_renamed_are_known_by_both_names() {
        assert!(matches!(call("torrents/pause"), Some((true, Call::Pause))));
        assert!(matches!(call("torrents/stop"), Some((true, Call::Pause))));
        assert!(matches!(call("torrents/resume"), Some((true, Call::Resume))));
        assert!(matches!(call("torrents/start"), Some((true, Call::Resume))));
        assert!(matches!(call("torrents/info"), Some((false, Call::Info))));
        assert!(call("sync/maindata").is_none());
        assert!(call("torrents/renameFile").is_none());
        assert!(call("").is_none());
    }
}
