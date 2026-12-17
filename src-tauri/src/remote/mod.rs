//! Remote control: a listener that speaks the part of qBittorrent's Web API
//! that download managers use, so they can drive Greenhouse as they would
//! qBittorrent. It is off until it is turned on, and serves no pages.

mod api;
mod auth;
mod guard;
mod http;
mod tags;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tauri::{Manager, Runtime};
use tokio::net::TcpListener;
use tokio::sync::watch;

use crate::commands::AppState;
use crate::settings::Paths;

/// The port remote control listens on unless another is chosen. It is not
/// qBittorrent's, so the two can run side by side.
pub const DEFAULT_PORT: u16 = 8073;

/// The most extra host names that are kept.
const MOST_HOSTS: usize = 16;
const LONGEST_USERNAME: usize = 64;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct RemoteSettings {
    pub enabled: bool,
    pub port: u16,
    pub username: String,
    /// Listen for other devices on the network, not this machine alone.
    pub allow_lan: bool,
    /// Other names a client may reach Greenhouse by, such as the one a
    /// reverse proxy gives it.
    pub hosts: Vec<String>,
}

impl Default for RemoteSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            port: DEFAULT_PORT,
            username: String::new(),
            allow_lan: false,
            hosts: Vec::new(),
        }
    }
}

impl RemoteSettings {
    /// Trims what was typed, and refuses what could not be used.
    pub fn tidy(&mut self) -> Result<(), String> {
        self.username = self.username.trim().to_string();
        if self.username.chars().count() > LONGEST_USERNAME
            || self.username.chars().any(char::is_control)
        {
            return Err("That username cannot be used for remote control.".into());
        }
        if self.port == 0 {
            self.port = DEFAULT_PORT;
        }
        let mut hosts = Vec::new();
        for typed in &self.hosts {
            if typed.trim().is_empty() {
                continue;
            }
            let host = host_name(typed)
                .ok_or_else(|| format!("{} is not a host name or an address.", typed.trim()))?;
            if !hosts.contains(&host) {
                hosts.push(host);
            }
        }
        if hosts.len() > MOST_HOSTS {
            return Err(format!("Remote control takes at most {MOST_HOSTS} extra host names."));
        }
        self.hosts = hosts;
        if self.enabled && self.username.is_empty() {
            return Err("Remote control needs a username before it can be turned on.".into());
        }
        Ok(())
    }
}

/// A host name or address as a client would send it, in lower case, without
/// a scheme, a port or a path. None for anything that is not one.
pub fn host_name(typed: &str) -> Option<String> {
    let typed = typed.trim().to_ascii_lowercase();
    let rest = typed.split_once("://").map_or(typed.as_str(), |(_, rest)| rest);
    let rest = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if let Some(bracketed) = rest.strip_prefix('[') {
        // An IPv6 address in brackets, with or without a port after it.
        return Some(bracketed.split_once(']')?.0.parse::<Ipv6Addr>().ok()?.to_string());
    }
    if let Ok(address) = rest.parse::<Ipv6Addr>() {
        return Some(address.to_string());
    }
    let host = rest.rsplit_once(':').map_or(rest, |(host, _)| host).trim_end_matches('.');
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
    (!host.is_empty() && host.len() <= 253 && host.chars().all(plain)).then(|| host.to_string())
}

/// What Settings shows of remote control.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub listening: bool,
    /// When it started listening, in seconds since 1970.
    pub since: Option<u64>,
    /// Why it is not listening although it is turned on.
    pub problem: Option<String>,
    pub has_password: bool,
    /// The port it is listening on.
    pub port: Option<u16>,
    /// Whether other devices can reach it as it is listening now.
    pub lan: bool,
    /// The addresses to give a client, the one for this machine first.
    pub addresses: Vec<String>,
}

/// What is listening now.
struct Listening {
    /// The port that was asked for, and the one that is listened on.
    asked: u16,
    port: u16,
    lan: bool,
    /// Cleared when it is closed, so a connection still open answers nothing.
    open: Arc<AtomicBool>,
    stop: watch::Sender<bool>,
    tasks: Vec<tauri::async_runtime::JoinHandle<()>>,
}

