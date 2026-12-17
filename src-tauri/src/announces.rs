//! What became of the engine's own announces. The engine keeps no record of
//! them, so each outcome is read from the line it logs about it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Once};
use std::time::{SystemTime, UNIX_EPOCH};

use parking_lot::{Mutex, MutexGuard};
use serde::{Deserialize, Serialize};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::subscriber::Interest;
use tracing::{Event, Metadata, Subscriber};

/// The one part of the engine that is listened to.
const TARGET: &str = "librqbit_tracker_comms::tracker_comms";
const HTTP_SPAN: &str = "http_tracker";
const UDP_SPAN: &str = "udp_tracker";

// The engine's wording for each outcome.
const HTTP_ANSWERED: (&str, &str) = ("sleeping for ", " after calling tracker");
const HTTP_FAILED: &str = "error calling tracker: ";
const HTTP_REFUSAL: &str = "Failure reason: ";
const HTTP_STATUS: &str = "tracker responded with ";
const HTTP_UNSENT: &str = "error sending request";
const UDP_ANSWERED: &str = "received announce response";
const UDP_FAILED: &str = "error reading announce response: ";
const UDP_REFUSAL: &str = "remote errored: ";
const UDP_TIMEOUT: &str = "timeout connecting";
const UDP_UNSENT: &str = "error sending to ";
const UDP_LOOKUP: &str = "error resolving tracker: ";
const UDP_NEXT_ROUND: &str = "sleeping";

/// The most of a tracker's message that is kept.
const MESSAGE_LIMIT: usize = 300;

/// What a tracker last did with an announce.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Working,
    /// Turned down, in the tracker's own words.
    Rejected(String),
    /// No answer that could be used, and why.
    Silent(String),
}

/// Seeders and leechers a tracker counted when asked. None when it does not
/// say.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scrape {
    pub counts: Option<(u32, u32)>,
    /// Seconds since 1970.
    pub at: u64,
}

/// What is known of one tracker of one torrent.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Known {
    /// The last announce and when it was, in seconds since 1970.
    pub announce: Option<(Outcome, u64)>,
    pub scrape: Option<Scrape>,
}

/// Everything heard from the engine about its announces.
#[derive(Default)]
pub struct Heard {
    /// What is known of each tracker, by the address the engine uses, under
    /// the info hash of its torrent.
    known: HashMap<String, HashMap<String, Known>>,
    /// The announce loops running now, by the id of their span.
    loops: HashMap<u64, Loop>,
    /// How many loops each tracker of each torrent has running.
    running: HashMap<String, HashMap<String, usize>>,
}

static HEARD: LazyLock<Mutex<Heard>> = LazyLock::new(Default::default);

/// Everything heard, held. Take none of the engine's locks while it is: the
/// engine reports here from inside them.
pub fn heard() -> MutexGuard<'static, Heard> {
    HEARD.lock()
}

impl Heard {
    /// The trackers the engine is announcing a torrent to right now, in
    /// order. None while the torrent is stopped.
    pub fn announcing(&self, info_hash: &str) -> Vec<String> {
        let running = self.running.get(info_hash);
        let mut trackers: Vec<String> =
            running.map(|trackers| trackers.keys().cloned().collect()).unwrap_or_default();
        trackers.sort();
        trackers
    }

    /// What is known of each tracker of a torrent.
    pub fn known(&self, info_hash: &str) -> HashMap<String, Known> {
        self.known.get(info_hash).cloned().unwrap_or_default()
    }

    /// The problem a torrent has with the trackers it is being announced to.
    /// With `udp_off` its UDP trackers cannot be reached and do not count,
    /// and having no other kind is the problem.
    pub fn problem(&self, info_hash: &str, udp_off: bool) -> Option<TrackerProblem> {
        self.running.get(info_hash)?;
        let mut announcing = self.announcing(info_hash);
        if udp_off {
            announcing.retain(|tracker| !is_udp(tracker));
            if announcing.is_empty() {
                return Some(TrackerProblem {
                    kind: ProblemKind::Unused,
                    message: UDP_ONLY.into(),
                    tracker: None,
                });
            }
        }
        problem(&announcing, Some(self.known.get(info_hash)?))
    }

    fn of(&mut self, info_hash: &str, tracker: &str) -> &mut Known {
        self.known.entry(info_hash.into()).or_default().entry(tracker.into()).or_default()
    }

    fn started(&mut self, id: u64, running: Loop) {
        if !running.info_hash.is_empty() && !running.tracker.is_empty() {
            let trackers = self.running.entry(running.info_hash.clone()).or_default();
            *trackers.entry(running.tracker.clone()).or_default() += 1;
        }
        self.loops.insert(id, running);
    }

    fn ended(&mut self, id: u64) {
        let Some(ended) = self.loops.remove(&id) else {
            return;
        };
        let Some(trackers) = self.running.get_mut(&ended.info_hash) else {
            return;
        };
        if let Some(count) = trackers.get_mut(&ended.tracker) {
            *count -= 1;
            if *count == 0 {
                trackers.remove(&ended.tracker);
            }
        }
        if trackers.is_empty() {
            self.running.remove(&ended.info_hash);
        }
    }
}

/// What is known of each tracker of a torrent.
pub fn known(info_hash: &str) -> HashMap<String, Known> {
    HEARD.lock().known(info_hash)
}

