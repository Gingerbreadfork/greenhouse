mod activation;
mod activity;
mod announces;
mod background;
mod commands;
mod engine;
mod fdlimit;
mod feeds;
mod flatpak;
mod graphics;
mod labels;
mod proxy;
mod relocate;
mod remote;
mod resume;
mod scrape;
mod seeding;
mod supervisor;
mod settings;
mod speed;
mod stream;
mod torrentsrc;
mod trackercheck;
mod trackeredit;
mod update;
mod watch;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::{Mutex, RwLock};
use tauri::{Emitter, Manager};

use commands::AppState;
use settings::Paths;

#[derive(serde::Serialize, Clone)]
struct Tick {
    torrents: Vec<engine::TorrentRow>,
    pending: Vec<commands::PendingAdd>,
    session: engine::SessionSummary,
    limits: speed::Status,
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Before anything touches GTK, so the webview sees it.
    graphics::settle_webkit();
    fdlimit::raise();
    activation::stash_launch_token();
    // Before the engine starts, so its first announces are heard.
    announces::listen();

    let mut single_instance =
        tauri_plugin_single_instance::Builder::new().callback(|app, argv, cwd| {
            let args = launch_arguments(argv.into_iter().skip(1), Path::new(&cwd));
            if !args.is_empty() {
                let _ = app.emit("greenhouse://open", args);
            }
            background::show(app, activation::take_launch_token());
        });
    // A Flatpak may only own bus names under its own app ID.
    if let Some(id) = flatpak::app_id() {
        single_instance = single_instance.dbus_id(id);
    }

