use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use librqbit::{AddTorrent, AddTorrentOptions, AddTorrentResponse, Api, Session};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use tauri::{Emitter, Manager};
use tokio::sync::watch;

use crate::activity::{self, ActivityLog};
use crate::announces::{self, TrackerStatus};
use crate::background;
use crate::engine::{self, SessionSummary, TorrentDetail, TorrentRow};
use crate::feeds::{self, FeedStatus, FeedsState};
use crate::labels;
use crate::proxy;
use crate::relocate;
use crate::remote;
use crate::resume;
use crate::scrape;
use crate::seeding::SeedLedger;
use crate::stream::StreamServer;
use crate::supervisor::{Holds, MoveJournal};
use crate::settings::{self, Paths, Settings};
use crate::speed;
use crate::torrentsrc;
use crate::trackercheck::{self, TrackerHealth};
use crate::trackeredit::{self, EditJournal, TrackerEdit};

pub struct AppState {
    pub engine: Arc<engine::EngineSlot>,
    /// Held while the engine is being restarted.
    pub restarting: tokio::sync::Mutex<()>,
    pub settings: RwLock<Settings>,
    /// Which pair of speed limits is in force. Locked after `settings`.
    pub speed: Mutex<speed::Switch>,
    pub paths: Paths,
    pub staged: Mutex<HashMap<String, Staged>>,
    /// Metadata lookups in flight, by staged token. Locked after `staged`.
    pub resolving: Mutex<HashMap<String, Resolving>>,
    pub seeding: Mutex<SeedLedger>,
    /// Which label each torrent carries. Locked after `settings`.
    pub labels: Mutex<labels::Assigned>,
    pub feeds: Mutex<FeedsState>,
    /// Torrents the queue paused, so ones you paused yourself are left alone.
    pub queue_paused: Mutex<Holds>,
    /// Downloads paused because their disk was nearly full.
    pub disk_paused: Mutex<Holds>,
    /// Held while every torrent is being paused, so the queue does not start
    /// one of them in the middle of it.
    pub queue_gate: tokio::sync::Mutex<()>,
    pub pending_moves: Mutex<settings::PendingMoves>,
    /// Finished torrents that are out of the session while their files are
    /// moved, by info hash, as they were last seen.
    pub moving: Mutex<HashMap<String, TorrentRow>>,
    /// The same moves as kept on disk, so quitting does not lose them.
    pub unfinished_moves: Mutex<MoveJournal>,
    /// Held by the move that is using the disk, so they go one at a time.
    pub move_gate: tokio::sync::Mutex<()>,
    /// Torrents that are out of the session while their trackers change, as
    /// kept on disk, so quitting does not lose them.
    pub tracker_edits: Mutex<EditJournal>,
    /// Held while trackers are rewritten across torrents, one batch at a time.
    pub editing_trackers: tokio::sync::Mutex<()>,
    pub activity: Mutex<ActivityLog>,
    /// Serves files to a media player while they download.
    pub stream: Option<StreamServer>,
    pub startup_warnings: Vec<String>,
    /// Why the saved settings were not used, when they could not be read.
    pub settings_problem: Option<String>,
    /// What this launch was asked to open, until the window collects it.
    pub launch_arguments: Mutex<Vec<String>>,
    /// The remote control listener, its logins and what it keeps.
    pub remote: remote::Remote,
}

impl AppState {
    pub fn session(&self) -> Arc<Session> {
        self.engine.get().session.clone()
    }

    pub fn http(&self) -> reqwest::Client {
        self.engine.get().http.clone()
    }

    pub fn api(&self) -> Api {
        self.engine.get().api.clone()
    }
}

pub struct Resolving {
    task: tauri::async_runtime::JoinHandle<()>,
    done: watch::Receiver<Option<Result<(), String>>>,
}

/// An add that was confirmed before the metadata arrived.
#[derive(Clone)]
pub struct Queued {
    pub request: CommitRequest,
    pub since: SystemTime,
    /// What asked for this add, when it was not you in the add sheet.
    pub origin: Option<String>,
    /// The feed and item this add came from.
    pub feed_item: Option<(String, String)>,
}

/// A queued add as it is kept on disk between runs.
#[derive(Serialize, Deserialize)]
struct QueuedRecord {
    source: String,
    name: Option<String>,
    info_hash: Option<String>,
    trackers: Vec<String>,
    request: CommitRequest,
    /// Seconds since 1970.
    queued_at: u64,
    #[serde(default)]
    origin: Option<String>,
    #[serde(default)]
    feed_item: Option<(String, String)>,
}

#[derive(Clone)]
pub struct Staged {
    pub kind: String,
    pub source: String,
    pub bytes: Option<Bytes>,
    pub info_hash: Option<String>,
    pub name: Option<String>,
    pub total_bytes: u64,
    pub trackers: Vec<String>,
    pub files: Vec<StagedFile>,
    pub skipped: Vec<usize>,
    pub resolved: bool,
    /// The metainfo's private flag: only its own trackers may announce it.
    pub private: bool,
    pub queued: Option<Queued>,
}

#[derive(Clone, Serialize)]
pub struct StagedFile {
    pub index: usize,
    pub name: String,
    pub components: Vec<String>,
    pub length: u64,
}

#[derive(Serialize)]
pub struct StagedInfo {
    pub token: String,
    pub kind: String,
    pub source: String,
    pub info_hash: Option<String>,
    pub name: Option<String>,
    pub total_bytes: u64,
    pub trackers: Vec<String>,
    pub files: Vec<StagedFile>,
    /// File indices left unticked because of their extension.
    pub skipped: Vec<usize>,
    pub resolved: bool,
    pub needs_resolve: bool,
    pub private: bool,
}

impl StagedInfo {
    fn from(token: String, s: &Staged) -> Self {
        Self {
            token,
            kind: s.kind.clone(),
            source: s.source.clone(),
            info_hash: s.info_hash.clone(),
            name: s.name.clone(),
            total_bytes: s.total_bytes,
            trackers: s.trackers.clone(),
            files: s.files.clone(),
            skipped: s.skipped.clone(),
            resolved: s.resolved,
            needs_resolve: !s.resolved,
            private: s.private,
        }
    }
}

type CmdResult<T> = Result<T, String>;

/// An error as text to show, without a proxy login the engine may quote.
fn err<E: std::fmt::Display>(e: E) -> String {
    proxy::scrub(&e.to_string())
}

#[derive(Serialize)]
pub struct Bootstrap {
    pub settings: Settings,
    pub version: String,
    pub default_download_dir: String,
    pub home_dir: String,
    /// The operating system, as Rust names it: "linux", "windows" or "macos".
    pub platform: &'static str,
    pub bound_interface: Option<String>,
    /// What the running engine does about the proxy.
    pub proxy: proxy::InUse,
    /// Whether this system can turn off everything that goes around a proxy.
    pub proxy_only_supported: bool,
    /// Which pair of speed limits is in force.
    pub limits: speed::Status,
    /// Whether remote control is listening, and where.
    pub remote: remote::Status,
    pub warnings: Vec<String>,
    /// Why the saved settings were not used, when they could not be read.
    pub settings_problem: Option<String>,
    /// Whether Greenhouse updates itself, rather than a store updating it.
    pub self_updates: bool,
    pub settings_file: String,
    /// The folder holding the session and each torrent's own file.
    pub data_dir: String,
}

#[tauri::command]
pub fn bootstrap(state: tauri::State<'_, AppState>) -> Bootstrap {
    Bootstrap {
        settings: state.settings.read().clone(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        default_download_dir: settings::default_download_dir(),
        home_dir: dirs::home_dir()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        platform: std::env::consts::OS,
        bound_interface: state.engine.get().bound_interface.clone(),
        proxy: proxy::InUse::of(state.engine.get().proxy.as_ref()),
        proxy_only_supported: proxy::ONLY_SUPPORTED,
        limits: state.speed.lock().status(),
        remote: state.remote.status(&state.settings.read().remote),
        warnings: state.startup_warnings.clone(),
        settings_problem: state.settings_problem.clone(),
        self_updates: crate::flatpak::app_id().is_none(),
        settings_file: state.paths.settings_file().to_string_lossy().into_owned(),
        data_dir: state.paths.data_dir.to_string_lossy().into_owned(),
    }
}

/// The magnet links and .torrent paths Greenhouse was launched with. The
/// window asks once it is ready for them, and they are handed over once.
#[tauri::command]
pub fn take_launch_arguments(state: tauri::State<'_, AppState>) -> Vec<String> {
    std::mem::take(&mut state.launch_arguments.lock())
}

/// Bytes free on the volume a folder is on, or will be on once it exists.
#[tauri::command]
pub async fn free_space(path: String) -> Option<u64> {
    // A folder on a dead network mount can take a long time to answer.
    tokio::task::spawn_blocking(move || settings::free_space(Path::new(path.trim())))
        .await
        .ok()
        .flatten()
}

#[tauri::command]
pub fn list_interfaces() -> Vec<engine::NetInterface> {
    engine::list_interfaces()
}

#[tauri::command]
pub fn quit(app: tauri::AppHandle) {
    app.exit(0);
}

/// Checks settings before they are saved and puts their labels in order.
fn tidy_settings(next: &mut Settings) -> CmdResult<()> {
    next.proxy.tidy()?;
    next.remote.tidy()?;
    next.speed_schedule.tidy();
    feeds::validate(&next.feeds)?;
    labels::tidy(&mut next.labels)?;
    for feed in &mut next.feeds {
        if !next.labels.iter().any(|label| label.id == feed.label) {
            feed.label.clear();
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn save_settings(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    mut next: Settings,
) -> CmdResult<Settings> {
    tidy_settings(&mut next)?;
    let wanted = next.start_on_login;
    if wanted != state.settings.read().start_on_login {
        // In a Flatpak this waits for the desktop to answer.
        tokio::task::spawn_blocking(move || background::sync_autostart(wanted))
            .await
            .map_err(err)?
            .map_err(|e| format!("could not change the login entry: {e}"))?;
    }
    let tray = (app.clone(), next.close_to_background);
    let _ = app.run_on_main_thread(move || background::sync_tray(&tray.0, tray.1));
    let saved = store_settings(&state, next)?;
    remote::apply(&app).await;
    Ok(saved)
}

/// Saves settings and puts them to use, apart from the tray and the login
/// entry, which need the app. A label that is gone is taken off its torrents.
pub fn store_settings(state: &AppState, mut next: Settings) -> CmdResult<Settings> {
    tidy_settings(&mut next)?;
    if next.remote.enabled && !state.remote.has_password() {
        return Err("Remote control needs a password before it can be turned on.".into());
    }
    settings::save(&state.paths.settings_file(), &next).map_err(err)?;
    {
        // Both are held so a check in flight cannot record the old address.
        let mut kept = state.feeds.lock();
        let mut current = state.settings.write();
        kept.start_over(&current.feeds, &next.feeds, &state.paths.feeds_file());
        state.labels.lock().keep_only(&next.labels);
        // A schedule that was changed decides at once.
        if next.speed_schedule != current.speed_schedule {
            state.speed.lock().release();
        }
        *current = next.clone();
    }
    speed::apply(state);
    Ok(next)
}

/// Whether remote control is listening, and where.
#[tauri::command]
pub fn remote_status(state: tauri::State<'_, AppState>) -> remote::Status {
    state.remote.status(&state.settings.read().remote)
}

/// Sets the remote control password, which is kept only as a hash. Whoever
/// was logged in with the old one is logged out.
#[tauri::command]
pub async fn set_remote_password(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    password: String,
) -> CmdResult<remote::Status> {
    // Hashing is slow on purpose, so it is kept off the threads that answer.
    let hashing = app.clone();
    tokio::task::spawn_blocking(move || {
        hashing.state::<AppState>().remote.set_password(&password)
    })
    .await
    .map_err(err)??;
    remote::apply(&app).await;
    Ok(state.remote.status(&state.settings.read().remote))
}

/// Which pair of speed limits is in force, and when that next changes.
#[tauri::command]
pub fn speed_limits(state: tauri::State<'_, AppState>) -> speed::Status {
    state.speed.lock().status()
}

/// Switches the slow limits on or off by hand.
#[tauri::command]
pub fn set_slow_limits(state: tauri::State<'_, AppState>, slow: bool) -> speed::Status {
    speed::set_by_hand(&state, slow)
}

/// Gives torrents a label, or with no label takes theirs away. Their files
/// stay where they are.
#[tauri::command(async)]
pub fn set_label(
    state: tauri::State<'_, AppState>,
    info_hashes: Vec<String>,
    label: Option<String>,
) -> CmdResult<usize> {
    labels::assign(&state, &info_hashes, label.as_deref())
}

#[tauri::command(async)]
pub fn list_torrents(state: tauri::State<'_, AppState>) -> Vec<TorrentRow> {
    rows_with_totals(&state)
}

/// The torrent list, with upload figures that carry across restarts.
pub fn rows_with_totals(state: &AppState) -> Vec<TorrentRow> {
    let mut rows = engine::rows_of(&state.engine.get());
    let away: Vec<TorrentRow> = state
        .moving
        .lock()
        .values()
        .filter(|moving| rows.iter().all(|row| row.info_hash != moving.info_hash))
        .cloned()
        .collect();
    rows.extend(away);
    state.seeding.lock().overlay(&mut rows);
    {
        let assigned = state.labels.lock();
        for row in &mut rows {
            row.label = assigned.get(&row.info_hash).cloned();
        }
    }
    let short_of_space = state.disk_paused.lock();
    let waiting_its_turn = state.queue_paused.lock();
    for row in &mut rows {
        row.waiting_for_space = row.state == "paused" && short_of_space.contains(&row.info_hash);
        row.queued = !row.waiting_for_space
            && matches!(row.state.as_str(), "paused" | "complete")
            && waiting_its_turn.contains(&row.info_hash);
    }
    rows
}

#[tauri::command]
pub fn session_stats(state: tauri::State<'_, AppState>) -> SessionSummary {
    engine::session_summary(&state.session())
}

#[tauri::command(async)]
pub fn torrent_detail(state: tauri::State<'_, AppState>, id: usize) -> CmdResult<TorrentDetail> {
    let running = state.engine.get();
    engine::torrent_detail(&running.api, &state.paths, id, running.proxy_only()).map_err(err)
}

#[tauri::command(async)]
pub fn torrent_pieces(
    state: tauri::State<'_, AppState>,
    id: usize,
) -> CmdResult<engine::TorrentPieces> {
    engine::torrent_pieces(&state.api(), id).map_err(err)
}

#[tauri::command]
pub async fn torrent_action(
    state: tauri::State<'_, AppState>,
    id: usize,
    action: String,
) -> CmdResult<()> {
    torrent_action_inner(&state, id, &action).await
}

/// Pauses, starts, forgets or deletes a torrent. Deleting removes its own
/// files and everything kept for it.
pub async fn torrent_action_inner(state: &AppState, id: usize, action: &str) -> CmdResult<()> {
    let info_hash = state
        .session()
        .get(id.into())
        .map(|handle| handle.info_hash().as_string());
    match action {
        "pause" => state.api().api_torrent_action_pause(id.into()).await.map(|_| ()),
        "start" => state.api().api_torrent_action_start(id.into()).await.map(|_| ()),
        "forget" => state.api().api_torrent_action_forget(id.into()).await.map(|_| ()),
        "delete" => state.api().api_torrent_action_delete(id.into()).await.map(|_| ()),
        other => return Err(format!("unknown action: {other}")),
    }
    .map_err(err)?;
    let Some(info_hash) = info_hash else {
        return Ok(());
    };
    match action {
        "pause" => {
            state.queue_paused.lock().remove(&info_hash);
            state.disk_paused.lock().remove(&info_hash);
        }
        // Nothing kept for a torrent outlives it once it is gone for good.
        "forget" | "delete" => {
            announces::forget(&info_hash);
            state.pending_moves.lock().remove(&info_hash);
            state.queue_paused.lock().remove(&info_hash);
            state.disk_paused.lock().remove(&info_hash);
            if action == "delete" {
                state.seeding.lock().forget(&info_hash);
                state.labels.lock().set(&info_hash, None);
                state.remote.forget(&info_hash);
                let _ = tokio::fs::remove_file(state.paths.source_file(&info_hash)).await;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Pauses every running torrent, as if you had paused each one yourself.
pub async fn pause_all_inner(state: &AppState) -> usize {
    let _queue = state.queue_gate.lock().await;
    let rows = engine::collect_rows(&state.session());
    let mut paused = 0;
    // Pausing one that is already held would break off its file check.
    for row in rows.iter().filter(|r| !r.stopped) {
        if state.api().api_torrent_action_pause(row.id.into()).await.is_ok() {
            paused += 1;
        }
    }
    state.queue_paused.lock().clear();
    state.disk_paused.lock().clear();
    paused
}

/// Starts every torrent that is not running, including ones stopped by an
/// error. The queue takes over again from there.
pub async fn resume_all_inner(state: &AppState) -> usize {
    let rows = engine::collect_rows(&state.session());
    let mut started = 0;
    for row in rows.iter().filter(|r| r.stopped) {
        if state.api().api_torrent_action_start(row.id.into()).await.is_ok() {
            started += 1;
        }
    }
    started
}

#[tauri::command]
pub async fn pause_all(state: tauri::State<'_, AppState>) -> CmdResult<usize> {
    Ok(pause_all_inner(&state).await)
}

#[tauri::command]
pub async fn resume_all(state: tauri::State<'_, AppState>) -> CmdResult<usize> {
    Ok(resume_all_inner(&state).await)
}

#[tauri::command]
pub async fn set_file_selection(
    state: tauri::State<'_, AppState>,
    id: usize,
    indices: Vec<usize>,
) -> CmdResult<()> {
    // The engine counts a torrent with nothing selected as finished.
    if indices.is_empty() {
        return Err("At least one file has to stay included.".into());
    }
    let set: HashSet<usize> = indices.into_iter().collect();
    state
        .api()
        .api_torrent_action_update_only_files(id.into(), &set)
        .await
        .map(|_| ())
        .map_err(err)
}

#[derive(Serialize)]
pub struct BlocklistStatus {
    /// Whether this run of the engine loaded the list.
    pub active: bool,
    /// When the downloaded copy was last refreshed, in seconds since 1970.
    pub updated_at: Option<u64>,
    /// When the copy the engine is using was downloaded. Older than
    /// `updated_at` means a newer copy waits for the engine to restart.
    pub loaded_at: Option<u64>,
    pub bytes: u64,
}

fn blocklist_status_of(state: &AppState) -> BlocklistStatus {
    let file = state.paths.blocklist_file();
    let running = state.engine.get();
    BlocklistStatus {
        active: running.blocklist_active,
        updated_at: settings::modified_secs(&file),
        loaded_at: running.blocklist_loaded,
        bytes: std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0),
    }
}

#[tauri::command]
pub fn blocklist_status(state: tauri::State<'_, AppState>) -> BlocklistStatus {
    blocklist_status_of(&state)
}

/// The most a blocklist may weigh.
const BLOCKLIST_LIMIT: usize = 512 * 1024 * 1024;

/// The most a tracker list or a feed may weigh.
pub const TEXT_LIMIT: usize = 16 * 1024 * 1024;

/// Reads a response, giving up once it is larger than `limit`, so a wrong
/// address cannot fill the memory.
pub async fn body_up_to(mut response: reqwest::Response, limit: usize) -> CmdResult<Vec<u8>> {
    let too_big = || "that address sent far more than was expected".to_string();
    if response.content_length().is_some_and(|len| len > limit as u64) {
        return Err(too_big());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(err)? {
        if body.len() + chunk.len() > limit {
            return Err(too_big());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Fetches the blocklist named in the settings into the copy the engine reads
/// when it starts. With no URL set, the copy is removed.
pub async fn download_blocklist(state: &AppState) -> CmdResult<()> {
    let url = state.settings.read().blocklist_url.trim().to_string();
    let file = state.paths.blocklist_file();
    if url.is_empty() {
        let _ = tokio::fs::remove_file(file).await;
        return Ok(());
    }
    let response = state
        .http()
        .get(&url)
        .timeout(std::time::Duration::from_secs(180))
        .send()
        .await
        .map_err(err)?;
    if !response.status().is_success() {
        return Err(format!("the server replied {}", response.status()));
    }
    let body = body_up_to(response, BLOCKLIST_LIMIT).await?;
    if body.is_empty() {
        return Err("that address returned an empty list".into());
    }
    let partial = file.with_extension("part");
    tokio::fs::write(&partial, &body).await.map_err(err)?;
    tokio::fs::rename(&partial, &file).await.map_err(err)
}

#[tauri::command]
pub async fn refresh_blocklist(state: tauri::State<'_, AppState>) -> CmdResult<BlocklistStatus> {
    download_blocklist(&state).await?;
    Ok(blocklist_status_of(&state))
}

// ---------------------------------------------------------------- engine

#[derive(Serialize)]
pub struct EngineInfo {
    pub bound_interface: Option<String>,
    /// What the engine now does about the proxy.
    pub proxy: proxy::InUse,
    pub blocklist_active: bool,
    pub warnings: Vec<String>,
}

/// Stops the engine and starts it again with the current settings, so network
/// settings apply without relaunching. Torrents keep their state.
#[tauri::command]
pub async fn restart_engine<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    state: tauri::State<'_, AppState>,
) -> CmdResult<EngineInfo> {
    let paths = state.paths.clone();
    let slow = state.speed.lock().status().slow;
    restart_engine_with(&app, &state, |settings| {
        let paths = paths.clone();
        let limits = speed::in_force(&settings, slow);
        async move { engine::build_session(&paths, &settings, limits).await }
    })
    .await
}

pub async fn restart_engine_with<R, F, Fut>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    build: F,
) -> CmdResult<EngineInfo>
where
    R: tauri::Runtime,
    F: Fn(Settings) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<engine::Engine>>,
{
    let _guard = state
        .restarting
        .try_lock()
        .map_err(|_| "the engine is already restarting")?;

    // Lookups belong to the engine that is about to go away.
    for (_, lookup) in state.resolving.lock().drain() {
        lookup.task.abort();
    }
    let old = state.engine.get();
    old.session.stop().await;

    let wanted = state.settings.read().clone();
    let (engine, applied, mut warnings) = match build_with_retries(&build, &wanted).await {
        Ok(engine) => (engine, wanted, Vec::new()),
        // Whatever was changed cannot be started, so go back to what worked.
        Err(e) => {
            let engine = build_with_retries(&build, &old.applied).await.map_err(|again| {
                format!("The engine could not be restarted. Relaunch Greenhouse. ({again:#})")
            })?;
            let warning = format!("Those settings could not be applied, so the previous ones are still in use: {e:#}");
            (engine, old.applied.clone(), vec![warning])
        }
    };
    drop(old);

    let mut engine = engine;
    warnings.append(&mut engine.warnings);
    state.engine.set(engine::Running::new(engine, applied));
    speed::apply(state);

    let waiting: Vec<String> = {
        let staged = state.staged.lock();
        staged
            .iter()
            .filter(|(_, s)| s.queued.is_some())
            .map(|(token, _)| token.clone())
            .collect()
    };
    {
        let _staged = state.staged.lock();
        for token in &waiting {
            ensure_resolving(app, state, token);
        }
    }

    let running = state.engine.get();
    Ok(EngineInfo {
        bound_interface: running.bound_interface.clone(),
        proxy: proxy::InUse::of(running.proxy.as_ref()),
        blocklist_active: running.blocklist_active,
        warnings,
    })
}

/// Starts the engine at launch, with the settings it ended up using. A fixed
/// port that cannot be opened gives way to any free one, so a taken port does
/// not keep Greenhouse from starting.
pub async fn start_engine_with<F, Fut>(
    wanted: &Settings,
    build: F,
) -> anyhow::Result<(engine::Engine, Settings)>
where
    F: Fn(Settings) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<engine::Engine>>,
{
    let failed = match build(wanted.clone()).await {
        Ok(engine) => return Ok((engine, wanted.clone())),
        Err(e) => e,
    };
    if wanted.listen_port == 0 {
        return Err(failed);
    }
    let any_port = Settings {
        listen_port: 0,
        ..wanted.clone()
    };
    let Ok(mut engine) = build(any_port.clone()).await else {
        return Err(failed);
    };
    engine.warnings.push(format!(
        "Port {} could not be opened, so another one is in use for now: {failed:#}",
        wanted.listen_port
    ));
    Ok((engine, any_port))
}

/// The old engine's ports can take a moment to come free.
async fn build_with_retries<F, Fut>(build: &F, settings: &Settings) -> anyhow::Result<engine::Engine>
where
    F: Fn(Settings) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<engine::Engine>>,
{
    let mut last = None;
    for attempt in 0..5 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(700)).await;
        }
        match build(settings.clone()).await {
            Ok(engine) => return Ok(engine),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("the engine did not start")))
}

// ----------------------------------------------------------------- feeds

#[tauri::command]
pub fn feeds_status(state: tauri::State<'_, AppState>) -> HashMap<String, FeedStatus> {
    state.feeds.lock().statuses()
}

fn feed_by_id(state: &AppState, id: &str) -> CmdResult<feeds::Feed> {
    let settings = state.settings.read();
    let feed = settings.feeds.iter().find(|f| f.id == id);
    feed.cloned().ok_or_else(|| "that feed no longer exists".to_string())
}

#[tauri::command]
pub async fn check_feed<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    state: tauri::State<'_, AppState>,
    id: String,
) -> CmdResult<FeedStatus> {
    let feed = feed_by_id(&state, &id)?;
    if feed.url.trim().is_empty() {
        return Err("give the feed an address first".into());
    }
    Ok(feeds::check(&app, &feed).await)
}

#[tauri::command]
pub fn add_feed_item<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    state: tauri::State<'_, AppState>,
    feed_id: String,
    guid: String,
) -> CmdResult<()> {
    let feed = feed_by_id(&state, &feed_id)?;
    feeds::add_item(&app, &feed, &guid)
}

// --------------------------------------------------------------- playing

const PLAYERS: &[&str] = &["mpv", "vlc", "celluloid", "haruna", "smplayer", "totem"];

fn on_path(program: &str) -> bool {
    let mut names = vec![program.to_string()];
    if cfg!(windows) {
        names.push(format!("{program}.exe"));
    }
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|dir| names.iter().any(|n| dir.join(n).is_file()))
    })
}

/// How to start a well-known player: by name when it is on PATH, otherwise
/// from its usual install folder on Windows.
fn locate_player(program: &str) -> Option<String> {
    if on_path(program) {
        return Some(program.to_string());
    }
    #[cfg(windows)]
    if program == "vlc" {
        for root in ["ProgramFiles", "ProgramFiles(x86)"] {
            let Some(root) = std::env::var_os(root) else {
                continue;
            };
            let exe = PathBuf::from(root).join(r"VideoLAN\VLC\vlc.exe");
            if exe.is_file() {
                return Some(exe.to_string_lossy().into_owned());
            }
        }
    }
    None
}

/// The player to run, as a program and its leading arguments: the one named
/// in the settings, otherwise the first well-known player that is installed.
fn player_command(
    configured: &str,
    locate: impl Fn(&str) -> Option<String>,
) -> Option<Vec<String>> {
    let configured = configured.trim();
    if !configured.is_empty() {
        // A full path to a player can have spaces in it.
        if std::path::Path::new(configured).is_file() {
            return Some(vec![configured.to_string()]);
        }
        return Some(configured.split_whitespace().map(String::from).collect());
    }
    PLAYERS.iter().find_map(|p| locate(p)).map(|p| vec![p])
}

#[derive(Serialize)]
pub struct PlayResult {
    pub player: String,
    /// True when the file is still downloading and is being streamed.
    pub streaming: bool,
}

/// Opens a file in a media player. A finished file is opened from disk; an
/// unfinished one is streamed, which makes the engine fetch what is being
/// watched first.
#[tauri::command]
pub async fn play_file(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    id: usize,
    file_index: usize,
) -> CmdResult<PlayResult> {
    use tauri_plugin_opener::OpenerExt;

    let handle = state
        .session()
        .get(id.into())
        .ok_or("that torrent is no longer in the session")?;
    let details = state.api().api_torrent_details(id.into()).map_err(err)?;
    let files = details.files.unwrap_or_default();
    let file = files.get(file_index).ok_or("that file is not in the torrent")?;

    let finished = handle
        .stats()
        .file_progress
        .get(file_index)
        .is_some_and(|done| *done >= file.length);

    let target = if finished {
        let mut path = PathBuf::from(&details.output_folder);
        path.extend(&file.components);
        path.to_string_lossy().into_owned()
    } else {
        if !file.included {
            let wanted: HashSet<usize> = files
                .iter()
                .enumerate()
                .filter(|(index, f)| f.included || *index == file_index)
                .map(|(index, _)| index)
                .collect();
            state
                .api()
                .api_torrent_action_update_only_files(id.into(), &wanted)
                .await
                .map_err(err)?;
        }
        if handle.is_paused() {
            state.api().api_torrent_action_start(id.into()).await.map_err(err)?;
        }
        let server = state.stream.as_ref().ok_or("streaming could not be started")?;
        server.url(&handle.info_hash().as_string(), file_index, &file.name)
    };

    let configured = state.settings.read().player_command.clone();
    let player = match player_command(&configured, locate_player) {
        Some(command) => {
            let mut launch = std::process::Command::new(&command[0]);
            launch
                .args(&command[1..])
                .arg(&target)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            #[cfg(unix)]
            crate::fdlimit::restore(&mut launch);
            let mut child = launch
                .spawn()
                .map_err(|e| format!("could not start {}: {e}", command[0]))?;
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            command[0].clone()
        }
        None if finished => {
            app.opener().open_path(&target, None::<&str>).map_err(err)?;
            "your default player".to_string()
        }
        None => {
            app.opener().open_url(&target, None::<&str>).map_err(err)?;
            "your browser".to_string()
        }
    };
    Ok(PlayResult {
        player,
        streaming: !finished,
    })
}

/// Opens the folder a torrent's files live in with the system file manager.
/// Before anything has been written that folder may not exist yet, so the
/// closest folder that does is opened instead.
#[tauri::command]
pub async fn open_folder(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    id: usize,
) -> CmdResult<()> {
    use tauri_plugin_opener::OpenerExt;

    let handle = state
        .session()
        .get(id.into())
        .ok_or("that torrent is no longer in the session")?;
    let folder = nearest_existing_folder(handle.output_folder())
        .ok_or("that folder does not exist")?;
    app.opener()
        .open_path(folder.to_string_lossy(), None::<&str>)
        .map_err(err)
}

/// The path itself if it is a folder, else the first ancestor that is.
fn nearest_existing_folder(path: &Path) -> Option<PathBuf> {
    path.ancestors().find(|p| p.is_dir()).map(Path::to_path_buf)
}

// ---------------------------------------------------------------- adding

#[derive(Deserialize)]
pub struct StageRequest {
    pub kind: String,
    pub value: String,
}

#[tauri::command]
pub async fn stage_source(
    state: tauri::State<'_, AppState>,
    request: StageRequest,
) -> CmdResult<StagedInfo> {
    let mut staged = match request.kind.as_str() {
        "file" => {
            let bytes = tokio::fs::read(&request.value).await.map_err(err)?;
            Staged {
                kind: "file".into(),
                source: request.value.clone(),
                bytes: Some(Bytes::from(bytes)),
                info_hash: None,
                name: PathBuf::from(&request.value)
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned()),
                total_bytes: 0,
                trackers: Vec::new(),
                files: Vec::new(),
                skipped: Vec::new(),
                resolved: false,
                private: false,
                queued: None,
            }
        }
        _ => staged_from_text(&request.value)?,
    };

    // A .torrent file carries its own metadata, so the file list is available
    // immediately without touching the network.
    if staged.bytes.is_some() {
        if let Ok(resolved) = resolve(&state.session(), &staged, &[]).await {
            staged = resolved;
        }
    }
    staged.skipped = skipped_indices(&staged.files, &state.settings.read());

    let token = uuid::Uuid::new_v4().to_string();
    state.staged.lock().insert(token.clone(), staged.clone());
    Ok(StagedInfo::from(token, &staged))
}