/// The trackers the engine is announcing a torrent to right now, in order.
#[cfg(test)]
pub fn announcing(info_hash: &str) -> Vec<String> {
    HEARD.lock().announcing(info_hash)
}

/// Forgets a torrent that is gone for good.
pub fn forget(info_hash: &str) {
    HEARD.lock().known.remove(info_hash);
}

/// Forgets the trackers a torrent no longer has.
pub fn keep_only(info_hash: &str, trackers: &[String]) {
    let mut heard = HEARD.lock();
    if let Some(known) = heard.known.get_mut(info_hash) {
        known.retain(|tracker, _| trackers.contains(tracker));
        if known.is_empty() {
            heard.known.remove(info_hash);
        }
    }
}

pub fn note_scrape(info_hash: &str, tracker: &str, counts: Option<(u32, u32)>) {
    HEARD.lock().of(info_hash, tracker).scrape = Some(Scrape { counts, at: now() });
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum ProblemKind {
    /// The tracker does not know the torrent.
    Unregistered,
    /// The tracker turned it down for another reason.
    Rejected,
    /// None of its trackers gave an answer.
    Unreachable,
    /// None of its trackers is one that may be used.
    Unused,
}

/// Why a UDP tracker is left out while nothing but the proxy is used.
pub const UDP_OFF: &str = "UDP trackers are off while nothing but the proxy is used";

/// What is wrong with a torrent that has only such trackers to announce to.
const UDP_ONLY: &str =
    "it is only announced to UDP trackers, which are off while nothing but the proxy is used";

/// What stands between a torrent and its trackers.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TrackerProblem {
    pub kind: ProblemKind,
    /// The tracker's own words, or what happened when none answered.
    pub message: String,
    /// The host of the tracker it is about, when it is about one.
    pub tracker: Option<String>,
}

/// The problem a running torrent has with the trackers it announces to, going
/// by the last answer from each. There is one only when every tracker has been
/// tried and none of them worked. A refusal among them is what gets reported.
pub fn problem(
    announced: &[String],
    known: Option<&HashMap<String, Known>>,
) -> Option<TrackerProblem> {
    let known = known?;
    let outcomes: Vec<(&String, Option<&Outcome>)> = announced
        .iter()
        .map(|tracker| (tracker, known.get(tracker).and_then(|k| k.announce.as_ref()).map(|a| &a.0)))
        .collect();
    let host = |tracker: &str| crate::torrentsrc::tracker_host(tracker);
    let failed = |outcome: &Option<&Outcome>| {
        matches!(outcome, Some(Outcome::Rejected(_) | Outcome::Silent(_)))
    };
    if !outcomes.iter().all(|(_, outcome)| failed(outcome)) {
        return None;
    }

    let refusals = || {
        outcomes.iter().filter_map(|(tracker, outcome)| match outcome {
            Some(Outcome::Rejected(said)) => Some((*tracker, said)),
            _ => None,
        })
    };
    let refused = refusals().find(|(_, said)| is_unregistered(said)).or_else(|| refusals().next());
    if let Some((tracker, said)) = refused {
        let kind = if is_unregistered(said) { ProblemKind::Unregistered } else { ProblemKind::Rejected };
        return Some(TrackerProblem { kind, message: said.clone(), tracker: host(tracker) });
    }

    let reasons: Option<Vec<&String>> = outcomes
        .iter()
        .map(|(_, outcome)| match outcome {
            Some(Outcome::Silent(why)) => Some(why),
            _ => None,
        })
        .collect();
    match reasons?.as_slice() {
        [] => None,
        [why] => Some(TrackerProblem {
            kind: ProblemKind::Unreachable,
            message: (*why).clone(),
            tracker: host(&announced[0]),
        }),
        all => Some(TrackerProblem {
            kind: ProblemKind::Unreachable,
            message: format!("none of its {} trackers answered", all.len()),
            tracker: None,
        }),
    }
}

/// One tracker of a torrent as the Trackers tab shows it.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct TrackerStatus {
    pub url: String,
    /// "working", "rejected", "silent", "waiting" or "unused".
    pub status: &'static str,
    /// The tracker's own words, why it gave no answer, or why it is not used.
    pub message: Option<String>,
    /// A refusal that means the tracker does not know the torrent.
    pub unregistered: bool,
    /// When it last answered or failed to, in seconds since 1970.
    pub at: Option<u64>,
    pub seeders: Option<u32>,
    pub leechers: Option<u32>,
    /// When it was last asked for those counts, whether or not it gave any.
    pub counted_at: Option<u64>,
}