    let mut builder = tauri::Builder::default()
        // Registered first so a second launch hands its arguments to the
        // running window.
        .plugin(single_instance.build())
        // Whether the window shows is ours to decide, not something to restore.
        .plugin(
            tauri_plugin_window_state::Builder::default()
                .with_state_flags(
                    tauri_plugin_window_state::StateFlags::all()
                        & !tauri_plugin_window_state::StateFlags::VISIBLE,
                )
                .build(),
        )
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" && background::keeps_running(window.app_handle()) {
                    api.prevent_close();
                    background::hide(window);
                }
            }
        })
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init());
    // A Flatpak is updated by the store it came from.
    if flatpak::app_id().is_none() {
        builder = builder.plugin(tauri_plugin_updater::Builder::new().build());
    }

    builder
        .setup(|app| {
            // Only a first launch gets here, and GTK has already used its token.
            activation::take_launch_token();

            let paths = Paths::resolve();
            let (loaded, settings_problem) = settings::load(&paths.settings_file());
            // Write the defaults out on first run so the file is there to edit.
            if !paths.settings_file().exists() {
                let _ = settings::save(&paths.settings_file(), &loaded);
            }

            let speed =
                speed::Switch::load(paths.speed_file(), &loaded, speed::LocalTime::now());
            let slow = speed.status().slow;
            let build = |settings: settings::Settings| {
                let paths = paths.clone();
                let limits = speed::in_force(&settings, slow);
                async move { engine::build_session(&paths, &settings, limits).await }
            };
            let (mut engine, applied) =
                tauri::async_runtime::block_on(commands::start_engine_with(&loaded, build))?;
            let startup_warnings = std::mem::take(&mut engine.warnings);
            let engine = Arc::new(engine::EngineSlot::new(engine::Running::new(engine, applied)));
            let seeding = seeding::SeedLedger::load(&paths.seeding_file());
            let assigned = labels::Assigned::load(paths.labels_file());
            let feeds = feeds::FeedsState::load(&paths.feeds_file());
            let activity = activity::ActivityLog::load(paths.activity_file());
            let stream = tauri::async_runtime::block_on(stream::start(engine.clone())).ok();
            let queue_paused = supervisor::Holds::load(paths.queue_paused_file());
            let disk_paused = supervisor::Holds::load(paths.disk_paused_file());
            let pending_moves = settings::PendingMoves::load(paths.pending_moves_file());
            let unfinished_moves = supervisor::MoveJournal::load(paths.moving_file());
            let tracker_edits = trackeredit::EditJournal::load(paths.tracker_edits_file());
            let cwd = std::env::current_dir().unwrap_or_default();
            let remote = remote::Remote::load(&paths);

            app.manage(AppState {
                engine,
                restarting: tokio::sync::Mutex::new(()),
                settings: RwLock::new(loaded),
                speed: Mutex::new(speed),
                paths,
                staged: Mutex::new(HashMap::new()),
                resolving: Mutex::new(HashMap::new()),
                seeding: Mutex::new(seeding),
                labels: Mutex::new(assigned),
                feeds: Mutex::new(feeds),
                queue_paused: Mutex::new(queue_paused),
                disk_paused: Mutex::new(disk_paused),
                queue_gate: tokio::sync::Mutex::new(()),
                pending_moves: Mutex::new(pending_moves),
                moving: Mutex::new(HashMap::new()),
                unfinished_moves: Mutex::new(unfinished_moves),
                move_gate: tokio::sync::Mutex::new(()),
                tracker_edits: Mutex::new(tracker_edits),
                editing_trackers: tokio::sync::Mutex::new(()),
                activity: Mutex::new(activity),
                stream,
                startup_warnings,
                settings_problem,
                launch_arguments: Mutex::new(launch_arguments(std::env::args().skip(1), &cwd)),
                remote,
            });

            background::sync_tray(app.handle(), background::keeps_running(app.handle()));
            if !background::launched_hidden() {
                background::show(app.handle(), None);
            }
            commands::restore_queue(app.handle());
            resume::clear_leftovers(&app.state::<AppState>());
            tauri::async_runtime::block_on(commands::finish_tracker_edits(&app.state::<AppState>()));
            supervisor::resume_moves(app.handle());
            spawn_ticker(app.handle().clone());
            refresh_stale_blocklist(app.handle().clone());
            watch::spawn(app.handle().clone());
            feeds::spawn(app.handle().clone());
            // A port that is taken is said in Settings, and nothing else stops.
            tauri::async_runtime::block_on(remote::apply(app.handle()));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            update::install_rpm_update,
            commands::bootstrap,
            commands::take_launch_arguments,
            commands::quit,
            commands::list_interfaces,
            commands::free_space,
            commands::restart_engine,
            commands::blocklist_status,
            commands::refresh_blocklist,
            commands::save_settings,
            commands::set_label,
            commands::list_torrents,
            commands::session_stats,
            commands::torrent_detail,
            commands::torrent_pieces,
            commands::torrent_action,
            commands::set_file_selection,
            commands::play_file,
            commands::open_folder,
            commands::pause_all,
            commands::resume_all,
            commands::activity_list,
            commands::clear_activity,
            commands::feeds_status,
            commands::check_feed,
            commands::add_feed_item,
            commands::stage_source,
            commands::resolve_staged,
            commands::discard_staged,
            commands::commit_staged,
            commands::parse_trackers,
            commands::test_notification,
            commands::test_proxy,
            commands::fetch_tracker_list,
            commands::check_trackers,
            commands::apply_trackers,
            commands::apply_trackers_to_all,
            commands::apply_trackers_many,
            commands::scrape_trackers,
            commands::preview_tracker_edit,
            commands::edit_trackers,
            commands::magnet_link,
            commands::torrent_file_name,
            commands::save_torrent_file,
            commands::save_torrent_files,
            commands::forget_torrent,
            commands::restore_torrent,
            commands::move_torrents,
            commands::torrents_elsewhere,
            commands::speed_limits,
            commands::set_slow_limits,
            commands::remote_status,
            commands::set_remote_password,
        ])
        .build(tauri::generate_context!())
        .expect("error while starting Greenhouse")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                if let Some(state) = app.try_state::<AppState>() {
                    state.seeding.lock().save_if_dirty(&state.paths.seeding_file());
                }
            }
        });
}