/// A magnet link, torrent URL or info hash, staged with what it says about itself.
fn staged_from_text(value: &str) -> CmdResult<Staged> {
    let value = value.trim().to_string();
    if !torrentsrc::looks_like_source(&value) {
        return Err("That does not look like a magnet link, torrent URL or info hash.".into());
    }
    let parsed = torrentsrc::parse_magnet(&value);
    Ok(Staged {
        kind: if value.starts_with("magnet:") {
            "magnet".into()
        } else {
            "url".into()
        },
        source: value,
        bytes: None,
        info_hash: parsed.info_hash,
        name: parsed.name,
        total_bytes: parsed.size.unwrap_or(0),
        trackers: parsed.trackers,
        files: Vec::new(),
        skipped: Vec::new(),
        resolved: false,
        private: false,
        queued: None,
    })
}

/// What an add that skips the sheet may still choose. Whatever is left out
/// follows the saved defaults.
#[derive(Default)]
pub struct AddChoices {
    /// The name to show until the torrent gives its own.
    pub name: Option<String>,
    /// No folder means the label's, or the usual one.
    pub download_dir: Option<String>,
    /// The id of a label, empty for none. Left out, its trackers decide.
    pub label: Option<String>,
    pub start_paused: Option<bool>,
    /// What asked for the add, for the activity log.
    pub origin: Option<String>,
    pub feed_item: Option<(String, String)>,
}

/// Queues a magnet link or torrent URL with the saved defaults. It is added
/// in the background once its metadata arrives. No folder means the label's,
/// or the usual one.
pub fn queue_with_defaults<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    source: String,
    name: Option<String>,
    download_dir: Option<String>,
    label: Option<String>,
    origin: Option<String>,
    feed_item: Option<(String, String)>,
) -> CmdResult<()> {
    let choices =
        AddChoices { name, download_dir, label, start_paused: None, origin, feed_item };
    queue_add(app, source, choices)
}

/// Queues a magnet link or torrent URL to be added in the background once
/// its metadata arrives.
pub fn queue_add<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    source: String,
    choices: AddChoices,
) -> CmdResult<()> {
    let state = app.state::<AppState>();
    let mut entry = staged_from_text(&source)?;
    entry.name = entry.name.or(choices.name);

    let token = uuid::Uuid::new_v4().to_string();
    let request = {
        let settings = state.settings.read();
        CommitRequest {
            token: token.clone(),
            download_dir: choices.download_dir.unwrap_or_default(),
            start_paused: choices.start_paused.unwrap_or(settings.start_paused),
            use_auto_packs: settings.auto_apply_trackers,
            pack_ids: Vec::new(),
            extra_trackers: Vec::new(),
            selected_files: None,
            label: choices.label,
        }
    };
    entry.queued = Some(Queued {
        request,
        since: SystemTime::now(),
        origin: choices.origin,
        feed_item: choices.feed_item,
    });
    {
        let mut staged = state.staged.lock();
        staged.insert(token.clone(), entry);
        ensure_resolving(app, &state, &token);
    }
    save_queue(&state);
    Ok(())
}

/// Files whose extension the user has chosen not to download by default.
fn skipped_indices(files: &[StagedFile], settings: &Settings) -> Vec<usize> {
    files
        .iter()
        .filter(|f| settings.is_skipped(&f.name))
        .map(|f| f.index)
        .collect()
}

async fn resolve(
    session: &Arc<Session>,
    staged: &Staged,
    extra_trackers: &[String],
) -> anyhow::Result<Staged> {
    let add = match &staged.bytes {
        Some(bytes) => AddTorrent::from_bytes(bytes.clone()),
        // The engine takes a magnet's trackers from the link and nowhere else.
        None => AddTorrent::from_url(torrentsrc::magnet_with_trackers(
            &staged.source,
            extra_trackers,
        )),
    };
    let trackers = torrentsrc::merge_trackers(&[&staged.trackers, extra_trackers]);
    let opts = AddTorrentOptions {
        list_only: true,
        trackers: if trackers.is_empty() {
            None
        } else {
            Some(trackers)
        },
        ..Default::default()
    };
    let response = session.add_torrent(add, Some(opts)).await?;
    let listed = match response {
        AddTorrentResponse::ListOnly(l) => l,
        _ => anyhow::bail!("unexpected engine response while inspecting the torrent"),
    };

    let files: Vec<StagedFile> = listed
        .info
        .iter_file_details()
        .enumerate()
        .map(|(index, d)| StagedFile {
            index,
            name: d.filename.to_string(),
            components: d.filename.to_vec(),
            length: d.len,
        })
        .collect();

    let bytes = own_file(staged, listed.torrent_bytes);

    let mut out = staged.clone();
    out.total_bytes = files.iter().map(|f| f.length).sum();
    out.name = listed
        .info
        .name()
        .map(|n| n.into_owned())
        .or_else(|| staged.name.clone());
    out.info_hash = Some(listed.info_hash.as_string());
    out.files = files;
    out.trackers = torrentsrc::merge_trackers(&[&staged.trackers, &torrentsrc::announced(&bytes)]);
    out.bytes = Some(bytes);
    out.resolved = true;
    out.private = listed.info.info().private;
    Ok(out)
}

/// The torrent file a lookup came back with, announcing to the source's own
/// trackers. The engine writes every tracker a link was looked up with into
/// it, and the ones added for the lookup are not the torrent's.
fn own_file(staged: &Staged, found: Bytes) -> Bytes {
    if staged.bytes.is_some() || !torrentsrc::is_magnet(&staged.source) {
        return found;
    }
    let own = torrentsrc::merge_trackers(&[&staged.trackers]);
    match torrentsrc::with_trackers(&found, &own) {
        Some(rewritten) => Bytes::from(rewritten),
        None => found,
    }
}

/// Starts the metadata lookup for a staged source unless one is already
/// running. Call with `staged` locked so a finishing lookup cannot be missed.
fn ensure_resolving<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    token: &str,
) -> watch::Receiver<Option<Result<(), String>>> {
    let mut resolving = state.resolving.lock();
    if let Some(lookup) = resolving.get(token) {
        return lookup.done.clone();
    }
    let (tx, done) = watch::channel(None);
    let task = tauri::async_runtime::spawn({
        let app = app.clone();
        let token = token.to_string();
        async move {
            let state = app.state::<AppState>();
            let outcome = lookup(&state, &token).await;
            let queued = finish_lookup(&state, &token, &outcome);
            let _ = tx.send(Some(outcome.as_ref().map(|_| ()).map_err(String::clone)));
            if let Some(queued) = queued {
                run_queued(&app, &state, &token, queued, outcome).await;
                save_queue(&state);
            }
        }
    });
    resolving.insert(
        token.to_string(),
        Resolving {
            task,
            done: done.clone(),
        },
    );
    done
}

async fn lookup(state: &AppState, token: &str) -> CmdResult<Staged> {
    let staged = state
        .staged
        .lock()
        .get(token)
        .cloned()
        .ok_or("that torrent is no longer staged")?;
    let extra = state.settings.read().active_trackers();
    let mut resolved = resolve(&state.session(), &staged, &extra).await.map_err(err)?;
    resolved.skipped = skipped_indices(&resolved.files, &state.settings.read());
    Ok(resolved)
}

/// Records what a lookup found and hands back the add waiting on it, if any.
fn finish_lookup(state: &AppState, token: &str, outcome: &CmdResult<Staged>) -> Option<Queued> {
    let mut staged = state.staged.lock();
    state.resolving.lock().remove(token);
    let entry = staged.get_mut(token)?;
    let queued = entry.queued.take();
    if let Ok(resolved) = outcome {
        *entry = Staged {
            queued: None,
            ..resolved.clone()
        };
    }
    queued
}

/// Every file except the ones skipped by default, or None for "everything".
fn default_selection(staged: &Staged) -> Option<Vec<usize>> {
    if staged.skipped.is_empty() {
        return None;
    }
    Some(
        staged
            .files
            .iter()
            .map(|f| f.index)
            .filter(|i| !staged.skipped.contains(i))
            .collect(),
    )
}

#[derive(Serialize, Clone)]
pub struct AddFailed {
    pub name: Option<String>,
    pub error: String,
}

async fn run_queued<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    token: &str,
    queued: Queued,
    outcome: CmdResult<Staged>,
) {
    let mut request = queued.request;
    let result = match outcome {
        Ok(staged) => {
            if request.selected_files.is_none() {
                request.selected_files = default_selection(&staged);
            }
            commit_resolved(state, &staged, &request).await
        }
        Err(e) => Err(e),
    };
    match result {
        Ok(added) => {
            let via = queued.origin.unwrap_or_else(|| "Added once a peer answered".into());
            record_add(app, &added, via);
            let _ = app.emit("greenhouse://added", added);
        }
        Err(error) => {
            // The engine quotes the address it could not use, passkey and all.
            let error = torrentsrc::without_secrets(&error);
            if let Some((feed, item)) = &queued.feed_item {
                feeds::release_item(state, feed, item);
            }
            let name = state.staged.lock().remove(token).and_then(|s| s.name);
            let title = name.clone().unwrap_or_else(|| "A magnet link".into());
            activity::record(app, "failed", title, Some(error.clone()));
            let _ = app.emit("greenhouse://add-failed", AddFailed { name, error });
        }
    }
}

/// Notes a finished add in the activity log, unless nothing new was added.
pub fn record_add<R: tauri::Runtime>(app: &tauri::AppHandle<R>, added: &CommitResult, via: String) {
    if !added.already && !added.pending {
        activity::record(app, "added", added.name.clone(), Some(via));
    }
}

#[tauri::command]
pub fn activity_list(state: tauri::State<'_, AppState>) -> Vec<activity::Entry> {
    state.activity.lock().list()
}

#[tauri::command]
pub fn clear_activity(state: tauri::State<'_, AppState>) {
    state.activity.lock().clear();
}

#[tauri::command]
pub async fn resolve_staged<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    state: tauri::State<'_, AppState>,
    token: String,
) -> CmdResult<StagedInfo> {
    let mut done = {
        let staged = state.staged.lock();
        let entry = staged
            .get(&token)
            .ok_or("that torrent is no longer staged")?;
        if entry.resolved {
            return Ok(StagedInfo::from(token.clone(), entry));
        }
        ensure_resolving(&app, &state, &token)
    };
    let outcome = done
        .wait_for(|v| v.is_some())
        .await
        .map_err(|_| "the lookup was cancelled")?
        .clone();
    outcome.unwrap_or(Ok(()))?;
    let staged = state.staged.lock();
    let entry = staged
        .get(&token)
        .ok_or("that torrent is no longer staged")?;
    Ok(StagedInfo::from(token.clone(), entry))
}

/// Drops a staged source, stopping its lookup and any add waiting on it.
#[tauri::command]
pub fn discard_staged(state: tauri::State<'_, AppState>, token: String) {
    discard_inner(&state, &token);
}

pub fn discard_inner(state: &AppState, token: &str) {
    let queued = {
        let mut staged = state.staged.lock();
        let removed = staged.remove(token);
        if let Some(lookup) = state.resolving.lock().remove(token) {
            lookup.task.abort();
        }
        removed.and_then(|s| s.queued)
    };
    if let Some(queued) = queued {
        if let Some((feed, item)) = &queued.feed_item {
            feeds::release_item(state, feed, item);
        }
        save_queue(state);
    }
}

/// Changes the label an add still waiting for its details will be given.
/// An empty id means none.
pub fn relabel_pending(state: &AppState, token: &str, label: &str) {
    let queued = state.staged.lock().get_mut(token).map(|staged| {
        if let Some(queued) = staged.queued.as_mut() {
            queued.request.label = Some(label.to_string());
        }
    });
    if queued.is_some() {
        save_queue(state);
    }
}

/// Writes the adds still waiting for metadata to disk, so quitting keeps them.
fn save_queue(state: &AppState) {
    let records: Vec<QueuedRecord> = state
        .staged
        .lock()
        .values()
        .filter_map(|s| {
            let queued = s.queued.as_ref()?;
            Some(QueuedRecord {
                source: s.source.clone(),
                name: s.name.clone(),
                info_hash: s.info_hash.clone(),
                trackers: s.trackers.clone(),
                request: queued.request.clone(),
                queued_at: queued
                    .since
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs(),
                origin: queued.origin.clone(),
                feed_item: queued.feed_item.clone(),
            })
        })
        .collect();
    if let Ok(text) = serde_json::to_string(&records) {
        let _ = settings::write_atomic(&state.paths.queued_file(), text);
    }
}

/// Puts back the adds that were still waiting when Greenhouse last quit.
pub fn restore_queue<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    let state = app.state::<AppState>();
    let records: Vec<QueuedRecord> = std::fs::read_to_string(state.paths.queued_file())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();

    let mut staged = state.staged.lock();
    for record in records {
        let token = uuid::Uuid::new_v4().to_string();
        let kind = if record.source.starts_with("magnet:") { "magnet" } else { "url" };
        staged.insert(
            token.clone(),
            Staged {
                kind: kind.into(),
                source: record.source,
                bytes: None,
                info_hash: record.info_hash,
                name: record.name,
                total_bytes: 0,
                trackers: record.trackers,
                files: Vec::new(),
                skipped: Vec::new(),
                resolved: false,
                private: false,
                queued: Some(Queued {
                    request: CommitRequest { token: token.clone(), ..record.request },
                    since: UNIX_EPOCH + Duration::from_secs(record.queued_at),
                    origin: record.origin,
                    feed_item: record.feed_item,
                }),
            },
        );
        ensure_resolving(app, &state, &token);
    }
}

#[derive(Serialize, Clone)]
pub struct PendingAdd {
    pub token: String,
    pub name: String,
    pub info_hash: Option<String>,
    pub waiting_seconds: u64,
}

/// Adds that are confirmed but still waiting for metadata, oldest first.
pub fn pending_adds(state: &AppState) -> Vec<PendingAdd> {
    let mut list: Vec<PendingAdd> = state
        .staged
        .lock()
        .iter()
        .filter_map(|(token, s)| {
            let queued = s.queued.as_ref()?;
            Some(PendingAdd {
                token: token.clone(),
                name: display_name(s),
                info_hash: s.info_hash.clone(),
                waiting_seconds: queued.since.elapsed().unwrap_or_default().as_secs(),
            })
        })
        .collect();
    list.sort_by_key(|add| std::cmp::Reverse(add.waiting_seconds));
    list
}

fn display_name(staged: &Staged) -> String {
    staged
        .name
        .clone()
        .or_else(|| staged.info_hash.clone())
        .unwrap_or_else(|| staged.source.clone())
}

#[derive(Serialize, Deserialize, Clone)]
pub struct CommitRequest {
    pub token: String,
    /// Empty means the label's folder, or the usual one.
    pub download_dir: String,
    pub start_paused: bool,
    pub use_auto_packs: bool,
    pub pack_ids: Vec<String>,
    pub extra_trackers: Vec<String>,
    pub selected_files: Option<Vec<usize>>,
    /// The id of the label to add it with, or empty for none. Left out, the
    /// trackers it came with decide.
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Serialize, Clone)]
pub struct CommitResult {
    /// None while the add is still waiting for metadata.
    pub id: Option<usize>,
    pub name: String,
    pub tracker_count: usize,
    pub pending: bool,
    /// The torrent was in the session already, so nothing new was added.
    pub already: bool,
}

/// Adds a staged source. Without metadata yet, the add is queued behind the
/// lookup and finishes in the background.
#[tauri::command]
pub async fn commit_staged<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    state: tauri::State<'_, AppState>,
    request: CommitRequest,
) -> CmdResult<CommitResult> {
    let ready = {
        let mut map = state.staged.lock();
        let entry = map
            .get_mut(&request.token)
            .ok_or("that torrent is no longer staged")?;
        if entry.bytes.is_none() {
            let result = CommitResult {
                id: None,
                name: display_name(entry),
                tracker_count: commit_trackers(&state, entry, &request).len(),
                pending: true,
                already: false,
            };
            let token = request.token.clone();
            entry.queued = Some(Queued {
                request: request.clone(),
                since: SystemTime::now(),
                origin: None,
                feed_item: None,
            });
            ensure_resolving(&app, &state, &token);
            Err(result)
        } else {
            Ok(entry.clone())
        }
    };
    match ready {
        Ok(staged) => {
            let mut request = request;
            // The sheet names its choice for anything with several files, so
            // none means the list arrived after it was confirmed.
            if request.selected_files.is_none() && staged.files.len() > 1 {
                request.selected_files = default_selection(&staged);
            }
            let added = commit_resolved(&state, &staged, &request).await?;
            record_add(&app, &added, "Added by you".into());
            Ok(added)
        }
        Err(pending) => {
            save_queue(&state);
            Ok(pending)
        }
    }
}

/// Adds a .torrent file with the saved defaults, as the add sheet would if
/// nothing in it were changed.
pub async fn add_file_with_defaults(
    state: &AppState,
    source: String,
    bytes: Bytes,
) -> CmdResult<CommitResult> {
    add_file(state, source, bytes, &AddChoices::default()).await
}

/// Adds a .torrent file without the add sheet.
pub async fn add_file(
    state: &AppState,
    source: String,
    bytes: Bytes,
    choices: &AddChoices,
) -> CmdResult<CommitResult> {
    let staged = Staged {
        kind: "file".into(),
        source,
        bytes: Some(bytes),
        info_hash: None,
        name: None,
        total_bytes: 0,
        trackers: Vec::new(),
        files: Vec::new(),
        skipped: Vec::new(),
        resolved: false,
        private: false,
        queued: None,
    };
    let mut staged = resolve(&state.session(), &staged, &[]).await.map_err(err)?;
    staged.skipped = skipped_indices(&staged.files, &state.settings.read());

    let request = {
        let settings = state.settings.read();
        CommitRequest {
            token: String::new(),
            download_dir: choices.download_dir.clone().unwrap_or_default(),
            start_paused: choices.start_paused.unwrap_or(settings.start_paused),
            use_auto_packs: settings.auto_apply_trackers,
            pack_ids: Vec::new(),
            extra_trackers: Vec::new(),
            selected_files: default_selection(&staged),
            label: choices.label.clone(),
        }
    };
    commit_resolved(state, &staged, &request).await
}

fn commit_trackers(state: &AppState, staged: &Staged, request: &CommitRequest) -> Vec<String> {
    trackers_for(&state.settings.read(), staged, request)
}

/// The trackers a new torrent is added with. A private torrent keeps only
/// its own: announcing it anywhere else is what private trackers ban for.
fn trackers_for(settings: &Settings, staged: &Staged, request: &CommitRequest) -> Vec<String> {
    if staged.private {
        return torrentsrc::merge_trackers(&[&staged.trackers]);
    }
    let auto = if request.use_auto_packs {
        settings.pack_trackers()
    } else {
        Vec::new()
    };
    torrentsrc::merge_trackers(&[
        &staged.trackers,
        &auto,
        &settings.trackers_in_packs(&request.pack_ids),
        &request.extra_trackers,
    ])
}

async fn commit_resolved(
    state: &AppState,
    staged: &Staged,
    request: &CommitRequest,
) -> CmdResult<CommitResult> {
    let trackers = commit_trackers(state, staged, request);

    // The engine reads an empty selection as "everything".
    if request.selected_files.as_ref().is_some_and(|f| f.is_empty()) && !staged.files.is_empty() {
        return Err("Every file in it is a type you skip by default, so nothing was added.".into());
    }

    let (chosen, incomplete_dir, label) = {
        let settings = state.settings.read();
        let label = labels::for_new(&settings.labels, request.label.as_deref(), &staged.trackers);
        let chosen = match (request.download_dir.trim(), label) {
            ("", Some(label)) if !label.download_dir.is_empty() => label.download_dir.clone(),
            ("", _) => settings.download_dir.clone(),
            (dir, _) => dir.to_string(),
        };
        let label = label.map(|label| label.id.clone());
        (chosen, settings.incomplete_dir.trim().to_string(), label)
    };
    // The engine's own default is the folder it was started with, which is
    // not the current setting if that has changed since.
    let engine_default = state.engine.get().applied.download_dir.clone();

    // With an incomplete folder set, torrents land in their own sub-folder
    // there and move to the real destination on completion.
    let (output_folder, pending_final) = if incomplete_dir.is_empty() {
        (resolve_output_folder(&chosen, &engine_default, staged), None)
    } else {
        (
            Some(staging_folder(&incomplete_dir, staged)),
            Some(explicit_output_folder(&chosen, staged)),
        )
    };

    let (bytes, extra_trackers) = match &staged.bytes {
        Some(bytes) => {
            let all = torrentsrc::merge_trackers(&[&torrentsrc::announced(bytes), &trackers]);
            match announcing(bytes, &all) {
                Some(rewritten) => (Some(rewritten), Vec::new()),
                None => (Some(bytes.clone()), trackers.clone()),
            }
        }
        None => (None, trackers.clone()),
    };
    let add = match &bytes {
        Some(bytes) => AddTorrent::from_bytes(bytes.clone()),
        None => AddTorrent::from_url(staged.source.clone()),
    };
    let opts = AddTorrentOptions {
        paused: request.start_paused,
        overwrite: true,
        output_folder,
        only_files: request
            .selected_files
            .clone()
            .filter(|f| f.len() != staged.files.len()),
        trackers: (!extra_trackers.is_empty()).then_some(extra_trackers),
        ..Default::default()
    };

    if let Some(info_hash) = staged.info_hash.as_deref() {
        resume::clear_unclaimed(state, info_hash).await;
    }
    let response = state
        .session()
        .add_torrent(add, Some(opts))
        .await
        .map_err(err)?;
    let (id, handle, already) = match response {
        AddTorrentResponse::Added(id, handle) => (id, handle, false),
        AddTorrentResponse::AlreadyManaged(id, handle) => (id, handle, true),
        AddTorrentResponse::ListOnly(_) => return Err("engine returned no torrent".into()),
    };

    let info_hash = handle.info_hash().as_string();
    // A hold or label left behind by a removed torrent is not this one's.
    if !already {
        state.queue_paused.lock().remove(&info_hash);
        state.disk_paused.lock().remove(&info_hash);
        state.labels.lock().set(&info_hash, label.as_deref());
    }
    if let Some(bytes) = bytes.as_ref().filter(|_| !already) {
        let path = state.paths.source_file(&info_hash);
        let _ = tokio::fs::write(path, bytes).await;
    }
    // A torrent that was here already keeps the folder it has.
    if !already {
        let mut moves = state.pending_moves.lock();
        match pending_final {
            Some(destination) => moves.insert(info_hash, destination),
            // A move left over from an earlier add would empty the new folder.
            None => moves.remove(&info_hash),
        }
    }
    state.staged.lock().remove(&request.token);

    Ok(CommitResult {
        id: Some(id),
        name: handle
            .name()
            .unwrap_or_else(|| handle.info_hash().as_string()),
        tracker_count: handle.shared().trackers.len(),
        pending: false,
        already,
    })
}

/// Recreates librqbit's per-torrent sub-folder for an explicit destination.
fn resolve_output_folder(chosen: &str, session_default: &str, staged: &Staged) -> Option<String> {
    let chosen = chosen.trim();
    if chosen.is_empty() || chosen == session_default {
        // The engine names the sub-folder after the torrent as it is, which
        // Windows refuses for some names.
        let refused = cfg!(windows) && staged.name != safe_name(staged);
        return refused.then(|| explicit_output_folder(session_default, staged));
    }
    Some(explicit_output_folder(chosen, staged))
}

/// The torrent's name as a folder name.
fn safe_name(staged: &Staged) -> Option<String> {
    folder_name(staged.name.as_deref()?, cfg!(windows))
}

/// A name that stays one folder inside its parent. For Windows it also loses
/// everything Windows refuses in a name.
fn folder_name(name: &str, for_windows: bool) -> Option<String> {
    if for_windows {
        return file_stem(name);
    }
    let name = name.replace(['/', '\\'], "_");
    match name.as_str() {
        "" => None,
        "." | ".." => Some(name.replace('.', "_")),
        _ => Some(name),
    }
}

/// Where the files finally live: the base folder, plus the torrent's own
/// sub-folder when it holds more than one file.
fn explicit_output_folder(base: &str, staged: &Staged) -> String {
    folder_in(Path::new(base.trim()), staged.name.as_deref(), staged.files.len())
        .to_string_lossy()
        .into_owned()
}

/// A torrent's folder under `base`: the base itself, or a sub-folder named
/// after the torrent when it holds more than one file.
fn folder_in(base: &Path, name: Option<&str>, files: usize) -> PathBuf {
    let mut path = base.to_path_buf();
    if files > 1 {
        if let Some(name) = name.and_then(|name| folder_name(name, cfg!(windows))) {
            path.push(name);
        }
    }
    path
}

/// Inside the incomplete folder every torrent gets its own sub-folder, so the
/// whole lot can be moved in one go when it finishes. The info hash keeps two
/// torrents with the same name apart.
fn staging_folder(base: &str, staged: &Staged) -> String {
    let name = safe_name(staged).unwrap_or_else(|| "torrent".into());
    let mut path = PathBuf::from(base.trim());
    path.push(match staged.info_hash.as_deref() {
        Some(hash) => format!("{name} ({})", hash.get(..8).unwrap_or(hash)),
        None => name,
    });
    path.to_string_lossy().into_owned()
}

/// The torrent file rewritten to announce to exactly `trackers`. The engine
/// only adds to a file's own list, and after a restart it reloads the file
/// alone, so trackers must be written into it to be removed or to last.
fn announcing(bytes: &Bytes, trackers: &[String]) -> Option<Bytes> {
    if torrentsrc::announced(bytes) == trackers {
        return Some(bytes.clone());
    }
    torrentsrc::with_trackers(bytes, trackers).map(Bytes::from)
}

// ------------------------------------------------------- tracker plumbing

/// Fires a notification so you can check they actually reach your desktop.
#[tauri::command]
pub fn test_notification(app: tauri::AppHandle) -> CmdResult<()> {
    use tauri_plugin_notification::NotificationExt;
    app.notification()
        .builder()
        .title("Greenhouse")
        .body("Notifications are working.")
        .show()
        .map_err(err)
}

#[tauri::command]
pub fn parse_trackers(blob: String) -> Vec<String> {
    torrentsrc::parse_tracker_blob(&blob)
}

#[tauri::command]
pub async fn fetch_tracker_list(
    state: tauri::State<'_, AppState>,
    url: String,
) -> CmdResult<Vec<String>> {
    let response = state.http().get(&url).send().await.map_err(err)?;
    if !response.status().is_success() {
        return Err(format!("the server replied {}", response.status()));
    }
    let body = body_up_to(response, TEXT_LIMIT).await?;
    let list = torrentsrc::parse_tracker_blob(&String::from_utf8_lossy(&body));
    if list.is_empty() {
        return Err("no tracker URLs found at that address".into());
    }
    Ok(list)
}

/// Asks each tracker whether it is there, the way torrents would reach it:
/// HTTP through the proxy when there is one, and the rest over the interface
/// torrents use. UDP trackers are left alone while only the proxy is used.
#[tauri::command]
pub async fn check_trackers(
    state: tauri::State<'_, AppState>,
    trackers: Vec<String>,
) -> CmdResult<Vec<TrackerHealth>> {
    Ok(check_trackers_inner(&state.engine.get(), trackers, trackercheck::BUDGET).await)
}

async fn check_trackers_inner(
    running: &engine::Running,
    trackers: Vec<String>,
    budget: Duration,
) -> Vec<TrackerHealth> {
    let http = running.http.clone();
    if running.proxy_only() {
        return trackercheck::check_without_udp(http, trackers, budget).await;
    }
    trackercheck::check_all(http, running.bound_interface.clone(), trackers, budget).await
}

/// Tries the proxy as it is filled in, saved or not: connects, greets it and
/// logs in. It is not asked to connect anywhere.
#[tauri::command]
pub async fn test_proxy(mut proxy: proxy::Proxy) -> CmdResult<proxy::ProxyTest> {
    proxy.enabled = true;
    proxy.tidy()?;
    Ok(proxy::test(&proxy, proxy::TEST_BUDGET).await)
}

#[derive(Serialize)]
pub struct ApplyTrackersResult {
    pub id: usize,
    pub tracker_count: usize,
    pub added: usize,
}