/// Every tracker of a torrent with what is known of it. `announcing` are the
/// ones the engine is announcing to now, which is none while it is stopped.
/// With `udp_off` nothing sent to a UDP tracker leaves this machine.
pub fn statuses(
    trackers: &[String],
    announcing: &[String],
    private: bool,
    known: &HashMap<String, Known>,
    udp_off: bool,
) -> Vec<TrackerStatus> {
    trackers
        .iter()
        .map(|url| {
            let known = known.get(url);
            let scrape = known.and_then(|k| k.scrape);
            let mut status = TrackerStatus {
                url: url.clone(),
                status: "waiting",
                message: None,
                unregistered: false,
                at: None,
                seeders: scrape.and_then(|s| s.counts).map(|c| c.0),
                leechers: scrape.and_then(|s| s.counts).map(|c| c.1),
                counted_at: scrape.map(|s| s.at),
            };
            let left_out = if !can_announce(url) {
                Some("Only HTTP and UDP trackers are announced to")
            } else if udp_off && is_udp(url) {
                Some(UDP_OFF)
            } else if private && !announcing.is_empty() && !announcing.contains(url) {
                Some("A private torrent is announced to one of its trackers only")
            } else {
                None
            };
            if let Some(why) = left_out {
                status.status = "unused";
                status.message = Some(why.into());
                return status;
            }
            if let Some((outcome, at)) = known.and_then(|k| k.announce.as_ref()) {
                status.at = Some(*at);
                match outcome {
                    Outcome::Working => status.status = "working",
                    Outcome::Rejected(said) => {
                        status.status = "rejected";
                        status.unregistered = is_unregistered(said);
                        status.message = Some(said.clone());
                    }
                    Outcome::Silent(why) => {
                        status.status = "silent";
                        status.message = Some(why.clone());
                    }
                }
            }
            status
        })
        .collect()
}

/// Whether the engine announces to a tracker at this address at all.
pub fn can_announce(tracker: &str) -> bool {
    let scheme = tracker.split_once("://").map(|(scheme, _)| scheme.to_ascii_lowercase());
    matches!(scheme.as_deref(), Some("http" | "https" | "udp"))
}

/// Whether a tracker is announced to over UDP.
pub fn is_udp(tracker: &str) -> bool {
    tracker.get(..6).is_some_and(|scheme| scheme.eq_ignore_ascii_case("udp://"))
}

/// Whether a tracker's refusal means it does not know the torrent, which is
/// what one says of a torrent that was deleted there or never uploaded.
pub fn is_unregistered(message: &str) -> bool {
    const SAYS_SO: &[&str] = &[
        "unregistered",
        "not registered",
        "torrent not found",
        "torrent is not found",
        "torrent was not found",
        "not exist",
        "unknown torrent",
        "info hash not found",
        "infohash not found",
        "info hash is not found",
        "torrent has been deleted",
        "torrent was deleted",
        "torrent deleted",
        "not authorized for use",
    ];
    let said = message.to_lowercase().replace(['_', '-'], " ");
    SAYS_SO.iter().any(|words| said.contains(words))
}

/// Starts listening to the engine's announces. Safe to call more than once.
pub fn listen() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let _ = tracing::subscriber::set_global_default(Listener::default());
    });
}

thread_local! {
    /// The tracker spans this thread is inside, innermost last.
    static ENTERED: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

/// Reads the announce outcomes out of the engine's log and takes nothing
/// else in, so the rest of the log costs what it does with no listener.
#[derive(Default)]
struct Listener {
    last_id: AtomicU64,
}

/// A tracker's announce loop for one torrent, for as long as it runs.
struct Loop {
    /// How many handles to its span are held.
    handles: usize,
    info_hash: String,
    tracker: String,
    udp: bool,
    round: Round,
}

fn wanted(metadata: &Metadata<'_>) -> bool {
    metadata.target() == TARGET
        && (metadata.is_event() || matches!(metadata.name(), HTTP_SPAN | UDP_SPAN))
}

impl Subscriber for Listener {
    fn register_callsite(&self, metadata: &'static Metadata<'static>) -> Interest {
        if wanted(metadata) {
            Interest::always()
        } else {
            Interest::never()
        }
    }

    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        wanted(metadata)
    }

    fn max_level_hint(&self) -> Option<tracing::level_filters::LevelFilter> {
        Some(tracing::level_filters::LevelFilter::TRACE)
    }

    fn new_span(&self, span: &Attributes<'_>) -> Id {
        let id = self.last_id.fetch_add(1, Ordering::Relaxed) + 1;
        let mut named = Named::default();
        span.record(&mut named);
        HEARD.lock().started(
            id,
            Loop {
                handles: 1,
                info_hash: named.info_hash,
                tracker: named.tracker,
                udp: span.metadata().name() == UDP_SPAN,
                round: Round::default(),
            },
        );
        Id::from_u64(id)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let inside = match event.parent() {
            Some(id) => Some(id.into_u64()),
            None if event.is_contextual() => ENTERED.with(|e| e.borrow().last().copied()),
            None => None,
        };
        let Some(id) = inside else {
            return;
        };
        let mut said = Said::default();
        event.record(&mut said);

        let mut heard = HEARD.lock();
        let Some(running) = heard.loops.get_mut(&id) else {
            return;
        };
        let outcome = if running.udp {
            read_udp(&said.0, &mut running.round)
        } else {
            read_http(&said.0)
        };
        let Some(outcome) = outcome else {
            return;
        };
        let (info_hash, tracker) = (running.info_hash.clone(), running.tracker.clone());
        if !info_hash.is_empty() && !tracker.is_empty() {
            heard.of(&info_hash, &tracker).announce = Some((outcome, now()));
        }
    }

    fn enter(&self, span: &Id) {
        ENTERED.with(|e| e.borrow_mut().push(span.into_u64()));
    }

    fn exit(&self, span: &Id) {
        ENTERED.with(|e| {
            let mut entered = e.borrow_mut();
            if let Some(at) = entered.iter().rposition(|id| *id == span.into_u64()) {
                entered.remove(at);
            }
        });
    }

    fn clone_span(&self, id: &Id) -> Id {
        if let Some(running) = HEARD.lock().loops.get_mut(&id.into_u64()) {
            running.handles += 1;
        }
        id.clone()
    }

    fn try_close(&self, id: Id) -> bool {
        let mut heard = HEARD.lock();
        let Some(running) = heard.loops.get_mut(&id.into_u64()) else {
            return false;
        };
        running.handles -= 1;
        if running.handles > 0 {
            return false;
        }
        heard.ended(id.into_u64());
        true
    }
}

