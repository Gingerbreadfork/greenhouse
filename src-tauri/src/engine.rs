use std::sync::Arc;

use anyhow::{Context, Result};
use librqbit::{
    Api, ConnectionOptions, ListenerMode, ListenerOptions, Session, SessionOptions,
    SessionPersistenceConfig, TorrentStats, TorrentStatsState,
};
use serde::{Deserialize, Serialize};

use crate::announces::{self, TrackerProblem, TrackerStatus};
use crate::proxy::{self, Route};
use crate::settings::{Paths, Settings};
use crate::speed::Limits;

/// Which transports the session speaks.
fn listener_mode(transport: &str) -> ListenerMode {
    match transport {
        "utp" => ListenerMode::UtpOnly,
        "both" => ListenerMode::TcpAndUtp,
        _ => ListenerMode::TcpOnly,
    }
}

#[derive(Serialize)]
pub struct NetInterface {
    pub name: String,
    pub up: bool,
}

/// The machine's network interfaces, apart from loopback.
#[cfg(target_os = "linux")]
pub fn list_interfaces() -> Vec<NetInterface> {
    let mut list: Vec<NetInterface> = std::fs::read_dir("/sys/class/net")
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name != "lo")
        .map(|name| {
            let state = std::fs::read_to_string(format!("/sys/class/net/{name}/operstate"));
            let up = !matches!(state.as_deref().map(str::trim), Ok("down") | Err(_));
            NetInterface { name, up }
        })
        .collect();
    list.sort_by(|a, b| a.name.cmp(&b.name));
    list
}

/// Only Linux can tie sockets to a device, so there is nothing to pick elsewhere.
#[cfg(not(target_os = "linux"))]
pub fn list_interfaces() -> Vec<NetInterface> {
    Vec::new()
}

#[cfg(target_os = "linux")]
fn interface_exists(name: &str) -> bool {
    std::path::Path::new("/sys/class/net").join(name).exists()
}

/// The device to bind to on this system, and a warning when the setting
/// cannot be honoured. `proxied` is whether a proxy carries the outgoing
/// connections, which no device holds back.
fn bind_device(wanted: &str, proxied: bool) -> (Option<String>, Option<String>) {
    #[cfg(target_os = "linux")]
    {
        choose_bind_device(wanted, proxied, interface_exists)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = proxied;
        let wanted = wanted.trim();
        if wanted.is_empty() {
            return (None, None);
        }
        (
            None,
            Some(format!(
                "Tying traffic to the network interface {wanted} only works on Linux, \
                 so that setting was ignored."
            )),
        )
    }
}

/// The device to bind to, and a warning when the wanted one is missing. A
/// missing interface falls back to loopback so nothing leaves the machine.
#[cfg(any(target_os = "linux", test))]
fn choose_bind_device(
    wanted: &str,
    proxied: bool,
    exists: impl Fn(&str) -> bool,
) -> (Option<String>, Option<String>) {
    let wanted = wanted.trim();
    if wanted.is_empty() {
        return (None, None);
    }
    if exists(wanted) {
        return (Some(wanted.to_string()), None);
    }
    let blocked = if proxied {
        "everything that does not go through the proxy is blocked"
    } else {
        "torrent traffic is blocked"
    };
    (
        Some(LOOPBACK.into()),
        Some(format!(
            "The network interface {wanted} is not available, so {blocked}. \
             Bring it up and restart Greenhouse."
        )),
    )
}

/// The interface nothing leaves the machine through.
const LOOPBACK: &str = "lo";

pub struct Engine {
    pub session: Arc<Session>,
    /// The interface traffic is tied to for this run, if any. Connections
    /// through a proxy are not tied to it.
    pub bound_interface: Option<String>,
    /// The proxy outgoing connections go through for this run, if any.
    pub proxy: Option<Route>,
    /// For Greenhouse's own requests, which take the engine's way out.
    pub http: reqwest::Client,
    pub blocklist_active: bool,
    /// When the blocklist in use was downloaded, in seconds since 1970.
    pub blocklist_loaded: Option<u64>,
    pub warnings: Vec<String>,
}

/// The engine in use right now, with what it was started with.
pub struct Running {
    pub session: Arc<Session>,
    pub api: Api,
    pub bound_interface: Option<String>,
    pub blocklist_active: bool,
    pub blocklist_loaded: Option<u64>,
    /// The settings this engine was built from, to fall back on.
    pub applied: Settings,
    /// The proxy outgoing connections go through, if any.
    pub proxy: Option<Route>,
    /// For feeds, tracker lists and the blocklist. It takes the engine's own
    /// way out, the proxy or else the interface, so those requests cannot go
    /// around it.
    pub http: reqwest::Client,
}

impl Running {
    pub fn new(engine: Engine, applied: Settings) -> Self {
        Self {
            api: Api::new(engine.session.clone(), None),
            http: engine.http,
            session: engine.session,
            bound_interface: engine.bound_interface,
            blocklist_active: engine.blocklist_active,
            blocklist_loaded: engine.blocklist_loaded,
            applied,
            proxy: engine.proxy,
        }
    }

    /// Whether everything that would go around the proxy is off, UDP
    /// trackers included.
    pub fn proxy_only(&self) -> bool {
        self.proxy.as_ref().is_some_and(|route| route.only)
    }
}