impl Listening {
    /// Stops listening and waits until the port is free again.
    async fn close(self) {
        self.open.store(false, Ordering::SeqCst);
        let _ = self.stop.send(true);
        for mut task in self.tasks {
            if tokio::time::timeout(Duration::from_secs(3), &mut task).await.is_err() {
                task.abort();
                let _ = task.await;
            }
        }
    }
}

/// What Settings is told about the listener.
#[derive(Default, Clone)]
struct Shown {
    since: Option<u64>,
    problem: Option<String>,
    port: Option<u16>,
    lan: bool,
    address: Option<Ipv4Addr>,
}

/// Remote control's own state: who is logged in, who is turned away, and
/// what is listening.
pub struct Remote {
    password: Mutex<Option<auth::Password>>,
    password_file: PathBuf,
    names: auth::Names,
    sessions: Mutex<auth::Sessions>,
    lockouts: Mutex<auth::Lockouts>,
    /// Held by the login being checked, so they are checked one at a time.
    login: tokio::sync::Mutex<()>,
    /// The username the sessions were opened under.
    username: Mutex<String>,
    tags: Mutex<tags::Tags>,
    /// When each torrent was added, as far as its kept file tells.
    added: Mutex<HashMap<String, i64>>,
    /// Held while the listener is started or stopped.
    running: tokio::sync::Mutex<Option<Listening>>,
    shown: Mutex<Shown>,
}

impl Remote {
    pub fn load(paths: &Paths) -> Self {
        let password_file = paths.remote_password_file();
        Self {
            password: Mutex::new(auth::Password::load(&password_file)),
            password_file,
            names: auth::Names::new(),
            sessions: Default::default(),
            lockouts: Default::default(),
            login: Default::default(),
            username: Default::default(),
            tags: Mutex::new(tags::Tags::load(paths.remote_tags_file())),
            added: Default::default(),
            running: Default::default(),
            shown: Default::default(),
        }
    }

    pub fn has_password(&self) -> bool {
        self.password.lock().is_some()
    }

    /// Sets the password. Everyone who was logged in has to log in again,
    /// and nobody stays turned away.
    pub fn set_password(&self, password: &str) -> Result<(), String> {
        let hashed = auth::Password::new(password)?;
        hashed
            .save(&self.password_file)
            .map_err(|e| format!("The password could not be saved: {e}"))?;
        *self.password.lock() = Some(hashed);
        self.sessions.lock().clear();
        self.lockouts.lock().clear();
        Ok(())
    }

    pub fn status(&self, settings: &RemoteSettings) -> Status {
        let shown = self.shown.lock().clone();
        let mut addresses = Vec::new();
        if let Some(port) = shown.port {
            addresses.push(format!("http://127.0.0.1:{port}"));
            if let Some(address) = shown.address.filter(|_| shown.lan) {
                addresses.push(format!("http://{address}:{port}"));
            }
        }
        Status {
            listening: shown.port.is_some(),
            since: shown.since,
            problem: shown.problem.filter(|_| settings.enabled),
            has_password: self.has_password(),
            port: shown.port,
            lan: shown.lan,
            addresses,
        }
    }

    /// When a torrent was added, in seconds since 1970, going by the copy
    /// of its file kept at `source`. Looked up once and remembered.
    fn added_on(&self, source: &std::path::Path, info_hash: &str) -> i64 {
        if let Some(at) = self.added.lock().get(info_hash) {
            return *at;
        }
        let at = std::fs::metadata(source)
            .and_then(|file| file.created().or_else(|_| file.modified()))
            .ok()
            .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
            .map_or_else(now_secs, |since| since.as_secs()) as i64;
        self.added.lock().insert(info_hash.to_string(), at);
        at
    }