/// The torrent and tracker a span is opened for.
#[derive(Default)]
struct Named {
    info_hash: String,
    tracker: String,
}

impl Visit for Named {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        match field.name() {
            "info_hash" => self.info_hash = format!("{value:?}"),
            "tracker" => self.tracker = format!("{value:?}"),
            _ => {}
        }
    }
}

/// The text of a log line, without its other fields.
#[derive(Default)]
struct Said(String);

impl Visit for Said {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?}");
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.0 = value.to_string();
        }
    }
}

/// What a line about an HTTP tracker says came of an announce, if anything.
fn read_http(line: &str) -> Option<Outcome> {
    if line.starts_with(HTTP_ANSWERED.0) && line.ends_with(HTTP_ANSWERED.1) {
        return Some(Outcome::Working);
    }
    let failed = line.strip_prefix(HTTP_FAILED)?;
    if let Some((_, said)) = failed.split_once(HTTP_REFUSAL) {
        return Some(Outcome::Rejected(tidy(said)));
    }
    if let Some(status) = failed.strip_prefix(HTTP_STATUS) {
        return Some(Outcome::Silent(format!("replied with HTTP {status}")));
    }
    // The error quotes the whole address, passkey included, so it is not kept.
    Some(Outcome::Silent(if failed.starts_with(HTTP_UNSENT) {
        unsent_reason(&failed.to_ascii_lowercase()).into()
    } else {
        "the reply was not from a tracker".into()
    }))
}

fn unsent_reason(said: &str) -> &'static str {
    if said.contains("timed out") || said.contains("timeout") {
        "no reply"
    } else {
        crate::trackercheck::connect_reason(said)
    }
}

/// One go at a UDP tracker, which may be asked at two addresses at once.
#[derive(Default)]
struct Round {
    answered: bool,
    failed: Option<Outcome>,
}

/// What a line about a UDP tracker says came of an announce, if anything. A
/// failure counts once the round is over and no address has answered.
fn read_udp(line: &str, round: &mut Round) -> Option<Outcome> {
    if line == UDP_ANSWERED {
        *round = Round { answered: true, failed: None };
        return Some(Outcome::Working);
    }
    if line.starts_with(UDP_LOOKUP) {
        return Some(Outcome::Silent("host not found".into()));
    }
    if line == UDP_NEXT_ROUND {
        return std::mem::take(round).failed;
    }
    let failed = line.strip_prefix(UDP_FAILED)?;
    let outcome = if let Some(said) = failed.strip_prefix(UDP_REFUSAL) {
        Outcome::Rejected(tidy(said))
    } else if failed.starts_with(UDP_TIMEOUT) {
        Outcome::Silent("no reply".into())
    } else if failed.starts_with(UDP_UNSENT) {
        Outcome::Silent("could not be reached".into())
    } else {
        Outcome::Silent("the reply was not from a tracker".into())
    };
    // A refusal says more than the other address not answering.
    let keep = !round.answered
        && (round.failed.is_none() || matches!(outcome, Outcome::Rejected(_)));
    if keep {
        round.failed = Some(outcome);
    }
    None
}