/// A client that goes out through the proxy when there is one, as the
/// engine's own does, and otherwise over the bound interface. With a proxy
/// it fails rather than give back a client that would go around it.
fn http_client(
    bound_interface: Option<&str>,
    proxy: Option<&Route>,
) -> reqwest::Result<reqwest::Client> {
    let builder = reqwest::Client::builder()
        .user_agent(concat!("Greenhouse/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(20));
    if let Some(route) = proxy {
        return builder.proxy(route.http.clone()).build();
    }
    #[cfg(target_os = "linux")]
    let builder = match bound_interface {
        Some(device) => builder.interface(device),
        None => builder,
    };
    #[cfg(not(target_os = "linux"))]
    let _ = bound_interface;
    Ok(builder.build().unwrap_or_default())
}

/// Holds the running engine so it can be replaced without restarting the app.
pub struct EngineSlot(parking_lot::RwLock<Arc<Running>>);

impl EngineSlot {
    pub fn new(running: Running) -> Self {
        Self(parking_lot::RwLock::new(Arc::new(running)))
    }

    pub fn get(&self) -> Arc<Running> {
        self.0.read().clone()
    }

    pub fn set(&self, running: Running) {
        *self.0.write() = Arc::new(running);
    }
}

/// Peers per torrent: the setting when there is one, otherwise the engine's
/// default, lowered to one per 128 open files the system allows but never
/// below 16.
fn peer_limit(setting: u32, open_files: Option<u64>) -> Option<usize> {
    if setting > 0 {
        return Some(setting as usize);
    }
    let affordable = (open_files? / 128).max(16) as usize;
    (affordable < 128).then_some(affordable)
}

/// What the engine is started with. A proxy takes the outgoing peer
/// connections and the HTTP requests. When nothing but the proxy is to be
/// used, DHT, local peer discovery and listening are left out, and the UDP
/// tracker socket, which the engine opens regardless, is tied to loopback.
fn session_options(
    paths: &Paths,
    settings: &Settings,
    limits: Limits,
    bind_device_name: Option<String>,
    blocklist_url: Option<String>,
    proxy: Option<&Route>,
) -> SessionOptions {
    let listen_addr: std::net::SocketAddr =
        (std::net::Ipv6Addr::UNSPECIFIED, settings.listen_port).into();
    let proxy_only = proxy.is_some_and(|route| route.only);
    SessionOptions {
        persistence: Some(SessionPersistenceConfig::Json {
            folder: Some(paths.session_dir()),
        }),
        fastresume: true,
        dht: (!proxy_only).then(|| librqbit::DhtSessionConfig {
            persistence: Some(librqbit::dht::DhtPersistenceConfig {
                config_filename: paths.dht_file.clone(),
                ..Default::default()
            }),
            ..Default::default()
        }),
        disable_local_service_discovery: proxy_only,
        bind_device_name: if proxy_only { Some(LOOPBACK.into()) } else { bind_device_name },
        blocklist_url,
        peer_limit: peer_limit(settings.peer_limit_per_torrent, crate::fdlimit::current()),
        listen: (!proxy_only).then(|| ListenerOptions {
            mode: listener_mode(&settings.transport),
            listen_addr,
            enable_upnp_port_forwarding: settings.enable_upnp,
            ..Default::default()
        }),
        connect: proxy.map(|route| ConnectionOptions {
            proxy_url: Some(route.url.clone()),
            ..Default::default()
        }),
        ratelimits: limits.config(),
        client_name_and_version: Some(format!("Greenhouse {}", env!("CARGO_PKG_VERSION"))),
        ..Default::default()
    }
}

/// The downloaded blocklist as a URL the engine can read, when there is one.
fn blocklist_source(paths: &Paths, settings: &Settings) -> Option<String> {
    let file = paths.blocklist_file();
    if settings.blocklist_url.trim().is_empty() || !file.exists() {
        return None;
    }
    url::Url::from_file_path(file).ok().map(String::from)
}

/// Starts the engine, without the blocklist if it turns out to be unreadable,
/// so a bad list cannot keep the app from launching.
async fn start_session(
    folder: std::path::PathBuf,
    blocklist: Option<String>,
    options: impl Fn(Option<String>) -> SessionOptions,
) -> Result<(Arc<Session>, bool, Option<String>)> {
    let wanted = blocklist.is_some();
    match Session::new_with_opts(folder.clone(), options(blocklist)).await {
        Ok(session) => Ok((session, wanted, None)),
        Err(e) if wanted => {
            let warning =
                format!("The peer blocklist could not be read, so it is off for now: {e:#}");
            let session = Session::new_with_opts(folder, options(None)).await?;
            Ok((session, false, Some(warning)))
        }
        Err(e) => Err(e),
    }
}

/// Starts the engine with these settings and the speed limits in force.
pub async fn build_session(paths: &Paths, settings: &Settings, limits: Limits) -> Result<Engine> {
    let (route, proxy_warnings) =
        proxy::route(&settings.proxy).context("could not set up the proxy")?;
    // With nothing but the proxy in use there is no interface left to choose.
    let (bind_device_name, bind_warning) = if route.as_ref().is_some_and(|r| r.only) {
        (Some(LOOPBACK.to_string()), None)
    } else {
        bind_device(&settings.bind_interface, route.is_some())
    };
    let http = http_client(bind_device_name.as_deref(), route.as_ref())
        .context("could not set up the proxy")?;
    let downloaded = crate::settings::modified_secs(&paths.blocklist_file());
    let (session, blocklist_active, blocklist_warning) = start_session(
        settings.download_dir.clone().into(),
        blocklist_source(paths, settings),
        |blocklist| {
            let device = bind_device_name.clone();
            session_options(paths, settings, limits, device, blocklist, route.as_ref())
        },
    )
    .await
    // The engine quotes the proxy address, login and all, when it turns it down.
    .map_err(|e| {
        let why = proxy::scrub(&format!("{e:#}"));
        anyhow::anyhow!("could not start the torrent session: {why}")
    })?;
    Ok(Engine {
        session,
        bound_interface: bind_device_name,
        proxy: route,
        http,
        blocklist_active,
        blocklist_loaded: downloaded.filter(|_| blocklist_active),
        warnings: proxy_warnings
            .into_iter()
            .chain(bind_warning)
            .chain(blocklist_warning)
            .map(|warning| proxy::scrub(&warning))
            .collect(),
    })
}

#[derive(Serialize, Deserialize, Clone)]
pub struct TorrentRow {
    pub id: usize,
    pub info_hash: String,
    pub name: String,
    pub state: String,
    pub error: Option<String>,
    pub progress: f64,
    pub progress_bytes: u64,
    pub total_bytes: u64,
    pub uploaded_bytes: u64,
    pub download_speed: u64,
    pub upload_speed: u64,
    pub eta_seconds: Option<u64>,
    pub peers_live: u32,
    pub peers_connecting: u32,
    pub peers_queued: u32,
    pub peers_seen: u32,
    pub finished: bool,
    pub output_folder: String,
    pub tracker_count: usize,
    pub ratio: f64,
    pub has_metadata: bool,
    pub private: bool,
    /// Not running, and not about to once a file check is over.
    pub stopped: bool,
    /// Paused until the disk it downloads to has room again.
    pub waiting_for_space: bool,
    /// Stopped by the queue until one of the running ones makes room.
    #[serde(default)]
    pub queued: bool,
    /// The id of the label it carries.
    #[serde(default)]
    pub label: Option<String>,
    /// The hosts its trackers are on, sorted, each once.
    #[serde(default)]
    pub tracker_hosts: Vec<String>,
    /// What is wrong between it and its trackers, while it is running.
    #[serde(default)]
    pub tracker_problem: Option<TrackerProblem>,
    /// Bytes downloaded and verified since it last started.
    #[serde(skip)]
    pub downloaded_now: u64,
}

/// Whether the metainfo marks the torrent private, so only its own trackers
/// may announce it. Unknown until the metadata has arrived.
pub fn is_private(handle: &librqbit::ManagedTorrent) -> bool {
    handle
        .with_metadata(|m| m.info.info().private)
        .unwrap_or(false)
}

/// Collapses the engine's state machine into the five states the UI shows.
fn ui_state(stats: &TorrentStats) -> &'static str {
    if stats.error.is_some() {
        return "error";
    }
    match stats.state {
        TorrentStatsState::Error => "error",
        TorrentStatsState::Initializing { .. } => "checking",
        TorrentStatsState::Paused => {
            if stats.finished {
                "complete"
            } else {
                "paused"
            }
        }
        TorrentStatsState::Live => {
            if stats.finished {
                "seeding"
            } else {
                "downloading"
            }
        }
    }
}

/// The hosts a torrent's trackers are on, sorted, each once.
fn tracker_hosts(trackers: &std::collections::HashSet<url::Url>) -> Vec<String> {
    let mut hosts: Vec<String> = trackers
        .iter()
        .filter_map(|tracker| crate::torrentsrc::tracker_host(tracker.host_str()?))
        .collect();
    hosts.sort_unstable();
    hosts.dedup();
    hosts
}

/// Every tracker of a torrent with how its last announce went, in order.
/// `udp_off` is whether UDP trackers are kept from being used.
pub fn tracker_statuses(handle: &librqbit::ManagedTorrent, udp_off: bool) -> Vec<TrackerStatus> {
    let mut trackers: Vec<String> =
        handle.shared().trackers.iter().map(|tracker| tracker.to_string()).collect();
    trackers.sort();
    let hash = handle.info_hash().as_string();
    let (announcing, known) = {
        let heard = announces::heard();
        (heard.announcing(&hash), heard.known(&hash))
    };
    announces::statuses(&trackers, &announcing, is_private(handle), &known, udp_off)
}

/// Whether a torrent is in a state to announce. One that is stopped or still
/// waiting for its details announces nothing, so it has no tracker problem.
fn announces_now(handle: &librqbit::ManagedTorrent, stats: &TorrentStats) -> bool {
    matches!(stats.state, TorrentStatsState::Live)
        && stats.error.is_none()
        && handle.metadata.load().is_some()
}

pub fn collect_rows(session: &Arc<Session>) -> Vec<TorrentRow> {
    rows(session, false)
}

/// The rows of a running engine, each judged by the trackers it can use.
pub fn rows_of(running: &Running) -> Vec<TorrentRow> {
    rows(&running.session, running.proxy_only())
}

fn rows(session: &Arc<Session>, udp_off: bool) -> Vec<TorrentRow> {
    let (mut rows, announcing): (Vec<TorrentRow>, Vec<bool>) = session.with_torrents(|torrents| {
        torrents
            .map(|(id, handle)| {
                let stats = handle.stats();
                let live = stats.live.as_ref();
                let download_speed =
                    live.map(|l| l.download_speed.as_bytes()).unwrap_or_default();
                let upload_speed = live.map(|l| l.upload_speed.as_bytes()).unwrap_or_default();
                let peers = live.map(|l| &l.snapshot.peer_stats);
                let remaining = stats.total_bytes.saturating_sub(stats.progress_bytes);
                let eta_seconds = if stats.finished || download_speed == 0 {
                    None
                } else {
                    Some(remaining / download_speed.max(1))
                };
                let progress = if stats.total_bytes == 0 {
                    0.0
                } else {
                    (stats.progress_bytes as f64 / stats.total_bytes as f64).clamp(0.0, 1.0)
                };
                let ratio = if stats.progress_bytes == 0 {
                    0.0
                } else {
                    stats.uploaded_bytes as f64 / stats.progress_bytes as f64
                };
                let has_metadata = handle.metadata.load().is_some();
                let announcing = announces_now(handle, &stats);

                let row = TorrentRow {
                    id,
                    info_hash: handle.info_hash().as_string(),
                    name: handle
                        .name()
                        .unwrap_or_else(|| handle.info_hash().as_string()),
                    state: ui_state(&stats).to_string(),
                    error: stats.error.clone(),
                    progress,
                    progress_bytes: stats.progress_bytes,
                    total_bytes: stats.total_bytes,
                    uploaded_bytes: stats.uploaded_bytes,
                    download_speed,
                    upload_speed,
                    eta_seconds,
                    peers_live: peers.map(|p| p.live).unwrap_or_default(),
                    peers_connecting: peers.map(|p| p.connecting).unwrap_or_default(),
                    peers_queued: peers.map(|p| p.queued).unwrap_or_default(),
                    peers_seen: peers.map(|p| p.seen).unwrap_or_default(),
                    finished: stats.finished,
                    output_folder: handle.output_folder().to_string_lossy().into_owned(),
                    tracker_count: handle.shared().trackers.len(),
                    ratio,
                    has_metadata,
                    private: is_private(handle),
                    stopped: match stats.state {
                        TorrentStatsState::Initializing { paused } => paused,
                        TorrentStatsState::Live => false,
                        TorrentStatsState::Paused | TorrentStatsState::Error => true,
                    },
                    waiting_for_space: false,
                    queued: false,
                    label: None,
                    tracker_hosts: tracker_hosts(&handle.shared().trackers),
                    tracker_problem: None,
                    downloaded_now: live
                        .map(|l| l.snapshot.downloaded_and_checked_bytes)
                        .unwrap_or_default(),
                };
                (row, announcing)
            })
            .unzip()
    });

    // Looked up once the engine's own locks are let go. An announce loop
    // that ends inside one of them reports here, and would wait on this.
    let heard = announces::heard();
    for (row, announcing) in rows.iter_mut().zip(announcing) {
        if announcing {
            row.tracker_problem = heard.problem(&row.info_hash, udp_off);
        }
    }
    rows
}

#[derive(Serialize, Clone)]
pub struct SessionSummary {
    pub download_speed: u64,
    pub upload_speed: u64,
    pub peers_live: u32,
    pub peers_connecting: u32,
    pub peers_seen: u32,
    pub uptime_seconds: u64,
    pub dht_nodes: Option<usize>,
    pub listen_port: Option<u16>,
    /// The limits the engine is holding to now. 0 means unlimited.
    pub download_limit_kbps: u32,
    pub upload_limit_kbps: u32,
    pub fetched_bytes: u64,
    pub uploaded_bytes: u64,
    pub blocked_incoming: u64,
    pub blocked_outgoing: u64,
    pub connect_tcp: u64,
    pub connect_utp: u64,
    /// Connections made through the proxy.
    pub connect_socks: u64,
    pub connect_errors: u64,
}

pub fn session_summary(session: &Arc<Session>) -> SessionSummary {
    let stats = session.stats_snapshot();
    let limits = session.ratelimits.get_config();
    let kbps = |limit: Option<std::num::NonZeroU32>| limit.map_or(0, |bps| bps.get() / 1024);
    let tcp = &stats.connections.tcp;
    let utp = &stats.connections.utp;
    let socks = &stats.connections.socks;
    SessionSummary {
        download_speed: stats.download_speed.as_bytes(),
        upload_speed: stats.upload_speed.as_bytes(),
        peers_live: stats.peers.live,
        peers_connecting: stats.peers.connecting,
        peers_seen: stats.peers.seen,
        uptime_seconds: stats.uptime_seconds,
        fetched_bytes: stats.counters.fetched_bytes,
        uploaded_bytes: stats.counters.uploaded_bytes,
        blocked_incoming: stats.counters.blocked_incoming,
        blocked_outgoing: stats.counters.blocked_outgoing,
        connect_tcp: tcp.v4.successes + tcp.v6.successes,
        connect_utp: utp.v4.successes + utp.v6.successes,
        connect_socks: socks.v4.successes + socks.v6.successes,
        connect_errors: tcp.v4.errors
            + tcp.v6.errors
            + utp.v4.errors
            + utp.v6.errors
            + socks.v4.errors
            + socks.v6.errors,
        dht_nodes: session.get_dht().map(|dht| {
            let stats = dht.stats();
            stats.routing_table_size + stats.routing_table_size_v6
        }),
        listen_port: session.announce_port(),
        download_limit_kbps: kbps(limits.download_bps),
        upload_limit_kbps: kbps(limits.upload_bps),
    }
}

#[derive(Serialize)]
pub struct TorrentFileEntry {
    pub index: usize,
    pub name: String,
    pub components: Vec<String>,
    pub length: u64,
    pub included: bool,
    pub progress_bytes: u64,
}

#[derive(Serialize)]
pub struct TorrentDetail {
    pub id: usize,
    pub info_hash: String,
    pub name: String,
    pub output_folder: String,
    pub total_pieces: u32,
    pub piece_size: u64,
    pub files: Vec<TorrentFileEntry>,
    pub trackers: Vec<String>,
    /// The same trackers with how the last announce to each went.
    pub tracker_status: Vec<TrackerStatus>,
    pub peers: serde_json::Value,
    pub added_source: Option<String>,
}

pub fn torrent_detail(api: &Api, paths: &Paths, id: usize, udp_off: bool) -> Result<TorrentDetail> {
    let handle = api
        .mgr_handle(id.into())
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let details = api
        .api_torrent_details(id.into())
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let stats = handle.stats();

    let files = details
        .files
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .map(|(index, f)| TorrentFileEntry {
            index,
            name: f.name,
            components: f.components,
            length: f.length,
            included: f.included,
            progress_bytes: stats.file_progress.get(index).copied().unwrap_or(0),
        })
        .collect();

    let mut trackers: Vec<String> = handle
        .shared()
        .trackers
        .iter()
        .map(|u| u.to_string())
        .collect();
    trackers.sort();

    let piece_size = handle
        .with_metadata(|m| u64::from(m.info.info().piece_length))
        .unwrap_or(0);

    let peers = peer_stats_value(api, id);

    let source_path = paths.source_file(&details.info_hash);
    let added_source = if source_path.exists() {
        Some(source_path.to_string_lossy().into_owned())
    } else {
        None
    };

    Ok(TorrentDetail {
        id,
        info_hash: details.info_hash,
        name: details
            .name
            .unwrap_or_else(|| handle.info_hash().as_string()),
        output_folder: details.output_folder,
        total_pieces: details.total_pieces,
        piece_size,
        files,
        trackers,
        tracker_status: tracker_statuses(&handle, udp_off),
        peers,
        added_source,
    })
}

#[derive(Serialize)]
pub struct TorrentPieces {
    /// How many pieces the torrent has. Zero until its metadata arrives.
    pub total: u32,
    /// One bit per piece as hex, the first piece in the top bit of the first
    /// byte. None while the engine keeps no record, as during a file check.
    pub have: Option<String>,
}

/// Which pieces of a torrent are downloaded and verified.
pub fn torrent_pieces(api: &Api, id: usize) -> Result<TorrentPieces> {
    let handle = api
        .mgr_handle(id.into())
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let total = handle
        .with_metadata(|m| m.info.lengths().total_pieces())
        .unwrap_or(0);
    let have = api
        .api_dump_haves(id.into())
        .ok()
        .map(|(bits, _)| hex_bits(bits.as_raw_slice(), total));
    Ok(TorrentPieces { total, have })
}

/// The first `count` bits of a bitfield as hex, in whole bytes. Bits past
/// the count are cleared.
fn hex_bits(bytes: &[u8], count: u32) -> String {
    use std::fmt::Write;
    let count = count as usize;
    let len = count.div_ceil(8);
    let mut out = String::with_capacity(len * 2);
    for i in 0..len {
        let mut byte = bytes.get(i).copied().unwrap_or(0);
        if i + 1 == len && count % 8 != 0 {
            byte &= 0xff << (8 - count % 8);
        }
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Per-peer stats are only available while a torrent is live; an empty object
/// keeps the UI code free of special cases.
fn peer_stats_value(api: &Api, id: usize) -> serde_json::Value {
    let filter = match serde_json::from_value(serde_json::json!({ "state": "live" })) {
        Ok(f) => f,
        Err(_) => return serde_json::json!({}),
    };
    match api.api_peer_stats(id.into(), filter) {
        Ok(stats) => serde_json::to_value(stats).unwrap_or_else(|_| serde_json::json!({})),
        Err(_) => serde_json::json!({}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracker_hosts_are_listed_once_each_in_order() {
        let trackers = [
            "udp://tracker.example.org:6969/announce",
            "http://Tracker.Example.org:80/announce",
            "https://alpha.example/announce",
            "udp://[2001:db8::1]:6969/announce",
        ]
        .iter()
        .map(|t| url::Url::parse(t).unwrap())
        .collect();
        assert_eq!(
            tracker_hosts(&trackers),
            ["2001:db8::1", "alpha.example", "tracker.example.org"]
        );
        assert!(tracker_hosts(&Default::default()).is_empty());
    }

    #[test]
    fn a_bitfield_is_written_as_whole_bytes_of_hex() {
        assert_eq!(hex_bits(&[0b1110_1110, 0b1111_1111], 10), "eec0");
        assert_eq!(hex_bits(&[0xff, 0x0f, 0xaa], 16), "ff0f");
        assert_eq!(hex_bits(&[0xff], 12), "ff00");
        assert_eq!(hex_bits(&[], 0), "");
    }

    #[test]
    fn a_missing_interface_falls_back_to_loopback() {
        assert_eq!(choose_bind_device("", false, |_| false), (None, None));
        assert_eq!(choose_bind_device(" wg0 ", false, |_| true), (Some("wg0".into()), None));

        let (device, warning) = choose_bind_device("wg0", false, |_| false);
        assert_eq!(device.as_deref(), Some("lo"));
        let warning = warning.unwrap();
        assert!(warning.contains("wg0") && warning.contains("torrent traffic is blocked"));
    }

    /// The proxy's connections are tied to no interface, so losing one does
    /// not stop them, and the warning must not say it does.
    #[test]
    fn a_missing_interface_does_not_claim_to_block_the_proxy() {
        let (device, warning) = choose_bind_device("wg0", true, |_| false);
        assert_eq!(device.as_deref(), Some("lo"));
        let warning = warning.unwrap();
        assert!(warning.contains("does not go through the proxy"), "{warning}");
        assert!(!warning.contains("torrent traffic is blocked"));
    }

    /// Feed and blocklist requests go out over the bound interface or not at all.
    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread")]
    async fn requests_follow_the_bound_interface() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let _ = socket.read(&mut [0u8; 1024]).await;
                let _ = socket.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n").await;
            }
        });

        let over = |device| http_client(Some(device), None).unwrap();
        assert!(over("lo").get(&url).send().await.is_ok());
        assert!(over("gh-not-there0").get(&url).send().await.is_err());
    }

    fn offline(blocklist_url: Option<String>) -> SessionOptions {
        SessionOptions {
            dht: None,
            persistence: None,
            listen: None,
            disable_local_service_discovery: true,
            blocklist_url,
            ..Default::default()
        }
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("gh-engine-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_downloaded_blocklist_is_loaded() {
        let dir = scratch("good");
        let file = dir.join("blocklist");
        std::fs::write(&file, "Some range:1.2.3.0-1.2.3.255\n").unwrap();
        let source = url::Url::from_file_path(&file).unwrap().to_string();

        let (_session, active, warning) =
            start_session(dir.join("dl"), Some(source), offline).await.unwrap();
        assert!(active);
        assert_eq!(warning, None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_unreadable_blocklist_does_not_stop_the_engine() {
        let dir = scratch("bad");
        let file = dir.join("blocklist");
        std::fs::write(&file, [0xff, 0xfe, 0xfd, b'\n', 0xff]).unwrap();
        let source = url::Url::from_file_path(&file).unwrap().to_string();

        let (_session, active, warning) =
            start_session(dir.join("dl"), Some(source), offline).await.unwrap();
        assert!(!active);
        assert!(warning.unwrap().contains("blocklist"));
    }

    fn scratch_paths(name: &str) -> Paths {
        let dir = scratch(name);
        Paths { config_dir: dir.clone(), data_dir: dir.clone(), dht_file: Some(dir.join("dht.json")) }
    }

    fn route_to(settings: &proxy::Proxy, only: bool) -> Route {
        Route { only, ..proxy::route(settings).unwrap().0.unwrap() }
    }

    fn proxy_at(host: &str) -> proxy::Proxy {
        proxy::Proxy { enabled: true, host: host.into(), ..Default::default() }
    }

    fn usual(settings: &Settings) -> Limits {
        crate::speed::in_force(settings, false)
    }

    /// The engine starts with whichever pair of limits is in force.
    #[test]
    fn the_engine_starts_with_the_limits_in_force() {
        let paths = scratch_paths("options-limits");
        let settings = Settings {
            download_limit_kbps: 0,
            upload_limit_kbps: 4096,
            slow_download_limit_kbps: 512,
            slow_upload_limit_kbps: 0,
            ..Default::default()
        };
        let started_with = |slow| {
            let limits = crate::speed::in_force(&settings, slow);
            let options = session_options(&paths, &settings, limits, None, None, None);
            let bps = |limit: Option<std::num::NonZeroU32>| limit.map(|bps| bps.get());
            (bps(options.ratelimits.download_bps), bps(options.ratelimits.upload_bps))
        };

        assert_eq!(started_with(false), (None, Some(4096 * 1024)));
        assert_eq!(started_with(true), (Some(512 * 1024), None));
    }

    #[test]
    fn with_the_proxy_off_the_engine_connects_as_it_always_did() {
        let paths = scratch_paths("options-off");
        let settings = Settings { listen_port: 4242, ..Default::default() };

        let options = session_options(&paths, &settings, usual(&settings), Some("wg0".into()), None, None);

        assert!(options.connect.is_none());
        assert!(options.dht.is_some());
        assert!(!options.disable_local_service_discovery);
        assert_eq!(options.bind_device_name.as_deref(), Some("wg0"));
        let listen = options.listen.unwrap();
        assert_eq!(listen.listen_addr.port(), 4242);
        assert!(listen.enable_upnp_port_forwarding);
    }

    /// The proxy takes what the engine sends out over TCP and HTTP. What it
    /// does not take stays on, tied to the interface as before.
    #[test]
    fn a_proxy_takes_outgoing_connections_and_leaves_the_rest_as_it_was() {
        let paths = scratch_paths("options-on");
        let settings = Settings { proxy: proxy_at("proxy.example"), ..Default::default() };
        let route = route_to(&settings.proxy, false);

        let options = session_options(&paths, &settings, usual(&settings), Some("wg0".into()), None, Some(&route));

        let connect = options.connect.unwrap();
        assert_eq!(connect.proxy_url.as_deref(), Some("socks5://proxy.example:1080"));
        assert!(connect.enable_tcp);
        assert!(options.dht.is_some());
        assert!(options.listen.is_some_and(|listen| listen.enable_upnp_port_forwarding));
        assert!(!options.disable_local_service_discovery);
        assert_eq!(options.bind_device_name.as_deref(), Some("wg0"));
        assert!(!options.disable_trackers);
    }

    /// DHT, local peer discovery and listening, which UPnP and incoming
    /// connections hang on, are left out. The UDP tracker socket cannot be,
    /// so it is tied to loopback.
    #[test]
    fn nothing_but_the_proxy_turns_off_what_would_go_around_it() {
        let paths = scratch_paths("options-only");
        let settings = Settings {
            proxy: proxy::Proxy { only: true, ..proxy_at("proxy.example") },
            bind_interface: "wg0".into(),
            ..Default::default()
        };
        let route = route_to(&settings.proxy, true);

        let options = session_options(&paths, &settings, usual(&settings), Some("wg0".into()), None, Some(&route));

        assert_eq!(
            options.connect.unwrap().proxy_url.as_deref(),
            Some("socks5://proxy.example:1080")
        );
        assert!(options.dht.is_none());
        assert!(options.listen.is_none());
        assert!(options.disable_local_service_discovery);
        assert_eq!(options.bind_device_name.as_deref(), Some("lo"));
        // HTTP trackers are still announced to, through the proxy.
        assert!(!options.disable_trackers);
    }

    /// A torrent of one small file that announces to `tracker`.
    fn torrent(name: &str, tracker: &str) -> bytes::Bytes {
        bytes::Bytes::from(format!(
            "d8:announce{}:{tracker}4:infod6:lengthi1e4:name{}:{name}\
             12:piece lengthi16384e6:pieces20:AAAAAAAAAAAAAAAAAAAAee",
            tracker.len(),
            name.len()
        ))
    }

    /// An HTTP tracker's reply that hands out one peer.
    fn tracker_reply(peer: std::net::SocketAddr) -> Vec<u8> {
        let std::net::IpAddr::V4(ip) = peer.ip() else {
            panic!("the peer has to be at an IPv4 address");
        };
        let mut body = b"d8:intervali1800e5:peers6:".to_vec();
        body.extend_from_slice(&ip.octets());
        body.extend_from_slice(&peer.port().to_be_bytes());
        body.push(b'e');
        proxy::fake::http_reply(&body)
    }

    async fn until(what: &str, done: impl Fn() -> bool) {
        let give_up = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
        while !done() {
            assert!(tokio::time::Instant::now() < give_up, "{what}");
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        }
    }

    fn proxied(route: &Route) -> SessionOptions {
        SessionOptions {
            connect: Some(ConnectionOptions {
                proxy_url: Some(route.url.clone()),
                ..Default::default()
            }),
            ..offline(None)
        }
    }

    async fn add(session: &Arc<Session>, name: &str, tracker: std::net::SocketAddr) {
        let file = torrent(name, &format!("http://{tracker}/announce"));
        let options = librqbit::AddTorrentOptions { overwrite: true, ..Default::default() };
        session.add_torrent(librqbit::AddTorrent::from_bytes(file), Some(options)).await.unwrap();
    }

    /// A real engine with a proxy reaches its HTTP tracker, and the peer the
    /// tracker names, through the proxy and in no other way.
    #[tokio::test(flavor = "multi_thread")]
    async fn announces_and_peer_connections_go_through_the_proxy() {
        let (peer, peer_heard) = proxy::fake::server(Vec::new()).await;
        let (tracker, tracker_heard) = proxy::fake::server(tracker_reply(peer)).await;
        let login = Some(("ada", "s3cret"));
        let (socks, asked) = proxy::fake::socks(login).await;
        let settings = Settings {
            proxy: proxy::fake::settings(socks, login),
            ..Default::default()
        };
        let route = route_to(&settings.proxy, false);
        let session = Session::new_with_opts(scratch("proxied").join("dl"), proxied(&route))
            .await
            .unwrap();

        add(&session, "proxied", tracker).await;

        let went_to = |place: std::net::SocketAddr| {
            asked.lock().iter().filter(|target| **target == place.to_string()).count()
        };
        until("the tracker was not reached through the proxy", || went_to(tracker) > 0).await;
        until("the peer was not reached through the proxy", || went_to(peer) > 0).await;
        until("the tracker heard nothing", || !tracker_heard.lock().is_empty()).await;
        until("the peer heard nothing", || !peer_heard.lock().is_empty()).await;

        let announce = String::from_utf8_lossy(&tracker_heard.lock()[0]).into_owned();
        assert!(announce.starts_with("GET /announce?info_hash="), "{announce}");
        assert!(peer_heard.lock()[0].starts_with(b"\x13BitTorrent protocol"));
        // Each connection they saw is one the proxy was asked to make.
        assert!(tracker_heard.lock().len() <= went_to(tracker));
        assert!(peer_heard.lock().len() <= went_to(peer));
        until("no connection through the proxy was counted", || {
            session_summary(&session).connect_socks > 0
        })
        .await;
        assert_eq!(session_summary(&session).connect_tcp, 0);
    }

    /// When the proxy turns the engine away, the announce is not sent some
    /// other way.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_proxy_that_turns_the_engine_away_is_not_gone_around() {
        let (tracker, tracker_heard) =
            proxy::fake::server(proxy::fake::http_reply(b"d8:intervali1800e5:peers0:e")).await;
        let (socks, asked) = proxy::fake::socks(Some(("ada", "s3cret"))).await;
        let route = route_to(&proxy::fake::settings(socks, Some(("ada", "guess"))), false);
        let session = Session::new_with_opts(scratch("turned-away").join("dl"), proxied(&route))
            .await
            .unwrap();

        add(&session, "turned-away", tracker).await;

        until("the proxy was never tried", || {
            asked.lock().iter().any(|note| note == proxy::fake::LOGIN_REFUSED)
        })
        .await;
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
        assert!(tracker_heard.lock().is_empty(), "the tracker was reached around the proxy");
        assert!(asked.lock().iter().all(|note| note == proxy::fake::LOGIN_REFUSED));
    }

    /// With nothing but the proxy, the engine Greenhouse really starts has no
    /// DHT and no port, and still reaches its HTTP tracker through the proxy.
    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread")]
    async fn an_engine_with_nothing_but_the_proxy_has_no_dht_and_no_port() {
        let (tracker, tracker_heard) =
            proxy::fake::server(proxy::fake::http_reply(b"d8:intervali1800e5:peers0:e")).await;
        let (socks, asked) = proxy::fake::socks(None).await;
        let paths = scratch_paths("only");
        let settings = Settings {
            download_dir: paths.data_dir.join("dl").to_string_lossy().into_owned(),
            bind_interface: "gh-not-there0".into(),
            proxy: proxy::Proxy { only: true, ..proxy::fake::settings(socks, None) },
            ..Default::default()
        };

        let engine = build_session(&paths, &settings, usual(&settings)).await.unwrap();

        assert!(engine.warnings.is_empty(), "{:?}", engine.warnings);
        assert_eq!(engine.bound_interface.as_deref(), Some("lo"));
        assert!(engine.session.get_dht().is_none());
        assert_eq!(engine.session.announce_port(), None);
        let running = Running::new(engine, settings.clone());
        assert!(running.proxy_only());
        let summary = session_summary(&running.session);
        assert_eq!((summary.dht_nodes, summary.listen_port), (None, None));

        add(&running.session, "only", tracker).await;
        until("the tracker was not reached through the proxy", || {
            asked.lock().contains(&tracker.to_string())
        })
        .await;
        until("the tracker heard nothing", || !tracker_heard.lock().is_empty()).await;

        // Greenhouse's own requests take the same way out.
        let page = format!("http://{tracker}/list");
        assert!(running.http.get(&page).send().await.is_ok());
        assert_eq!(asked.lock().iter().filter(|t| **t == tracker.to_string()).count(), 2);
    }

    /// Feeds, tracker lists, the blocklist and HTTP tracker checks all use
    /// this client. With a proxy it is tied to no interface, like the
    /// engine's own, and it has no other way out.
    #[tokio::test(flavor = "multi_thread")]
    async fn greenhouse_sends_its_own_requests_through_the_proxy() {
        let (web, heard) = proxy::fake::server(proxy::fake::http_reply(b"a list")).await;
        let (socks, asked) = proxy::fake::socks(Some(("ada", "s3cret"))).await;
        let page = format!("http://{web}/list");
        let through = |password: &'static str| {
            let settings = proxy::fake::settings(socks, Some(("ada", password)));
            http_client(Some("gh-not-there0"), Some(&route_to(&settings, false))).unwrap()
        };

        let response = through("s3cret").get(&page).send().await.unwrap();
        assert_eq!(response.text().await.unwrap(), "a list");
        assert_eq!(*asked.lock(), [web.to_string()]);
        assert!(String::from_utf8_lossy(&heard.lock()[0]).starts_with("GET /list "));

        // Turned away by the proxy, the request goes nowhere.
        assert!(through("guess").get(&page).send().await.is_err());
        // Settings that cannot be used reach nothing either.
        let (nowhere, warnings) = proxy::route(&proxy_at("")).unwrap();
        assert_eq!(warnings.len(), 1);
        let blocked = http_client(None, nowhere.as_ref()).unwrap();
        assert!(blocked.get(&page).send().await.is_err());
        assert_eq!(heard.lock().len(), 1);
    }

    #[test]
    fn the_blocklist_needs_both_a_url_and_a_downloaded_copy() {
        let dir = scratch("source");
        let paths = Paths { config_dir: dir.clone(), data_dir: dir.clone(), dht_file: None };
        let mut settings = Settings {
            blocklist_url: "https://example.org/list.gz".into(),
            ..Default::default()
        };
        assert_eq!(blocklist_source(&paths, &settings), None);

        std::fs::write(paths.blocklist_file(), "x").unwrap();
        assert!(blocklist_source(&paths, &settings).unwrap().starts_with("file://"));

        settings.blocklist_url.clear();
        assert_eq!(blocklist_source(&paths, &settings), None);
    }

    #[test]
    fn automatic_peers_shrink_only_when_open_files_are_scarce() {
        assert_eq!(peer_limit(40, Some(1024)), Some(40));
        assert_eq!(peer_limit(0, None), None);
        assert_eq!(peer_limit(0, Some(1_048_576)), None);
        assert_eq!(peer_limit(0, Some(16_384)), None);
        assert_eq!(peer_limit(0, Some(4096)), Some(32));
        assert_eq!(peer_limit(0, Some(1024)), Some(16));
    }

    #[test]
    fn loopback_is_not_offered_as_a_choice() {
        assert!(list_interfaces().iter().all(|i| i.name != "lo"));
    }
}