    /// Forgets what is kept for a torrent that has been deleted.
    pub fn forget(&self, info_hash: &str) {
        self.tags.lock().forget(info_hash);
        self.added.lock().remove(info_hash);
    }

    /// Forgets what is kept for torrents that are neither in the list nor
    /// waiting to be added.
    pub fn keep_only(&self, state: &AppState, live: &HashSet<&str>) {
        let waiting: Vec<String> = crate::commands::pending_adds(state)
            .into_iter()
            .filter_map(|add| add.info_hash)
            .collect();
        let mut kept = live.clone();
        kept.extend(waiting.iter().map(String::as_str));
        self.tags.lock().retain(&kept);
    }

    /// Drops every session when the username is no longer the one they were
    /// opened under.
    fn follow_username(&self, username: &str) {
        let mut known = self.username.lock();
        if *known != username {
            *known = username.to_string();
            self.sessions.lock().clear();
        }
    }
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

/// The address this machine has on its network, found by asking which one a
/// packet out would leave from. Nothing is sent.
fn network_address() -> Option<Ipv4Addr> {
    let socket = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(address) if !address.is_loopback() && !address.is_unspecified() => Some(address),
        _ => None,
    }
}

/// Why a port could not be listened on, in plain words.
fn bind_problem(port: u16, error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::AddrInUse => {
            format!("Port {port} is in use by another program. Choose another port.")
        }
        std::io::ErrorKind::PermissionDenied => {
            format!("Greenhouse is not allowed to listen on port {port}. Choose one above 1024.")
        }
        _ => format!("Could not listen on port {port}: {error}"),
    }
}

/// Brings the listener in line with the settings: started, stopped, or moved
/// to another port or address. The engine is not touched.
pub async fn apply<R: Runtime>(app: &tauri::AppHandle<R>) {
    let state = app.state::<AppState>();
    let remote = &state.remote;
    let mut running = remote.running.lock().await;
    let wanted = state.settings.read().remote.clone();
    remote.follow_username(&wanted.username);

    let ready = wanted.enabled && !wanted.username.is_empty() && remote.has_password();
    if let Some(now) = running.as_ref() {
        if ready && now.asked == wanted.port && now.lan == wanted.allow_lan {
            return;
        }
    }
    if let Some(old) = running.take() {
        old.close().await;
        remote.sessions.lock().clear();
    }
    *remote.shown.lock() = Shown::default();
    if !ready {
        if wanted.enabled {
            remote.shown.lock().problem = Some("It has no password yet.".into());
        }
        return;
    }
    match listen(app, wanted.port, wanted.allow_lan).await {
        Ok(listening) => {
            *remote.shown.lock() = Shown {
                since: Some(now_secs()),
                problem: None,
                port: Some(listening.port),
                lan: listening.lan,
                address: network_address().filter(|_| listening.lan),
            };
            *running = Some(listening);
        }
        Err(problem) => remote.shown.lock().problem = Some(problem),
    }
}

/// Starts listening: on this machine alone, or on every IPv4 address it has.
async fn listen<R: Runtime>(
    app: &tauri::AppHandle<R>,
    port: u16,
    lan: bool,
) -> Result<Listening, String> {
    let address = if lan { Ipv4Addr::UNSPECIFIED } else { Ipv4Addr::LOCALHOST };
    let first = TcpListener::bind((address, port))
        .await
        .map_err(|e| bind_problem(port, &e))?;
    let bound = first.local_addr().map_or(port, |address| address.port());
    let mut listeners = vec![first];
    // "localhost" is an IPv6 address to some clients. Not having it is no failure.
    if let Ok(loopback6) = TcpListener::bind((Ipv6Addr::LOCALHOST, bound)).await {
        listeners.push(loopback6);
    }

    let open = Arc::new(AtomicBool::new(true));
    let (stop, _) = watch::channel(false);
    let counts = Arc::new(Mutex::new(guard::Open::default()));
    let router = http::router(http::Shared { app: app.clone(), open: open.clone(), port: bound });
    let tasks = listeners
        .into_iter()
        .map(|listener| {
            let guarded = guard::Guarded::new(listener, counts.clone());
            let service = router.clone().into_make_service_with_connect_info::<guard::Peer>();
            let mut stopped = stop.subscribe();
            tauri::async_runtime::spawn(async move {
                let until = async move {
                    let _ = stopped.wait_for(|stop| *stop).await;
                };
                let _ = axum::serve(guarded, service).with_graceful_shutdown(until).await;
            })
        })
        .collect();
    Ok(Listening { asked: port, port: bound, lan, open, stop, tasks })
}