/// The engine fixes a torrent's tracker set when it is added, so applying new
/// trackers means re-adding it in place: same files, same destination, same
/// selection, no re-download.
#[tauri::command]
pub async fn apply_trackers(
    state: tauri::State<'_, AppState>,
    id: usize,
    trackers: Vec<String>,
    replace: bool,
) -> CmdResult<ApplyTrackersResult> {
    apply_trackers_inner(&state, id, trackers, replace).await
}

async fn apply_trackers_inner(
    state: &AppState,
    id: usize,
    trackers: Vec<String>,
    replace: bool,
) -> CmdResult<ApplyTrackersResult> {
    let handle = state
        .session()
        .get(id.into())
        .ok_or("that torrent is no longer in the session")?;

    let info_hash = handle.info_hash().as_string();
    let output_folder = handle.output_folder().to_string_lossy().into_owned();
    let only_files = handle.only_files();
    let paused = handle.is_paused();
    let name = handle.name();
    let existing: Vec<String> = handle
        .shared()
        .trackers
        .iter()
        .map(|u| u.to_string())
        .collect();

    let merged = if replace {
        torrentsrc::merge_trackers(&[&trackers])
    } else {
        torrentsrc::merge_trackers(&[&existing, &trackers])
    };
    // Adding it again drops its peers, so not without a reason. A list that
    // replaces the old one is taken as written, capitals included.
    let unchanged = if replace {
        merged.iter().collect::<HashSet<_>>() == existing.iter().collect::<HashSet<_>>()
    } else {
        same_trackers(&merged, &existing)
    };
    if unchanged {
        return Ok(ApplyTrackersResult {
            id,
            tracker_count: existing.len(),
            added: 0,
        });
    }

    let bytes: Option<Bytes> = handle
        .metadata
        .load()
        .as_ref()
        .map(|m| m.torrent_bytes.clone())
        .or_else(|| {
            std::fs::read(state.paths.source_file(&info_hash))
                .ok()
                .map(Bytes::from)
        });

    // Noted on disk first, so the torrent is put back at the next launch if
    // Greenhouse stops while it is out of the session.
    let token = restore_token(state, id).await?;
    state.tracker_edits.lock().insert(RestoreToken { trackers: merged.clone(), ..token.clone() });
    // The files are not touched, so what the engine has verified still holds.
    resume::keep(state, id);
    if let Err(e) = state.session().delete(id.into(), false).await {
        resume::discard(&state.paths, &info_hash);
        state.tracker_edits.lock().remove(&info_hash);
        return Err(format!("could not detach the torrent: {e}"));
    }

    let place = Place {
        output_folder: &output_folder,
        only_files: &only_files,
        paused,
        id: Some(id),
        verified: true,
    };
    let (hash, name, bytes) = (&info_hash, name.as_deref(), bytes.as_ref());

    let handle = match attach(state, hash, name, bytes, &merged, place).await {
        Ok((_, handle)) => handle,
        Err(e) => {
            // Re-attaching failed, so put the torrent back as it was rather
            // than leaving it detached from the session.
            let restored = attach(state, hash, name, bytes, &existing, place).await.is_ok();
            resume::discard(&state.paths, &info_hash);
            if restored {
                state.tracker_edits.lock().remove(&info_hash);
            } else {
                // The next launch tries again, with the trackers it had.
                state.tracker_edits.lock().insert(token);
            }
            return Err(if restored {
                format!("Could not add those trackers, so the torrent was left as it was: {e}")
            } else {
                format!("Could not add those trackers, and the torrent could not be restored: {e}")
            });
        }
    };

    state.tracker_edits.lock().remove(&info_hash);
    let now: Vec<String> = handle.shared().trackers.iter().map(|u| u.to_string()).collect();
    announces::keep_only(&info_hash, &now);

    let tracker_count = handle.shared().trackers.len();
    Ok(ApplyTrackersResult {
        id: handle.id(),
        tracker_count,
        added: tracker_count.saturating_sub(existing.len()),
    })
}

/// A tracker address in one form, however it was written.
fn tracker_key(tracker: &str) -> String {
    match url::Url::parse(tracker.trim()) {
        Ok(url) => String::from(url).to_ascii_lowercase(),
        Err(_) => tracker.trim().to_ascii_lowercase(),
    }
}

/// Whether two lists name the same trackers, however each is written.
fn same_trackers(a: &[String], b: &[String]) -> bool {
    let set = |list: &[String]| -> HashSet<String> {
        list.iter().map(|t| tracker_key(t)).collect()
    };
    set(a) == set(b)
}

/// Where and how a torrent that left the session goes back into it.
#[derive(Clone, Copy)]
struct Place<'a> {
    output_folder: &'a str,
    only_files: &'a Option<Vec<usize>>,
    paused: bool,
    /// The id it had, which keeps its place in the queue while it is free.
    id: Option<usize>,
    /// The files are as the engine last verified them, so what was kept of
    /// that check may stand in for a new one.
    verified: bool,
}

/// Lets a test have the engine refuse a torrent, by info hash, whenever one
/// of its trackers contains some text.
#[cfg(test)]
static TURNED_DOWN: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// Adds a torrent that announces to exactly `trackers`, from its file when
/// there is one and from a magnet link otherwise.
async fn attach(
    state: &AppState,
    info_hash: &str,
    name: Option<&str>,
    bytes: Option<&Bytes>,
    trackers: &[String],
    place: Place<'_>,
) -> Result<(usize, Arc<librqbit::ManagedTorrent>), String> {
    #[cfg(test)]
    if TURNED_DOWN.lock().iter().any(|(hash, text)| {
        hash == info_hash && trackers.iter().any(|tracker| tracker.contains(text))
    }) {
        return Err("the engine would not take it".into());
    }
    let folder = Path::new(place.output_folder);
    let resumed = place.verified
        && resume::put_back(state, info_hash, place.only_files, folder).await;
    if !resumed {
        resume::clear_unclaimed(state, info_hash).await;
    }

    let mut id = place.id;
    let added = loop {
        let mut opts = AddTorrentOptions {
            paused: place.paused,
            overwrite: true,
            output_folder: Some(place.output_folder.to_string()),
            only_files: place.only_files.clone(),
            preferred_id: id,
            ..Default::default()
        };
        let add = match bytes {
            Some(bytes) => match announcing(bytes, trackers) {
                Some(rewritten) => AddTorrent::from_bytes(rewritten),
                None => {
                    opts.trackers = Some(trackers.to_vec());
                    AddTorrent::from_bytes(bytes.clone())
                }
            },
            None => AddTorrent::from_url(magnet_for(info_hash, name, trackers)),
        };
        match state.session().add_torrent(add, Some(opts)).await.map_err(err) {
            // Another torrent was given the id while this one was away.
            Ok(AddTorrentResponse::AlreadyManaged(_, other))
                if id.is_some() && other.info_hash().as_string() != info_hash =>
            {
                id = None;
            }
            Ok(AddTorrentResponse::Added(id, handle))
            | Ok(AddTorrentResponse::AlreadyManaged(id, handle)) => break Ok((id, handle)),
            Ok(AddTorrentResponse::ListOnly(_)) => break Err("engine returned no torrent".into()),
            Err(e) => break Err(e),
        }
    };

    match &added {
        Ok(_) if place.verified => resume::discard(&state.paths, info_hash),
        // Not left for a later add of the same torrent to find.
        Err(_) if resumed => resume::withdraw(&state.paths, info_hash),
        _ => {}
    }
    added
}

pub(crate) fn magnet_for(info_hash: &str, name: Option<&str>, trackers: &[String]) -> String {
    use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
    let mut uri = format!("magnet:?xt=urn:btih:{info_hash}");
    if let Some(name) = name {
        uri.push_str(&format!(
            "&dn={}",
            utf8_percent_encode(name, NON_ALPHANUMERIC)
        ));
    }
    for t in trackers {
        uri.push_str(&format!("&tr={}", utf8_percent_encode(t, NON_ALPHANUMERIC)));
    }
    uri
}

#[derive(Serialize, Clone)]
pub struct BulkApplyResult {
    pub changed: usize,
    /// Torrents that had every one of the trackers already.
    pub unchanged: usize,
    /// Private torrents, which are left with their own trackers.
    pub skipped_private: usize,
    /// Torrents the trackers could not be added to.
    pub failed: usize,
    /// Why the last of those failed.
    pub error: Option<String>,
}

/// Bulk-applies the current tracker selection to every torrent in the session.
#[tauri::command]
pub async fn apply_trackers_to_all(
    state: tauri::State<'_, AppState>,
    trackers: Vec<String>,
) -> CmdResult<BulkApplyResult> {
    let ids: Vec<usize> = engine::collect_rows(&state.session())
        .iter()
        .map(|r| r.id)
        .collect();
    apply_to_each(&state, ids, trackers).await
}

/// Bulk-applies trackers to a chosen set of torrents.
#[tauri::command]
pub async fn apply_trackers_many(
    state: tauri::State<'_, AppState>,
    ids: Vec<usize>,
    trackers: Vec<String>,
) -> CmdResult<BulkApplyResult> {
    apply_to_each(&state, ids, trackers).await
}

async fn apply_to_each(
    state: &AppState,
    ids: Vec<usize>,
    trackers: Vec<String>,
) -> CmdResult<BulkApplyResult> {
    let mut result = BulkApplyResult {
        changed: 0,
        unchanged: 0,
        skipped_private: 0,
        failed: 0,
        error: None,
    };
    for id in ids {
        if state
            .session()
            .get(id.into())
            .is_some_and(|h| engine::is_private(&h))
        {
            result.skipped_private += 1;
            continue;
        }
        match apply_trackers_inner(state, id, trackers.clone(), false).await {
            Ok(applied) if applied.added == 0 => result.unchanged += 1,
            Ok(_) => result.changed += 1,
            Err(e) => {
                result.failed += 1;
                result.error = Some(e);
            }
        }
    }
    let nothing_else = result.changed + result.unchanged + result.skipped_private == 0;
    match result.error.clone() {
        Some(e) if nothing_else => Err(e),
        _ => Ok(result),
    }
}

/// Puts back torrents that were out of the session for a tracker change when
/// Greenhouse last stopped. Call before the first tick, which forgets what is
/// kept for missing torrents.
pub async fn finish_tracker_edits(state: &AppState) {
    let tokens = state.tracker_edits.lock().tokens();
    for token in tokens {
        let hash = token.info_hash.clone();
        if in_session(state, &hash) || restore_with(state, token, false).await.is_ok() {
            state.tracker_edits.lock().remove(&hash);
        }
    }
}

fn in_session(state: &AppState, info_hash: &str) -> bool {
    librqbit::api::TorrentIdOrHash::parse(info_hash)
        .is_ok_and(|hash| state.session().get(hash).is_some())
}

/// How long a tracker's counts stand before it is asked for them again.
const COUNTS_STAND: Duration = Duration::from_secs(5 * 60);

/// Asks a torrent's trackers how many seeders and leechers they count, the
/// way torrents would reach them, and lists every tracker with what is known
/// of it. Ones asked a moment ago are not asked again unless `force` says so,
/// and UDP ones are not asked while only the proxy is used.
#[tauri::command]
pub async fn scrape_trackers(
    state: tauri::State<'_, AppState>,
    id: usize,
    force: bool,
) -> CmdResult<Vec<TrackerStatus>> {
    scrape_trackers_inner(&state, id, force, trackercheck::BUDGET).await
}

async fn scrape_trackers_inner(
    state: &AppState,
    id: usize,
    force: bool,
    budget: Duration,
) -> CmdResult<Vec<TrackerStatus>> {
    let handle = state
        .session()
        .get(id.into())
        .ok_or("that torrent is no longer in the session")?;
    let info_hash = handle.info_hash();
    let hash = info_hash.as_string();

    let known = announces::known(&hash);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let fresh = |tracker: &String| {
        let asked = known.get(tracker).and_then(|k| k.scrape);
        asked.is_some_and(|s| now.saturating_sub(s.at) < COUNTS_STAND.as_secs())
    };
    let running = state.engine.get();
    let udp_off = running.proxy_only();
    let due: Vec<String> = handle
        .shared()
        .trackers
        .iter()
        .map(|tracker| tracker.to_string())
        .filter(|tracker| announces::can_announce(tracker) && !(udp_off && announces::is_udp(tracker)))
        .filter(|tracker| force || !fresh(tracker))
        .collect();
    if !due.is_empty() {
        let (http, device) = (running.http.clone(), running.bound_interface.clone());
        let counts = scrape::scrape_all(http, device, due.clone(), info_hash.0, budget).await;
        for (tracker, counts) in due.iter().zip(counts) {
            announces::note_scrape(&hash, tracker, counts);
        }
        // Removed while its trackers were asked, so nothing is kept of it.
        let away = state.moving.lock().contains_key(&hash)
            || state.tracker_edits.lock().tokens().iter().any(|t| t.info_hash == hash);
        if !away && !in_session(state, &hash) {
            announces::forget(&hash);
        }
    }
    Ok(engine::tracker_statuses(&handle, udp_off))
}

/// A torrent an edit matched but cannot or could not be made to.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct EditNote {
    pub name: String,
    pub reason: String,
}

/// One tracker address of one torrent, before and after an edit.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct EditExample {
    pub name: String,
    pub before: String,
    /// None when the tracker is removed.
    pub after: Option<String>,
}

/// What an edit of tracker addresses would do, before it is made.
#[derive(Serialize, Default, Debug)]
pub struct TrackerEditPreview {
    /// Torrents whose trackers would change.
    pub torrents: usize,
    /// Tracker addresses that would be rewritten or removed across them.
    pub trackers: usize,
    /// How many of those torrents are private.
    pub private: usize,
    /// How many of them would be left with no tracker at all.
    pub bare: usize,
    /// The first few changes.
    pub examples: Vec<EditExample>,
    /// Torrents that match but would be left alone, each with the reason.
    pub skipped: Vec<EditNote>,
}

/// What an edit of tracker addresses did.
#[derive(Serialize, Default, Debug)]
pub struct TrackerEditResult {
    /// Torrents whose trackers were changed.
    pub changed: usize,
    /// Tracker addresses rewritten or removed across them.
    pub trackers: usize,
    /// Torrents that matched but were left alone, each with the reason.
    pub skipped: Vec<EditNote>,
    /// Torrents the change could not be made to, which keep their trackers.
    pub failed: Vec<EditNote>,
}

/// How far along a batch of tracker edits is, as told to the window.
#[derive(Serialize, Clone)]
struct EditProgress {
    done: usize,
    total: usize,
}

/// A torrent with what an edit comes to for it.
struct EditTarget {
    id: usize,
    name: String,
    private: bool,
    planned: trackeredit::Planned,
}

const EXAMPLES_SHOWN: usize = 5;

/// The torrents an edit matches, in list order, each with what it would do.
fn edit_targets(state: &AppState, edit: &TrackerEdit) -> Vec<EditTarget> {
    let session = state.session();
    let mut handles: Vec<(usize, Arc<librqbit::ManagedTorrent>)> = match &edit.ids {
        Some(ids) => ids.iter().filter_map(|id| Some((*id, session.get((*id).into())?))).collect(),
        None => session.with_torrents(|all| all.map(|(id, handle)| (id, handle.clone())).collect()),
    };
    handles.sort_by_key(|(id, _)| *id);
    handles.dedup_by_key(|(id, _)| *id);
    handles
        .into_iter()
        .filter_map(|(id, handle)| {
            let trackers: Vec<String> =
                handle.shared().trackers.iter().map(|u| u.to_string()).collect();
            let private = engine::is_private(&handle);
            let planned = trackeredit::plan(edit, &trackers, private);
            (planned != trackeredit::Planned::Untouched).then(|| EditTarget {
                id,
                name: handle.name().unwrap_or_else(|| handle.info_hash().as_string()),
                private,
                planned,
            })
        })
        .collect()
}

/// Says what rewriting or removing a tracker address would change, without
/// changing anything.
#[tauri::command(async)]
pub fn preview_tracker_edit(
    state: tauri::State<'_, AppState>,
    edit: TrackerEdit,
) -> CmdResult<TrackerEditPreview> {
    preview_edit(&state, &edit)
}

fn preview_edit(state: &AppState, edit: &TrackerEdit) -> CmdResult<TrackerEditPreview> {
    edit.check()?;
    let mut preview = TrackerEditPreview::default();
    let mut further = Vec::new();
    for target in edit_targets(state, edit) {
        match target.planned {
            trackeredit::Planned::Untouched => {}
            trackeredit::Planned::Skip(reason) => {
                preview.skipped.push(EditNote { name: target.name, reason });
            }
            trackeredit::Planned::Change { trackers, changes } => {
                preview.torrents += 1;
                preview.trackers += changes.len();
                preview.private += usize::from(target.private);
                preview.bare += usize::from(trackers.is_empty());
                let mut examples = changes.into_iter().map(|change| EditExample {
                    name: target.name.clone(),
                    before: change.before,
                    after: change.after,
                });
                // One from each torrent first, so the examples are not all alike.
                preview.examples.extend(examples.next());
                further.extend(examples.take(EXAMPLES_SHOWN));
            }
        }
    }
    preview.examples.extend(further);
    preview.examples.truncate(EXAMPLES_SHOWN);
    Ok(preview)
}

/// Rewrites or removes a tracker address in every torrent that has it, one
/// torrent after another. A torrent the change cannot be made to keeps the
/// trackers it had, and the rest carry on.
#[tauri::command]
pub async fn edit_trackers<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    state: tauri::State<'_, AppState>,
    edit: TrackerEdit,
) -> CmdResult<TrackerEditResult> {
    edit_trackers_inner(&app, &state, edit).await
}

async fn edit_trackers_inner<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    edit: TrackerEdit,
) -> CmdResult<TrackerEditResult> {
    edit.check()?;
    let _turn = state
        .editing_trackers
        .try_lock()
        .map_err(|_| "Trackers are already being changed. Wait for that to finish.")?;

    let targets = edit_targets(state, &edit);
    let total = targets
        .iter()
        .filter(|t| matches!(t.planned, trackeredit::Planned::Change { .. }))
        .count();
    let mut result = TrackerEditResult::default();
    let mut made = Vec::new();
    let mut last = String::new();
    let mut done = 0;
    for target in targets {
        let (trackers, changes) = match target.planned {
            trackeredit::Planned::Untouched => continue,
            trackeredit::Planned::Skip(reason) => {
                result.skipped.push(EditNote { name: target.name, reason });
                continue;
            }
            trackeredit::Planned::Change { trackers, changes } => (trackers, changes),
        };
        match apply_trackers_inner(state, target.id, trackers, true).await {
            Ok(_) => {
                result.changed += 1;
                result.trackers += changes.len();
                made.extend(changes);
                last = target.name;
            }
            Err(reason) => {
                let note = format!("Its trackers could not be changed: {reason}");
                activity::record(app, "failed", target.name.clone(), Some(note));
                result.failed.push(EditNote { name: target.name, reason });
            }
        }
        done += 1;
        let _ = app.emit("greenhouse://tracker-edit", EditProgress { done, total });
    }

    if result.changed > 0 {
        let title = match result.changed {
            1 => last,
            n => format!("{n} torrents"),
        };
        let count = match result.trackers {
            1 => "1 tracker".to_string(),
            n => format!("{n} trackers"),
        };
        let what = if edit.remove { "removed" } else { "rewritten" };
        let note = format!("{count} on {} {what}", trackeredit::hosts_phrase(&made));
        activity::record(app, "trackers", title, Some(note));
    }
    Ok(result)
}

/// The magnet link for a torrent, including every tracker it currently has.
#[tauri::command]
pub fn magnet_link(state: tauri::State<'_, AppState>, id: usize) -> CmdResult<String> {
    let handle = state
        .session()
        .get(id.into())
        .ok_or("that torrent is no longer in the session")?;
    let trackers: Vec<String> = handle
        .shared()
        .trackers
        .iter()
        .map(|u| u.to_string())
        .collect();
    Ok(magnet_for(
        &handle.info_hash().as_string(),
        handle.name().as_deref(),
        &trackers,
    ))
}

/// A torrent's .torrent file and the name to save it under, less the
/// extension.
struct TorrentFile {
    stem: String,
    bytes: Bytes,
}

/// The .torrent file of a torrent in the list, announcing to the trackers it
/// has now.
fn torrent_file(state: &AppState, id: usize) -> CmdResult<TorrentFile> {
    let handle = state
        .session()
        .get(id.into())
        .ok_or("that torrent is no longer in the session")?;
    let info_hash = handle.info_hash().as_string();
    let trackers: Vec<String> = handle
        .shared()
        .trackers
        .iter()
        .map(|u| u.to_string())
        .collect();
    // The engine's copy has every tracker change. The stored one may not.
    let bytes = handle
        .metadata
        .load()
        .as_ref()
        .map(|m| m.torrent_bytes.clone())
        .filter(|bytes| !bytes.is_empty())
        .or_else(|| {
            std::fs::read(state.paths.source_file(&info_hash))
                .ok()
                .map(Bytes::from)
        })
        .ok_or("Its details have not arrived yet, so there is no torrent file to save.")?;
    Ok(TorrentFile {
        stem: handle.name().as_deref().and_then(file_stem).unwrap_or(info_hash),
        bytes: listing_trackers(bytes, &trackers),
    })
}

/// The torrent file listing exactly `trackers`. One that does already is
/// returned as it is. Otherwise the file's own trackers keep their place,
/// ahead of the ones it has gained.
fn listing_trackers(bytes: Bytes, trackers: &[String]) -> Bytes {
    let own = torrentsrc::announced(&bytes);
    if same_trackers(&own, trackers) {
        return bytes;
    }
    let current: HashSet<String> = trackers.iter().map(|t| tracker_key(t)).collect();
    let mut listed: Vec<String> = own
        .into_iter()
        .filter(|t| current.contains(&tracker_key(t)))
        .collect();
    let kept: HashSet<String> = listed.iter().map(|t| tracker_key(t)).collect();
    let mut gained: Vec<String> = trackers
        .iter()
        .filter(|t| !kept.contains(&tracker_key(t)))
        .cloned()
        .collect();
    gained.sort();
    listed.extend(gained);
    torrentsrc::with_trackers(&bytes, &listed)
        .map(Bytes::from)
        .unwrap_or(bytes)
}

