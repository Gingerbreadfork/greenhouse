//! Asking a tracker how many seeders and leechers a torrent has. A scrape
//! registers nothing with the tracker, unlike an announce.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use tokio::net::UdpSocket;
use tokio::time::Instant;

use crate::torrentsrc;
use crate::trackercheck::{self, BODY_LIMIT, PARALLEL};

/// Seeders, then leechers.
pub type Counts = (u32, u32);

/// What tells a UDP tracker that this is a scrape. BEP 15.
const SCRAPE: u32 = 2;

/// The name the engine announces under, so a scrape reads as coming from
/// the same client.
fn client() -> String {
    format!("Greenhouse {}", env!("CARGO_PKG_VERSION"))
}

/// Asks each tracker for its counts of one torrent, a few at a time, and
/// answers in the order given. None is a tracker that does not say, which is
/// common and not a fault. UDP goes out over `device` when there is one;
/// `http` is expected to be tied to the same interface already.
pub async fn scrape_all(
    http: reqwest::Client,
    device: Option<String>,
    trackers: Vec<String>,
    info_hash: [u8; 20],
    budget: Duration,
) -> Vec<Option<Counts>> {
    let gate = Arc::new(tokio::sync::Semaphore::new(PARALLEL));
    let mut asking = tokio::task::JoinSet::new();
    for (index, url) in trackers.iter().cloned().enumerate() {
        let (http, device, gate) = (http.clone(), device.clone(), gate.clone());
        asking.spawn(async move {
            let _slot = gate.acquire().await;
            (index, scrape_one(&http, device.as_deref(), &url, &info_hash, budget).await.ok())
        });
    }

    let mut counts = vec![None; trackers.len()];
    let rounds = trackers.len().div_ceil(PARALLEL) as u32;
    let give_up = Instant::now() + budget * (rounds + 1);
    while let Ok(Some(done)) = tokio::time::timeout_at(give_up, asking.join_next()).await {
        if let Ok((index, found)) = done {
            counts[index] = found;
        }
    }
    counts
}

async fn scrape_one(
    http: &reqwest::Client,
    device: Option<&str>,
    url: &str,
    info_hash: &[u8; 20],
    budget: Duration,
) -> Result<Counts, String> {
    let scheme = url.split_once("://").map(|(scheme, _)| scheme.to_ascii_lowercase());
    match scheme.as_deref() {
        Some("udp") => scrape_udp(url, device, info_hash, budget).await,
        Some("http" | "https") => scrape_http(http, url, info_hash, budget).await,
        _ => Err("not a tracker that can be asked".into()),
    }
}

/// The address a tracker answers scrapes at, with the torrent to ask about.
/// By convention it is the announce address with the last part of its path
/// renamed. A tracker whose path does not end in one offers no scrape. BEP 48.
fn scrape_url(announce: &str, info_hash: &[u8; 20]) -> Option<String> {
    let mut url = url::Url::parse(announce).ok()?;
    let path = url.path().to_string();
    let (folder, last) = path.rsplit_once('/')?;
    let rest = last.strip_prefix("announce")?;
    url.set_path(&format!("{folder}/scrape{rest}"));
    url.set_fragment(None);
    let joiner = if url.query().is_some() { '&' } else { '?' };
    Some(format!("{url}{joiner}info_hash={}", trackercheck::escaped(info_hash)))
}

async fn scrape_http(
    http: &reqwest::Client,
    url: &str,
    info_hash: &[u8; 20],
    budget: Duration,
) -> Result<Counts, String> {
    let address = scrape_url(url, info_hash).ok_or("it has no scrape address")?;
    let request = http
        .get(address)
        .header(reqwest::header::USER_AGENT, client())
        .timeout(budget);
    let mut response = request.send().await.map_err(|e| trackercheck::request_reason(&e))?;

    let mut body = Vec::new();
    while body.len() < BODY_LIMIT {
        match response.chunk().await.map_err(|e| trackercheck::request_reason(&e))? {
            Some(chunk) => body.extend_from_slice(&chunk),
            None => break,
        }
    }
    read_http_reply(&body, info_hash).ok_or_else(|| "it gave no counts".into())
}