#[cfg(test)]
mod settings_tests {
    use super::*;

    #[test]
    fn remote_control_is_off_and_local_until_it_is_set_up() {
        let fresh = RemoteSettings::default();
        assert!(!fresh.enabled && !fresh.allow_lan);
        assert_eq!(fresh.port, DEFAULT_PORT);
        assert_ne!(fresh.port, 8080);
        // Settings saved before remote control existed still load, with it off.
        let old: crate::settings::Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(old.remote, fresh);
    }

    /// What `src/lib/types.ts` sends and expects, so the two cannot drift.
    #[test]
    fn settings_and_status_match_the_frontend() {
        let sent = serde_json::json!({
            "enabled": true,
            "port": 9001,
            "username": "ada",
            "allow_lan": true,
            "hosts": ["nas.local"]
        });
        let settings: RemoteSettings = serde_json::from_value(sent).unwrap();
        assert!(settings.enabled && settings.allow_lan);
        assert_eq!((settings.port, settings.username.as_str()), (9001, "ada"));
        assert_eq!(settings.hosts, ["nas.local"]);

        let status = serde_json::to_value(Status::default()).unwrap();
        let mut keys: Vec<&str> = status.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            ["addresses", "has_password", "lan", "listening", "port", "problem", "since"]
        );
    }

    #[test]
    fn it_cannot_be_turned_on_without_a_username() {
        let mut settings = RemoteSettings { enabled: true, username: "  ".into(), ..Default::default() };
        assert!(settings.tidy().unwrap_err().contains("username"));
        settings.username = " ada ".into();
        settings.tidy().unwrap();
        assert_eq!(settings.username, "ada");

        let mut odd = RemoteSettings { username: "a\nb".into(), ..Default::default() };
        assert!(odd.tidy().is_err());
        let mut portless = RemoteSettings { port: 0, ..Default::default() };
        portless.tidy().unwrap();
        assert_eq!(portless.port, DEFAULT_PORT);
    }

    #[test]
    fn extra_hosts_are_kept_as_bare_names() {
        let mut settings = RemoteSettings {
            hosts: vec![
                " Greenhouse.Example.org ".into(),
                "https://nas.local:8443/qbit".into(),
                "greenhouse.example.org.".into(),
                "[2001:DB8::1]:8073".into(),
                "192.168.1.20:8073".into(),
                String::new(),
            ],
            ..Default::default()
        };
        settings.tidy().unwrap();
        assert_eq!(
            settings.hosts,
            ["greenhouse.example.org", "nas.local", "2001:db8::1", "192.168.1.20"]
        );

        for bad in ["two words", "a,b", "ex ample.org", "[nope]"] {
            let mut settings = RemoteSettings { hosts: vec![bad.into()], ..Default::default() };
            assert!(settings.tidy().is_err(), "{bad}");
        }
        let mut many = RemoteSettings {
            hosts: (0..MOST_HOSTS + 1).map(|n| format!("host{n}.example")).collect(),
            ..Default::default()
        };
        assert!(many.tidy().is_err());
    }

    #[test]
    fn a_taken_port_is_said_in_plain_words() {
        let taken = std::io::Error::from(std::io::ErrorKind::AddrInUse);
        assert_eq!(
            bind_problem(8073, &taken),
            "Port 8073 is in use by another program. Choose another port."
        );
        let refused = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert!(bind_problem(80, &refused).contains("above 1024"));
    }
}