/// A torrent's name as the start of a file name that Linux and Windows both
/// accept, or None when nothing usable is left of it.
fn file_stem(name: &str) -> Option<String> {
    let mut stem: String = name
        .trim()
        .chars()
        .map(|c| if c.is_control() || r#"/\:*?"<>|"#.contains(c) { '_' } else { c })
        .collect();
    // Room for a number and the extension inside the usual 255 byte limit.
    while stem.len() > 200 {
        stem.pop();
    }
    // Windows drops trailing dots and spaces.
    let stem = stem.trim_end_matches(['.', ' ']);
    if stem.is_empty() {
        return None;
    }
    Some(if is_windows_device(stem) { format!("_{stem}") } else { stem.to_string() })
}

/// Names such as CON and LPT1 that Windows keeps for devices, whatever
/// extension follows.
fn is_windows_device(stem: &str) -> bool {
    let base = stem.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (base.len() == 4
            && (base.starts_with("COM") || base.starts_with("LPT"))
            && base.ends_with(|c: char| c.is_ascii_digit()))
}

/// The file name offered when saving a torrent's .torrent file.
#[tauri::command(async)]
pub fn torrent_file_name(state: tauri::State<'_, AppState>, id: usize) -> CmdResult<String> {
    Ok(format!("{}.torrent", torrent_file(&state, id)?.stem))
}

/// Writes a torrent's .torrent file to the path picked in the save dialog,
/// which has already asked about replacing a file that is there.
#[tauri::command]
pub async fn save_torrent_file(
    state: tauri::State<'_, AppState>,
    id: usize,
    path: String,
) -> CmdResult<String> {
    let file = torrent_file(&state, id)?;
    tokio::fs::write(&path, &file.bytes).await.map_err(err)?;
    Ok(path)
}

#[derive(Serialize)]
pub struct SavedTorrentFiles {
    /// Where each file was written.
    pub saved: Vec<String>,
    /// Torrents whose file could not be written.
    pub failed: usize,
    /// Why the last of those failed.
    pub error: Option<String>,
}

/// Writes the .torrent file of each torrent into a folder, never over a file
/// that is already there.
#[tauri::command]
pub async fn save_torrent_files(
    state: tauri::State<'_, AppState>,
    ids: Vec<usize>,
    folder: String,
) -> CmdResult<SavedTorrentFiles> {
    let mut result = SavedTorrentFiles {
        saved: Vec::new(),
        failed: 0,
        error: None,
    };
    for id in ids {
        let written = match torrent_file(&state, id) {
            Ok(file) => write_new(Path::new(&folder), &file.stem, &file.bytes).await.map_err(err),
            Err(e) => Err(e),
        };
        match written {
            Ok(path) => result.saved.push(path.to_string_lossy().into_owned()),
            Err(e) => {
                result.failed += 1;
                result.error = Some(e);
            }
        }
    }
    match result.error.clone() {
        Some(e) if result.saved.is_empty() => Err(e),
        _ => Ok(result),
    }
}

/// Writes a new .torrent file named after `stem`, numbering the name when it
/// is taken, and says where it went.
async fn write_new(folder: &Path, stem: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    use tokio::io::AsyncWriteExt;

    let mut number = 1;
    loop {
        let path = folder.join(match number {
            1 => format!("{stem}.torrent"),
            n => format!("{stem} ({n}).torrent"),
        });
        let opened = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .await;
        match opened {
            Ok(mut file) => {
                let written = match file.write_all(bytes).await {
                    Ok(()) => file.flush().await,
                    Err(e) => Err(e),
                };
                if written.is_err() {
                    drop(file);
                    let _ = tokio::fs::remove_file(&path).await;
                }
                return written.map(|()| path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && number < 999 => number += 1,
            Err(e) => return Err(e),
        }
    }
}

/// Everything needed to put a removed torrent back exactly as it was.
#[derive(Serialize, Deserialize, Clone)]
pub struct RestoreToken {
    pub info_hash: String,
    pub name: Option<String>,
    pub output_folder: String,
    pub trackers: Vec<String>,
    pub only_files: Option<Vec<usize>>,
    pub paused: bool,
    /// The id it had in the list, which is its place in the queue.
    #[serde(default)]
    pub id: Option<usize>,
}

/// Detaches a torrent but leaves the files, returning what is needed to undo it.
#[tauri::command]
pub async fn forget_torrent(
    state: tauri::State<'_, AppState>,
    id: usize,
) -> CmdResult<RestoreToken> {
    forget_inner(&state, id).await
}

pub async fn forget_inner(state: &AppState, id: usize) -> CmdResult<RestoreToken> {
    let token = restore_token(state, id).await?;
    detach(state, id).await?;
    announces::forget(&token.info_hash);
    Ok(token)
}

/// What is needed to put a torrent back as it is now, with a copy of its
/// metadata kept so that does not need the swarm.
pub async fn restore_token(state: &AppState, id: usize) -> CmdResult<RestoreToken> {
    let handle = state
        .session()
        .get(id.into())
        .ok_or("that torrent is no longer in the session")?;
    let token = RestoreToken {
        info_hash: handle.info_hash().as_string(),
        name: handle.name(),
        output_folder: handle.output_folder().to_string_lossy().into_owned(),
        trackers: handle
            .shared()
            .trackers
            .iter()
            .map(|u| u.to_string())
            .collect(),
        only_files: handle.only_files(),
        paused: handle.is_paused(),
        id: Some(id),
    };
    if let Some(bytes) = handle.metadata.load().as_ref().map(|m| m.torrent_bytes.clone()) {
        let _ = tokio::fs::write(state.paths.source_file(&token.info_hash), &bytes).await;
    }
    Ok(token)
}

/// Takes a torrent out of the session and leaves its files.
pub async fn detach(state: &AppState, id: usize) -> CmdResult<()> {
    state
        .session()
        .delete(id.into(), false)
        .await
        .map_err(|e| format!("could not remove the torrent: {e}"))
}

/// Puts a forgotten torrent back, files and all.
#[tauri::command]
pub async fn restore_torrent(
    state: tauri::State<'_, AppState>,
    token: RestoreToken,
) -> CmdResult<usize> {
    restore_inner(&state, token).await
}

pub async fn restore_inner(state: &AppState, token: RestoreToken) -> CmdResult<usize> {
    restore_with(state, token, false).await
}

/// Puts a torrent back as the token describes it. `verified` says its files
/// are exactly as the engine last checked them, so it need not check again.
pub async fn restore_with(
    state: &AppState,
    token: RestoreToken,
    verified: bool,
) -> CmdResult<usize> {
    let source = state.paths.source_file(&token.info_hash);
    let bytes = tokio::fs::read(&source).await.ok().map(Bytes::from);
    let place = Place {
        output_folder: &token.output_folder,
        only_files: &token.only_files,
        paused: token.paused,
        id: token.id,
        verified,
    };
    attach(
        state,
        &token.info_hash,
        token.name.as_deref(),
        bytes.as_ref(),
        &token.trackers,
        place,
    )
    .await
    .map(|(id, _)| id)
    .map_err(|e| format!("could not put the torrent back: {e}"))
}

/// What moving a torrent to a folder comes to.
pub enum Planned {
    /// Its files are there already.
    Already,
    /// It is still downloading into the incomplete folder, and goes to
    /// `destination` when it finishes.
    Later { destination: String },
    /// Its files move now. The row is the torrent as shown meanwhile.
    Now(Box<TorrentRow>, relocate::Plan),
}

/// Works out what moving a torrent into `base` means: which of the files in
/// its folder are its own, and where each one goes.
pub fn plan_move(state: &AppState, info_hash: &str, base: &Path) -> CmdResult<Planned> {
    if state.moving.lock().contains_key(info_hash) {
        return Err("Its files are already being moved.".into());
    }
    let handle = librqbit::api::TorrentIdOrHash::parse(info_hash)
        .ok()
        .and_then(|hash| state.session().get(hash))
        .ok_or("It is no longer in the list.")?;
    let files: Vec<(PathBuf, bool)> = handle
        .with_metadata(|m| {
            m.file_infos
                .iter()
                .map(|file| (file.relative_filename.clone(), file.attrs.padding))
                .collect()
        })
        .map_err(|_| "Its details have not arrived yet, so there is nothing to move.")?;
    let name = handle.name();
    let target = folder_in(base, name.as_deref(), files.len());

    if let Some(waiting) = state.pending_moves.lock().get(info_hash) {
        return Ok(if same_folder(Path::new(waiting), &target) {
            Planned::Already
        } else {
            Planned::Later { destination: target.to_string_lossy().into_owned() }
        });
    }

    let from = handle.output_folder().to_path_buf();
    if same_folder(&from, &target) {
        return Ok(Planned::Already);
    }
    // A folder made for this torrent alone, as one with several files gets.
    let own_folder = files.len() > 1
        && from
            .parent()
            .is_some_and(|parent| folder_in(parent, name.as_deref(), files.len()) == from);
    if own_folder && resolved(&target).starts_with(resolved(&from)) {
        return Err("That folder is inside the one being moved.".into());
    }

    let row = engine::collect_rows(&state.session())
        .into_iter()
        .find(|row| row.info_hash == info_hash)
        .ok_or("It is no longer in the list.")?;
    let shown = TorrentRow {
        state: "moving".into(),
        output_folder: target.to_string_lossy().into_owned(),
        download_speed: 0,
        upload_speed: 0,
        tracker_problem: None,
        ..row
    };
    let plan = relocate::Plan {
        from,
        to: target,
        // A padding file is never written to disk.
        files: files.into_iter().filter(|(_, padding)| !padding).map(|(file, _)| file).collect(),
        own_folder,
    };
    Ok(Planned::Now(Box::new(shown), plan))
}

/// Whether two paths name the same folder, however each is written.
fn same_folder(a: &Path, b: &Path) -> bool {
    resolved(a) == resolved(b)
}

/// A path with its links followed, as far along it as folders exist.
fn resolved(path: &Path) -> PathBuf {
    let Some(existing) = path.ancestors().find(|p| p.exists()) else {
        return path.to_path_buf();
    };
    let rest = path.strip_prefix(existing).unwrap_or(Path::new(""));
    match existing.canonicalize() {
        Ok(real) => real.join(rest),
        Err(_) => path.to_path_buf(),
    }
}

#[derive(Serialize, Default, Debug)]
pub struct MoveStarted {
    /// Torrents whose files are being moved, one after another.
    pub moving: usize,
    /// Downloads still in the incomplete folder, which go there when they
    /// finish.
    pub later: usize,
    /// Torrents whose files are there already.
    pub already: usize,
    /// Torrents that stay where they are, each with the reason.
    pub refused: Vec<MoveRefused>,
}

#[derive(Serialize, Debug)]
pub struct MoveRefused {
    pub name: String,
    pub reason: String,
}

/// Moves the files of each torrent into a folder, taking only what belongs
/// to the torrent and leaving everything else in its old folder alone.
#[tauri::command]
pub async fn move_torrents(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    ids: Vec<usize>,
    folder: String,
) -> CmdResult<MoveStarted> {
    move_torrents_inner(&app, &state, ids, folder).await
}

pub async fn move_torrents_inner<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    ids: Vec<usize>,
    folder: String,
) -> CmdResult<MoveStarted> {
    let base = PathBuf::from(folder.trim());
    if !base.is_absolute() {
        return Err("Choose a folder to move them to.".into());
    }

    let mut started = MoveStarted::default();
    let mut now = Vec::new();
    for id in ids {
        let Some(handle) = state.session().get(id.into()) else {
            continue;
        };
        let hash = handle.info_hash().as_string();
        let name = handle.name().unwrap_or_else(|| hash.clone());
        match plan_move(state, &hash, &base) {
            Ok(Planned::Already) => started.already += 1,
            Ok(Planned::Later { destination }) => {
                state.pending_moves.lock().insert(hash, destination);
                started.later += 1;
            }
            Ok(Planned::Now(_, plan)) => now.push((hash, name, plan)),
            Err(reason) => started.refused.push(MoveRefused { name, reason }),
        }
    }

    // Looking at every file can be slow on a disk that is.
    let checked = tokio::task::spawn_blocking(move || {
        let mut batch = relocate::Batch::default();
        now.into_iter()
            .map(|(hash, name, plan)| (hash, name, relocate::check(&plan, &mut batch)))
            .collect::<Vec<_>>()
    })
    .await
    .map_err(err)?;

    let mut queue = Vec::new();
    for (hash, name, outcome) in checked {
        match outcome {
            Ok(()) => queue.push(hash),
            Err(reason) => started.refused.push(MoveRefused { name, reason }),
        }
    }
    started.moving = queue.len();
    if !queue.is_empty() {
        let app = app.clone();
        tauri::async_runtime::spawn(crate::supervisor::relocate_each(app, queue, base));
    }
    Ok(started)
}

/// Which of these torrents have files that a move to `folder` would move,
/// now or once they finish.
#[tauri::command(async)]
pub fn torrents_elsewhere(
    state: tauri::State<'_, AppState>,
    ids: Vec<usize>,
    folder: String,
) -> Vec<usize> {
    elsewhere(&state, ids, Path::new(folder.trim()))
}

fn elsewhere(state: &AppState, ids: Vec<usize>, base: &Path) -> Vec<usize> {
    ids.into_iter()
        .filter(|id| {
            let hash = state.session().get((*id).into()).map(|h| h.info_hash().as_string());
            let planned = hash.map(|hash| plan_move(state, &hash, base));
            matches!(planned, Some(Ok(Planned::Later { .. } | Planned::Now(..))))
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn open_folder_falls_back_to_the_closest_existing_folder() {
        let root = std::env::temp_dir().join(format!("gh-open-{}", std::process::id()));
        let inner = root.join("inner");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(inner.join("file"), b"x").unwrap();

        assert_eq!(nearest_existing_folder(&inner), Some(inner.clone()));
        let missing = inner.join("not").join("yet");
        assert_eq!(nearest_existing_folder(&missing), Some(inner.clone()));
        assert_eq!(nearest_existing_folder(&inner.join("file")), Some(inner.clone()));

        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The exact payloads `src/lib/api.ts` sends must deserialize into the
    /// command argument types, so the two halves cannot drift apart silently.
    #[test]
    fn stage_request_matches_frontend_payload() {
        let json = serde_json::json!({ "kind": "text", "value": "magnet:?xt=urn:btih:abc" });
        let parsed: StageRequest = serde_json::from_value(json).unwrap();
        assert_eq!(parsed.kind, "text");
        assert_eq!(parsed.value, "magnet:?xt=urn:btih:abc");
    }

    #[test]
    fn commit_request_matches_frontend_payload() {
        let json = serde_json::json!({
            "token": "abc",
            "download_dir": "/home/you/Downloads",
            "start_paused": false,
            "use_auto_packs": true,
            "pack_ids": ["starter"],
            "extra_trackers": ["udp://tracker.example:1337/announce"],
            "selected_files": [0, 2],
            "label": "label-films"
        });
        let parsed: CommitRequest = serde_json::from_value(json).unwrap();
        assert_eq!(parsed.token, "abc");
        assert!(parsed.use_auto_packs);
        assert_eq!(parsed.selected_files, Some(vec![0, 2]));
        assert_eq!(parsed.label.as_deref(), Some("label-films"));
    }

    #[test]
    fn commit_request_accepts_null_file_selection() {
        let json = serde_json::json!({
            "token": "abc",
            "download_dir": "",
            "start_paused": true,
            "use_auto_packs": false,
            "pack_ids": [],
            "extra_trackers": [],
            "selected_files": null,
            "label": null
        });
        let parsed: CommitRequest = serde_json::from_value(json).unwrap();
        assert_eq!(parsed.selected_files, None);
        assert_eq!(parsed.label, None);
    }

    /// An add queued before labels existed is still read at the next launch.
    #[test]
    fn a_commit_request_saved_without_a_label_still_loads() {
        let json = serde_json::json!({
            "token": "abc",
            "download_dir": "/films",
            "start_paused": false,
            "use_auto_packs": true,
            "pack_ids": [],
            "extra_trackers": [],
            "selected_files": null
        });
        let parsed: CommitRequest = serde_json::from_value(json).unwrap();
        assert_eq!(parsed.label, None);
    }

    use std::time::Duration;
    use tauri::Listener;

    const QUIET_TRACKER: &str = "&tr=udp%3A%2F%2F127.0.0.1%3A1%2Fannounce";

    /// A mock app around a real engine. Offline, nothing leaves the machine.
    pub(crate) async fn test_app(name: &str, online: bool) -> tauri::App<tauri::test::MockRuntime> {
        test_app_bound(name, online, None).await
    }

    async fn test_app_bound(
        name: &str,
        online: bool,
        bind: Option<&str>,
    ) -> tauri::App<tauri::test::MockRuntime> {
        let root = std::env::temp_dir().join(format!("gh-add-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let session = Session::new_with_opts(
            root.join("downloads"),
            librqbit::SessionOptions {
                dht: online.then(|| librqbit::DhtSessionConfig {
                    persistence: None,
                    ..Default::default()
                }),
                persistence: None,
                listen: None,
                bind_device_name: bind.map(str::to_string),
                disable_local_service_discovery: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let mut settings = Settings::default();
        settings.packs.clear();
        settings.download_dir = root.join("downloads").to_string_lossy().into_owned();
        let paths = Paths {
            config_dir: root.join("config"),
            data_dir: root.join("data"),
            dht_file: Some(root.join("dht.json")),
        };
        std::fs::create_dir_all(paths.data_dir.join("sources")).unwrap();
        let pending_moves = settings::PendingMoves::load(paths.pending_moves_file());
        let assigned = labels::Assigned::load(paths.labels_file());

        let app = tauri::test::mock_app();
        let running = engine::Running::new(
            engine::Engine {
                session,
                bound_interface: None,
                proxy: None,
                http: Default::default(),
                blocklist_active: false,
                blocklist_loaded: None,
                warnings: vec![],
            },
            settings.clone(),
        );
        let speed = speed::Switch::load(paths.speed_file(), &settings, speed::LocalTime::now());
        app.manage(AppState {
            engine: Arc::new(engine::EngineSlot::new(running)),
            restarting: tokio::sync::Mutex::new(()),
            settings: RwLock::new(settings),
            speed: Mutex::new(speed),
            paths,
            staged: Mutex::new(HashMap::new()),
            resolving: Mutex::new(HashMap::new()),
            seeding: Mutex::new(SeedLedger::default()),
            labels: Mutex::new(assigned),
            feeds: Mutex::new(FeedsState::default()),
            queue_paused: Mutex::new(Holds::load(root.join("queue-paused.json"))),
            disk_paused: Mutex::new(Holds::load(root.join("disk-paused.json"))),
            queue_gate: tokio::sync::Mutex::new(()),
            pending_moves: Mutex::new(pending_moves),
            moving: Mutex::new(HashMap::new()),
            unfinished_moves: Mutex::new(MoveJournal::load(root.join("moving.json"))),
            move_gate: tokio::sync::Mutex::new(()),
            tracker_edits: Mutex::new(EditJournal::load(root.join("tracker-edits.json"))),
            editing_trackers: tokio::sync::Mutex::new(()),
            activity: Mutex::new(ActivityLog::load(root.join("activity.json"))),
            stream: None,
            startup_warnings: vec![],
            settings_problem: None,
            launch_arguments: Mutex::new(vec![]),
            remote: remote::Remote::load(&Paths {
                config_dir: root.join("config"),
                data_dir: root.join("data"),
                dht_file: None,
            }),
        });
        app
    }

    /// A one-byte single-file torrent, private or not.
    fn torrent_bytes(private: bool) -> Vec<u8> {
        let flag = if private { "7:privatei1e" } else { "" };
        format!(
            "d8:announce18:udp://a:1/announce4:infod6:lengthi1e4:name1:a\
             12:piece lengthi16384e6:pieces20:AAAAAAAAAAAAAAAAAAAA{flag}ee"
        )
        .into_bytes()
    }

    fn staged_file(bytes: Vec<u8>) -> Staged {
        Staged {
            kind: "file".into(),
            source: "a.torrent".into(),
            bytes: Some(Bytes::from(bytes)),
            info_hash: None,
            name: None,
            total_bytes: 0,
            trackers: Vec::new(),
            files: Vec::new(),
            skipped: Vec::new(),
            resolved: false,
            private: false,
            queued: None,
        }
    }

    #[test]
    fn the_private_flag_is_read_from_the_file() {
        tauri::async_runtime::block_on(async {
            let app = test_app("private", false).await;
            let state = app.state::<AppState>();
            for private in [false, true] {
                let staged = staged_file(torrent_bytes(private));
                let resolved = resolve(&state.session(), &staged, &[]).await.unwrap();
                assert_eq!(resolved.private, private);
                assert_eq!(resolved.files.len(), 1);
                assert_eq!(resolved.trackers, ["udp://a:1/announce"]);
            }
        });
    }

    /// Looking a link up with the packs does not make them the torrent's.
    #[test]
    fn a_link_keeps_its_own_trackers_after_a_lookup() {
        let (own, pack) = ("udp://own.example:1/announce", "udp://pack.example:2/announce");
        let found = torrentsrc::with_trackers(
            &torrent_bytes(true),
            &[own.to_string(), pack.to_string()],
        )
        .map(Bytes::from)
        .unwrap();
        let hash = "cab507494d02ebb1178b38f2e9d7be299c86b862";
        let link = Staged {
            kind: "magnet".into(),
            source: format!("magnet:?xt=urn:btih:{hash}"),
            bytes: None,
            trackers: vec![own.to_string()],
            ..staged_file(Vec::new())
        };

        assert_eq!(torrentsrc::announced(&own_file(&link, found.clone())), [own]);
        let bare = Staged { source: hash.into(), trackers: vec![], ..link.clone() };
        assert!(torrentsrc::announced(&own_file(&bare, found.clone())).is_empty());

        let address = Staged { source: "https://site.example/a.torrent".into(), ..link };
        assert_eq!(own_file(&address, found.clone()), found);
        assert_eq!(own_file(&staged_file(found.to_vec()), found.clone()), found);
    }

    #[test]
    fn folder_names_stay_inside_their_parent() {
        let name = |n: &str| folder_name(n, false);
        assert_eq!(name("Some Release").as_deref(), Some("Some Release"));
        assert_eq!(name("a/b\\c").as_deref(), Some("a_b_c"));
        assert_eq!(name("..").as_deref(), Some("__"));
        assert_eq!(name(".").as_deref(), Some("_"));
        assert_eq!(name("Film: Part 1?").as_deref(), Some("Film: Part 1?"));
        assert_eq!(name(""), None);

        let windows = |n: &str| folder_name(n, true);
        assert_eq!(windows("Film: Part 1?").as_deref(), Some("Film_ Part 1_"));
        assert_eq!(windows("ends with a dot.").as_deref(), Some("ends with a dot"));
        assert_eq!(windows("..").as_deref(), None);
        assert_eq!(windows("NUL").as_deref(), Some("_NUL"));

        let staged = Staged {
            name: Some("..".into()),
            files: vec![
                StagedFile { index: 0, name: "a".into(), components: vec![], length: 1 },
                StagedFile { index: 1, name: "b".into(), components: vec![], length: 1 },
            ],
            ..staged_file(Vec::new())
        };
        let inside = PathBuf::from(explicit_output_folder("/dl", &staged));
        assert!(inside.starts_with("/dl"));
        assert!(inside.components().all(|c| !matches!(c, std::path::Component::ParentDir)));
    }

    #[test]
    fn a_private_torrent_keeps_only_its_own_trackers() {
        let settings = Settings::default();
        let own = vec!["https://private.example/announce?passkey=abc".to_string()];
        let staged = Staged {
            trackers: own.clone(),
            private: true,
            ..staged_file(Vec::new())
        };
        let request = CommitRequest {
            use_auto_packs: true,
            pack_ids: vec!["starter".into()],
            extra_trackers: vec!["udp://open.example:1337/announce".into()],
            ..commit_request("t")
        };
        assert_eq!(trackers_for(&settings, &staged, &request), own);

        let public = Staged {
            private: false,
            ..staged
        };
        assert!(trackers_for(&settings, &public, &request).len() > own.len());
    }

    /// Packs ticked in the add sheet are attached even when they are not
    /// attached to every new torrent.
    #[test]
    fn packs_ticked_in_the_add_sheet_are_attached() {
        let settings = Settings { auto_apply_trackers: false, ..Default::default() };
        let staged = staged_file(Vec::new());
        let ticked = CommitRequest { use_auto_packs: true, ..commit_request("t") };

        assert!(!trackers_for(&settings, &staged, &ticked).is_empty());
        assert!(trackers_for(&settings, &staged, &commit_request("t")).is_empty());
        assert!(settings.active_trackers().is_empty());
    }

    fn commit_request(token: &str) -> CommitRequest {
        CommitRequest {
            token: token.into(),
            download_dir: String::new(),
            start_paused: true,
            use_auto_packs: false,
            pack_ids: vec![],
            extra_trackers: vec![],
            selected_files: None,
            label: None,
        }
    }

    async fn stage_magnet(app: &tauri::App<tauri::test::MockRuntime>, magnet: String) -> String {
        let request = StageRequest { kind: "text".into(), value: magnet };
        stage_source(app.state(), request).await.unwrap().token
    }

    fn events(
        app: &tauri::App<tauri::test::MockRuntime>,
        name: &str,
    ) -> tokio::sync::mpsc::UnboundedReceiver<String> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        app.listen(name, move |event| {
            let _ = tx.send(event.payload().to_string());
        });
        rx
    }

    /// Adding a magnet nobody answers for returns at once, shows up as
    /// pending, and cancelling it stops the lookup and wakes anything waiting.
    #[test]
    fn unanswered_magnet_is_queued_and_can_be_cancelled() {
        tauri::async_runtime::block_on(async {
            let app = test_app("quiet", false).await;
            let magnet =
                format!("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Quiet{QUIET_TRACKER}");
            let token = stage_magnet(&app, magnet).await;

            let sheet = tauri::async_runtime::spawn({
                let (handle, token) = (app.handle().clone(), token.clone());
                async move { resolve_staged(handle.clone(), handle.state(), token).await.map(|_| ()) }
            });

            let committed = tokio::time::timeout(
                Duration::from_secs(2),
                commit_staged(app.handle().clone(), app.state(), commit_request(&token)),
            )
            .await
            .expect("commit must not wait for the swarm")
            .unwrap();
            assert!(committed.pending);
            assert_eq!(committed.id, None);

            let state = app.state::<AppState>();
            let pending = pending_adds(&state);
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0].name, "Quiet");
            assert_eq!(state.resolving.lock().len(), 1);

            discard_staged(app.state(), token);
            assert!(pending_adds(&state).is_empty());
            assert!(state.resolving.lock().is_empty());
            let waited = tokio::time::timeout(Duration::from_secs(2), sheet).await;
            assert!(waited.expect("the sheet must be released").unwrap().is_err());
        });
    }

    /// A queued add whose lookup fails reports the failure and cleans up.
    #[test]
    fn failed_lookup_reports_and_clears_the_queued_add() {
        tauri::async_runtime::block_on(async {
            let app = test_app("fail", false).await;
            let mut failed = events(&app, "greenhouse://add-failed");
            let magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Nowhere";
            let token = stage_magnet(&app, magnet.into()).await;

            let committed = commit_staged(app.handle().clone(), app.state(), commit_request(&token))
                .await
                .unwrap();
            assert!(committed.pending);

            let payload = tokio::time::timeout(Duration::from_secs(5), failed.recv())
                .await
                .expect("the failure must be reported")
                .unwrap();
            assert!(payload.contains("Nowhere"), "{payload}");
            let state = app.state::<AppState>();
            let log = state.activity.lock().list();
            assert_eq!((log[0].kind.as_str(), log[0].title.as_str()), ("failed", "Nowhere"));
            assert!(state.staged.lock().is_empty());
            assert!(state.resolving.lock().is_empty());
        });
    }

    /// Uses the network: a magnet confirmed before its metadata arrives is
    /// added on its own once a peer answers.
    #[test]
    #[ignore]
    fn queued_magnet_is_added_once_metadata_arrives() {
        tauri::async_runtime::block_on(async {
            let app = test_app("live", true).await;
            let mut added = events(&app, "greenhouse://added");
            let magnet = "magnet:?xt=urn:btih:dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c&dn=Big+Buck+Bunny";
            let token = stage_magnet(&app, magnet.into()).await;

            let committed = commit_staged(app.handle().clone(), app.state(), commit_request(&token))
                .await
                .unwrap();
            assert!(committed.pending);

            let payload = tokio::time::timeout(Duration::from_secs(90), added.recv())
                .await
                .expect("no peer answered in time")
                .unwrap();
            assert!(payload.contains("\"pending\":false"), "{payload}");
            let state = app.state::<AppState>();
            assert_eq!(engine::collect_rows(&state.session()).len(), 1);
            assert!(state.staged.lock().is_empty());
            assert!(pending_adds(&state).is_empty());
        });
    }

    fn rss(items: &[(&str, &str)]) -> String {
        let body: String = items
            .iter()
            .map(|(guid, title)| {
                format!(
                    "<item><title>{title}</title><guid>{guid}</guid>\
                     <link>magnet:?xt=urn:btih:{guid:0>40}&amp;dn={guid}{}</link></item>",
                    QUIET_TRACKER.replace('&', "&amp;")
                )
            })
            .collect();
        format!("<rss version=\"2.0\"><channel><title>t</title>{body}</channel></rss>")
    }

    /// Checking a feed queues new items that pass its filters, and only those.
    #[test]
    fn a_feed_queues_new_matching_items() {
        tauri::async_runtime::block_on(async {
            let app = test_app("feeds", false).await;
            let state = app.state::<AppState>();

            let served = Arc::new(Mutex::new(rss(&[("1", "Show E01 1080p")])));
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let router = axum::Router::new().route(
                "/feed",
                axum::routing::get({
                    let served = served.clone();
                    move || async move { served.lock().clone() }
                }),
            );
            tokio::spawn(async move { axum::serve(listener, router).await });

            let feed = feeds::Feed {
                id: "shows".into(),
                name: "Shows".into(),
                url: format!("http://127.0.0.1:{port}/feed"),
                enabled: true,
                must_contain: "1080p".into(),
                download_dir: "/films".into(),
                ..Default::default()
            };

            let first = feeds::check(app.handle(), &feed).await;
            assert_eq!(first.error, None);
            assert_eq!(first.items.len(), 1);
            assert!(pending_adds(&state).is_empty(), "the backlog was downloaded");

            *served.lock() = rss(&[("3", "Show E02 480p"), ("2", "Show E02 1080p"), ("1", "Show E01 1080p")]);
            let second = feeds::check(app.handle(), &feed).await;
            let pending = pending_adds(&state);
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0].name, "2");
            assert!(second.items.iter().find(|i| i.guid == "2").unwrap().added);
            let queued = state.staged.lock()[&pending[0].token].queued.clone().unwrap();
            assert_eq!(queued.request.download_dir, "/films");

            feeds::check(app.handle(), &feed).await;
            assert_eq!(pending_adds(&state).len(), 1, "added twice");

            feeds::add_item(app.handle(), &feed, "3").unwrap();
            assert_eq!(pending_adds(&state).len(), 2);

            let gone = feeds::Feed { url: format!("http://127.0.0.1:{port}/missing"), ..feed };
            assert!(feeds::check(app.handle(), &gone).await.error.unwrap().contains("404"));
        });
    }

    #[test]
    fn the_configured_player_wins_over_installed_ones() {
        let has_vlc = |p: &str| (p == "vlc").then(|| p.to_string());
        assert_eq!(player_command("", has_vlc), Some(vec!["vlc".to_string()]));
        assert_eq!(
            player_command("  mpv --fs ", has_vlc),
            Some(vec!["mpv".to_string(), "--fs".to_string()])
        );
        assert_eq!(player_command("", |_| None), None);
    }

    /// A player can read any part of a file through the local stream server,
    /// and nothing is served without the secret in the address.
    #[test]
    fn files_stream_by_byte_range() {
        tauri::async_runtime::block_on(async {
            let app = test_app("stream", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();

            let content: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
            let payload = root.join("seeded");
            std::fs::create_dir_all(&payload).unwrap();
            std::fs::write(payload.join("film.mkv"), &content).unwrap();
            let torrent = librqbit::create_torrent(
                &payload,
                librqbit::CreateTorrentOptions { name: None, trackers: vec![], piece_length: None },
                &librqbit::spawn_utils::BlockingSpawner::new(1),
            )
            .await
            .unwrap()
            .as_bytes()
            .unwrap();
            let added = state
                .session()
                .add_torrent(
                    AddTorrent::from_bytes(torrent),
                    Some(AddTorrentOptions {
                        overwrite: true,
                        output_folder: Some(payload.to_string_lossy().into_owned()),
                        ..Default::default()
                    }),
                )
                .await
                .unwrap();
            let (id, info_hash) = match added {
                AddTorrentResponse::Added(id, handle) => {
                    handle.wait_until_initialized().await.unwrap();
                    (id, handle.info_hash().as_string())
                }
                _ => panic!("not added"),
            };

            let server = crate::stream::start(state.engine.clone()).await.unwrap();
            let url = server.url(&info_hash, 0, "film.mkv");
            let part = reqwest::Client::new()
                .get(&url)
                .header("Range", "bytes=1000-1999")
                .send()
                .await
                .unwrap();
            assert_eq!(part.status(), 206);
            assert_eq!(part.headers()["content-range"], "bytes 1000-1999/200000");
            assert_eq!(part.bytes().await.unwrap().as_ref(), &content[1000..2000]);

            let whole = reqwest::get(&url).await.unwrap();
            assert_eq!(whole.status(), 200);
            assert_eq!(whole.bytes().await.unwrap().as_ref(), content.as_slice());

            let port_end = url[7..].find('/').unwrap() + 7;
            let wrong = format!("{}/not-the-token/{info_hash}/0/film.mkv", &url[..port_end]);
            assert_eq!(reqwest::get(&wrong).await.unwrap().status(), 404);

            // The address still works once the torrent has been taken out of
            // the session and put back, as a move or a tracker change does.
            let token = forget_inner(&state, id).await.unwrap();
            assert_eq!(reqwest::get(&url).await.unwrap().status(), 404);
            let again = restore_inner(&state, token).await.unwrap();
            let handle = state.session().get(again.into()).unwrap();
            handle.wait_until_initialized().await.unwrap();
            assert_eq!(reqwest::get(&url).await.unwrap().status(), 200);
        });
    }

    /// Uses the network: the start of a video that has only just been added
    /// can be read straight away, because the engine fetches it first.
    #[test]
    #[ignore]
    fn an_unfinished_file_streams_from_the_swarm() {
        tauri::async_runtime::block_on(async {
            let app = test_app("live-stream", true).await;
            let state = app.state::<AppState>();
            let magnet = "magnet:?xt=urn:btih:dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c&dn=Big+Buck+Bunny";
            let added = state
                .session()
                .add_torrent(AddTorrent::from_url(magnet), Some(AddTorrentOptions { overwrite: true, ..Default::default() }))
                .await
                .unwrap();
            let AddTorrentResponse::Added(id, handle) = added else { panic!("not added") };
            handle.wait_until_initialized().await.unwrap();

            let details = state.api().api_torrent_details(id.into()).unwrap();
            let files = details.files.unwrap();
            let (index, video) = files.iter().enumerate().max_by_key(|(_, f)| f.length).unwrap();
            assert!(handle.stats().file_progress[index] < video.length, "already downloaded");

            let server = crate::stream::start(state.engine.clone()).await.unwrap();
            let info_hash = handle.info_hash().as_string();
            let response = reqwest::Client::new()
                .get(server.url(&info_hash, index, &video.name))
                .header("Range", "bytes=0-262143")
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), 206);
            let body = tokio::time::timeout(Duration::from_secs(90), response.bytes())
                .await
                .expect("the start of the file never arrived")
                .unwrap();
            assert_eq!(body.len(), 262_144);
            let _ = state.session().delete(id.into(), true).await;
        });
    }

    /// A magnet still waiting for peers comes back after a restart, with the
    /// choices made for it, and stops coming back once it is cancelled.
    #[test]
    fn queued_magnets_survive_a_restart() {
        tauri::async_runtime::block_on(async {
            let first = test_app("queue-a", false).await;
            let magnet =
                format!("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Patient{QUIET_TRACKER}");
            let token = stage_magnet(&first, magnet).await;
            let mut request = commit_request(&token);
            request.download_dir = "/somewhere/else".into();
            commit_staged(first.handle().clone(), first.state(), request).await.unwrap();

            let second = test_app("queue-b", false).await;
            let (from, to) = (first.state::<AppState>(), second.state::<AppState>());
            std::fs::copy(from.paths.queued_file(), to.paths.queued_file()).unwrap();
            restore_queue(second.handle());

            let pending = pending_adds(&to);
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0].name, "Patient");
            assert_eq!(to.resolving.lock().len(), 1);
            let kept = to.staged.lock()[&pending[0].token].queued.clone().unwrap();
            assert_eq!(kept.request.download_dir, "/somewhere/else");

            discard_staged(second.state(), pending[0].token.clone());
            assert_eq!(std::fs::read_to_string(to.paths.queued_file()).unwrap(), "[]");
        });
    }

    /// An engine for restart tests: offline, but it remembers its torrents.
    async fn persistent_engine(root: PathBuf, settings: Settings) -> anyhow::Result<engine::Engine> {
        anyhow::ensure!(settings.listen_port != 1, "port 1 is not ours to take");
        let session = Session::new_with_opts(
            root.join("downloads"),
            librqbit::SessionOptions {
                dht: None,
                listen: None,
                disable_local_service_discovery: true,
                fastresume: true,
                persistence: Some(librqbit::SessionPersistenceConfig::Json {
                    folder: Some(root.join("session")),
                }),
                ..Default::default()
            },
        )
        .await?;
        Ok(engine::Engine {
            session,
            bound_interface: Some(format!("port-{}", settings.listen_port)),
            proxy: None,
            http: Default::default(),
            blocklist_active: false,
            blocklist_loaded: None,
            warnings: vec![],
        })
    }

    /// Restarting the engine swaps it for a new one without losing torrents or
    /// the magnets still waiting, and bad settings fall back to the last good ones.
    #[test]
    fn the_engine_restarts_in_place() {
        tauri::async_runtime::block_on(async {
            let app = test_app("restart", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            let build = |settings: Settings| persistent_engine(root.clone(), settings);
            restart_engine_with(app.handle(), &state, build).await.unwrap();

            let payload = root.join("payload");
            std::fs::create_dir_all(&payload).unwrap();
            std::fs::write(payload.join("a.bin"), vec![7u8; 40_000]).unwrap();
            let torrent = librqbit::create_torrent(
                &payload,
                librqbit::CreateTorrentOptions { name: None, trackers: vec![], piece_length: None },
                &librqbit::spawn_utils::BlockingSpawner::new(1),
            )
            .await
            .unwrap()
            .as_bytes()
            .unwrap();
            let added = add_file_with_defaults(&state, "a".into(), torrent).await.unwrap();
            let magnet =
                format!("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Waiting{QUIET_TRACKER}");
            let token = stage_magnet(&app, magnet).await;
            commit_staged(app.handle().clone(), app.state(), commit_request(&token)).await.unwrap();

            let before = state.session();
            state.settings.write().listen_port = 4242;
            let info = restart_engine_with(app.handle(), &state, build).await.unwrap();

            assert!(!Arc::ptr_eq(&before, &state.session()));
            assert_eq!(info.bound_interface.as_deref(), Some("port-4242"));
            assert!(info.warnings.is_empty());
            let rows = engine::collect_rows(&state.session());
            assert_eq!(rows.len(), 1);
            assert_eq!(Some(rows[0].id), added.id);
            assert_ne!(rows[0].state, "paused");
            assert_eq!(pending_adds(&state).len(), 1);
            assert_eq!(state.resolving.lock().len(), 1);

            state.settings.write().listen_port = 1;
            let info = restart_engine_with(app.handle(), &state, build).await.unwrap();
            assert_eq!(info.bound_interface.as_deref(), Some("port-4242"));
            assert!(info.warnings[0].contains("previous ones are still in use"));
            assert_eq!(engine::collect_rows(&state.session()).len(), 1);
        });
    }

    #[test]
    fn launch_arguments_are_handed_over_once() {
        tauri::async_runtime::block_on(async {
            let app = test_app("launch-args", false).await;
            let link = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567".to_string();
            *app.state::<AppState>().launch_arguments.lock() = vec![link.clone()];

            assert_eq!(take_launch_arguments(app.state()), vec![link]);
            assert!(take_launch_arguments(app.state()).is_empty());
        });
    }

    /// A port that cannot be opened at launch gives way to a free one, with a
    /// warning, instead of stopping the app from starting.
    #[test]
    fn a_taken_port_does_not_stop_the_launch() {
        tauri::async_runtime::block_on(async {
            let root = std::env::temp_dir().join(format!("gh-launch-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let build = |settings: Settings| persistent_engine(root.clone(), settings);

            let taken = Settings { listen_port: 1, ..Default::default() };
            let (engine, applied) = start_engine_with(&taken, build).await.unwrap();
            assert_eq!(applied.listen_port, 0);
            assert!(engine.warnings[0].contains("Port 1"), "{:?}", engine.warnings);
            engine.session.stop().await;

            let fine = Settings { listen_port: 4242, ..Default::default() };
            let (engine, applied) = start_engine_with(&fine, build).await.unwrap();
            assert_eq!(applied.listen_port, 4242);
            assert!(engine.warnings.is_empty());
        });
    }

    /// Uses the network: the real engine comes back on the same port.
    #[test]
    #[ignore]
    fn the_real_engine_restarts_on_its_port() {
        tauri::async_runtime::block_on(async {
            let app = test_app("real-restart", false).await;
            let state = app.state::<AppState>();
            let port = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();
            {
                let mut settings = state.settings.write();
                settings.listen_port = port;
                settings.enable_upnp = false;
            }
            std::fs::create_dir_all(state.paths.session_dir()).unwrap();
            let paths = state.paths.clone();
            let build = |settings: Settings| {
                let paths = paths.clone();
                let limits = speed::in_force(&settings, false);
                async move { engine::build_session(&paths, &settings, limits).await }
            };

            restart_engine_with(app.handle(), &state, build).await.unwrap();
            assert_eq!(state.session().announce_port(), Some(port));
            let first = state.session();

            let info = restart_engine_with(app.handle(), &state, build).await.unwrap();
            assert!(info.warnings.is_empty(), "{:?}", info.warnings);
            assert!(!Arc::ptr_eq(&first, &state.session()));
            assert_eq!(state.session().announce_port(), Some(port));
        });
    }

    /// A download folder changed in the settings is used straight away, not
    /// only after the engine next starts.
    #[test]
    fn a_changed_download_folder_applies_to_the_next_add() {
        tauri::async_runtime::block_on(async {
            let app = test_app("folder", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            let payload = root.join("payload");
            std::fs::create_dir_all(&payload).unwrap();
            std::fs::write(payload.join("a.bin"), b"some bytes").unwrap();
            let torrent = librqbit::create_torrent(
                &payload,
                librqbit::CreateTorrentOptions { name: None, trackers: vec![], piece_length: None },
                &librqbit::spawn_utils::BlockingSpawner::new(1),
            )
            .await
            .unwrap()
            .as_bytes()
            .unwrap();

            let elsewhere = root.join("elsewhere").to_string_lossy().into_owned();
            {
                let mut settings = state.settings.write();
                settings.download_dir = elsewhere.clone();
                settings.start_paused = true;
            }
            add_file_with_defaults(&state, "a".into(), torrent).await.unwrap();
            assert_eq!(engine::collect_rows(&state.session())[0].output_folder, elsewhere);
        });
    }

    /// Adding a torrent that is already in the session says so, and does not
    /// schedule its files to be moved somewhere new.
    #[test]
    fn adding_a_torrent_twice_is_reported_not_repeated() {
        tauri::async_runtime::block_on(async {
            let app = test_app("twice", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            let payload = root.join("payload");
            std::fs::create_dir_all(&payload).unwrap();
            std::fs::write(payload.join("a.bin"), b"some bytes").unwrap();
            let torrent = librqbit::create_torrent(
                &payload,
                librqbit::CreateTorrentOptions { name: None, trackers: vec![], piece_length: None },
                &librqbit::spawn_utils::BlockingSpawner::new(1),
            )
            .await
            .unwrap()
            .as_bytes()
            .unwrap();
            state.settings.write().start_paused = true;

            let first = add_file_with_defaults(&state, "a".into(), torrent.clone()).await.unwrap();
            assert!(!first.already);

            state.settings.write().incomplete_dir = root.join("partial").to_string_lossy().into_owned();
            let second = add_file_with_defaults(&state, "a".into(), torrent).await.unwrap();
            assert!(second.already);
            assert_eq!(second.id, first.id);
            assert_eq!(engine::collect_rows(&state.session()).len(), 1);
            assert!(state.pending_moves.lock().is_empty());
        });
    }

    /// A torrent taken out of the incomplete folder and added again without
    /// one does not keep the old move.
    #[test]
    fn a_fresh_add_drops_the_move_left_by_an_earlier_one() {
        tauri::async_runtime::block_on(async {
            let app = test_app("stale-move", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            {
                let mut settings = state.settings.write();
                settings.start_paused = true;
                settings.incomplete_dir = root.join("partial").to_string_lossy().into_owned();
            }
            let torrent = make_torrent(&root, "payload", b"some bytes", &[]).await;
            let moves = || state.pending_moves.lock();

            let added = add_file_with_defaults(&state, "a".into(), torrent.clone()).await.unwrap();
            assert!(!moves().is_empty());
            forget_inner(&state, added.id.unwrap()).await.unwrap();
            assert!(!moves().is_empty(), "putting it back still needs the move");

            state.settings.write().incomplete_dir.clear();
            add_file_with_defaults(&state, "a".into(), torrent).await.unwrap();
            assert!(moves().is_empty());
        });
    }

    async fn make_torrent(dir: &Path, name: &str, contents: &[u8], trackers: &[&str]) -> Bytes {
        let payload = dir.join(name);
        std::fs::create_dir_all(&payload).unwrap();
        std::fs::write(payload.join("a.bin"), contents).unwrap();
        std::fs::write(payload.join("b.bin"), contents).unwrap();
        librqbit::create_torrent(
            &payload,
            librqbit::CreateTorrentOptions {
                name: None,
                trackers: trackers.iter().map(|t| t.to_string()).collect(),
                piece_length: None,
            },
            &librqbit::spawn_utils::BlockingSpawner::new(1),
        )
        .await
        .unwrap()
        .as_bytes()
        .unwrap()
    }

    /// An automatic add where every file is a skipped type adds nothing.
    #[test]
    fn nothing_is_added_when_every_file_is_skipped() {
        tauri::async_runtime::block_on(async {
            let app = test_app("all-skipped", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            state.settings.write().skip_types = vec!["bin".into()];
            let torrent = make_torrent(&root, "payload", b"some bytes", &[]).await;

            let Err(error) = add_file_with_defaults(&state, "a".into(), torrent).await else {
                panic!("it was added");
            };
            assert!(error.contains("skip"), "{error}");
            assert!(engine::collect_rows(&state.session()).is_empty());
        });
    }

    /// Two torrents with the same name download into separate folders.
    #[test]
    fn same_named_torrents_do_not_share_an_incomplete_folder() {
        tauri::async_runtime::block_on(async {
            let app = test_app("same-name", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            {
                let mut settings = state.settings.write();
                settings.start_paused = true;
                settings.incomplete_dir = root.join("partial").to_string_lossy().into_owned();
            }
            let one = make_torrent(&root.join("one"), "Release", b"first", &[]).await;
            let two = make_torrent(&root.join("two"), "Release", b"second", &[]).await;
            add_file_with_defaults(&state, "one".into(), one).await.unwrap();
            add_file_with_defaults(&state, "two".into(), two).await.unwrap();

            let rows = engine::collect_rows(&state.session());
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0].name, rows[1].name);
            assert_ne!(rows[0].output_folder, rows[1].output_folder);
        });
    }

    fn trackers_of(state: &AppState, id: usize) -> Vec<String> {
        let handle = state.session().get(id.into()).unwrap();
        let mut list: Vec<String> = handle.shared().trackers.iter().map(|u| u.to_string()).collect();
        list.sort();
        list
    }

    /// Trackers added to a torrent file survive a restart, and ones the file
    /// came with can be removed.
    #[test]
    fn trackers_can_be_removed_and_survive_a_restart() {
        tauri::async_runtime::block_on(async {
            let app = test_app("tracker-file", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            let build = |settings: Settings| persistent_engine(root.clone(), settings);
            restart_engine_with(app.handle(), &state, build).await.unwrap();

            let own = "udp://own.example:1/announce";
            let pack = "udp://pack.example:2/announce";
            let fresh = "udp://fresh.example:3/announce";
            {
                let mut settings = state.settings.write();
                settings.start_paused = true;
                settings.packs = vec![settings::TrackerPack {
                    enabled: true,
                    trackers: vec![pack.into()],
                    ..Default::default()
                }];
            }
            let torrent = make_torrent(&root, "payload", b"some bytes", &[own]).await;
            let id = add_file_with_defaults(&state, "a".into(), torrent).await.unwrap().id.unwrap();
            assert_eq!(trackers_of(&state, id), vec![own, pack]);

            restart_engine_with(app.handle(), &state, build).await.unwrap();
            assert_eq!(trackers_of(&state, id), vec![own, pack]);

            let applied = apply_trackers_inner(&state, id, vec![fresh.into()], true).await.unwrap();
            assert_eq!(applied.tracker_count, 1);
            assert_eq!(trackers_of(&state, applied.id), vec![fresh]);

            restart_engine_with(app.handle(), &state, build).await.unwrap();
            assert_eq!(trackers_of(&state, applied.id), vec![fresh]);
        });
    }

    /// The trackers a saved .torrent file announces to, and its info hash.
    fn saved(path: &Path) -> (Vec<String>, String) {
        let bytes = std::fs::read(path).unwrap();
        let mut trackers = torrentsrc::announced(&bytes);
        trackers.sort();
        let hash = librqbit::torrent_from_bytes(&bytes).unwrap().info_hash.as_string();
        (trackers, hash)
    }

    /// A saved torrent file is the same torrent with the trackers it has now.
    #[test]
    fn a_saved_torrent_file_carries_the_current_trackers() {
        tauri::async_runtime::block_on(async {
            let app = test_app("save-file", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            let own = "udp://own.example:1/announce";
            let pack = "udp://pack.example:2/announce";
            let fresh = "udp://fresh.example:3/announce";
            {
                let mut settings = state.settings.write();
                settings.start_paused = true;
                settings.packs = vec![settings::TrackerPack {
                    enabled: true,
                    trackers: vec![pack.into()],
                    ..Default::default()
                }];
            }
            let torrent = make_torrent(&root, "payload", b"some bytes", &[own]).await;
            let id = add_file_with_defaults(&state, "a".into(), torrent).await.unwrap().id.unwrap();
            let hash = state.session().get(id.into()).unwrap().info_hash().as_string();
            let path = root.join("chosen.torrent");
            let chosen = path.to_string_lossy().into_owned();

            assert_eq!(torrent_file_name(app.state(), id).unwrap(), "payload.torrent");
            let written = save_torrent_file(app.state(), id, chosen.clone()).await.unwrap();
            assert_eq!(written, chosen);
            assert_eq!(saved(&path), (vec![own.to_string(), pack.to_string()], hash.clone()));

            let id = apply_trackers_inner(&state, id, vec![fresh.into()], true).await.unwrap().id;
            save_torrent_file(app.state(), id, chosen).await.unwrap();
            assert_eq!(saved(&path), (vec![fresh.to_string()], hash));
        });
    }

    /// Without the engine's copy the stored one is saved, brought up to date.
    /// With neither there is nothing to save.
    #[test]
    fn a_torrent_without_its_details_cannot_be_saved() {
        tauri::async_runtime::block_on(async {
            let app = test_app("save-no-details", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            state.settings.write().start_paused = true;
            let own = "udp://own.example:1/announce";
            let fresh = "udp://fresh.example:3/announce";
            let torrent = make_torrent(&root, "payload", b"some bytes", &[own]).await;
            let added = add_file_with_defaults(&state, "a".into(), torrent.clone()).await.unwrap();
            let id = apply_trackers_inner(&state, added.id.unwrap(), vec![fresh.into()], true)
                .await
                .unwrap()
                .id;
            let handle = state.session().get(id.into()).unwrap();
            let hash = handle.info_hash().as_string();
            let stored = state.paths.source_file(&hash);
            let path = root.join("chosen.torrent");
            let chosen = path.to_string_lossy().into_owned();

            // As if the details had not arrived, with a stored copy that
            // still lists the tracker the file came with.
            handle.metadata.store(None);
            std::fs::write(&stored, &torrent).unwrap();
            save_torrent_file(app.state(), id, chosen.clone()).await.unwrap();
            assert_eq!(saved(&path), (vec![fresh.to_string()], hash));

            std::fs::remove_file(&stored).unwrap();
            std::fs::remove_file(&path).unwrap();
            let refused = save_torrent_file(app.state(), id, chosen).await.unwrap_err();
            assert!(refused.contains("details"), "{refused}");
            assert!(torrent_file_name(app.state(), id).is_err());
            assert!(!path.exists());
        });
    }

    /// Saving several torrents gives each its own file and leaves alone a
    /// file that is in the folder already.
    #[test]
    fn several_torrent_files_are_saved_side_by_side() {
        tauri::async_runtime::block_on(async {
            let app = test_app("save-several", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            state.settings.write().start_paused = true;
            let one = make_torrent(&root.join("one"), "Release", b"first", &[]).await;
            let two = make_torrent(&root.join("two"), "Release", b"second", &[]).await;
            let one = add_file_with_defaults(&state, "one".into(), one).await.unwrap().id.unwrap();
            let two = add_file_with_defaults(&state, "two".into(), two).await.unwrap().id.unwrap();
            let folder = root.join("saved");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("Release.torrent"), b"mine").unwrap();
            let into = folder.to_string_lossy().into_owned();

            let result = save_torrent_files(app.state(), vec![one, two, 999], into.clone())
                .await
                .unwrap();

            let second = folder.join("Release (2).torrent");
            let third = folder.join("Release (3).torrent");
            assert_eq!(
                result.saved,
                vec![second.to_string_lossy(), third.to_string_lossy()]
            );
            assert_eq!(result.failed, 1);
            assert!(result.error.unwrap().contains("no longer"));
            assert_eq!(std::fs::read(folder.join("Release.torrent")).unwrap(), b"mine");
            let hash = |id: usize| state.session().get(id.into()).unwrap().info_hash().as_string();
            assert_eq!(saved(&second).1, hash(one));
            assert_eq!(saved(&third).1, hash(two));

            let Err(error) = save_torrent_files(app.state(), vec![999], into).await else {
                panic!("a failure was reported as a success");
            };
            assert!(error.contains("no longer"));
        });
    }

    /// A torrent's own trackers stay first in a saved file, so a client that
    /// reads only the first one still finds the tracker it came with.
    #[test]
    fn a_saved_torrent_file_lists_its_own_trackers_first() {
        let bare = b"d4:infod6:lengthi1e4:name1:a12:piece lengthi16384e6:pieces20:AAAAAAAAAAAAAAAAAAAAee";
        let own = ["udp://z-own.example:1/announce", "udp://m-own.example:1/announce"]
            .map(String::from);
        let file = Bytes::from(torrentsrc::with_trackers(bare, &own).unwrap());
        let now = [
            "udp://b-pack.example:2/announce",
            "UDP://M-OWN.example:1/announce",
            "udp://z-own.example:1/announce",
            "udp://a-pack.example:2/announce",
        ]
        .map(String::from);

        let saved = listing_trackers(file.clone(), &now);

        assert_eq!(
            torrentsrc::announced(&saved),
            [
                "udp://z-own.example:1/announce",
                "udp://m-own.example:1/announce",
                "udp://a-pack.example:2/announce",
                "udp://b-pack.example:2/announce",
            ]
        );
        // One that was dropped since does not come back.
        let fewer = listing_trackers(file.clone(), &now[2..]);
        assert_eq!(
            torrentsrc::announced(&fewer),
            ["udp://z-own.example:1/announce", "udp://a-pack.example:2/announce"]
        );
        assert_eq!(listing_trackers(file.clone(), &own), file);
    }

    #[test]
    fn torrent_file_names_suit_linux_and_windows() {
        assert_eq!(file_stem(r#"a/b\c:d*e?f"g<h>i|j"#).as_deref(), Some("a_b_c_d_e_f_g_h_i_j"));
        assert_eq!(file_stem("  Some Release. . ").as_deref(), Some("Some Release"));
        assert_eq!(file_stem("tab\there").as_deref(), Some("tab_here"));
        assert_eq!(file_stem("con").as_deref(), Some("_con"));
        assert_eq!(file_stem("NUL.2024").as_deref(), Some("_NUL.2024"));
        assert_eq!(file_stem("lpt1").as_deref(), Some("_lpt1"));
        assert_eq!(file_stem("console").as_deref(), Some("console"));
        assert_eq!(file_stem(".."), None);
        assert_eq!(file_stem("   "), None);
        assert_eq!(file_stem(&"é".repeat(300)).unwrap().len(), 200);
    }

    /// Adding trackers to several torrents says which ones failed, and leaves
    /// alone the ones that have them already.
    #[test]
    fn bulk_trackers_count_failures_and_skip_what_is_unchanged() {
        tauri::async_runtime::block_on(async {
            let app = test_app("bulk-trackers", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            state.settings.write().start_paused = true;
            let tracker = "udp://pack.example:2/announce";
            let has = make_torrent(&root.join("one"), "One", b"first", &[tracker]).await;
            let lacks = make_torrent(&root.join("two"), "Two", b"second", &[]).await;
            let has = add_file_with_defaults(&state, "one".into(), has).await.unwrap().id.unwrap();
            let lacks = add_file_with_defaults(&state, "two".into(), lacks).await.unwrap().id.unwrap();

            let result = apply_to_each(&state, vec![has, lacks, 999], vec![tracker.to_uppercase()])
                .await
                .unwrap();

            assert_eq!((result.changed, result.unchanged, result.failed), (1, 1, 1));
            assert!(result.error.unwrap().contains("no longer"));
            assert!(state.session().get(has.into()).is_some(), "it was added again for nothing");
            let rows = engine::collect_rows(&state.session());
            assert!(rows.iter().all(|r| r.tracker_count == 1));

            let Err(error) = apply_to_each(&state, vec![999], vec![tracker.into()]).await else {
                panic!("a failure was reported as a success");
            };
            assert!(error.contains("no longer"));
        });
    }

    /// Taking the download limit away starts what the queue was holding, and
    /// leaves alone what you paused yourself.
    #[test]
    fn the_queue_lets_go_when_its_limit_is_removed() {
        tauri::async_runtime::block_on(async {
            let app = test_app("unlimited", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            state.settings.write().start_paused = true;
            let held = make_torrent(&root.join("one"), "Held", b"first", &[]).await;
            let mine = make_torrent(&root.join("two"), "Mine", b"second", &[]).await;
            let held = add_file_with_defaults(&state, "one".into(), held).await.unwrap().id.unwrap();
            let mine = add_file_with_defaults(&state, "two".into(), mine).await.unwrap().id.unwrap();
            let hash = state.session().get(held.into()).unwrap().info_hash().as_string();
            state.queue_paused.lock().insert(hash.clone());

            let state_of = |id: usize| {
                engine::collect_rows(&state.session()).into_iter().find(|r| r.id == id).unwrap().state
            };
            // Both check their files before they settle as paused.
            for _ in 0..100 {
                if state_of(held) == "paused" && state_of(mine) == "paused" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }

            let listed = rows_with_totals(&state);
            let queued = |id: usize| listed.iter().find(|r| r.id == id).unwrap().queued;
            assert!(queued(held) && !queued(mine));

            let rows = engine::collect_rows(&state.session());
            let mut supervisor = crate::supervisor::Supervisor::default();
            // Nothing is started while everything is being paused.
            {
                let _pausing = state.queue_gate.lock().await;
                supervisor.enforce_queue(&state, &rows).await;
                assert_eq!(state_of(held), "paused");
            }
            supervisor.enforce_queue(&state, &rows).await;

            assert_ne!(state_of(held), "paused");
            assert_eq!(state_of(mine), "paused");
            assert!(!state.queue_paused.lock().contains(&hash));
        });
    }

    /// A torrent removed while it was held and added again later is not the
    /// queue's or the disk guard's to start. Undoing the removal keeps the hold.
    #[test]
    fn a_hold_does_not_carry_to_a_torrent_added_again() {
        tauri::async_runtime::block_on(async {
            let app = test_app("stale-hold", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            state.settings.write().start_paused = true;
            let torrent = make_torrent(&root, "Held", b"some bytes", &[]).await;
            let id = add_file_with_defaults(&state, "a".into(), torrent.clone()).await.unwrap().id.unwrap();
            let hash = state.session().get(id.into()).unwrap().info_hash().as_string();
            let held = || {
                let queue = state.queue_paused.lock().contains(&hash);
                (queue, state.disk_paused.lock().contains(&hash))
            };
            state.queue_paused.lock().insert(hash.clone());
            state.disk_paused.lock().insert(hash.clone());

            let token = forget_inner(&state, id).await.unwrap();
            let id = restore_inner(&state, token).await.unwrap();
            assert_eq!(held(), (true, true));

            forget_inner(&state, id).await.unwrap();
            add_file_with_defaults(&state, "a".into(), torrent).await.unwrap();
            assert_eq!(held(), (false, false));
        });
    }

    /// Resume all starts whatever Pause all stopped, and pausing twice does
    /// not touch what is already stopped.
    #[test]
    fn resume_all_starts_what_pause_all_stopped() {
        tauri::async_runtime::block_on(async {
            let app = test_app("pause-all", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            let one = make_torrent(&root.join("one"), "One", b"first", &[]).await;
            let two = make_torrent(&root.join("two"), "Two", b"second", &[]).await;
            add_file_with_defaults(&state, "one".into(), one).await.unwrap();
            add_file_with_defaults(&state, "two".into(), two).await.unwrap();

            async fn both_downloading(state: &AppState) {
                let states = || -> Vec<String> {
                    let rows = engine::collect_rows(&state.session());
                    rows.into_iter().map(|r| r.state).collect()
                };
                for _ in 0..100 {
                    if states() == ["downloading", "downloading"] {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                panic!("they never started: {:?}", states());
            }

            both_downloading(&state).await;
            assert_eq!(pause_all_inner(&state).await, 2);
            assert!(engine::collect_rows(&state.session()).iter().all(|r| r.stopped));
            assert_eq!(pause_all_inner(&state).await, 0);

            assert_eq!(resume_all_inner(&state).await, 2);
            both_downloading(&state).await;
        });
    }

    /// Downloads on a volume that runs short are paused, the one waiting in
    /// the queue along with them, and the queue takes over once there is room.
    #[test]
    fn the_disk_guard_holds_downloads_until_there_is_room() {
        use crate::supervisor::{settle_space, Supervisor};

        tauri::async_runtime::block_on(async {
            let app = test_app("disk-guard", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            state.settings.write().max_active_downloads = 1;
            let one = make_torrent(&root.join("one"), "One", b"first", &[]).await;
            let two = make_torrent(&root.join("two"), "Two", b"second", &[]).await;
            let one = add_file_with_defaults(&state, "one".into(), one).await.unwrap().id.unwrap();
            let two = add_file_with_defaults(&state, "two".into(), two).await.unwrap().id.unwrap();

            let rows = || engine::collect_rows(&state.session());
            let state_of = |id: usize| rows().into_iter().find(|r| r.id == id).unwrap().state;
            for _ in 0..100 {
                if state_of(one) == "downloading" && state_of(two) == "downloading" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Supervisor::default().enforce_queue(&state, &rows()).await;
            assert_eq!((state_of(one), state_of(two)), ("downloading".into(), "paused".into()));

            let minimum = 1024 * 1024 * 1024;
            let with_free = |free: u64| -> HashMap<String, settings::Volume> {
                let volume = settings::Volume { root: "/disk".into(), free };
                rows().into_iter().map(|r| (r.output_folder, volume.clone())).collect()
            };
            let waiting = || -> Vec<bool> {
                rows_with_totals(&state).iter().map(|r| r.waiting_for_space).collect()
            };

            let changes = settle_space(&state, &rows(), &with_free(minimum - 1), minimum).await;
            assert_eq!(changes.stopped.len(), 2);
            assert_eq!((state_of(one), state_of(two)), ("paused".into(), "paused".into()));
            assert_eq!(waiting(), [true, true]);
            assert!(state.queue_paused.lock().is_empty());
            assert_eq!(Holds::load(root.join("disk-paused.json")).hashes().len(), 2);
            // The queue has nothing of its own to start in their place.
            Supervisor::default().enforce_queue(&state, &rows()).await;
            assert_eq!((state_of(one), state_of(two)), ("paused".into(), "paused".into()));

            let changes = settle_space(&state, &rows(), &with_free(minimum * 2), minimum).await;
            assert_eq!(changes.resumed.len(), 2);
            assert!(state.disk_paused.lock().is_empty());
            assert_eq!(waiting(), [false, false]);
            Supervisor::default().enforce_queue(&state, &rows()).await;
            assert_ne!(state_of(one), "paused");
            assert_eq!(state_of(two), "paused");
            let second = state.session().get(two.into()).unwrap().info_hash().as_string();
            assert!(state.queue_paused.lock().contains(&second));

            // Pause all makes every one of them yours.
            settle_space(&state, &rows(), &with_free(0), minimum).await;
            assert_eq!(waiting(), [true, true]);
            pause_all_inner(&state).await;
            assert!(state.disk_paused.lock().is_empty());
            assert_eq!(waiting(), [false, false]);
        });
    }

    /// A check reads the disk the download is really on, and the next one
    /// waits its turn.
    #[test]
    fn the_disk_guard_measures_the_volume_a_download_is_on() {
        use crate::supervisor::Supervisor;

        tauri::async_runtime::block_on(async {
            let app = test_app("disk-guard-real", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            let torrent = make_torrent(&root.join("made"), "One", b"first", &[]).await;
            add_file_with_defaults(&state, "one".into(), torrent).await.unwrap();
            let rows = || engine::collect_rows(&state.session());
            for _ in 0..100 {
                if rows()[0].state == "downloading" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }

            // More than any disk has free.
            state.settings.write().min_free_space_mb = u32::MAX;
            let mut guard = Supervisor::default();
            let notes = guard.check_space(&state, &rows()).await;
            assert_eq!(notes.len(), 1, "{notes:?}");
            assert_eq!((notes[0].kind, notes[0].title.as_str()), ("waiting", "One"));
            assert!(notes[0].detail.as_deref().unwrap().contains(" free on "));
            assert_eq!(rows()[0].state, "paused");

            state.settings.write().min_free_space_mb = 0;
            assert!(guard.check_space(&state, &rows()).await.is_empty(), "checked again too soon");
            let notes = Supervisor::default().check_space(&state, &rows()).await;
            assert_eq!((notes[0].kind, &notes[0].detail), ("resumed", &None));
            assert!(state.queue_paused.lock().contains(&rows()[0].info_hash));
            assert!(Supervisor::default().check_space(&state, &rows()).await.is_empty());
        });
    }

    /// Deleting a torrent drops what was kept for it, so adding it again
    /// later starts from nothing.
    #[test]
    fn deleting_a_torrent_forgets_what_was_kept_for_it() {
        tauri::async_runtime::block_on(async {
            let app = test_app("delete", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            {
                let mut settings = state.settings.write();
                settings.start_paused = true;
                settings.incomplete_dir = root.join("partial").to_string_lossy().into_owned();
            }
            let torrent = make_torrent(&root, "payload", b"some bytes", &[]).await;
            let id = add_file_with_defaults(&state, "a".into(), torrent).await.unwrap().id.unwrap();
            let mut row = engine::collect_rows(&state.session()).remove(0);
            row.uploaded_bytes = 500;
            state.seeding.lock().record(&row, 0);
            state.queue_paused.lock().insert(row.info_hash.clone());
            state.disk_paused.lock().insert(row.info_hash.clone());

            let stored = state.paths.source_file(&row.info_hash);
            assert!(stored.exists());

            torrent_action(app.state(), id, "delete".into()).await.unwrap();

            assert!(!stored.exists());
            row.uploaded_bytes = 0;
            let mut rows = [row];
            state.seeding.lock().overlay(&mut rows);
            assert_eq!(rows[0].uploaded_bytes, 0);
            assert!(!state.queue_paused.lock().contains(&rows[0].info_hash));
            assert!(!state.disk_paused.lock().contains(&rows[0].info_hash));
            assert!(state.pending_moves.lock().is_empty());
        });
    }

    /// The piece size shown is the torrent's own, whatever is selected.
    #[test]
    fn piece_size_does_not_depend_on_the_selection() {
        tauri::async_runtime::block_on(async {
            let app = test_app("piece-size", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            state.settings.write().start_paused = true;
            let torrent = make_torrent(&root, "payload", &[7u8; 100_000], &[]).await;
            let length = librqbit::torrent_from_bytes(&torrent).unwrap().info.data.piece_length;
            let id = add_file_with_defaults(&state, "a".into(), torrent).await.unwrap().id.unwrap();

            let size = |state: &AppState| {
                engine::torrent_detail(&state.api(), &state.paths, id, false).unwrap().piece_size
            };
            assert_eq!(size(&state), u64::from(length));

            // The selection cannot be changed until the files have been checked.
            for _ in 0..100 {
                if engine::collect_rows(&state.session())[0].state == "paused" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            set_file_selection(app.state(), id, vec![0]).await.unwrap();
            assert_eq!(size(&state), u64::from(length));
            assert!(set_file_selection(app.state(), id, vec![]).await.is_err());
        });
    }

    /// The piece map says which pieces are on disk, paused or running.
    #[test]
    fn the_piece_map_marks_the_pieces_on_disk() {
        const PIECE: usize = 16 * 1024;
        tauri::async_runtime::block_on(async {
            let app = test_app("piece-map", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();

            // Ten pieces, the last one short, with two of them spoiled on disk.
            let mut content: Vec<u8> = (0..10 * PIECE - 100).map(|i| (i % 251) as u8 + 1).collect();
            let folder = root.join("seeded");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("a.bin"), &content).unwrap();
            let torrent = librqbit::create_torrent(
                &folder,
                librqbit::CreateTorrentOptions {
                    name: None,
                    trackers: vec![],
                    piece_length: Some(PIECE as u32),
                },
                &librqbit::spawn_utils::BlockingSpawner::new(1),
            )
            .await
            .unwrap()
            .as_bytes()
            .unwrap();
            for lost in [3, 7] {
                content[lost * PIECE..(lost + 1) * PIECE].fill(0);
            }
            std::fs::write(folder.join("a.bin"), &content).unwrap();

            let added = state
                .session()
                .add_torrent(
                    AddTorrent::from_bytes(torrent),
                    Some(AddTorrentOptions {
                        overwrite: true,
                        paused: true,
                        output_folder: Some(folder.to_string_lossy().into_owned()),
                        ..Default::default()
                    }),
                )
                .await
                .unwrap();
            let id = match added {
                AddTorrentResponse::Added(id, handle) => {
                    handle.wait_until_initialized().await.unwrap();
                    id
                }
                _ => panic!("not added"),
            };

            let paused = torrent_pieces(app.state(), id).unwrap();
            // 1110 1110 11, padded to whole bytes.
            assert_eq!((paused.total, paused.have.as_deref()), (10, Some("eec0")));

            torrent_action(app.state(), id, "start".into()).await.unwrap();
            for _ in 0..100 {
                if engine::collect_rows(&state.session())[0].state == "downloading" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let running = torrent_pieces(app.state(), id).unwrap();
            assert_eq!((running.total, running.have.as_deref()), (10, Some("eec0")));

            assert!(torrent_pieces(app.state(), id + 1).is_err());
        });
    }

    /// While a torrent's files are being checked there is no record of its
    /// pieces yet, only how many there are.
    #[test]
    fn the_piece_map_is_blank_during_a_file_check() {
        // Large enough that the check is still running when the map is read.
        const PIECES: usize = 512;
        tauri::async_runtime::block_on(async {
            let app = test_app("piece-map-check", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            let torrent = format!(
                "d4:infod6:lengthi{}e4:name3:big12:piece lengthi1048576e6:pieces{}:{}ee",
                PIECES << 20,
                PIECES * 20,
                "A".repeat(PIECES * 20)
            );
            let folder = root.join("checked");
            std::fs::create_dir_all(&folder).unwrap();
            let file = std::fs::File::create(folder.join("big")).unwrap();
            file.set_len((PIECES << 20) as u64).unwrap();

            let added = state
                .session()
                .add_torrent(
                    AddTorrent::from_bytes(torrent.into_bytes()),
                    Some(AddTorrentOptions {
                        overwrite: true,
                        output_folder: Some(folder.to_string_lossy().into_owned()),
                        ..Default::default()
                    }),
                )
                .await
                .unwrap();
            let AddTorrentResponse::Added(id, _) = added else {
                panic!("not added");
            };

            let map = torrent_pieces(app.state(), id).unwrap();
            assert_eq!((map.total, map.have), (PIECES as u32, None));
            state.api().api_torrent_action_forget(id.into()).await.unwrap();
            let _ = std::fs::remove_file(folder.join("big"));
        });
    }

    /// A download that finishes is reported once. A torrent that was already
    /// complete, or was only checked again, is not.
    #[test]
    fn only_a_download_that_just_finished_is_announced() {
        tauri::async_runtime::block_on(async {
            let app = test_app("announce", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            {
                let mut settings = state.settings.write();
                settings.start_paused = true;
                settings.notify_on_done = false;
            }
            let torrent = make_torrent(&root, "payload", b"some bytes", &[]).await;
            add_file_with_defaults(&state, "a".into(), torrent).await.unwrap();
            let finished = |downloaded_now| {
                let mut rows = engine::collect_rows(&state.session());
                rows[0].finished = true;
                rows[0].downloaded_now = downloaded_now;
                rows
            };
            let announced = || {
                let log = state.activity.lock().list();
                log.iter().filter(|e| e.kind == "finished").count()
            };

            let mut seeding = crate::supervisor::Supervisor::default();
            seeding.announce_finished(app.handle(), &state, &finished(0));
            seeding.announce_finished(app.handle(), &state, &finished(0));
            assert_eq!(announced(), 0, "a torrent that was already complete was announced");

            let mut downloaded = crate::supervisor::Supervisor::default();
            downloaded.announce_finished(app.handle(), &state, &finished(10));
            downloaded.announce_finished(app.handle(), &state, &finished(10));
            assert_eq!(announced(), 1);
        });
    }

    /// A torrent over the limit is not paused while it is checking its files.
    #[test]
    fn the_queue_leaves_a_file_check_running() {
        tauri::async_runtime::block_on(async {
            let app = test_app("queue-check", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            state.settings.write().max_active_downloads = 1;
            let one = make_torrent(&root.join("one"), "One", b"first", &[]).await;
            let two = make_torrent(&root.join("two"), "Two", b"second", &[]).await;
            add_file_with_defaults(&state, "one".into(), one).await.unwrap();
            let two = add_file_with_defaults(&state, "two".into(), two).await.unwrap().id.unwrap();

            let mut rows = engine::collect_rows(&state.session());
            let checking = rows.iter_mut().find(|r| r.id == two).unwrap();
            checking.state = "checking".into();
            let hash = checking.info_hash.clone();
            crate::supervisor::Supervisor::default().enforce_queue(&state, &rows).await;

            assert!(!state.queue_paused.lock().contains(&hash));
            assert!(!state.session().get(two.into()).unwrap().is_paused());
        });
    }

    /// A download that finishes in the incomplete folder ends up where it
    /// belongs, and stays in the list while its files are moved.
    #[test]
    fn a_finished_download_moves_out_of_the_incomplete_folder() {
        tauri::async_runtime::block_on(async {
            let app = test_app("move-out", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            let partial = root.join("partial").to_string_lossy().into_owned();
            state.settings.write().incomplete_dir = partial.clone();

            // With the files already in place, the first check finds it finished.
            let torrent = make_torrent(&root.join("made"), "Release", b"some bytes", &[]).await;
            let staged = resolve(&state.session(), &staged_file(torrent.to_vec()), &[]).await.unwrap();
            let staging = PathBuf::from(staging_folder(&partial, &staged));
            std::fs::create_dir_all(&staging).unwrap();
            for name in ["a.bin", "b.bin"] {
                std::fs::copy(root.join("made/Release").join(name), staging.join(name)).unwrap();
            }
            add_file_with_defaults(&state, "a".into(), torrent).await.unwrap();

            let mut finished = None;
            for _ in 0..100 {
                finished = engine::collect_rows(&state.session()).into_iter().find(|r| r.finished);
                if finished.is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let rows = [finished.expect("it never finished checking")];
            crate::supervisor::Supervisor::default().move_finished(app.handle(), &state, &rows);

            let mut last = rows_with_totals(&state);
            for _ in 0..100 {
                assert_eq!(last.len(), 1, "it dropped out of the list");
                if last[0].finished && last[0].state != "moving" && state.moving.lock().is_empty() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
                last = rows_with_totals(&state);
            }

            let destination = root.join("downloads").join("Release");
            assert_eq!(PathBuf::from(&last[0].output_folder), destination);
            assert!(destination.join("a.bin").exists() && destination.join("b.bin").exists());
            assert!(!staging.exists());
            assert!(state.pending_moves.lock().is_empty());
        });
    }

    /// Quitting while the files move leaves the torrent out of the session.
    /// The next launch finishes the move and puts it back.
    #[test]
    fn a_move_cut_short_is_finished_at_the_next_launch() {
        tauri::async_runtime::block_on(async {
            let app = test_app("move-resume", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            let partial = root.join("partial").to_string_lossy().into_owned();
            state.settings.write().incomplete_dir = partial.clone();

            let torrent = make_torrent(&root.join("made"), "Release", b"some bytes", &[]).await;
            let staged = resolve(&state.session(), &staged_file(torrent.to_vec()), &[]).await.unwrap();
            let staging = PathBuf::from(staging_folder(&partial, &staged));
            std::fs::create_dir_all(&staging).unwrap();
            for name in ["a.bin", "b.bin"] {
                std::fs::copy(root.join("made/Release").join(name), staging.join(name)).unwrap();
            }
            add_file_with_defaults(&state, "a".into(), torrent).await.unwrap();
            let mut finished = None;
            for _ in 0..100 {
                finished = engine::collect_rows(&state.session()).into_iter().find(|r| r.finished);
                if finished.is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let row = finished.expect("it never finished checking");
            let destination = root.join("downloads").join("Release");

            // The move gets as far as one file before Greenhouse stops.
            let shown = TorrentRow {
                state: "moving".into(),
                output_folder: destination.to_string_lossy().into_owned(),
                ..row.clone()
            };
            let from = row.output_folder.clone();
            crate::supervisor::begin_move(&state, shown, from).await.expect("it did not start");
            std::fs::create_dir_all(&destination).unwrap();
            std::fs::rename(staging.join("a.bin"), destination.join("a.bin")).unwrap();
            assert!(engine::collect_rows(&state.session()).is_empty());

            let kept = root.join("moving.json");
            *state.unfinished_moves.lock() = MoveJournal::load(kept.clone());
            crate::supervisor::resume_moves(app.handle());
            assert_eq!(rows_with_totals(&state)[0].state, "moving");
            // The first tick of a launch keeps what belongs to a moving torrent.
            crate::supervisor::Supervisor::default().tick(app.handle(), &state, &[]).await;

            let mut last = rows_with_totals(&state);
            for _ in 0..100 {
                assert_eq!(last.len(), 1, "it dropped out of the list");
                if last[0].state != "moving" && state.moving.lock().is_empty() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
                last = rows_with_totals(&state);
            }

            assert_eq!(PathBuf::from(&last[0].output_folder), destination);
            assert!(destination.join("a.bin").exists() && destination.join("b.bin").exists());
            assert!(!staging.exists());
            assert!(state.pending_moves.lock().is_empty());
            assert!(MoveJournal::load(kept).is_empty());
            assert!(state.paths.source_file(&last[0].info_hash).exists());
        });
    }

    /// The sheet can be confirmed a moment before a link's file list reaches
    /// it. The files skipped by default are still left out.
    #[test]
    fn an_add_confirmed_before_its_files_were_listed_skips_by_default() {
        tauri::async_runtime::block_on(async {
            let app = test_app("late-list", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            let payload = root.join("payload");
            std::fs::create_dir_all(&payload).unwrap();
            std::fs::write(payload.join("film.mkv"), b"the film").unwrap();
            std::fs::write(payload.join("setup.exe"), b"not wanted").unwrap();
            let torrent = librqbit::create_torrent(
                &payload,
                librqbit::CreateTorrentOptions { name: None, trackers: vec![], piece_length: None },
                &librqbit::spawn_utils::BlockingSpawner::new(1),
            )
            .await
            .unwrap()
            .as_bytes()
            .unwrap();
            state.settings.write().skip_types = vec!["exe".into()];

            let mut staged = resolve(&state.session(), &staged_file(torrent.to_vec()), &[]).await.unwrap();
            staged.skipped = skipped_indices(&staged.files, &state.settings.read());
            let film = staged.files.iter().find(|f| f.name == "film.mkv").unwrap().index;
            state.staged.lock().insert("t".into(), staged);

            let request = CommitRequest { start_paused: true, ..commit_request("t") };
            let added = commit_staged(app.handle().clone(), app.state(), request).await.unwrap();

            let handle = state.session().get(added.id.unwrap().into()).unwrap();
            assert_eq!(handle.only_files(), Some(vec![film]));
        });
    }

    /// A torrent's own trackers count, whether or not any pack is attached.
    #[test]
    fn an_add_counts_the_trackers_the_file_came_with() {
        tauri::async_runtime::block_on(async {
            let app = test_app("own-trackers", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            state.settings.write().start_paused = true;
            let own = "udp://127.0.0.1:1/announce";
            let torrent = make_torrent(&root, "payload", b"some bytes", &[own]).await;

            let added = add_file_with_defaults(&state, "a".into(), torrent).await.unwrap();

            assert_eq!(added.tracker_count, 1);
        });
    }

    #[test]
    fn a_reply_that_is_too_large_is_given_up_on() {
        tauri::async_runtime::block_on(async {
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let router = axum::Router::new()
                .route("/list", axum::routing::get(|| async { "x".repeat(4096) }));
            tokio::spawn(async move { axum::serve(listener, router).await });
            let fetch = || reqwest::get(format!("http://127.0.0.1:{port}/list"));

            let whole = body_up_to(fetch().await.unwrap(), 4096).await.unwrap();
            assert_eq!(whole.len(), 4096);
            assert!(body_up_to(fetch().await.unwrap(), 4095).await.is_err());
        });
    }

    /// A .torrent file in the watch folder is added once, and one that cannot
    /// be read is set aside instead of being retried forever.
    #[test]
    fn watch_folder_adds_each_torrent_once() {
        tauri::async_runtime::block_on(async {
            let app = test_app("watch", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();

            let payload = root.join("payload");
            std::fs::create_dir_all(&payload).unwrap();
            std::fs::write(payload.join("hello.txt"), b"hello from the watch folder").unwrap();
            let torrent = librqbit::create_torrent(
                &payload,
                librqbit::CreateTorrentOptions { name: None, trackers: vec![], piece_length: None },
                &librqbit::spawn_utils::BlockingSpawner::new(1),
            )
            .await
            .unwrap()
            .as_bytes()
            .unwrap();

            let watch = root.join("watch");
            std::fs::create_dir_all(&watch).unwrap();
            std::fs::write(watch.join("hello.torrent"), &torrent).unwrap();
            std::fs::write(watch.join("broken.torrent"), b"not a torrent").unwrap();
            std::fs::write(watch.join("notes.txt"), b"left alone").unwrap();
            {
                let mut settings = state.settings.write();
                settings.watch_dir = watch.to_string_lossy().into_owned();
                settings.start_paused = true;
            }
            let mut added = events(&app, "greenhouse://added");
            let mut failed = events(&app, "greenhouse://add-failed");

            let mut stuck = crate::watch::Stuck::new();
            crate::watch::scan(app.handle(), Duration::ZERO, &mut stuck).await;
            crate::watch::scan(app.handle(), Duration::ZERO, &mut stuck).await;

            assert!(stuck.is_empty());
            assert_eq!(engine::collect_rows(&state.session()).len(), 1);
            assert!(added.try_recv().is_ok());
            assert!(added.try_recv().is_err(), "added twice");
            assert!(failed.try_recv().unwrap().contains("broken.torrent"));
            let log = state.activity.lock().list();
            assert_eq!(log.len(), 2);
            assert_eq!(log[0].kind, "added");
            assert_eq!(log[0].detail.as_deref(), Some("Added from the watch folder"));
            assert_eq!((log[1].kind.as_str(), log[1].title.as_str()), ("failed", "broken.torrent"));
            assert!(watch.join("hello.torrent.added").exists());
            assert!(watch.join("broken.torrent.failed").exists());
            assert!(!watch.join("hello.torrent").exists());
            assert!(watch.join("notes.txt").exists());
        });
    }

    /// A watch folder that cannot be written to does not have its files
    /// added or reported again on every pass.
    #[cfg(unix)]
    #[test]
    fn a_read_only_watch_folder_is_not_scanned_in_a_loop() {
        use std::os::unix::fs::PermissionsExt;
        tauri::async_runtime::block_on(async {
            let app = test_app("watch-locked", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            let watch = root.join("watch");
            std::fs::create_dir_all(&watch).unwrap();
            let torrent = make_torrent(&root, "payload", b"some bytes", &[]).await;
            std::fs::write(watch.join("good.torrent"), &torrent).unwrap();
            std::fs::write(watch.join("broken.torrent"), b"not a torrent").unwrap();
            std::fs::set_permissions(&watch, std::fs::Permissions::from_mode(0o555)).unwrap();
            {
                let mut settings = state.settings.write();
                settings.watch_dir = watch.to_string_lossy().into_owned();
                settings.start_paused = true;
            }
            let mut added = events(&app, "greenhouse://added");
            let mut failed = events(&app, "greenhouse://add-failed");

            let mut stuck = crate::watch::Stuck::new();
            for _ in 0..3 {
                crate::watch::scan(app.handle(), Duration::ZERO, &mut stuck).await;
            }
            std::fs::set_permissions(&watch, std::fs::Permissions::from_mode(0o755)).unwrap();

            assert!(added.try_recv().is_ok());
            assert!(added.try_recv().is_err(), "added again");
            assert!(failed.try_recv().is_ok());
            assert!(failed.try_recv().is_err(), "reported again");
            assert_eq!(state.activity.lock().list().len(), 2);
        });
    }

    /// Uses the network: tied to an interface that is up, adds still work.
    #[test]
    #[ignore]
    fn a_live_interface_still_reaches_the_swarm() {
        tauri::async_runtime::block_on(async {
            let up = engine::list_interfaces().into_iter().find(|i| i.up).unwrap();
            let app = test_app_bound("iface", true, Some(&up.name)).await;
            let mut added = events(&app, "greenhouse://added");
            let magnet = "magnet:?xt=urn:btih:dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c&dn=Big+Buck+Bunny";
            let token = stage_magnet(&app, magnet.into()).await;
            commit_staged(app.handle().clone(), app.state(), commit_request(&token))
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(90), added.recv())
                .await
                .unwrap_or_else(|_| panic!("no peer answered over {}", up.name));
        });
    }

    /// Uses the network: tied to loopback, a well-seeded magnet finds nobody.
    #[test]
    #[ignore]
    fn nothing_is_reached_when_bound_to_loopback() {
        tauri::async_runtime::block_on(async {
            let app = test_app_bound("lo", true, Some("lo")).await;
            let mut added = events(&app, "greenhouse://added");
            let magnet = "magnet:?xt=urn:btih:dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c&dn=Big+Buck+Bunny";
            let token = stage_magnet(&app, magnet.into()).await;
            commit_staged(app.handle().clone(), app.state(), commit_request(&token))
                .await
                .unwrap();

            let outcome = tokio::time::timeout(Duration::from_secs(20), added.recv()).await;
            assert!(outcome.is_err(), "traffic left the machine: {outcome:?}");
            assert_eq!(pending_adds(&app.state::<AppState>()).len(), 1);
        });
    }

    /// A queued add has no file selection yet, so it falls back to everything
    /// except the file types skipped by default.
    #[test]
    fn queued_adds_leave_out_skipped_files() {
        let file = |index| StagedFile { index, name: String::new(), components: vec![], length: 1 };
        let staged = Staged {
            kind: "magnet".into(),
            source: String::new(),
            bytes: None,
            info_hash: None,
            name: None,
            total_bytes: 0,
            trackers: vec![],
            files: vec![file(0), file(1), file(2)],
            skipped: vec![1],
            resolved: true,
            private: false,
            queued: None,
        };
        assert_eq!(default_selection(&staged), Some(vec![0, 2]));
        assert_eq!(default_selection(&Staged { skipped: vec![], ..staged }), None);
    }

    /// A custom destination keeps librqbit's per-torrent sub-folder behaviour.
    #[test]
    fn output_folder_follows_the_chosen_destination() {
        let multi = Staged {
            kind: "file".into(),
            source: String::new(),
            bytes: None,
            info_hash: None,
            name: Some("Some Release".into()),
            total_bytes: 0,
            trackers: vec![],
            files: vec![
                StagedFile { index: 0, name: "a".into(), components: vec![], length: 1 },
                StagedFile { index: 1, name: "b".into(), components: vec![], length: 1 },
            ],
            skipped: vec![],
            resolved: true,
            private: false,
            queued: None,
        };
        let single = Staged { files: vec![], ..multi.clone() };

        // Session default: let the engine choose, as it does for a plain add.
        assert_eq!(resolve_output_folder("/dl", "/dl", &multi), None);
        // Custom destination, many files: recreate the sub-folder.
        assert_eq!(
            resolve_output_folder("/other", "/dl", &multi),
            Some(PathBuf::from("/other").join("Some Release").to_string_lossy().into_owned())
        );
        // Custom destination, single file: no sub-folder.
        assert_eq!(
            resolve_output_folder("/other", "/dl", &single),
            Some("/other".to_string())
        );
    }

    fn label(id: &str, name: &str) -> labels::Label {
        labels::Label { id: id.into(), name: name.into(), ..Default::default() }
    }

    fn root_of(state: &AppState) -> PathBuf {
        PathBuf::from(state.settings.read().download_dir.clone())
            .parent()
            .unwrap()
            .to_path_buf()
    }

    /// A new torrent gets the label that lists a tracker it came with, and
    /// that label's folder, unless a label was chosen for it.
    #[test]
    fn a_new_torrent_takes_the_label_of_a_tracker_it_came_with() {
        tauri::async_runtime::block_on(async {
            let app = test_app("label-auto", false).await;
            let state = app.state::<AppState>();
            let root = root_of(&state);
            let films = root.join("films");
            let tracker = "udp://Tracker.Films.example:6969/announce";
            {
                let mut settings = state.settings.write();
                settings.start_paused = true;
                settings.labels = vec![
                    labels::Label {
                        download_dir: films.to_string_lossy().into_owned(),
                        tracker_hosts: vec!["tracker.films.example".into()],
                        ..label("films", "Films")
                    },
                    label("other", "Other"),
                ];
                // A pack's trackers are not ones the torrent came with.
                settings.packs = vec![settings::TrackerPack {
                    id: "pack".into(),
                    enabled: true,
                    trackers: vec!["http://tracker.films.example/announce".into()],
                    ..Default::default()
                }];
            }
            let source = root.join("source");
            let matched = make_torrent(&source, "Matched", b"first", &[tracker]).await;
            let plain = make_torrent(&source, "Plain", b"second", &[]).await;
            add_file_with_defaults(&state, "one".into(), matched).await.unwrap();
            add_file_with_defaults(&state, "two".into(), plain).await.unwrap();

            for (name, asked) in [("Chosen", "other"), ("Refused", "")] {
                let bytes = make_torrent(&source, name, name.as_bytes(), &[tracker]).await;
                let staged = resolve(&state.session(), &staged_file(bytes.to_vec()), &[]).await.unwrap();
                let request = CommitRequest { label: Some(asked.into()), ..commit_request("t") };
                commit_resolved(&state, &staged, &request).await.unwrap();
            }

            let rows = rows_with_totals(&state);
            let row = |name: &str| rows.iter().find(|r| r.name == name).unwrap();
            assert_eq!(row("Matched").label.as_deref(), Some("films"));
            assert_eq!(row("Matched").tracker_hosts, ["tracker.films.example"]);
            assert_eq!(Path::new(&row("Matched").output_folder), films.join("Matched"));

            assert_eq!(row("Plain").label, None);
            assert_eq!(row("Plain").tracker_hosts, ["tracker.films.example"]);
            assert!(Path::new(&row("Plain").output_folder).starts_with(root.join("downloads")));

            assert_eq!(row("Chosen").label.as_deref(), Some("other"));
            assert!(Path::new(&row("Chosen").output_folder).starts_with(root.join("downloads")));
            assert_eq!(row("Refused").label, None);
        });
    }

    /// A label given by hand is kept on disk, goes when the label is deleted
    /// and is forgotten with its torrent.
    #[test]
    fn a_label_stays_with_its_torrent_until_either_is_deleted() {
        tauri::async_runtime::block_on(async {
            let app = test_app("label-set", false).await;
            let state = app.state::<AppState>();
            let root = root_of(&state);
            std::fs::create_dir_all(&state.paths.config_dir).unwrap();
            {
                let mut settings = state.settings.write();
                settings.start_paused = true;
                settings.labels = vec![label("films", "Films"), label("linux", "Linux")];
                settings.feeds = vec![feeds::Feed { label: "films".into(), ..Default::default() }];
            }
            let one = make_torrent(&root.join("one"), "One", b"first", &[]).await;
            let two = make_torrent(&root.join("two"), "Two", b"second", &[]).await;
            let one = add_file_with_defaults(&state, "one".into(), one).await.unwrap().id.unwrap();
            add_file_with_defaults(&state, "two".into(), two).await.unwrap();
            // The engine lists torrents in no particular order.
            let mut rows = rows_with_totals(&state);
            rows.sort_by_key(|r| r.id);
            let hashes: Vec<String> = rows.iter().map(|r| r.info_hash.clone()).collect();
            let folders: Vec<String> = rows.iter().map(|r| r.output_folder.clone()).collect();
            let carried = || -> Vec<Option<String>> {
                let rows = rows_with_totals(&state);
                hashes
                    .iter()
                    .map(|hash| rows.iter().find(|r| &r.info_hash == hash)?.label.clone())
                    .collect()
            };
            let on_disk = |hash: &String| {
                labels::Assigned::load(state.paths.labels_file()).get(hash).cloned()
            };

            let gone = set_label(app.state(), hashes.clone(), Some("deleted".into()));
            assert_eq!(gone.unwrap_err(), "That label no longer exists.");
            assert_eq!(carried(), [None, None]);

            assert_eq!(set_label(app.state(), hashes.clone(), Some("films".into())), Ok(2));
            set_label(app.state(), vec![hashes[1].to_uppercase()], Some("linux".into())).unwrap();
            let both = [Some("films".to_string()), Some("linux".to_string())];
            assert_eq!(carried(), both);
            assert_eq!([on_disk(&hashes[0]), on_disk(&hashes[1])], both);
            let mut after = rows_with_totals(&state);
            after.sort_by_key(|r| r.id);
            let after: Vec<String> = after.iter().map(|r| r.output_folder.clone()).collect();
            assert_eq!(after, folders, "giving a label moved the files");

            set_label(app.state(), vec![hashes[1].clone()], None).unwrap();
            assert_eq!(on_disk(&hashes[1]), None);

            // Deleting the label clears it from its torrent and from the feed.
            let mut next = state.settings.read().clone();
            next.labels.retain(|l| l.id != "films");
            let saved = store_settings(&state, next).unwrap();
            assert_eq!(saved.feeds[0].label, "");
            assert_eq!(carried(), [None, None]);
            assert_eq!(on_disk(&hashes[0]), None);

            set_label(app.state(), vec![hashes[0].clone()], Some("linux".into())).unwrap();
            torrent_action(app.state(), one, "delete".into()).await.unwrap();
            assert_eq!(on_disk(&hashes[0]), None);
        });
    }

    #[test]
    fn settings_with_two_labels_of_one_name_are_not_saved() {
        tauri::async_runtime::block_on(async {
            let app = test_app("label-names", false).await;
            let state = app.state::<AppState>();
            std::fs::create_dir_all(&state.paths.config_dir).unwrap();

            let mut next = state.settings.read().clone();
            next.labels = vec![label("a", " Films "), label("b", "films")];
            let refused = store_settings(&state, next.clone()).unwrap_err();
            assert_eq!(refused, "There is already a label called films.");
            assert!(state.settings.read().labels.is_empty());

            next.labels[1].name = "Music".into();
            let saved = store_settings(&state, next).unwrap();
            assert_eq!(saved.labels[0].name, "Films");
            assert_eq!(settings::load(&state.paths.settings_file()).0.labels.len(), 2);
        });
    }

    /// A label's own limits decide when its torrents stop seeding, and a
    /// label that never stops keeps seeding past the general limit.
    #[test]
    fn seeding_stops_at_the_limit_of_the_label() {
        tauri::async_runtime::block_on(async {
            let app = test_app("label-limits", false).await;
            let state = app.state::<AppState>();
            let root = root_of(&state);
            {
                let mut settings = state.settings.write();
                settings.seed_ratio_limit = 1.0;
                settings.labels = vec![
                    labels::Label { seed_ratio_limit: Some(0.0), ..label("keep", "Keep") },
                    labels::Label { seed_ratio_limit: Some(3.0), ..label("long", "Long") },
                ];
            }
            for name in ["Plain", "Kept", "Longer"] {
                let torrent = make_torrent(&root.join(name), name, name.as_bytes(), &[]).await;
                add_file_with_defaults(&state, name.into(), torrent).await.unwrap();
            }
            // Each has to be running before it can be paused.
            for _ in 0..100 {
                if engine::collect_rows(&state.session()).iter().all(|r| r.state == "downloading") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            // As if each had finished and uploaded twice its size.
            let mut rows = engine::collect_rows(&state.session());
            for row in &mut rows {
                row.state = "seeding".into();
                row.finished = true;
                row.progress_bytes = 1000;
                row.uploaded_bytes = 2000;
                state.seeding.lock().record(row, 0);
            }
            let hash = |name: &str| rows.iter().find(|r| r.name == name).unwrap().info_hash.clone();
            labels::assign(&state, &[hash("Kept")], Some("keep")).unwrap();
            labels::assign(&state, &[hash("Longer")], Some("long")).unwrap();

            let mut supervisor = crate::supervisor::Supervisor::default();
            supervisor.enforce_seed_limits(app.handle(), &state, &rows).await;

            let stopped = |name: &str| {
                let now = engine::collect_rows(&state.session());
                now.iter().find(|r| r.name == name).unwrap().stopped
            };
            assert!(stopped("Plain"));
            assert!(!stopped("Kept"));
            assert!(!stopped("Longer"));
            let log = state.activity.lock().list();
            assert_eq!(log.iter().filter(|e| e.kind == "stopped").count(), 1);

            // The label's limit is reached in its turn.
            for row in rows.iter_mut().filter(|r| r.name == "Longer") {
                row.uploaded_bytes = 3000;
                state.seeding.lock().record(row, 0);
            }
            supervisor.enforce_seed_limits(app.handle(), &state, &rows).await;
            assert!(stopped("Longer"));
            assert!(!stopped("Kept"));
        });
    }

    /// An add queued for a feed asks for the feed's label, and names no
    /// folder so that the label's is used.
    #[test]
    fn a_feed_adds_under_its_label() {
        tauri::async_runtime::block_on(async {
            let app = test_app("label-feed", false).await;
            let state = app.state::<AppState>();
            let magnet = format!("magnet:?xt=urn:btih:{:0>40}{QUIET_TRACKER}", "1");
            let label = Some("films".to_string());
            queue_with_defaults(app.handle(), magnet, None, None, label, None, None).unwrap();

            let pending = pending_adds(&state);
            let queued = state.staged.lock()[&pending[0].token].queued.clone().unwrap();
            assert_eq!(queued.request.label.as_deref(), Some("films"));
            assert_eq!(queued.request.download_dir, "");
        });
    }

    const PART: usize = 2 * 16 * 1024;

    /// An engine that keeps its session where the app's does, each torrent's
    /// verified pieces included.
    async fn resuming_engine(root: PathBuf, _: Settings) -> anyhow::Result<engine::Engine> {
        let session = Session::new_with_opts(
            root.join("downloads"),
            librqbit::SessionOptions {
                dht: None,
                listen: None,
                disable_local_service_discovery: true,
                fastresume: true,
                persistence: Some(librqbit::SessionPersistenceConfig::Json {
                    folder: Some(root.join("data").join("session")),
                }),
                ..Default::default()
            },
        )
        .await?;
        Ok(engine::Engine {
            session,
            bound_interface: None,
            proxy: None,
            http: Default::default(),
            blocklist_active: false,
            blocklist_loaded: None,
            warnings: vec![],
        })
    }

    /// A mock app whose engine keeps its session on disk, and its root folder.
    async fn resuming_app(name: &str) -> (tauri::App<tauri::test::MockRuntime>, PathBuf) {
        let app = test_app(name, false).await;
        let state = app.state::<AppState>();
        let root = PathBuf::from(state.settings.read().download_dir.clone())
            .parent()
            .unwrap()
            .to_path_buf();
        let build = |settings: Settings| resuming_engine(root.clone(), settings);
        restart_engine_with(app.handle(), &state, build).await.unwrap();
        (app, root)
    }

    fn part(seed: usize) -> Vec<u8> {
        (0..PART).map(|i| ((i * 7 + seed) % 251) as u8).collect()
    }

    /// A torrent called Release with two files of two pieces each, the second
    /// of a type that is skipped by default.
    async fn two_part_torrent(root: &Path) -> Bytes {
        let payload = root.join("made").join("Release");
        std::fs::create_dir_all(&payload).unwrap();
        std::fs::write(payload.join("a.bin"), part(1)).unwrap();
        std::fs::write(payload.join("b.exe"), part(2)).unwrap();
        librqbit::create_torrent(
            &payload,
            librqbit::CreateTorrentOptions {
                name: None,
                trackers: vec!["udp://127.0.0.1:1/announce".into()],
                piece_length: Some(16 * 1024),
            },
            &librqbit::spawn_utils::BlockingSpawner::new(1),
        )
        .await
        .unwrap()
        .as_bytes()
        .unwrap()
    }

    /// Adds the two part torrent with only its first file in `folder`, and
    /// once that has been checked puts the second file there unseen. The
    /// engine goes on knowing of two pieces. A new check would find four.
    async fn add_half_known(state: &AppState, root: &Path, folder: &Path) -> usize {
        let torrent = two_part_torrent(root).await;
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(folder.join("a.bin"), part(1)).unwrap();
        let id = add_file_with_defaults(state, "a".into(), torrent).await.unwrap().id.unwrap();
        settle(state, id).await;
        assert_eq!(pieces_held(state, id), 2);
        std::fs::write(folder.join("b.exe"), part(2)).unwrap();
        id
    }

    async fn settle(state: &AppState, id: usize) {
        let handle = state.session().get(id.into()).unwrap();
        handle.wait_until_initialized().await.unwrap();
    }

    /// How many pieces the engine believes it has.
    fn pieces_held(state: &AppState, id: usize) -> u32 {
        let have = engine::torrent_pieces(&state.api(), id).unwrap().have.unwrap();
        have.chars().map(|digit| digit.to_digit(16).unwrap().count_ones()).sum()
    }

    fn kept_records(state: &AppState) -> usize {
        std::fs::read_dir(state.paths.resume_dir()).map(|dir| dir.count()).unwrap_or(0)
    }

    /// Waits for a torrent to be back in the list with its files in `folder`.
    async fn arrived(state: &AppState, info_hash: &str, folder: &Path) -> TorrentRow {
        for _ in 0..200 {
            let row = rows_with_totals(state).into_iter().find(|r| r.info_hash == info_hash);
            let row = row.expect("it dropped out of the list");
            let there = Path::new(&row.output_folder) == folder && row.state != "moving";
            if there && state.moving.lock().is_empty() {
                settle(state, row.id).await;
                return rows_with_totals(state)
                    .into_iter()
                    .find(|r| r.info_hash == info_hash)
                    .unwrap();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("it never got to {}", folder.display());
    }

    /// What a move reports is read by `MoveStarted` in `src/lib/types.ts`.
    #[test]
    fn a_move_reports_in_the_agreed_shape() {
        let started = MoveStarted {
            moving: 2,
            later: 1,
            already: 0,
            refused: vec![MoveRefused { name: "a".into(), reason: "b".into() }],
        };
        assert_eq!(
            serde_json::to_value(started).unwrap(),
            serde_json::json!({
                "moving": 2,
                "later": 1,
                "already": 0,
                "refused": [{ "name": "a", "reason": "b" }]
            })
        );
    }

    /// An undo made before a torrent's place in the list was kept still works.
    #[test]
    fn a_restore_token_saved_without_an_id_still_loads() {
        let json = serde_json::json!({
            "info_hash": "cab507494d02ebb1178b38f2e9d7be299c86b862",
            "name": "a",
            "output_folder": "/dl",
            "trackers": [],
            "only_files": null,
            "paused": false
        });
        let token: RestoreToken = serde_json::from_value(json).unwrap();
        assert_eq!(token.id, None);
    }

    /// Changing the trackers of a torrent adds it again with what the engine
    /// had verified, in the place it had in the list.
    #[test]
    fn a_tracker_change_does_not_check_the_files_again() {
        tauri::async_runtime::block_on(async {
            let (app, root) = resuming_app("resume-trackers").await;
            let state = app.state::<AppState>();
            let id = add_half_known(&state, &root, &root.join("downloads").join("Release")).await;
            assert_eq!(engine::collect_rows(&state.session())[0].state, "seeding");

            let fresh = "udp://127.0.0.1:2/announce";
            let applied = apply_trackers_inner(&state, id, vec![fresh.into()], false).await.unwrap();
            assert_eq!((applied.id, applied.added), (id, 1));
            settle(&state, id).await;
            assert_eq!(pieces_held(&state, id), 2, "every file was checked again");
            assert!(engine::collect_rows(&state.session())[0].finished);
            assert_eq!(kept_records(&state), 0);

            // Put back without what was kept, the files are checked and the
            // second one is found.
            let token = forget_inner(&state, id).await.unwrap();
            assert_eq!(restore_inner(&state, token).await.unwrap(), id);
            settle(&state, id).await;
            assert_eq!(pieces_held(&state, id), 4);
        });
    }

    /// What was kept of a check is handed back only for the same torrent,
    /// the same choice of files, and files that are all there.
    #[test]
    fn a_kept_check_is_only_good_for_the_same_files() {
        tauri::async_runtime::block_on(async {
            let (app, root) = resuming_app("resume-guard").await;
            let state = app.state::<AppState>();
            state.settings.write().start_paused = true;
            let folder = root.join("downloads").join("Release");
            let id = add_half_known(&state, &root, &folder).await;
            let handle = state.session().get(id.into()).unwrap();
            let (hash, chosen) = (handle.info_hash().as_string(), handle.only_files());
            assert_eq!(chosen.as_ref().map(Vec::len), Some(1));
            drop(handle);
            let in_session = state.paths.session_dir().join(format!("{hash}.bitv"));

            assert!(resume::keep(&state, id));
            assert!(
                !resume::put_back(&state, &hash, &chosen, &folder).await,
                "handed back for a torrent that is still in the list"
            );
            detach(&state, id).await.unwrap();

            assert!(!resume::put_back(&state, &hash, &None, &folder).await);
            assert!(!in_session.exists());
            assert!(!resume::put_back(&state, &hash, &chosen, &root.join("elsewhere")).await);
            let whole = std::fs::read(folder.join("a.bin")).unwrap();
            std::fs::write(folder.join("a.bin"), &whole[..PART - 1]).unwrap();
            assert!(!resume::put_back(&state, &hash, &chosen, &folder).await);
            assert!(!in_session.exists());

            std::fs::write(folder.join("a.bin"), &whole).unwrap();
            assert!(resume::put_back(&state, &hash, &chosen, &folder).await);
            assert!(in_session.exists());
            resume::withdraw(&state.paths, &hash);
            assert!(!in_session.exists());
        });
    }

    /// What a run that stopped part way left behind is cleared at launch,
    /// along with anything it had handed the engine for a torrent that never
    /// came back.
    #[test]
    fn a_check_kept_by_a_run_that_stopped_is_not_used() {
        tauri::async_runtime::block_on(async {
            let (app, root) = resuming_app("resume-leftovers").await;
            let state = app.state::<AppState>();
            state.settings.write().start_paused = true;
            let id = add_half_known(&state, &root, &root.join("downloads").join("Release")).await;
            let live = state.session().get(id.into()).unwrap().info_hash().as_string();
            let gone = "cab507494d02ebb1178b38f2e9d7be299c86b862";
            let in_session = |hash: &str| state.paths.session_dir().join(format!("{hash}.bitv"));

            assert!(resume::keep(&state, id));
            let record = state.paths.resume_dir().join(format!("{live}.json"));
            std::fs::copy(&record, state.paths.resume_dir().join(format!("{gone}.json"))).unwrap();
            std::fs::write(in_session(gone), [0xff]).unwrap();
            assert!(in_session(&live).exists());

            resume::clear_leftovers(&state);
            assert_eq!(kept_records(&state), 0);
            assert!(!in_session(gone).exists());
            assert!(in_session(&live).exists(), "a torrent in the list lost its record");
        });
    }

    /// Moving a torrent takes its own files, leaves whatever else is in the
    /// folder, and brings the torrent back as it was.
    #[test]
    fn a_moved_torrent_takes_its_files_and_keeps_its_state() {
        tauri::async_runtime::block_on(async {
            let (app, root) = resuming_app("move-to").await;
            let state = app.state::<AppState>();
            {
                let mut settings = state.settings.write();
                settings.start_paused = true;
                settings.labels = vec![labels::Label {
                    id: "films".into(),
                    name: "Films".into(),
                    ..Default::default()
                }];
            }
            let from = root.join("downloads").join("Release");
            let id = add_half_known(&state, &root, &from).await;
            std::fs::write(from.join("notes.txt"), b"mine").unwrap();

            let before = engine::collect_rows(&state.session()).remove(0);
            let hash = before.info_hash.clone();
            let chosen = state.session().get(id.into()).unwrap().only_files();
            let trackers = trackers_of(&state, id);
            labels::assign(&state, std::slice::from_ref(&hash), Some("films")).unwrap();
            state.queue_paused.lock().insert(hash.clone());
            state.seeding.lock().record(&TorrentRow { uploaded_bytes: 500, ..before.clone() }, 0);

            let films = root.join("films");
            let folder = films.to_string_lossy().into_owned();
            assert_eq!(elsewhere(&state, vec![id], &films), [id]);
            let started = move_torrents_inner(app.handle(), &state, vec![id], folder.clone())
                .await
                .unwrap();
            assert_eq!((started.moving, started.refused.len()), (1, 0), "{started:?}");
            let to = films.join("Release");
            let row = arrived(&state, &hash, &to).await;

            assert_eq!(std::fs::read(to.join("a.bin")).unwrap(), part(1));
            assert_eq!(std::fs::read(to.join("b.exe")).unwrap(), part(2));
            assert_eq!(std::fs::read(from.join("notes.txt")).unwrap(), b"mine");
            assert!(!from.join("a.bin").exists() && !from.join("b.exe").exists());

            assert_eq!(pieces_held(&state, row.id), 2, "every file was checked again");
            assert_eq!((row.id, row.state.as_str(), row.finished), (id, "complete", true));
            assert_eq!(row.label.as_deref(), Some("films"));
            assert!(row.queued, "the queue no longer holds it");
            assert_eq!(row.uploaded_bytes, 500);
            let handle = state.session().get(id.into()).unwrap();
            assert!(handle.is_paused());
            assert_eq!(handle.only_files(), chosen);
            assert_eq!(trackers_of(&state, id), trackers);

            let log = state.activity.lock().list();
            let moved = log.iter().find(|e| e.kind == "moved").expect("nothing was recorded");
            assert_eq!(moved.detail, Some(format!("Moved to {}", to.display())));
            assert!(MoveJournal::load(root.join("moving.json")).is_empty());
            assert_eq!(kept_records(&state), 0);

            // Asked for again, there is nothing to do.
            assert!(elsewhere(&state, vec![id], &films).is_empty());
            let again = move_torrents_inner(app.handle(), &state, vec![id], folder).await.unwrap();
            assert_eq!((again.moving, again.already), (0, 1));
        });
    }

    /// A torrent of one file sits in a folder with everything else you have
    /// downloaded. Only its file leaves, and the folder stays.
    #[test]
    fn one_file_is_moved_out_of_a_shared_folder() {
        tauri::async_runtime::block_on(async {
            let app = test_app("move-single", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            state.settings.write().start_paused = true;
            let downloads = root.join("downloads");
            std::fs::create_dir_all(&downloads).unwrap();
            std::fs::write(downloads.join("mine.txt"), b"mine").unwrap();

            let id = add_file_with_defaults(&state, "a".into(), Bytes::from(torrent_bytes(false)))
                .await
                .unwrap()
                .id
                .unwrap();
            settle(&state, id).await;
            let row = engine::collect_rows(&state.session()).remove(0);
            assert_eq!(Path::new(&row.output_folder), downloads);
            assert!(downloads.join("a").exists());

            let films = root.join("films");
            let folder = films.to_string_lossy().into_owned();
            let started = move_torrents_inner(app.handle(), &state, vec![id], folder).await.unwrap();
            assert_eq!(started.moving, 1, "{started:?}");
            arrived(&state, &row.info_hash, &films).await;

            assert!(films.join("a").exists() && !downloads.join("a").exists());
            assert_eq!(std::fs::read(downloads.join("mine.txt")).unwrap(), b"mine");

            // Emptied, the folder everything downloads to is still not removed.
            std::fs::remove_file(downloads.join("mine.txt")).unwrap();
            let back = downloads.to_string_lossy().into_owned();
            move_torrents_inner(app.handle(), &state, vec![id], back).await.unwrap();
            arrived(&state, &row.info_hash, &downloads).await;
            assert!(films.exists() && downloads.join("a").exists());
        });
    }

    /// Torrents moved together take the disk in turn.
    #[test]
    fn several_torrents_are_moved_one_after_another() {
        tauri::async_runtime::block_on(async {
            let app = test_app("move-many", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            state.settings.write().start_paused = true;
            let mut ids = Vec::new();
            for name in ["One", "Two", "Three"] {
                let torrent = make_torrent(&root.join("made"), name, name.as_bytes(), &[]).await;
                let added = add_file_with_defaults(&state, name.into(), torrent).await.unwrap();
                settle(&state, added.id.unwrap()).await;
                ids.push(added.id.unwrap());
            }

            let films = root.join("films");
            let folder = films.to_string_lossy().into_owned();
            let started = move_torrents_inner(app.handle(), &state, ids, folder).await.unwrap();
            assert_eq!(started.moving, 3, "{started:?}");

            let arrived = || {
                let rows = rows_with_totals(&state);
                assert_eq!(rows.len(), 3, "one dropped out of the list");
                let there = |r: &&TorrentRow| Path::new(&r.output_folder).starts_with(&films);
                rows.iter().filter(|r| r.state != "moving").filter(there).count()
            };
            for _ in 0..200 {
                assert!(state.moving.lock().len() <= 1, "two were moving at once");
                if arrived() == 3 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert_eq!(arrived(), 3);
            for name in ["One", "Two", "Three"] {
                assert!(films.join(name).join("a.bin").exists());
                assert!(!root.join("downloads").join(name).exists(), "its emptied folder was left");
            }
        });
    }

    /// A move that cannot go ahead says why and touches nothing.
    #[test]
    fn a_move_that_cannot_go_ahead_is_refused() {
        tauri::async_runtime::block_on(async {
            let app = test_app("move-refused", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            state.settings.write().start_paused = true;
            let torrent = make_torrent(&root.join("made"), "Release", b"some bytes", &[]).await;
            let id = add_file_with_defaults(&state, "a".into(), torrent).await.unwrap().id.unwrap();
            settle(&state, id).await;
            let from = root.join("downloads").join("Release");
            let ask = |folder: PathBuf| {
                let folder = folder.to_string_lossy().into_owned();
                move_torrents_inner(app.handle(), &state, vec![id], folder)
            };
            let untouched = || {
                let rows = engine::collect_rows(&state.session());
                let here = Path::new(&rows[0].output_folder) == from;
                here && state.moving.lock().is_empty() && from.join("a.bin").exists()
            };

            // A file of the same name is already where one of its files would go.
            let taken = root.join("taken");
            std::fs::create_dir_all(taken.join("Release")).unwrap();
            std::fs::write(taken.join("Release").join("b.bin"), b"theirs").unwrap();
            let refused = ask(taken.clone()).await.unwrap();
            assert_eq!((refused.moving, refused.refused.len()), (0, 1), "{refused:?}");
            assert_eq!(refused.refused[0].name, "Release");
            assert!(refused.refused[0].reason.contains("already there"), "{refused:?}");
            assert!(untouched());
            assert_eq!(std::fs::read(taken.join("Release").join("b.bin")).unwrap(), b"theirs");
            assert!(!taken.join("Release").join("a.bin").exists());

            // Into its own folder.
            let refused = ask(from.clone()).await.unwrap();
            assert!(refused.refused[0].reason.contains("inside"), "{refused:?}");
            assert!(untouched());

            // To where it already is.
            let same = ask(root.join("downloads")).await.unwrap();
            assert_eq!((same.already, same.moving, same.refused.len()), (1, 0, 0));
            assert!(untouched());

            assert!(ask(PathBuf::from("not/a/full/path")).await.is_err());

            // Before its details arrive there are no files to speak of.
            state.session().get(id.into()).unwrap().metadata.store(None);
            let refused = ask(root.join("films")).await.unwrap();
            assert!(refused.refused[0].reason.contains("details"), "{refused:?}");
            assert!(elsewhere(&state, vec![id], &root.join("films")).is_empty());
            assert!(!root.join("films").exists());
        });
    }

    /// A download still in the incomplete folder is not moved. It goes to
    /// the new folder when it finishes.
    #[test]
    fn a_download_in_the_incomplete_folder_changes_where_it_will_go() {
        tauri::async_runtime::block_on(async {
            let app = test_app("move-later", false).await;
            let state = app.state::<AppState>();
            let root = PathBuf::from(state.settings.read().download_dir.clone())
                .parent()
                .unwrap()
                .to_path_buf();
            {
                let mut settings = state.settings.write();
                settings.start_paused = true;
                settings.incomplete_dir = root.join("partial").to_string_lossy().into_owned();
            }
            let torrent = make_torrent(&root.join("made"), "Release", b"some bytes", &[]).await;
            let id = add_file_with_defaults(&state, "a".into(), torrent).await.unwrap().id.unwrap();
            settle(&state, id).await;
            let row = engine::collect_rows(&state.session()).remove(0);
            let waiting = || state.pending_moves.lock().get(&row.info_hash).cloned().map(PathBuf::from);
            assert_eq!(waiting(), Some(root.join("downloads").join("Release")));

            let films = root.join("films");
            let folder = films.to_string_lossy().into_owned();
            assert_eq!(elsewhere(&state, vec![id], &films), [id]);
            let started = move_torrents_inner(app.handle(), &state, vec![id], folder.clone())
                .await
                .unwrap();
            assert_eq!((started.later, started.moving), (1, 0), "{started:?}");
            assert_eq!(waiting(), Some(films.join("Release")));
            let now = engine::collect_rows(&state.session()).remove(0);
            assert_eq!(now.output_folder, row.output_folder);
            assert!(state.moving.lock().is_empty() && !films.exists());

            let again = move_torrents_inner(app.handle(), &state, vec![id], folder).await.unwrap();
            assert_eq!((again.later, again.already), (0, 1));
        });
    }

    /// The move a finished download makes out of the incomplete folder keeps
    /// what the engine had verified too.
    #[test]
    fn a_finished_download_is_not_checked_again_after_its_move() {
        tauri::async_runtime::block_on(async {
            let (app, root) = resuming_app("resume-move-out").await;
            let state = app.state::<AppState>();
            let partial = root.join("partial").to_string_lossy().into_owned();
            {
                let mut settings = state.settings.write();
                settings.start_paused = true;
                settings.incomplete_dir = partial.clone();
            }
            let torrent = two_part_torrent(&root).await;
            let staged = resolve(&state.session(), &staged_file(torrent.to_vec()), &[]).await.unwrap();
            let staging = PathBuf::from(staging_folder(&partial, &staged));
            let id = add_half_known(&state, &root, &staging).await;

            let rows = engine::collect_rows(&state.session());
            assert!(rows[0].finished);
            crate::supervisor::Supervisor::default().move_finished(app.handle(), &state, &rows);
            let destination = root.join("downloads").join("Release");
            let row = arrived(&state, &rows[0].info_hash, &destination).await;

            assert_eq!(row.id, id);
            assert!(destination.join("a.bin").exists() && !staging.exists());
            assert_eq!(pieces_held(&state, id), 2, "every file was checked again");
            assert_eq!(kept_records(&state), 0);
        });
    }

    /// Quitting while a chosen move is under way leaves the torrent out of
    /// the session. The next launch finishes the move, puts it back, and
    /// checks its files, since it cannot know how far the move got.
    #[test]
    fn a_chosen_move_cut_short_is_finished_at_the_next_launch() {
        tauri::async_runtime::block_on(async {
            let (app, root) = resuming_app("move-to-resume").await;
            let state = app.state::<AppState>();
            state.settings.write().start_paused = true;
            let from = root.join("downloads").join("Release");
            let to = root.join("films").join("Release");
            let id = add_half_known(&state, &root, &from).await;
            std::fs::write(from.join("notes.txt"), b"mine").unwrap();

            // As the move leaves things once one file has gone across.
            let row = TorrentRow {
                state: "moving".into(),
                output_folder: to.to_string_lossy().into_owned(),
                ..engine::collect_rows(&state.session()).remove(0)
            };
            let hash = row.info_hash.clone();
            let token = restore_token(&state, id).await.unwrap();
            assert!(resume::keep(&state, id));
            detach(&state, id).await.unwrap();
            std::fs::create_dir_all(&to).unwrap();
            std::fs::rename(from.join("a.bin"), to.join("a.bin")).unwrap();
            let journal = serde_json::json!({ &hash: {
                "row": row,
                "token": token,
                "from": from,
                "to": to,
                "files": ["a.bin", "b.exe"],
                "own_folder": true
            }});
            let kept = root.join("moving.json");
            std::fs::write(&kept, serde_json::to_vec(&journal).unwrap()).unwrap();

            *state.unfinished_moves.lock() = MoveJournal::load(kept.clone());
            resume::clear_leftovers(&state);
            crate::supervisor::resume_moves(app.handle());
            assert_eq!(rows_with_totals(&state)[0].state, "moving");
            let row = arrived(&state, &hash, &to).await;

            assert_eq!(row.id, id);
            assert!(to.join("a.bin").exists() && to.join("b.exe").exists());
            assert_eq!(std::fs::read(from.join("notes.txt")).unwrap(), b"mine");
            assert!(!from.join("b.exe").exists());
            assert_eq!(pieces_held(&state, id), 4, "the files were not checked");
            assert!(MoveJournal::load(kept).is_empty());
        });
    }

    /// A torrent of one small file with these trackers, private or not. Its
    /// name gives it an info hash of its own.
    fn tracked_torrent(name: &str, trackers: &[&str], private: bool) -> Bytes {
        let tiers: String = trackers.iter().map(|t| format!("l{}:{t}e", t.len())).collect();
        let first = trackers.first().map(|t| format!("8:announce{}:{t}", t.len()));
        let flag = if private { "7:privatei1e" } else { "" };
        Bytes::from(format!(
            "d{}13:announce-listl{tiers}e4:infod6:lengthi1e4:name{}:{name}\
             12:piece lengthi16384e6:pieces20:AAAAAAAAAAAAAAAAAAAA{flag}ee",
            first.unwrap_or_default(),
            name.len()
        ))
    }

    async fn add_tracked(state: &AppState, name: &str, trackers: &[&str], private: bool) -> usize {
        let torrent = tracked_torrent(name, trackers, private);
        add_file_with_defaults(state, name.into(), torrent).await.unwrap().id.unwrap()
    }

    fn replacing(find: &str, replace: &str) -> TrackerEdit {
        TrackerEdit { ids: None, remove: false, find: find.into(), replace: replace.into() }
    }

    fn removing(find: &str) -> TrackerEdit {
        TrackerEdit { ids: None, remove: true, find: find.into(), replace: String::new() }
    }

    const OLD_KEY: &str = "https://tracker.example/oldkey/announce";
    const NEW_KEY: &str = "https://tracker.example/newkey/announce";
    const OPEN_TRACKER: &str = "udp://open.example:6969/announce";

    /// A changed passkey is rewritten in every torrent that carries it,
    /// private ones included, and nothing else is touched.
    #[test]
    fn a_tracker_address_is_rewritten_across_torrents() {
        tauri::async_runtime::block_on(async {
            let app = test_app("edit-replace", false).await;
            let state = app.state::<AppState>();
            state.settings.write().start_paused = true;
            let public = add_tracked(&state, "edit-public", &[OLD_KEY, OPEN_TRACKER], false).await;
            let private = add_tracked(&state, "edit-private", &[OLD_KEY], true).await;
            let other = add_tracked(&state, "edit-other", &[OPEN_TRACKER], false).await;
            let mut progress = events(&app, "greenhouse://tracker-edit");

            let edit = replacing("/oldkey/", "/newkey/");
            let preview = preview_edit(&state, &edit).unwrap();
            assert_eq!((preview.torrents, preview.trackers), (2, 2));
            assert_eq!((preview.private, preview.bare), (1, 0));
            assert!(preview.skipped.is_empty());
            assert_eq!(
                preview.examples[0],
                EditExample {
                    name: "edit-public".into(),
                    before: OLD_KEY.into(),
                    after: Some(NEW_KEY.into()),
                }
            );
            assert_eq!(trackers_of(&state, public), vec![OLD_KEY, OPEN_TRACKER]);

            let result = edit_trackers_inner(app.handle(), &state, edit.clone()).await.unwrap();

            assert_eq!((result.changed, result.trackers), (2, 2));
            assert!(result.skipped.is_empty() && result.failed.is_empty());
            assert_eq!(trackers_of(&state, public), vec![NEW_KEY, OPEN_TRACKER]);
            assert_eq!(trackers_of(&state, private), vec![NEW_KEY]);
            assert_eq!(trackers_of(&state, other), vec![OPEN_TRACKER]);
            assert_eq!(progress.recv().await.unwrap(), r#"{"done":1,"total":2}"#);
            assert_eq!(progress.recv().await.unwrap(), r#"{"done":2,"total":2}"#);
            assert!(state.tracker_edits.lock().tokens().is_empty());

            let log = state.activity.lock().list();
            assert_eq!(log[0].kind, "trackers");
            assert_eq!(log[0].title, "2 torrents");
            assert_eq!(log[0].detail.as_deref(), Some("2 trackers on tracker.example rewritten"));

            // Nothing carries the old key now, so a second go changes nothing.
            let again = edit_trackers_inner(app.handle(), &state, edit).await.unwrap();
            assert_eq!(again.changed, 0);
            assert_eq!(state.activity.lock().list().len(), 1);

            // Only the torrents asked about are looked through.
            let some = TrackerEdit { ids: Some(vec![private, other]), ..replacing("newkey", "third") };
            assert_eq!(preview_edit(&state, &some).unwrap().torrents, 1);
        });
    }

    /// Removing takes the whole tracker off, and leaves alone a private
    /// torrent that would have none left.
    #[test]
    fn a_tracker_is_removed_but_never_the_last_of_a_private_torrent() {
        tauri::async_runtime::block_on(async {
            let app = test_app("edit-remove", false).await;
            let state = app.state::<AppState>();
            state.settings.write().start_paused = true;
            let spare = "https://spare.example/key/announce";
            let public = add_tracked(&state, "remove-public", &[OLD_KEY, OPEN_TRACKER], false).await;
            let only = add_tracked(&state, "remove-only", &[OLD_KEY], true).await;
            let two = add_tracked(&state, "remove-two", &[OLD_KEY, spare], true).await;
            let bare = add_tracked(&state, "remove-bare", &[OLD_KEY], false).await;

            let edit = removing("tracker.example");
            let preview = preview_edit(&state, &edit).unwrap();
            assert_eq!((preview.torrents, preview.trackers), (3, 3));
            assert_eq!((preview.private, preview.bare), (1, 1));
            assert_eq!(preview.skipped.len(), 1);
            assert_eq!(preview.skipped[0].name, "remove-only");
            assert!(preview.skipped[0].reason.contains("private"));
            assert!(preview.examples.iter().all(|e| e.after.is_none()));
            assert_eq!(preview.examples.len(), 3);

            let result = edit_trackers_inner(app.handle(), &state, edit).await.unwrap();

            assert_eq!((result.changed, result.trackers), (3, 3));
            assert_eq!(result.skipped, preview.skipped);
            assert_eq!(trackers_of(&state, public), vec![OPEN_TRACKER]);
            assert_eq!(trackers_of(&state, only), vec![OLD_KEY]);
            assert_eq!(trackers_of(&state, two), vec![spare]);
            assert!(trackers_of(&state, bare).is_empty());
            let log = state.activity.lock().list();
            assert_eq!(log[0].detail.as_deref(), Some("3 trackers on tracker.example removed"));
        });
    }

    /// An edit that would leave something that is not a tracker address
    /// changes nothing and says which torrents it was.
    #[test]
    fn an_edit_that_would_break_an_address_is_not_made() {
        tauri::async_runtime::block_on(async {
            let app = test_app("edit-invalid", false).await;
            let state = app.state::<AppState>();
            state.settings.write().start_paused = true;
            let id = add_tracked(&state, "invalid", &[OLD_KEY], false).await;

            let edit = replacing("https://", "ftp://");
            let preview = preview_edit(&state, &edit).unwrap();
            assert_eq!(preview.torrents, 0);
            assert_eq!(preview.skipped.len(), 1);

            let result = edit_trackers_inner(app.handle(), &state, edit).await.unwrap();
            assert_eq!(result.changed, 0);
            assert_eq!(result.skipped[0].name, "invalid");
            assert!(result.skipped[0].reason.contains("ftp://tracker.example/oldkey/announce"));
            assert_eq!(trackers_of(&state, id), vec![OLD_KEY]);
            assert!(state.activity.lock().list().is_empty());

            // Emptying the address is asked for by name, never by leaving a field blank.
            assert!(preview_edit(&state, &replacing("oldkey", "")).is_err());
            assert!(edit_trackers_inner(app.handle(), &state, replacing("", "x")).await.is_err());
            assert_eq!(trackers_of(&state, id), vec![OLD_KEY]);
        });
    }

    /// A torrent the engine will not take with its new trackers goes back
    /// with the ones it had, and the torrents after it are still changed.
    #[test]
    fn a_torrent_that_cannot_be_changed_keeps_its_trackers() {
        tauri::async_runtime::block_on(async {
            let app = test_app("edit-rollback", false).await;
            let state = app.state::<AppState>();
            state.settings.write().start_paused = true;
            let first = add_tracked(&state, "rollback-first", &[OLD_KEY], false).await;
            let stuck = add_tracked(&state, "rollback-stuck", &[OLD_KEY, OPEN_TRACKER], true).await;
            let last = add_tracked(&state, "rollback-last", &[OLD_KEY], false).await;
            let hash = state.session().get(stuck.into()).unwrap().info_hash().as_string();
            TURNED_DOWN.lock().push((hash, "/newkey/".into()));
            let mut progress = events(&app, "greenhouse://tracker-edit");

            let edit = replacing("/oldkey/", "/newkey/");
            let result = edit_trackers_inner(app.handle(), &state, edit).await.unwrap();

            assert_eq!((result.changed, result.trackers), (2, 2));
            assert_eq!(result.failed.len(), 1);
            assert_eq!(result.failed[0].name, "rollback-stuck");
            assert!(result.failed[0].reason.contains("left as it was"), "{:?}", result.failed);
            assert_eq!(trackers_of(&state, first), vec![NEW_KEY]);
            assert_eq!(trackers_of(&state, stuck), vec![OLD_KEY, OPEN_TRACKER]);
            assert_eq!(trackers_of(&state, last), vec![NEW_KEY]);
            for done in 1..=3 {
                let said = progress.recv().await.unwrap();
                assert_eq!(said, format!(r#"{{"done":{done},"total":3}}"#));
            }

            // It is back as it was, and nothing is left to finish at the next launch.
            let rows = engine::collect_rows(&state.session());
            let row = rows.iter().find(|r| r.id == stuck).unwrap();
            assert!(row.private && row.stopped);
            assert!(state.tracker_edits.lock().tokens().is_empty());
            let log = state.activity.lock().list();
            assert_eq!(log[0].title, "2 torrents");
            let failed = log.iter().find(|e| e.kind == "failed").unwrap();
            assert_eq!(failed.title, "rollback-stuck");
        });
    }

    /// A torrent that was out of the session for a tracker change when
    /// Greenhouse stopped is put back at the next launch, with the change made.
    #[test]
    fn a_tracker_change_cut_short_is_finished_at_the_next_launch() {
        tauri::async_runtime::block_on(async {
            let (app, root) = resuming_app("edit-journal").await;
            let state = app.state::<AppState>();
            state.settings.write().start_paused = true;
            let id = add_tracked(&state, "journal", &[OLD_KEY], false).await;
            let hash = engine::collect_rows(&state.session())[0].info_hash.clone();

            // As it is left when Greenhouse stops between taking it out and putting it back.
            let token = restore_token(&state, id).await.unwrap();
            let noted = RestoreToken { trackers: vec![NEW_KEY.into()], ..token };
            state.tracker_edits.lock().insert(noted);
            detach(&state, id).await.unwrap();
            assert!(engine::collect_rows(&state.session()).is_empty());

            *state.tracker_edits.lock() = EditJournal::load(root.join("tracker-edits.json"));
            finish_tracker_edits(&state).await;

            let rows = engine::collect_rows(&state.session());
            assert_eq!((rows.len(), rows[0].id), (1, id));
            assert_eq!(rows[0].info_hash, hash);
            assert!(rows[0].stopped);
            assert_eq!(trackers_of(&state, id), vec![NEW_KEY]);
            assert!(EditJournal::load(root.join("tracker-edits.json")).tokens().is_empty());

            // One that made it back on its own is only crossed off.
            let token = restore_token(&state, id).await.unwrap();
            state.tracker_edits.lock().insert(RestoreToken { trackers: vec![], ..token });
            finish_tracker_edits(&state).await;
            assert_eq!(trackers_of(&state, id), vec![NEW_KEY]);
            assert!(state.tracker_edits.lock().tokens().is_empty());
        });
    }

    /// An HTTP tracker on this machine that answers every request with a
    /// bencoded `body`, and counts the requests by the start of their path.
    async fn counting_tracker(body: &'static str) -> (String, Arc<Mutex<Vec<String>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}/announce", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut request = [0u8; 2048];
                let length = socket.read(&mut request).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&request[..length]).into_owned();
                let path = text.split(['?', ' ']).nth(1).unwrap_or_default().to_string();
                seen.lock().push(path);
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
            }
        });
        (url, asked)
    }

    const COUNTS: &str = "d5:filesd3:anyd8:completei12e10:incompletei3eeee";
    const REFUSAL: &str = "d14:failure reason20:Unregistered torrente";

    /// Opening the Trackers tab asks for counts once, and what it learns
    /// stays with the torrent through a restart and a tracker change.
    #[test]
    fn tracker_counts_are_asked_for_on_demand_and_kept() {
        tauri::async_runtime::block_on(async {
            let (app, root) = resuming_app("scrape").await;
            let state = app.state::<AppState>();
            state.settings.write().start_paused = true;
            let (tracker, asked) = counting_tracker(COUNTS).await;
            let id = add_tracked(&state, "scraped", &[&tracker, "wss://ws.example/announce"], false).await;
            let quick = Duration::from_secs(2);

            let listed = scrape_trackers_inner(&state, id, false, quick).await.unwrap();
            let of = |listed: &[TrackerStatus], url: &str| {
                listed.iter().find(|s| s.url == url).cloned().unwrap()
            };
            let counted = of(&listed, &tracker);
            assert_eq!((counted.seeders, counted.leechers), (Some(12), Some(3)));
            // Paused, it has announced to nothing.
            assert_eq!((counted.status, counted.at), ("waiting", None));
            assert_eq!(of(&listed, "wss://ws.example/announce").status, "unused");
            assert_eq!(*asked.lock(), ["/scrape"]);

            // Asked a moment ago, so not again until it is asked for by hand.
            scrape_trackers_inner(&state, id, false, quick).await.unwrap();
            assert_eq!(asked.lock().len(), 1);
            scrape_trackers_inner(&state, id, true, quick).await.unwrap();
            assert_eq!(*asked.lock(), ["/scrape", "/scrape"]);

            let build = |settings: Settings| resuming_engine(root.clone(), settings);
            restart_engine_with(app.handle(), &state, build).await.unwrap();
            let handle = state.session().get(id.into()).unwrap();
            assert_eq!(of(&engine::tracker_statuses(&handle, false), &tracker).seeders, Some(12));

            let extra = "udp://127.0.0.1:1/announce";
            let applied = apply_trackers_inner(&state, id, vec![extra.into()], false).await.unwrap();
            let handle = state.session().get(applied.id.into()).unwrap();
            let listed = engine::tracker_statuses(&handle, false);
            assert_eq!(of(&listed, &tracker).seeders, Some(12));
            assert_eq!(of(&listed, extra).seeders, None);

            // A tracker it no longer has is forgotten, and so is a torrent that is removed.
            let hash = handle.info_hash().as_string();
            apply_trackers_inner(&state, applied.id, vec![extra.into()], true).await.unwrap();
            assert!(!announces::known(&hash).contains_key(&tracker));
            announces::note_scrape(&hash, extra, Some((1, 0)));
            forget_inner(&state, applied.id).await.unwrap();
            assert!(announces::known(&hash).is_empty());
            assert_eq!(asked.lock().len(), 2, "only scrapes were sent, never an announce");
        });
    }

    /// Waits for a torrent's row to say what `wanted` asks of it.
    async fn row_when(
        state: &AppState,
        info_hash: &str,
        wanted: impl Fn(&TorrentRow) -> bool,
    ) -> TorrentRow {
        for _ in 0..400 {
            let row = rows_with_totals(state).into_iter().find(|r| r.info_hash == info_hash);
            if let Some(row) = row.filter(|row| wanted(row)) {
                return row;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("the row never came to say that");
    }

    /// A tracker's refusal shows on the row of a running torrent, stays
    /// through a restart of the engine, and goes when the torrent is paused,
    /// has its tracker changed for one that works, or is removed.
    #[test]
    fn a_tracker_problem_follows_the_torrent() {
        tauri::async_runtime::block_on(async {
            announces::listen();
            let (app, root) = resuming_app("problem").await;
            let state = app.state::<AppState>();
            let (refusing, _) = counting_tracker(REFUSAL).await;
            let (working, announced) = counting_tracker("d8:intervali1800e5:peers0:e").await;
            let id = add_tracked(&state, "troubled", &[&refusing], true).await;
            let healthy = add_tracked(&state, "healthy", &[&working], false).await;
            let hash = |id: usize| state.session().get(id.into()).unwrap().info_hash().as_string();
            let (troubled, fine) = (hash(id), hash(healthy));

            let row = row_when(&state, &troubled, |row| row.tracker_problem.is_some()).await;
            let problem = row.tracker_problem.unwrap();
            assert_eq!(problem.kind, announces::ProblemKind::Unregistered);
            assert_eq!(problem.message, "Unregistered torrent");
            assert_eq!(problem.tracker.as_deref(), Some("127.0.0.1"));
            row_when(&state, &fine, |_| !announced.lock().is_empty()).await;
            assert_eq!(row_when(&state, &fine, |_| true).await.tracker_problem, None);

            let build = |settings: Settings| resuming_engine(root.clone(), settings);
            restart_engine_with(app.handle(), &state, build).await.unwrap();
            row_when(&state, &troubled, |row| row.tracker_problem.is_some()).await;

            // Paused, it announces to nothing, so there is nothing wrong to show.
            torrent_action(app.state(), id, "pause".into()).await.unwrap();
            row_when(&state, &troubled, |row| row.stopped && row.tracker_problem.is_none()).await;
            let handle = state.session().get(id.into()).unwrap();
            assert_eq!(engine::tracker_statuses(&handle, false)[0].status, "rejected");
            torrent_action(app.state(), id, "start".into()).await.unwrap();
            row_when(&state, &troubled, |row| row.tracker_problem.is_some()).await;

            // Its tracker is changed for one that answers, and it keeps its id.
            let edit = replacing(&refusing, &working);
            let result = edit_trackers_inner(app.handle(), &state, edit).await.unwrap();
            assert_eq!(result.changed, 1);
            let row = row_when(&state, &troubled, |row| {
                row.tracker_problem.is_none() && announced.lock().len() >= 2
            })
            .await;
            assert_eq!(row.id, id);
            assert!(!announces::known(&troubled).contains_key(&refusing));

            torrent_action(app.state(), id, "delete".into()).await.unwrap();
            assert!(announces::known(&troubled).is_empty());
        });
    }

    /// A torrent whose tracker has yet to answer has no problem, and neither
    /// has one with a tracker that works among ones that do not.
    #[test]
    fn a_torrent_is_not_in_trouble_while_a_tracker_may_still_answer() {
        tauri::async_runtime::block_on(async {
            announces::listen();
            let app = test_app("problem-mixed", false).await;
            let state = app.state::<AppState>();
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let gone = format!("http://{}/announce", listener.local_addr().unwrap());
            drop(listener);
            // Accepts the connection and then says nothing.
            let mute = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let quiet = format!("http://{}/announce", mute.local_addr().unwrap());
            let (working, _) = counting_tracker("d8:intervali1800e5:peers0:e").await;

            let waiting = add_tracked(&state, "waiting", &[&gone, &quiet], false).await;
            let mixed = add_tracked(&state, "mixed", &[&gone, &working], false).await;
            let dead = add_tracked(&state, "dead", &[&gone], false).await;
            let hash = |id: usize| state.session().get(id.into()).unwrap().info_hash().as_string();

            let row = row_when(&state, &hash(dead), |row| row.tracker_problem.is_some()).await;
            let problem = row.tracker_problem.unwrap();
            assert_eq!(problem.kind, announces::ProblemKind::Unreachable);
            assert_eq!(problem.message, "refused the connection");

            let silent = |id: usize| {
                let known = announces::known(&hash(id));
                known.get(&gone).is_some_and(|k| k.announce.is_some())
            };
            let answered = |id: usize| {
                let known = announces::known(&hash(id));
                known.get(&working).is_some_and(|k| k.announce.is_some())
            };
            let row = row_when(&state, &hash(mixed), |_| silent(mixed) && answered(mixed)).await;
            assert_eq!(row.tracker_problem, None);
            let row = row_when(&state, &hash(waiting), |_| silent(waiting)).await;
            assert_eq!(row.tracker_problem, None);
        });
    }

    /// What an edit reports is read by `TrackerEditPreview` and
    /// `TrackerEditResult` in `src/lib/types.ts`.
    #[test]
    fn a_tracker_edit_reports_in_the_agreed_shape() {
        let note = || EditNote { name: "a".into(), reason: "b".into() };
        let preview = TrackerEditPreview {
            torrents: 2,
            trackers: 3,
            private: 1,
            bare: 0,
            examples: vec![EditExample { name: "a".into(), before: "x".into(), after: None }],
            skipped: vec![note()],
        };
        assert_eq!(
            serde_json::to_value(preview).unwrap(),
            serde_json::json!({
                "torrents": 2,
                "trackers": 3,
                "private": 1,
                "bare": 0,
                "examples": [{ "name": "a", "before": "x", "after": null }],
                "skipped": [{ "name": "a", "reason": "b" }]
            })
        );
        let result = TrackerEditResult { changed: 2, trackers: 3, skipped: vec![], failed: vec![note()] };
        assert_eq!(
            serde_json::to_value(result).unwrap(),
            serde_json::json!({
                "changed": 2,
                "trackers": 3,
                "skipped": [],
                "failed": [{ "name": "a", "reason": "b" }]
            })
        );
    }

    /// Puts the engine of a test app behind a proxy, with nothing else in
    /// use, as Greenhouse sees it. The engine itself stays as it was.
    fn behind_proxy(state: &AppState, settings: proxy::Proxy) {
        let route = proxy::Route { only: true, ..proxy::route(&settings).unwrap().0.unwrap() };
        let http = reqwest::Client::builder().proxy(route.http.clone()).build().unwrap();
        let running = state.engine.get();
        let engine = engine::Engine {
            session: running.session.clone(),
            bound_interface: None,
            proxy: Some(route),
            http,
            blocklist_active: false,
            blocklist_loaded: None,
            warnings: vec![],
        };
        state.engine.set(engine::Running::new(engine, running.applied.clone()));
    }

    /// With nothing but the proxy in use, Greenhouse sends nothing of its own
    /// to a UDP tracker and says the tracker is left out, not that it failed.
    /// The tracker stays on the torrent for when the switch is turned off.
    #[test]
    fn udp_trackers_are_left_alone_while_nothing_but_the_proxy_is_used() {
        tauri::async_runtime::block_on(async {
            announces::listen();
            let app = test_app("proxy-only", false).await;
            let state = app.state::<AppState>();
            let (socks, asked) = proxy::fake::socks(None).await;
            behind_proxy(&state, proxy::fake::settings(socks, None));
            let (http, scraped) = counting_tracker(COUNTS).await;
            let listening = std::net::UdpSocket::bind(("127.0.0.1", 0)).unwrap();
            listening.set_nonblocking(true).unwrap();
            let udp = format!("udp://{}/announce", listening.local_addr().unwrap());
            let quick = Duration::from_secs(2);

            state.settings.write().start_paused = true;
            let id = add_tracked(&state, "behind", &[&http, &udp], false).await;

            let listed = scrape_trackers_inner(&state, id, true, quick).await.unwrap();
            let of = |url: &str| listed.iter().find(|s| s.url == url).cloned().unwrap();
            assert_eq!(of(&udp).status, "unused");
            assert_eq!(of(&udp).message.as_deref(), Some(announces::UDP_OFF));
            assert_eq!((of(&udp).seeders, of(&udp).counted_at), (None, None));
            assert_eq!((of(&http).status, of(&http).seeders), ("waiting", Some(12)));
            assert_eq!(*scraped.lock(), ["/scrape"]);

            let both = vec![udp.clone(), http.clone()];
            let health = check_trackers_inner(&state.engine.get(), both, quick).await;
            assert_eq!((health[0].status, health[1].status), ("skipped", "answered"));
            assert_eq!(health[0].reason.as_deref(), Some(announces::UDP_OFF));

            // Both requests went through the proxy, and the UDP tracker heard nothing.
            let place = http.trim_start_matches("http://").trim_end_matches("/announce");
            assert_eq!(*asked.lock(), [place, place]);
            assert!(listening.recv_from(&mut [0u8; 64]).is_err());

            let running = state.engine.get();
            let detail = engine::torrent_detail(&running.api, &state.paths, id, running.proxy_only());
            let shown = detail.unwrap().tracker_status;
            assert_eq!(shown.iter().find(|s| s.url == udp).unwrap().status, "unused");
            assert!(trackers_of(&state, id).contains(&udp));

            // Running with no tracker but UDP ones, it has none it can use.
            state.settings.write().start_paused = false;
            let lone = add_tracked(&state, "udp-only", &["udp://127.0.0.1:1/announce"], false).await;
            let hash = state.session().get(lone.into()).unwrap().info_hash().as_string();
            let row = row_when(&state, &hash, |row| row.tracker_problem.is_some()).await;
            let problem = row.tracker_problem.unwrap();
            assert_eq!((problem.kind, problem.tracker), (announces::ProblemKind::Unused, None));
        });
    }

    #[test]
    fn proxy_settings_are_checked_before_they_are_saved() {
        tauri::async_runtime::block_on(async {
            let app = test_app("proxy-save", false).await;
            let state = app.state::<AppState>();
            std::fs::create_dir_all(&state.paths.config_dir).unwrap();
            let mut next = state.settings.read().clone();

            next.proxy = proxy::Proxy { enabled: true, ..Default::default() };
            let refused = store_settings(&state, next.clone()).unwrap_err();
            assert!(refused.contains("host name"), "{refused}");
            assert!(!state.settings.read().proxy.enabled);

            next.proxy.host = " proxy.example ".into();
            next.proxy.username = "ada".into();
            next.proxy.password = "p@ss".into();
            let refused = store_settings(&state, next.clone()).unwrap_err();
            assert!(refused.contains("the character @") && !refused.contains("p@ss"), "{refused}");

            next.proxy.password = "s3cret".into();
            let saved = store_settings(&state, next).unwrap();
            assert_eq!(saved.proxy.host, "proxy.example");
            assert_eq!(settings::load(&state.paths.settings_file()).0.proxy, saved.proxy);
        });
    }

    #[test]
    fn a_proxy_is_tried_as_it_is_filled_in() {
        tauri::async_runtime::block_on(async {
            let (socks, asked) = proxy::fake::socks(Some(("ada", "s3cret"))).await;
            // Not switched on yet, and with a space typed after the host.
            let mut typed = proxy::fake::settings(socks, Some(("ada", "s3cret")));
            typed.enabled = false;
            typed.host.push(' ');

            let passed = test_proxy(typed.clone()).await.unwrap();
            assert_eq!((passed.status, passed.asked_for_login), ("ok", true));
            typed.password = "guess".into();
            assert_eq!(test_proxy(typed).await.unwrap().status, "login_refused");
            assert_eq!(*asked.lock(), [proxy::fake::LOGIN_REFUSED]);

            let empty = test_proxy(proxy::Proxy::default()).await.unwrap_err();
            assert!(empty.contains("host name"), "{empty}");
        });
    }

    /// No error shown or kept carries the login of a proxy address.
    #[test]
    fn a_proxy_login_is_kept_out_of_errors_and_the_activity_log() {
        let said = "error parsing proxy url socks5://ada:s3cret@proxy.example:1080";
        assert_eq!(err(said), "error parsing proxy url socks5://proxy.example:1080");

        tauri::async_runtime::block_on(async {
            let app = test_app("proxy-log", false).await;
            let state = app.state::<AppState>();
            activity::record(app.handle(), "failed", "A torrent", Some(said.into()));
            let kept = state.activity.lock().list();
            assert_eq!(
                kept[0].detail.as_deref(),
                Some("error parsing proxy url socks5://proxy.example:1080")
            );
        });
    }

    /// What the window is told about the proxy is read by `ProxyInUse` in
    /// `src/lib/types.ts`.
    #[test]
    fn the_proxy_in_use_reports_in_the_agreed_shape() {
        tauri::async_runtime::block_on(async {
            let app = test_app("proxy-shape", false).await;
            let state = app.state::<AppState>();
            let told = serde_json::to_value(bootstrap(app.state())).unwrap();
            assert_eq!(told["proxy"], serde_json::json!({ "active": false, "only": false }));
            assert_eq!(told["proxy_only_supported"], cfg!(target_os = "linux"));

            let on = proxy::Proxy { enabled: true, host: "proxy.example".into(), ..Default::default() };
            behind_proxy(&state, on);
            let told = serde_json::to_value(bootstrap(app.state())).unwrap();
            assert_eq!(told["proxy"], serde_json::json!({ "active": true, "only": true }));
        });
    }

    /// The limits the engine is holding to, down then up, in kB/s.
    fn limits_now(state: &AppState) -> (u32, u32) {
        let summary = engine::session_summary(&state.session());
        (summary.download_limit_kbps, summary.upload_limit_kbps)
    }

    fn every_day_all_day(from: u16) -> speed::Schedule {
        speed::Schedule { enabled: true, days: vec![0, 1, 2, 3, 4, 5, 6], from, to: from }
    }

    /// Saving settings, the switch and an engine restart all leave the
    /// engine on the pair in force.
    #[test]
    fn the_engine_holds_to_the_pair_in_force_whatever_changed() {
        tauri::async_runtime::block_on(async {
            let app = test_app("speed", false).await;
            let state = app.state::<AppState>();
            std::fs::create_dir_all(&state.paths.config_dir).unwrap();
            assert_eq!(limits_now(&state), (0, 0));

            let mut next = state.settings.read().clone();
            next.upload_limit_kbps = 4096;
            next.slow_download_limit_kbps = 512;
            next.slow_upload_limit_kbps = 0;
            store_settings(&state, next.clone()).unwrap();
            assert_eq!(limits_now(&state), (0, 4096));

            let told = set_slow_limits(app.state(), true);
            assert_eq!((told.slow, told.download_kbps, told.upload_kbps), (true, 512, 0));
            assert_eq!(limits_now(&state), (512, 0));
            assert_eq!(speed_limits(app.state()), told);

            // The pair in force applies as it is edited. The other one waits.
            next.slow_download_limit_kbps = 300;
            next.upload_limit_kbps = 2048;
            store_settings(&state, next).unwrap();
            assert_eq!(limits_now(&state), (300, 0));

            let root = root_of(&state);
            let build = |settings: Settings| persistent_engine(root.clone(), settings);
            let before = state.session();
            restart_engine_with(app.handle(), &state, build).await.unwrap();
            assert!(!Arc::ptr_eq(&before, &state.session()));
            assert_eq!(limits_now(&state), (300, 0));

            // It is where it was left the next time Greenhouse starts.
            let noon = speed::at("2026-03-09 12:00");
            let left = speed::Switch::load(state.paths.speed_file(), &state.settings.read(), noon);
            assert!(left.status().slow);

            let told = set_slow_limits(app.state(), false);
            assert_eq!((told.slow, told.download_kbps, told.upload_kbps), (false, 0, 2048));
            assert_eq!(limits_now(&state), (0, 2048));
            restart_engine_with(app.handle(), &state, build).await.unwrap();
            assert_eq!(limits_now(&state), (0, 2048));
            let left = speed::Switch::load(state.paths.speed_file(), &state.settings.read(), noon);
            assert!(!left.status().slow);
        });
    }

    #[test]
    fn the_schedule_changes_the_limits_as_the_clock_goes_round() {
        tauri::async_runtime::block_on(async {
            let app = test_app("speed-clock", false).await;
            let state = app.state::<AppState>();
            state.settings.write().speed_schedule = speed::Schedule {
                enabled: true,
                days: vec![1, 2, 3, 4, 5],
                from: 9 * 60,
                to: 17 * 60,
            };
            let look = |now: &str| {
                let status = speed::apply_at(&state, speed::at(now));
                (status.slow, limits_now(&state))
            };
            let (usual, slow) = ((false, (0, 0)), (true, (1024, 256)));

            // 9 March 2026 is a Monday.
            assert_eq!(look("2026-03-09 08:59"), usual);
            assert_eq!(look("2026-03-09 09:00"), slow);
            assert_eq!(look("2026-03-09 09:01"), slow);

            // Switched off by hand, it stays off until the window ends, and
            // the next window switches it on again.
            let told = speed::set_by_hand_at(&state, false, speed::at("2026-03-09 10:00"));
            let tomorrow = speed::Change { weekday: 2, minute: 9 * 60, within_a_day: true };
            assert_eq!((told.slow, told.next), (false, Some(tomorrow)));
            assert_eq!(limits_now(&state), (0, 0));
            assert_eq!(look("2026-03-09 16:59"), usual);
            assert_eq!(look("2026-03-09 17:00"), usual);
            assert_eq!(look("2026-03-10 08:59"), usual);
            assert_eq!(look("2026-03-10 09:00"), slow);
            assert_eq!(look("2026-03-10 17:00"), usual);
            assert_eq!(look("2026-03-14 12:00"), usual);

            let kept = std::fs::read(state.paths.speed_file()).unwrap();
            let kept: serde_json::Value = serde_json::from_slice(&kept).unwrap();
            assert_eq!(kept, serde_json::json!({ "slow": false, "held_since": null }));
        });
    }

    #[test]
    fn a_schedule_that_is_changed_decides_at_once() {
        tauri::async_runtime::block_on(async {
            let app = test_app("speed-schedule", false).await;
            let state = app.state::<AppState>();
            std::fs::create_dir_all(&state.paths.config_dir).unwrap();

            let mut next = state.settings.read().clone();
            next.speed_schedule = speed::Schedule { days: vec![6, 1, 9, 1], ..every_day_all_day(0) };
            let saved = store_settings(&state, next.clone()).unwrap();
            assert_eq!(saved.speed_schedule.days, [1, 6]);
            next.speed_schedule = every_day_all_day(0);
            store_settings(&state, next.clone()).unwrap();
            assert_eq!(limits_now(&state), (1024, 256));

            // A choice by hand outlasts a change to some other setting.
            assert!(!set_slow_limits(app.state(), false).slow);
            next.compact = true;
            store_settings(&state, next.clone()).unwrap();
            assert_eq!(limits_now(&state), (0, 0));

            next.speed_schedule = every_day_all_day(60);
            store_settings(&state, next.clone()).unwrap();
            assert_eq!(limits_now(&state), (1024, 256));

            // With the schedule off the switch stays where it is.
            next.speed_schedule.enabled = false;
            store_settings(&state, next).unwrap();
            assert_eq!(limits_now(&state), (1024, 256));
            assert_eq!(speed_limits(app.state()).next, None);
        });
    }

    /// What the window is told at launch is read by `LimitsStatus` in
    /// `src/lib/types.ts`.
    #[test]
    fn the_limits_in_force_are_told_at_launch() {
        tauri::async_runtime::block_on(async {
            let app = test_app("speed-shape", false).await;
            set_slow_limits(app.state(), true);
            let told = serde_json::to_value(bootstrap(app.state())).unwrap();
            assert_eq!(
                told["limits"],
                serde_json::json!({
                    "slow": true,
                    "download_kbps": 1024,
                    "upload_kbps": 256,
                    "next": null
                })
            );
        });
    }
}