/// The counts for one torrent out of a bencoded scrape reply.
fn read_http_reply(body: &[u8], info_hash: &[u8; 20]) -> Option<Counts> {
    let value = |entries: &[(&[u8], &[u8])], key: &[u8]| -> Option<Vec<u8>> {
        entries.iter().find(|(name, _)| *name == key).map(|(_, value)| value.to_vec())
    };
    let reply = torrentsrc::top_level_entries(body.trim_ascii())?;
    let files = value(&reply, b"files")?;
    let files = torrentsrc::top_level_entries(&files)?;
    // Some trackers answer for the one torrent under a key of their own.
    let stats = value(&files, info_hash).or_else(|| match files.as_slice() {
        [(_, only)] => Some(only.to_vec()),
        _ => None,
    })?;
    let stats = torrentsrc::top_level_entries(&stats)?;
    let count = |key: &[u8]| -> Option<u32> {
        let number = value(&stats, key)?;
        let digits = number.strip_prefix(b"i")?.strip_suffix(b"e")?;
        let count: u64 = std::str::from_utf8(digits).ok()?.parse().ok()?;
        Some(count.min(u64::from(u32::MAX)) as u32)
    };
    Some((count(b"complete")?, count(b"incomplete")?))
}

async fn scrape_udp(
    url: &str,
    device: Option<&str>,
    info_hash: &[u8; 20],
    budget: Duration,
) -> Result<Counts, String> {
    let deadline = Instant::now() + budget;
    let parsed = url::Url::parse(url).map_err(|_| "not a valid address")?;
    let host = parsed.host_str().filter(|h| !h.is_empty()).ok_or("no host in the address")?;
    let port = parsed.port().ok_or("no port in the address")?;

    let peer = trackercheck::resolve(host, port, deadline).await?;
    let local: SocketAddr = match peer {
        SocketAddr::V4(_) => (Ipv4Addr::UNSPECIFIED, 0).into(),
        SocketAddr::V6(_) => (Ipv6Addr::UNSPECIFIED, 0).into(),
    };
    let socket = UdpSocket::bind(local).await.map_err(|_| "could not open a socket")?;
    trackercheck::bind_to(&socket, device)?;
    socket.connect(peer).await.map_err(|_| "no route to it")?;

    let accepted = exchange(&socket, deadline, budget, |transaction| {
        trackercheck::connect_request(transaction).to_vec()
    })
    .await?;
    let connection = read_connection(&accepted).ok_or("it did not accept the connection")?;
    let counted = exchange(&socket, deadline, budget, |transaction| {
        scrape_request(connection, transaction, info_hash).to_vec()
    })
    .await?;
    read_udp_reply(&counted).ok_or_else(|| "it gave no counts".into())
}

/// Sends what `packet` makes of a new transaction id, a second time if the
/// first goes unanswered, and returns the reply to either.
async fn exchange(
    socket: &UdpSocket,
    deadline: Instant,
    budget: Duration,
    packet: impl Fn(u32) -> Vec<u8>,
) -> Result<Vec<u8>, String> {
    let mut asked: Vec<u32> = Vec::with_capacity(2);
    let mut reply = [0u8; 512];
    for patience in [budget * 3 / 8, budget] {
        let transaction = trackercheck::transaction_id();
        socket
            .send(&packet(transaction))
            .await
            .map_err(|e| trackercheck::socket_reason(&e))?;
        asked.push(transaction);
        let until = (Instant::now() + patience).min(deadline);
        loop {
            let Ok(read) = tokio::time::timeout_at(until, socket.recv(&mut reply)).await else {
                break;
            };
            let length = read.map_err(|e| trackercheck::socket_reason(&e))?;
            let transaction = reply.get(4..8).filter(|_| length >= 8);
            let ours = transaction
                .and_then(|id| id.try_into().ok())
                .is_some_and(|id| asked.contains(&u32::from_be_bytes(id)));
            if ours {
                return Ok(reply[..length].to_vec());
            }
        }
    }
    Err("no reply".into())
}