/// A tracker's message on one line and no longer than is worth showing.
fn tidy(said: &str) -> String {
    let line = said.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(MESSAGE_LIMIT) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use librqbit::{AddTorrent, AddTorrentOptions, Session, SessionOptions};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gh-announce-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A torrent of one small file that announces to `trackers`. Its name
    /// gives each test an info hash of its own.
    fn torrent(name: &str, trackers: &[&str], private: bool) -> Vec<u8> {
        let tiers: String = trackers.iter().map(|t| format!("l{}:{t}e", t.len())).collect();
        let first = trackers.first().map(|t| format!("8:announce{}:{t}", t.len()));
        let flag = if private { "7:privatei1e" } else { "" };
        format!(
            "d{}13:announce-listl{tiers}e4:infod6:lengthi1e4:name{}:{name}\
             12:piece lengthi16384e6:pieces20:AAAAAAAAAAAAAAAAAAAA{flag}ee",
            first.unwrap_or_default(),
            name.len()
        )
        .into_bytes()
    }

    /// A running torrent in an engine that reaches nothing but `trackers`.
    async fn running(name: &str, trackers: &[&str], private: bool) -> (Arc<Session>, String) {
        listen();
        let options = SessionOptions {
            dht: None,
            persistence: None,
            listen: None,
            disable_local_service_discovery: true,
            ..Default::default()
        };
        let session = Session::new_with_opts(scratch(name), options).await.unwrap();
        let added = session
            .add_torrent(
                AddTorrent::from_bytes(torrent(name, trackers, private)),
                Some(AddTorrentOptions::default()),
            )
            .await
            .unwrap();
        let hash = added.into_handle().unwrap().info_hash().as_string();
        (session, hash)
    }

    /// Waits for the engine to have announced to a tracker and says how it went.
    async fn outcome(info_hash: &str, tracker: &str, patience: Duration) -> Outcome {
        let give_up = tokio::time::Instant::now() + patience;
        loop {
            if let Some((outcome, _)) = known(info_hash).remove(tracker).and_then(|k| k.announce) {
                return outcome;
            }
            assert!(tokio::time::Instant::now() < give_up, "no announce to {tracker} was heard");
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }

    /// An HTTP tracker on this machine that answers every announce with `body`.
    async fn http_tracker(body: &'static str) -> String {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}/announce", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let _ = socket.read(&mut [0u8; 2048]).await;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
            }
        });
        url
    }

    /// A UDP tracker on this machine. It accepts every connection and answers
    /// each announce with what `reply` makes of its transaction id.
    async fn udp_tracker(reply: impl Fn(&[u8]) -> Option<Vec<u8>> + Send + 'static) -> String {
        let socket = tokio::net::UdpSocket::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("udp://{}/announce", socket.local_addr().unwrap());
        tokio::spawn(async move {
            let mut packet = [0u8; 256];
            while let Ok((length, from)) = socket.recv_from(&mut packet).await {
                if length < 16 {
                    continue;
                }
                let (action, transaction) = (&packet[8..12], &packet[12..16]);
                let answer = if action == [0, 0, 0, 0] {
                    let mut accepted = vec![0, 0, 0, 0];
                    accepted.extend_from_slice(transaction);
                    accepted.extend_from_slice(&7u64.to_be_bytes());
                    Some(accepted)
                } else {
                    reply(transaction)
                };
                if let Some(answer) = answer {
                    let _ = socket.send_to(&answer, from).await;
                }
            }
        });
        url
    }

    const SOON: Duration = Duration::from_secs(20);

    fn told(outcome: Outcome) -> Known {
        Known { announce: Some((outcome, 100)), scrape: None }
    }

    fn silent(why: &str) -> Known {
        told(Outcome::Silent(why.into()))
    }

    fn rejected(said: &str) -> Known {
        told(Outcome::Rejected(said.into()))
    }

    fn trackers(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| format!("http://{name}.example/announce")).collect()
    }

    fn knowing(entries: &[(&str, Known)]) -> HashMap<String, Known> {
        entries
            .iter()
            .map(|(name, known)| (format!("http://{name}.example/announce"), known.clone()))
            .collect()
    }

    #[test]
    fn the_not_registered_family_is_told_from_other_refusals() {
        for said in [
            "Unregistered torrent",
            "unregistered torrent",
            "Torrent not registered with this tracker.",
            "Torrent not found",
            "torrent is not found",
            "Unknown torrent",
            "info hash not found",
            "InfoHash not found.",
            "info_hash not found",
            "Torrent does not exist",
            "Torrent not exists",
            "This torrent has been deleted.",
            "Requested download is not authorized for use with this tracker.",
        ] {
            assert!(is_unregistered(said), "{said}");
        }
        for said in [
            "Invalid passkey",
            "Your client is banned",
            "Rate limit exceeded",
            "You are already seeding this from 3 locations",
            "",
        ] {
            assert!(!is_unregistered(said), "{said}");
        }
    }

    #[test]
    fn one_working_tracker_among_dead_ones_is_no_problem() {
        let all = trackers(&["a", "b", "c"]);
        let known = knowing(&[
            ("a", silent("no reply")),
            ("b", told(Outcome::Working)),
            ("c", silent("host not found")),
        ]);
        assert_eq!(problem(&all, Some(&known)), None);
    }

    #[test]
    fn every_tracker_dead_is_a_problem() {
        let all = trackers(&["a", "b"]);
        let known = knowing(&[("a", silent("no reply")), ("b", silent("host not found"))]);
        let found = problem(&all, Some(&known)).unwrap();
        assert_eq!(found.kind, ProblemKind::Unreachable);
        assert_eq!(found.message, "none of its 2 trackers answered");
        assert_eq!(found.tracker, None);

        let found = problem(&all[..1], Some(&known)).unwrap();
        assert_eq!(found.message, "no reply");
        assert_eq!(found.tracker.as_deref(), Some("a.example"));
    }

    #[test]
    fn a_tracker_yet_to_answer_is_no_problem() {
        let all = trackers(&["a", "b"]);
        let known = knowing(&[("a", silent("no reply"))]);
        assert_eq!(problem(&all, Some(&known)), None);
        assert_eq!(problem(&all, None), None);
        assert_eq!(problem(&[], Some(&known)), None);
    }

    #[test]
    fn a_refusal_is_reported_when_nothing_else_works() {
        let all = trackers(&["a", "b", "c"]);
        let known = knowing(&[
            ("a", told(Outcome::Silent("no answer".into()))),
            ("b", rejected("Invalid passkey")),
            ("c", rejected("Unregistered torrent")),
        ]);
        let found = problem(&all, Some(&known)).unwrap();
        assert_eq!(found.kind, ProblemKind::Unregistered);
        assert_eq!(found.message, "Unregistered torrent");
        assert_eq!(found.tracker.as_deref(), Some("c.example"));

        let found = problem(&all[..2], Some(&known)).unwrap();
        assert_eq!(found.kind, ProblemKind::Rejected);
        assert_eq!(found.message, "Invalid passkey");
    }

    #[test]
    fn a_refusal_beside_a_working_tracker_is_not_a_problem() {
        let all = trackers(&["a", "b", "c"]);
        let known = knowing(&[("a", told(Outcome::Working)), ("b", rejected("Unregistered torrent"))]);
        assert_eq!(problem(&all[..2], Some(&known)), None);
        assert_eq!(problem(&all, Some(&known)), None);
    }

    /// A private torrent is judged on the one tracker the engine uses.
    #[test]
    fn trackers_that_are_not_announced_to_do_not_count() {
        let known = knowing(&[("a", told(Outcome::Working)), ("b", rejected("Unregistered torrent"))]);
        assert_eq!(problem(&trackers(&["a"]), Some(&known)), None);
        assert!(problem(&trackers(&["b"]), Some(&known)).is_some());
    }

    #[test]
    fn each_tracker_is_listed_with_what_is_known_of_it() {
        let mut all = trackers(&["a", "b", "c", "d"]);
        all.push("wss://e.example/announce".into());
        let mut known = knowing(&[
            ("a", told(Outcome::Working)),
            ("b", rejected("Torrent not found")),
            ("c", silent("no reply")),
        ]);
        known.get_mut(&all[0]).unwrap().scrape = Some(Scrape { counts: Some((12, 3)), at: 90 });
        known.get_mut(&all[2]).unwrap().scrape = Some(Scrape { counts: None, at: 91 });

        let listed = statuses(&all, &all[..4], false, &known, false);
        let said: Vec<&str> = listed.iter().map(|s| s.status).collect();
        assert_eq!(said, ["working", "rejected", "silent", "waiting", "unused"]);
        assert_eq!((listed[0].seeders, listed[0].leechers), (Some(12), Some(3)));
        assert_eq!((listed[0].at, listed[0].counted_at), (Some(100), Some(90)));
        assert!(listed[1].unregistered);
        assert_eq!(listed[1].message.as_deref(), Some("Torrent not found"));
        assert_eq!(listed[2].message.as_deref(), Some("no reply"));
        assert_eq!((listed[2].seeders, listed[2].counted_at), (None, Some(91)));
        assert_eq!(listed[3].at, None);
        assert!(listed[4].message.as_deref().unwrap().contains("HTTP and UDP"));

        let private = statuses(&all[..2], &all[..1], true, &known, false);
        assert_eq!(private[1].status, "unused");
        assert!(private[1].message.as_deref().unwrap().contains("one of its trackers"));
        // Stopped, nothing says which of them the engine would use.
        let stopped = statuses(&all[..2], &[], true, &known, false);
        assert_eq!((stopped[0].status, stopped[1].status), ("working", "rejected"));
    }

    #[test]
    fn udp_trackers_are_left_out_while_nothing_but_the_proxy_is_used() {
        let all: Vec<String> = ["udp://a.example:6969/announce", "http://b.example/announce"]
            .iter()
            .map(|tracker| tracker.to_string())
            .collect();
        let known: HashMap<String, Known> =
            [(all[0].clone(), silent("no reply")), (all[1].clone(), told(Outcome::Working))].into();

        let listed = statuses(&all, &all, false, &known, true);
        assert_eq!((listed[0].status, listed[1].status), ("unused", "working"));
        assert_eq!(listed[0].message.as_deref(), Some(UDP_OFF));
        // With UDP in use the same tracker is one that did not answer.
        assert_eq!(statuses(&all, &all, false, &known, false)[0].status, "silent");
        assert!(is_udp("UDP://a.example:1/announce") && !is_udp("http://udp.example/announce"));
    }

    #[test]
    fn a_torrent_with_only_udp_trackers_has_none_it_can_use() {
        let (udp, http) = ("udp://a.example:6969/announce", "http://b.example/announce");
        let going = |tracker: &str| Loop {
            handles: 1,
            info_hash: "aa".into(),
            tracker: tracker.into(),
            udp: is_udp(tracker),
            round: Round::default(),
        };
        let mut heard = Heard::default();
        heard.started(1, going(udp));
        assert_eq!(heard.problem("aa", false), None);
        heard.of("aa", udp).announce = Some((Outcome::Silent("no reply".into()), 100));
        assert_eq!(heard.problem("aa", false).unwrap().kind, ProblemKind::Unreachable);

        let unused = heard.problem("aa", true).unwrap();
        assert_eq!((unused.kind, unused.tracker.as_deref()), (ProblemKind::Unused, None));
        assert!(unused.message.contains("UDP trackers"));

        // One HTTP tracker is judged as the only tracker it has.
        heard.started(2, going(http));
        assert_eq!(heard.problem("aa", true), None);
        heard.of("aa", http).announce = Some((Outcome::Working, 101));
        assert_eq!(heard.problem("aa", true), None);
        heard.of("aa", http).announce = Some((Outcome::Silent("no reply".into()), 102));
        let unreachable = heard.problem("aa", true).unwrap();
        assert_eq!(unreachable.kind, ProblemKind::Unreachable);
        assert_eq!(unreachable.tracker.as_deref(), Some("b.example"));

        // Stopped, it announces to nothing and has no problem.
        heard.ended(1);
        heard.ended(2);
        assert_eq!(heard.problem("aa", true), None);
        assert_eq!(serde_json::to_value(ProblemKind::Unused).unwrap(), "unused");
    }

    /// The interface sees the fields `TrackerStatus` and `TrackerProblem` in
    /// `src/lib/types.ts` name.
    #[test]
    fn statuses_and_problems_reach_the_interface_in_the_agreed_shape() {
        let all = trackers(&["a"]);
        let known = knowing(&[("a", rejected("Unregistered torrent"))]);
        assert_eq!(
            serde_json::to_value(statuses(&all, &all, false, &known, false)).unwrap(),
            serde_json::json!([{
                "url": "http://a.example/announce",
                "status": "rejected",
                "message": "Unregistered torrent",
                "unregistered": true,
                "at": 100,
                "seeders": null,
                "leechers": null,
                "counted_at": null
            }])
        );
        assert_eq!(
            serde_json::to_value(problem(&all, Some(&known))).unwrap(),
            serde_json::json!({
                "kind": "unregistered",
                "message": "Unregistered torrent",
                "tracker": "a.example"
            })
        );
    }

    #[test]
    fn http_lines_are_read_by_their_wording() {
        assert_eq!(read_http("sleeping for 1800s after calling tracker"), Some(Outcome::Working));
        assert_eq!(
            read_http("error calling tracker: tracker returned failure. Failure reason: Unregistered\n torrent"),
            Some(Outcome::Rejected("Unregistered torrent".into()))
        );
        assert_eq!(
            read_http("error calling tracker: tracker responded with 404"),
            Some(Outcome::Silent("replied with HTTP 404".into()))
        );
        let refused = "error calling tracker: error sending request for url \
            (http://t.example/secretkey/announce?info_hash=x): client error (Connect): \
            tcp connect error: Connection refused (os error 111)";
        assert_eq!(read_http(refused), Some(Outcome::Silent("refused the connection".into())));
        let slow = "error calling tracker: error sending request for url (http://t.example/a): \
            operation timed out";
        assert_eq!(read_http(slow), Some(Outcome::Silent("no reply".into())));
        assert_eq!(
            read_http("error calling tracker: expected a dictionary"),
            Some(Outcome::Silent("the reply was not from a tracker".into()))
        );
        assert_eq!(read_http("starting monitor"), None);
        assert_eq!(read_http("sleeping"), None);
    }

    /// The engine asks a tracker with two addresses at both at once, and it
    /// has answered when either does, in whichever order they come back.
    #[test]
    fn a_udp_tracker_has_answered_when_one_of_its_addresses_does() {
        let timeout = "error reading announce response: timeout connecting: deadline has elapsed";
        let unsent = "error reading announce response: error sending to [::1]:9: unreachable";
        let refusal = "error reading announce response: remote errored: Torrent not found";

        let mut round = Round::default();
        assert_eq!(read_udp(unsent, &mut round), None);
        assert_eq!(read_udp(UDP_ANSWERED, &mut round), Some(Outcome::Working));
        assert_eq!(read_udp(UDP_NEXT_ROUND, &mut round), None);

        assert_eq!(read_udp(UDP_ANSWERED, &mut round), Some(Outcome::Working));
        assert_eq!(read_udp(timeout, &mut round), None);
        assert_eq!(read_udp(UDP_NEXT_ROUND, &mut round), None);

        assert_eq!(read_udp(unsent, &mut round), None);
        assert_eq!(read_udp(timeout, &mut round), None);
        let gave_up = read_udp(UDP_NEXT_ROUND, &mut round);
        assert_eq!(gave_up, Some(Outcome::Silent("could not be reached".into())));

        assert_eq!(read_udp(timeout, &mut round), None);
        assert_eq!(read_udp(refusal, &mut round), None);
        let refused = read_udp(UDP_NEXT_ROUND, &mut round);
        assert_eq!(refused, Some(Outcome::Rejected("Torrent not found".into())));

        let lookup = "error resolving tracker: error looking up hostname t.example: no such host";
        assert_eq!(read_udp(lookup, &mut round), Some(Outcome::Silent("host not found".into())));
        assert_eq!(read_udp("resolved", &mut round), None);
    }

    #[test]
    fn a_long_message_is_cut_short() {
        let long = "x".repeat(MESSAGE_LIMIT + 50);
        let kept = tidy(&long);
        assert_eq!(kept.chars().count(), MESSAGE_LIMIT + 1);
        assert!(kept.ends_with('…'));
        assert_eq!(tidy("  two\r\n lines "), "two lines");
    }

    #[test]
    fn what_is_known_follows_the_trackers_a_torrent_has() {
        let hash = "00000000000000000000000000000000000000aa";
        for tracker in ["http://a.example/announce", "http://b.example/announce"] {
            HEARD.lock().of(hash, tracker).announce = Some((Outcome::Working, now()));
        }
        note_scrape(hash, "http://a.example/announce", Some((4, 1)));

        keep_only(hash, &["http://a.example/announce".to_string()]);
        let left = known(hash);
        assert_eq!(left.len(), 1);
        assert_eq!(left["http://a.example/announce"].scrape.unwrap().counts, Some((4, 1)));

        forget(hash);
        assert!(known(hash).is_empty());
    }

    /// These three read the engine's own log lines. If one fails after the
    /// engine is upgraded, its wording has changed and the constants at the
    /// top of this file must follow.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_refusal_is_heard_in_the_trackers_own_words() {
        let tracker = http_tracker("d14:failure reason20:unregistered torrente").await;
        let (_session, hash) = running("refused", &[&tracker], false).await;

        let heard = outcome(&hash, &tracker, SOON).await;

        assert_eq!(heard, Outcome::Rejected("unregistered torrent".into()));
        let problem = problem(&[tracker], Some(&known(&hash))).unwrap();
        assert_eq!(problem.kind, ProblemKind::Unregistered);
        assert_eq!(problem.message, "unregistered torrent");
        assert_eq!(problem.tracker.as_deref(), Some("127.0.0.1"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_answer_with_peers_is_heard_as_working() {
        let tracker = http_tracker("d8:intervali1800e5:peers0:e").await;
        let (_session, hash) = running("answered", &[&tracker], false).await;

        assert_eq!(outcome(&hash, &tracker, SOON).await, Outcome::Working);
        assert_eq!(problem(&[tracker], Some(&known(&hash))), None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_tracker_that_is_not_there_is_heard_as_silent() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let gone = format!("http://{}/announce", listener.local_addr().unwrap());
        drop(listener);
        let (_session, hash) = running("gone", &[&gone], false).await;

        // Windows keeps trying a closed port for a while before it says so.
        let heard = outcome(&hash, &gone, SOON).await;

        assert_eq!(heard, Outcome::Silent("refused the connection".into()));
        let problem = problem(&[gone], Some(&known(&hash))).unwrap();
        assert_eq!(problem.kind, ProblemKind::Unreachable);
        assert_eq!(problem.message, "refused the connection");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_page_that_is_not_a_tracker_is_heard_as_silent() {
        let tracker = http_tracker("<html>For sale</html>").await;
        let (_session, hash) = running("page", &[&tracker], false).await;

        let heard = outcome(&hash, &tracker, SOON).await;

        assert_eq!(heard, Outcome::Silent("the reply was not from a tracker".into()));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn udp_trackers_are_heard_too() {
        let working = udp_tracker(|transaction| {
            let mut peers = vec![0, 0, 0, 1];
            peers.extend_from_slice(transaction);
            // The interval, then leechers and seeders.
            peers.extend_from_slice(&[0, 0, 7, 8, 0, 0, 0, 2, 0, 0, 0, 5]);
            Some(peers)
        })
        .await;
        let refusing = udp_tracker(|transaction| {
            let mut refused = vec![0, 0, 0, 3];
            refused.extend_from_slice(transaction);
            refused.extend_from_slice(b"Torrent not found");
            Some(refused)
        })
        .await;
        let (_session, hash) = running("udp", &[&working, &refusing], false).await;

        assert_eq!(outcome(&hash, &working, SOON).await, Outcome::Working);
        let refused = outcome(&hash, &refusing, SOON).await;
        assert_eq!(refused, Outcome::Rejected("Torrent not found".into()));

        let both = [working, refusing];
        assert_eq!(problem(&both, Some(&known(&hash))), None);
        let problem = problem(&both[1..], Some(&known(&hash))).unwrap();
        assert_eq!(problem.kind, ProblemKind::Unregistered);
    }

    /// The engine announces a private torrent to one tracker, and which one
    /// is its own choice, so it is found by which announce loop is running.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_private_torrent_is_judged_on_the_one_tracker_it_uses() {
        let refusing = http_tracker("d14:failure reason20:unregistered torrente").await;
        let refusing_too = http_tracker("d14:failure reason20:unregistered torrente").await;
        let all = [refusing.as_str(), refusing_too.as_str()];
        let (session, hash) = running("private", &all, true).await;

        let used = loop {
            if let [used] = announcing(&hash).as_slice() {
                break used.clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert!(all.contains(&used.as_str()));
        outcome(&hash, &used, SOON).await;
        let spare = all.iter().find(|t| **t != used).unwrap().to_string();
        assert_eq!(known(&hash).get(&spare), None);

        let mut both = vec![used.clone(), spare.clone()];
        both.sort();
        let listed = statuses(&both, &announcing(&hash), true, &known(&hash), false);
        let said = |url: &str| listed.iter().find(|s| s.url == url).unwrap().status;
        assert_eq!((said(&used), said(&spare)), ("rejected", "unused"));
        assert!(heard().problem(&hash, false).is_some());

        // Stopped, it announces to nothing and so has no problem.
        let handle = session.get(librqbit::api::TorrentIdOrHash::parse(&hash).unwrap()).unwrap();
        session.pause(&handle).await.unwrap();
        for _ in 0..200 {
            if announcing(&hash).is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(announcing(&hash).is_empty());
        assert_eq!(heard().problem(&hash, false), None);
        let listed = statuses(&both, &announcing(&hash), true, &known(&hash), false);
        assert!(listed.iter().all(|s| s.status != "unused"));
    }

    /// The engine waits ten seconds for a UDP tracker before it gives up.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_udp_tracker_that_says_nothing_is_heard_as_silent() {
        let mute = udp_tracker(|_| None).await;
        let (_session, hash) = running("mute", &[&mute], false).await;

        let heard = outcome(&hash, &mute, Duration::from_secs(40)).await;

        assert_eq!(heard, Outcome::Silent("no reply".into()));
    }
}