/// Pushes a full snapshot to the window on a fixed cadence, so the UI never
/// has to poll and every row animates from the same clock.
fn spawn_ticker(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_millis(900));
        // A tick that ran long is followed by one tick, not a burst of them.
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut supervisor = supervisor::Supervisor::default();
        let mut minute = None;
        loop {
            interval.tick().await;
            let state = match app.try_state::<AppState>() {
                Some(s) => s,
                None => continue,
            };
            // The speed schedule turns on the minute, so one look in each is enough.
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| since.as_secs() / 60);
            if minute != Some(now) {
                minute = Some(now);
                speed::apply(&state);
            }
            let limits = state.speed.lock().status();
            let session = state.session();
            let torrents = engine::collect_rows(&session);
            supervisor.tick(&app, &state, &torrents).await;

            let (down, up) = torrents
                .iter()
                .fold((0, 0), |(d, u), t| (d + t.download_speed, u + t.upload_speed));
            background::show_status(&app, down, up, limits.slow);

            // A hidden window has nothing to draw.
            let visible = app
                .get_webview_window("main")
                .and_then(|w| w.is_visible().ok())
                .unwrap_or(true);
            if !visible {
                continue;
            }
            let _ = app.emit(
                "greenhouse://tick",
                Tick {
                    torrents: commands::rows_with_totals(&state),
                    pending: commands::pending_adds(&state),
                    session: engine::session_summary(&session),
                    limits,
                },
            );
        }
    });
}

/// Keeps the downloaded blocklist no more than a day old. The engine reads it
/// when it starts, so a new copy is used from the next restart.
fn refresh_stale_blocklist(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut hourly = tokio::time::interval(Duration::from_secs(60 * 60));
        loop {
            hourly.tick().await;
            let state = app.state::<AppState>();
            let age = std::fs::metadata(state.paths.blocklist_file())
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok());
            if age.is_none_or(|a| a > Duration::from_secs(24 * 60 * 60)) {
                let _ = commands::download_blocklist(&state).await;
            }
        }
    });
}

/// Magnet links and .torrent paths passed on the command line, e.g. when the
/// app is registered as the system handler. Files come out as full paths.
fn launch_arguments(args: impl Iterator<Item = String>, cwd: &Path) -> Vec<String> {
    args.filter(|a| !a.starts_with('-') && !a.is_empty())
        .map(|arg| local_path(&arg, cwd).unwrap_or(arg))
        .collect()
}

/// The full path of a file given as a `file:` address, which is how a
/// desktop hands one over, or relative to the folder of the launch. None for
/// links, info hashes and paths that are already full.
fn local_path(arg: &str, cwd: &Path) -> Option<String> {
    let path = if arg.get(..5).is_some_and(|scheme| scheme.eq_ignore_ascii_case("file:")) {
        url::Url::parse(arg).ok()?.to_file_path().ok()?
    } else if torrentsrc::looks_like_source(arg) || Path::new(arg).is_absolute() {
        return None;
    } else {
        cwd.join(arg)
    };
    Some(path.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_arguments_name_files_by_their_full_path() {
        let cwd = std::env::temp_dir().join("gh-launch");
        let magnet = "magnet:?xt=urn:btih:cab507494d02ebb1178b38f2e9d7be299c86b862";
        let hash = "cab507494d02ebb1178b38f2e9d7be299c86b862";
        let full = cwd.join("already full.torrent").to_string_lossy().into_owned();
        let address = url::Url::from_file_path(cwd.join("my file.torrent")).unwrap();
        assert!(address.as_str().contains("my%20file"));

        let given = [
            "--hidden".to_string(),
            String::new(),
            magnet.to_string(),
            hash.to_string(),
            "https://site.example/a.torrent".to_string(),
            full.clone(),
            address.to_string(),
            "beside.torrent".to_string(),
        ];
        let name = |file: &str| cwd.join(file).to_string_lossy().into_owned();
        assert_eq!(
            launch_arguments(given.into_iter(), &cwd),
            vec![
                magnet.to_string(),
                hash.to_string(),
                "https://site.example/a.torrent".to_string(),
                full,
                name("my file.torrent"),
                name("beside.torrent"),
            ]
        );
    }
}