/// The connection id a tracker handed out when it accepted the connection.
fn read_connection(reply: &[u8]) -> Option<u64> {
    let action = u32::from_be_bytes(reply.get(..4)?.try_into().ok()?);
    let connection = u64::from_be_bytes(reply.get(8..16)?.try_into().ok()?);
    (action == 0).then_some(connection)
}

fn scrape_request(connection: u64, transaction: u32, info_hash: &[u8; 20]) -> [u8; 36] {
    let mut packet = [0u8; 36];
    packet[..8].copy_from_slice(&connection.to_be_bytes());
    packet[8..12].copy_from_slice(&SCRAPE.to_be_bytes());
    packet[12..16].copy_from_slice(&transaction.to_be_bytes());
    packet[16..].copy_from_slice(info_hash);
    packet
}

/// The counts out of a UDP scrape reply. Its middle figure is how many times
/// the torrent was completed, which is not shown.
fn read_udp_reply(reply: &[u8]) -> Option<Counts> {
    let number = |at: usize| -> Option<u32> {
        Some(u32::from_be_bytes(reply.get(at..at + 4)?.try_into().ok()?))
    };
    if number(0)? != SCRAPE {
        return None;
    }
    Some((number(8)?, number(16)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const QUICK: Duration = Duration::from_millis(400);
    const HASH: [u8; 20] = [
        0x8c, 0x4a, 0xdb, 0xf9, 0xeb, 0xe6, 0x6f, 0x1d, 0x80, 0x4f, 0xb6, 0xa4, 0xfb, 0x9b, 0x74,
        0x96, 0x6c, 0x3a, 0xb6, 0x09,
    ];
    const ESCAPED: &str = "%8C%4A%DB%F9%EB%E6%6F%1D%80%4F%B6%A4%FB%9B%74%96%6C%3A%B6%09";

    fn client() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().build().unwrap()
    }

    /// An HTTP tracker on this machine that answers every request with `body`
    /// and hands back the request it was sent, headers and all.
    async fn http_tracker(
        path: &str,
        body: Vec<u8>,
    ) -> (String, tokio::sync::mpsc::UnboundedReceiver<String>) {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}{path}", listener.local_addr().unwrap());
        let (seen, received) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut request = [0u8; 2048];
                let length = socket.read(&mut request).await.unwrap_or(0);
                let _ = seen.send(String::from_utf8_lossy(&request[..length]).into_owned());
                let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", body.len());
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(&body).await;
            }
        });
        (url, received)
    }

    /// A scrape reply for `HASH` as a tracker bencodes it.
    fn http_reply(seeders: u32, leechers: u32) -> Vec<u8> {
        let mut reply = b"d5:filesd20:".to_vec();
        reply.extend_from_slice(&HASH);
        reply.extend_from_slice(
            format!("d8:completei{seeders}e10:downloadedi90e10:incompletei{leechers}eeee").as_bytes(),
        );
        reply
    }

    /// A UDP tracker on this machine that accepts connections with the id 7
    /// and answers a scrape with what `reply` makes of its transaction id.
    async fn udp_tracker(
        reply: impl Fn(u32) -> Vec<u8> + Send + 'static,
    ) -> (String, tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>) {
        let socket = UdpSocket::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("udp://{}/announce", socket.local_addr().unwrap());
        let (seen, received) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut packet = [0u8; 64];
            while let Ok((length, from)) = socket.recv_from(&mut packet).await {
                let asked = packet[..length].to_vec();
                let transaction = u32::from_be_bytes(asked[12..16].try_into().unwrap());
                let answer = if asked[8..12] == [0, 0, 0, 0] {
                    let mut accepted = vec![0u8; 16];
                    accepted[4..8].copy_from_slice(&transaction.to_be_bytes());
                    accepted[8..].copy_from_slice(&7u64.to_be_bytes());
                    accepted
                } else {
                    reply(transaction)
                };
                let _ = seen.send(asked);
                let _ = socket.send_to(&answer, from).await;
            }
        });
        (url, received)
    }

    fn udp_reply(transaction: u32, seeders: u32, completed: u32, leechers: u32) -> Vec<u8> {
        let mut reply = vec![0, 0, 0, 2];
        for number in [transaction, seeders, completed, leechers] {
            reply.extend_from_slice(&number.to_be_bytes());
        }
        reply
    }

    #[test]
    fn the_scrape_address_is_the_announce_address_renamed() {
        let ask = |announce: &str| scrape_url(announce, &HASH);
        assert_eq!(
            ask("http://tracker.example/announce"),
            Some(format!("http://tracker.example/scrape?info_hash={ESCAPED}"))
        );
        assert_eq!(
            ask("https://tracker.example:443/a1b2c3/announce"),
            Some(format!("https://tracker.example/a1b2c3/scrape?info_hash={ESCAPED}"))
        );
        assert_eq!(
            ask("http://tracker.example/announce.php?passkey=a1b2c3#x"),
            Some(format!("http://tracker.example/scrape.php?passkey=a1b2c3&info_hash={ESCAPED}"))
        );

        // No scrape by convention, and a host that only looks the part.
        assert_eq!(ask("http://tracker.example/a1b2c3/track"), None);
        assert_eq!(ask("http://tracker.example/"), None);
        assert_eq!(ask("http://announce.example"), None);
        assert_eq!(ask("not an address"), None);
    }

    #[test]
    fn counts_are_read_from_a_bencoded_reply() {
        assert_eq!(read_http_reply(&http_reply(12, 3), &HASH), Some((12, 3)));
        let mut spaced = http_reply(0, 0);
        spaced.push(b'\n');
        assert_eq!(read_http_reply(&spaced, &HASH), Some((0, 0)));

        // Keyed by something other than the hash, as some trackers do.
        let other = b"d5:filesd3:anyd8:completei5e10:incompletei1eeee";
        assert_eq!(read_http_reply(other, &HASH), Some((5, 1)));
        let huge = b"d5:filesd1:xd8:completei99999999999e10:incompletei1eeee";
        assert_eq!(read_http_reply(huge, &HASH), Some((u32::MAX, 1)));

        let two = b"d5:filesd1:ad8:completei5e10:incompletei1ee1:bd8:completei6e10:incompletei2eeee";
        assert_eq!(read_http_reply(two, &HASH), None);
        assert_eq!(read_http_reply(b"d5:filesdee", &HASH), None);
        assert_eq!(read_http_reply(b"d14:failure reason9:not founde", &HASH), None);
        assert_eq!(read_http_reply(b"d5:filesd1:xd8:completei5eeee", &HASH), None);
        assert_eq!(read_http_reply(b"<html>Not found</html>", &HASH), None);
        assert_eq!(read_http_reply(b"", &HASH), None);
    }

    #[test]
    fn a_udp_scrape_is_laid_out_as_trackers_expect() {
        let packet = scrape_request(7, 0x0102_0304, &HASH);
        assert_eq!(packet[..8], [0, 0, 0, 0, 0, 0, 0, 7]);
        assert_eq!(packet[8..12], [0, 0, 0, 2]);
        assert_eq!(packet[12..16], [1, 2, 3, 4]);
        assert_eq!(packet[16..], HASH);

        assert_eq!(read_udp_reply(&udp_reply(9, 40, 900, 6)), Some((40, 6)));
        assert_eq!(read_udp_reply(&udp_reply(9, 40, 900, 6)[..16]), None);
        let mut refused = vec![0, 0, 0, 3, 0, 0, 0, 9];
        refused.extend_from_slice(b"scrape is turned off");
        assert_eq!(read_udp_reply(&refused), None);

        assert_eq!(read_connection(&[0, 0, 0, 0, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 0, 7]), Some(7));
        assert_eq!(read_connection(&refused), None);
        assert_eq!(read_connection(&[0, 0, 0, 0, 0, 0, 0, 9]), None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_http_tracker_is_asked_at_its_scrape_address() {
        let (url, mut seen) = http_tracker("/a1b2c3/announce", http_reply(12, 3)).await;

        let counts = scrape_one(&client(), None, &url, &HASH, QUICK).await;

        assert_eq!(counts, Ok((12, 3)));
        let asked = seen.recv().await.unwrap();
        let line = asked.lines().next().unwrap();
        assert_eq!(line, format!("GET /a1b2c3/scrape?info_hash={ESCAPED} HTTP/1.1"));
        let agent = format!("user-agent: greenhouse {}", env!("CARGO_PKG_VERSION"));
        assert!(asked.to_ascii_lowercase().contains(&agent), "{asked}");
        // Nothing in it could be taken for an announce.
        assert!(!asked.contains("peer_id") && !asked.contains("event="), "{asked}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_http_tracker_without_a_scrape_address_is_not_asked() {
        let (url, mut seen) = http_tracker("/a1b2c3/track", http_reply(12, 3)).await;

        let counts = scrape_one(&client(), None, &url, &HASH, QUICK).await;

        assert_eq!(counts, Err("it has no scrape address".into()));
        assert!(seen.try_recv().is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_http_tracker_that_turns_scrapes_down_gives_no_counts() {
        let refusal = b"d14:failure reason20:scrape is turned offe".to_vec();
        let (url, _seen) = http_tracker("/announce", refusal).await;
        let counts = scrape_one(&client(), None, &url, &HASH, QUICK).await;
        assert_eq!(counts, Err("it gave no counts".into()));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_udp_tracker_is_asked_once_it_accepts_the_connection() {
        let (url, mut seen) = udp_tracker(|id| udp_reply(id, 40, 900, 6)).await;

        let counts = scrape_one(&client(), None, &url, &HASH, QUICK).await;

        assert_eq!(counts, Ok((40, 6)));
        let connect = seen.recv().await.unwrap();
        assert_eq!(connect[..12], trackercheck::connect_request(0)[..12]);
        let scrape = seen.recv().await.unwrap();
        assert_eq!(scrape.len(), 36);
        assert_eq!(scrape[..12], scrape_request(7, 0, &HASH)[..12]);
        assert_eq!(scrape[16..], HASH);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_udp_tracker_that_turns_scrapes_down_gives_no_counts() {
        let (url, _seen) = udp_tracker(|id| {
            let mut refused = vec![0, 0, 0, 3];
            refused.extend_from_slice(&id.to_be_bytes());
            refused.extend_from_slice(b"scrape is turned off");
            refused
        })
        .await;
        let counts = scrape_one(&client(), None, &url, &HASH, QUICK).await;
        assert_eq!(counts, Err("it gave no counts".into()));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn every_tracker_is_answered_for_in_the_order_given() {
        let (http, _asked) = http_tracker("/announce", http_reply(12, 3)).await;
        let (udp, _seen) = udp_tracker(|id| udp_reply(id, 40, 900, 6)).await;
        let (plain, _unasked) = http_tracker("/track", http_reply(1, 1)).await;
        let trackers = vec![plain, udp, "wss://tracker.example/announce".into(), http];

        let counts = scrape_all(client(), None, trackers, HASH, QUICK).await;

        assert_eq!(counts, [None, Some((40, 6)), None, Some((12, 3))]);
    }

    /// A scrape goes out over the bound interface or not at all.
    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread")]
    async fn udp_scrapes_follow_the_bound_interface() {
        let (url, _seen) = udp_tracker(|id| udp_reply(id, 40, 900, 6)).await;

        let through = scrape_one(&client(), Some("lo"), &url, &HASH, QUICK).await;
        assert_eq!(through, Ok((40, 6)));

        let blocked = scrape_one(&client(), Some("gh-not-there0"), &url, &HASH, QUICK).await;
        assert_eq!(blocked, Err("the network interface gh-not-there0 is not available".into()));
    }
}
