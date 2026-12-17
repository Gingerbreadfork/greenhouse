//! Remote control driven as its clients drive it: the real listener, a real
//! engine that is offline, and requests encoded the way each client encodes
//! them.

use std::path::{Path, PathBuf};
use std::time::Duration;

use bytes::Bytes;
use reqwest::header::{self, HeaderMap};
use reqwest::{RequestBuilder, StatusCode};
use serde_json::Value;
use tauri::Manager;

use super::*;
use crate::commands::tests::test_app;
use crate::commands::{self, AppState};
use crate::engine;
use crate::labels::Label;

const USER: &str = "ada";
const PASSWORD: &str = "correct horse";
const QUIET: &str = "udp://127.0.0.1:1/announce";

struct Server {
    app: tauri::App<tauri::test::MockRuntime>,
    port: u16,
    http: reqwest::Client,
    /// The folder everything of this test lives under.
    root: PathBuf,
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|_| panic!("not JSON: {:?}", self.body))
    }

    /// The session cookie a login set, as `SID=…`.
    fn session(&self) -> Option<String> {
        let set = self.headers.get(header::SET_COOKIE)?.to_str().ok()?;
        set.split(';').next().map(str::to_string)
    }
}

/// An app with remote control set up, turned on and listening on a free port.
async fn server(name: &str) -> Server {
    let app = test_app(&format!("remote-{name}"), false).await;
    let root = {
        let state = app.state::<AppState>();
        state.remote.set_password(PASSWORD).unwrap();
        let mut settings = state.settings.write();
        settings.remote =
            RemoteSettings { enabled: true, port: 0, username: USER.into(), ..Default::default() };
        PathBuf::from(&settings.download_dir).parent().unwrap().to_path_buf()
    };
    apply(app.handle()).await;
    let port = {
        let state = app.state::<AppState>();
        let status = state.remote.status(&state.settings.read().remote);
        assert!(status.listening, "{:?}", status.problem);
        status.port.unwrap()
    };
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    Server { app, port, http, root }
}

impl Server {
    fn state(&self) -> tauri::State<'_, AppState> {
        self.app.state::<AppState>()
    }

    fn url(&self, call: &str) -> String {
        format!("http://127.0.0.1:{}/api/v2/{call}", self.port)
    }

    fn downloads(&self) -> PathBuf {
        self.root.join("downloads")
    }

    async fn send(&self, request: RequestBuilder) -> Reply {
        let response = request.send().await.unwrap();
        let (status, headers) = (response.status(), response.headers().clone());
        Reply { status, headers, body: response.text().await.unwrap() }
    }

    async fn get(&self, cookie: &str, call: &str) -> Reply {
        self.send(self.http.get(self.url(call)).header(header::COOKIE, cookie)).await
    }

    /// Posts a form already encoded as `application/x-www-form-urlencoded`.
    async fn post(&self, cookie: &str, call: &str, body: &str) -> Reply {
        let kind = "application/x-www-form-urlencoded";
        self.post_as(cookie, call, kind, body.as_bytes().to_vec()).await
    }

    async fn post_as(&self, cookie: &str, call: &str, kind: &str, body: Vec<u8>) -> Reply {
        self.send(self.posting(cookie, call, kind, body)).await
    }

    fn posting(&self, cookie: &str, call: &str, kind: &str, body: Vec<u8>) -> RequestBuilder {
        self.http
            .post(self.url(call))
            .header(header::COOKIE, cookie)
            .header(header::CONTENT_TYPE, kind)
            .body(body)
    }

    /// The status a request too big to be read was answered with. None when
    /// the connection was closed on it before it had finished sending.
    async fn cut_short(&self, cookie: &str, call: &str, kind: &str, body: Vec<u8>) -> Option<StatusCode> {
        let sent = self.posting(cookie, call, kind, body).send().await;
        sent.ok().map(|response| response.status())
    }

    async fn log_in(&self, username: &str, password: &str) -> Reply {
        let body = format!("username={username}&password={}", password.replace(' ', "%20"));
        self.post("", "auth/login", &body).await
    }

    async fn login(&self) -> String {
        let reply = self.log_in(USER, PASSWORD).await;
        assert_eq!((reply.status, reply.body.as_str()), (StatusCode::OK, "Ok."));
        reply.session().unwrap()
    }

    /// The torrent with this hash as `torrents/info` gives it.
    async fn torrent(&self, cookie: &str, hash: &str) -> Value {
        let list = self.get(cookie, &format!("torrents/info?hashes={hash}")).await.json();
        list.as_array().unwrap().first().cloned().unwrap_or(Value::Null)
    }

    /// Waits until a torrent is in one of these states, and gives it back.
    async fn settled(&self, cookie: &str, hash: &str, states: &[&str]) -> Value {
        let mut last = Value::Null;
        for _ in 0..400 {
            last = self.torrent(cookie, hash).await;
            if states.contains(&last["state"].as_str().unwrap_or_default()) {
                return last;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("it never became one of {states:?}: {last}");
    }

    fn activity(&self) -> Vec<crate::activity::Entry> {
        self.state().activity.lock().list()
    }
}

fn bytes_of(length: usize, seed: usize) -> Vec<u8> {
    (0..length).map(|i| ((i * 7 + seed) % 251) as u8).collect()
}

/// A torrent of the file or folder at `payload`.
async fn torrent_of(payload: &Path, piece: u32, tracker: &str) -> Bytes {
    librqbit::create_torrent(
        payload,
        librqbit::CreateTorrentOptions {
            name: None,
            trackers: vec![tracker.into()],
            piece_length: Some(piece),
        },
        &librqbit::spawn_utils::BlockingSpawner::new(1),
    )
    .await
    .unwrap()
    .as_bytes()
    .unwrap()
}

fn hash_of(torrent: &Bytes) -> String {
    librqbit::torrent_from_bytes(torrent).unwrap().info_hash.as_string()
}

/// A folder called `name` under `parent` with two files in it, and the
/// torrent of it.
async fn show(parent: &Path, name: &str, piece: u32) -> (Bytes, String) {
    let folder = parent.join(name);
    std::fs::create_dir_all(folder.join("Extras")).unwrap();
    std::fs::write(folder.join("episode.mkv"), bytes_of(40_000, 1)).unwrap();
    std::fs::write(folder.join("Extras").join("notes.txt"), bytes_of(9_000, 2)).unwrap();
    let torrent = torrent_of(&folder, piece, QUIET).await;
    let hash = hash_of(&torrent);
    (torrent, hash)
}

/// One part of a multipart form.
enum Part<'a> {
    Text(&'a str, &'a str),
    File { name: &'a str, file_name: &'a str, kind: &'a str, data: &'a [u8] },
}

/// A multipart form as the HTTP libraries of the clients write one.
fn multipart(boundary: &str, parts: &[Part<'_>]) -> (String, Vec<u8>) {
    let mut body = Vec::new();
    for part in parts {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        match part {
            Part::Text(name, value) => {
                let head = format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n");
                body.extend_from_slice(head.as_bytes());
                body.extend_from_slice(value.as_bytes());
            }
            Part::File { name, file_name, kind, data } => {
                let head = format!(
                    "Content-Disposition: form-data; name=\"{name}\"; filename=\"{file_name}\"\r\n\
                     Content-Type: {kind}\r\n\r\n"
                );
                body.extend_from_slice(head.as_bytes());
                body.extend_from_slice(data);
            }
        }
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

/// .NET's `Uri.EscapeDataString`, which Sonarr encodes form values with.
fn escape_data_string(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            byte => format!("%{byte:02X}"),
        })
        .collect()
}

/// Go's `url.Values.Encode`, which autobrr's client encodes forms with: the
/// keys in order, and a space as a plus.
fn go_form(fields: &[(&str, &str)]) -> String {
    let mut fields = fields.to_vec();
    fields.sort();
    let escape = |value: &str| escape_data_string(value).replace("%20", "+");
    let pairs: Vec<String> =
        fields.iter().map(|(key, value)| format!("{}={}", escape(key), escape(value))).collect();
    pairs.join("&")
}

fn whole(of: &Value, key: &str) -> i64 {
    of[key].as_i64().unwrap_or_else(|| panic!("{key} is not a whole number: {}", of[key]))
}

fn string<'a>(of: &'a Value, key: &str) -> &'a str {
    of[key].as_str().unwrap_or_else(|| panic!("{key} is not text: {}", of[key]))
}

// ------------------------------------------------------------ who gets in

#[test]
fn nothing_listens_until_it_is_turned_on() {
    tauri::async_runtime::block_on(async {
        let app = test_app("remote-off", false).await;
        let state = app.state::<AppState>();
        assert!(!state.settings.read().remote.enabled);
        apply(app.handle()).await;
        let status = state.remote.status(&state.settings.read().remote);
        assert_eq!(status, Status::default());
        assert!(state.remote.running.lock().await.is_none());
    });
}

#[test]
fn it_cannot_be_turned_on_without_a_username_and_a_password() {
    tauri::async_runtime::block_on(async {
        let app = test_app("remote-unready", false).await;
        let state = app.state::<AppState>();
        let wanting = |username: &str| {
            let mut next = state.settings.read().clone();
            next.remote =
                RemoteSettings { enabled: true, username: username.into(), ..Default::default() };
            next
        };

        let refused = commands::store_settings(&state, wanting(USER)).unwrap_err();
        assert!(refused.contains("password"), "{refused}");
        state.remote.set_password(PASSWORD).unwrap();
        let refused = commands::store_settings(&state, wanting("")).unwrap_err();
        assert!(refused.contains("username"), "{refused}");
        assert!(!state.settings.read().remote.enabled);

        // Settings edited by hand to say it is on do not make it so.
        *state.remote.password.lock() = None;
        state.settings.write().remote = wanting(USER).remote;
        state.settings.write().remote.port = 0;
        apply(app.handle()).await;
        let status = state.remote.status(&state.settings.read().remote);
        assert!(!status.listening && status.port.is_none());
        assert_eq!(status.problem.as_deref(), Some("It has no password yet."));
    });
}

#[test]
fn it_listens_on_this_machine_alone_unless_other_devices_are_allowed() {
    tauri::async_runtime::block_on(async {
        let server = server("lan").await;
        let state = server.state();
        let status = state.remote.status(&state.settings.read().remote);
        assert!(!status.lan);
        assert_eq!(status.addresses, [format!("http://127.0.0.1:{}", server.port)]);
        // A machine with no network has no other address to try from.
        let Some(address) = network_address() else {
            return;
        };
        let elsewhere = (address, server.port);
        assert!(tokio::net::TcpStream::connect(elsewhere).await.is_err());

        // Allowing other devices moves the listener, and the engine stays.
        let engine = std::sync::Arc::as_ptr(&state.engine.get());
        state.settings.write().remote.allow_lan = true;
        apply(server.app.handle()).await;
        let status = state.remote.status(&state.settings.read().remote);
        assert!(status.listening && status.lan, "{:?}", status.problem);
        let port = status.port.unwrap();
        assert_eq!(status.addresses[1], format!("http://{address}:{port}"));
        assert!(tokio::net::TcpStream::connect((address, port)).await.is_ok());
        assert_eq!(std::sync::Arc::as_ptr(&state.engine.get()), engine);

        // Reached by that address, it answers to that address.
        let url = format!("http://{address}:{port}/api/v2/app/version");
        let reply = server.send(server.http.get(url)).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN);
    });
}

#[test]
fn logging_in_gives_a_session_that_logging_out_ends() {
    tauri::async_runtime::block_on(async {
        let server = server("login").await;
        let reply = server.log_in(USER, PASSWORD).await;
        assert_eq!((reply.status, reply.body.as_str()), (StatusCode::OK, "Ok."));
        let set = reply.headers[header::SET_COOKIE].to_str().unwrap().to_string();
        let (pair, attributes) = set.split_once("; ").unwrap();
        let id = pair.strip_prefix("SID=").unwrap();
        assert_eq!(id.len(), 64);
        assert!(id.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(attributes, "HttpOnly; SameSite=Strict; path=/");

        let version = server.get(pair, "app/version").await;
        assert_eq!((version.status, version.body.as_str()), (StatusCode::OK, "v4.6.7"));
        let api = server.get(pair, "app/webapiVersion").await;
        assert_eq!(api.body, "2.9.3");
        // Two logins are two sessions.
        assert_ne!(server.login().await, pair);

        assert_eq!(server.get(pair, "auth/logout").await.status, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(server.post(pair, "auth/logout", "").await.status, StatusCode::OK);
        assert_eq!(server.get(pair, "app/version").await.status, StatusCode::FORBIDDEN);
        // Logging in is a POST, so a link cannot do it.
        let by_link = format!("auth/login?username={USER}&password=correct%20horse");
        assert_eq!(server.get("", &by_link).await.status, StatusCode::METHOD_NOT_ALLOWED);
    });
}

#[test]
fn nothing_is_answered_without_a_session() {
    tauri::async_runtime::block_on(async {
        let server = server("no-session").await;
        for call in ["app/version", "app/webapiVersion", "torrents/info", "app/preferences", "nope"] {
            for cookie in ["", "SID=", "SID=0000", &format!("SID={}", "ab".repeat(32))] {
                let reply = server.get(cookie, call).await;
                assert_eq!(reply.status, StatusCode::FORBIDDEN, "{call} with {cookie:?}");
                assert_eq!(reply.body, "Forbidden");
            }
        }
        let reply = server.post("", "torrents/delete", "hashes=all&deleteFiles=true").await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN);
        // Being on the same machine opens nothing.
        let own = format!("http://localhost:{}/api/v2/torrents/info", server.port);
        assert_eq!(server.send(server.http.get(own)).await.status, StatusCode::FORBIDDEN);
    });
}

#[test]
fn a_wrong_login_gets_no_session_and_too_many_get_the_address_turned_away() {
    tauri::async_runtime::block_on(async {
        let server = server("lockout").await;
        for (username, password) in [(USER, "correct horsf"), ("adb", PASSWORD), ("", ""), (USER, "")] {
            let reply = server.log_in(username, password).await;
            assert_eq!((reply.status, reply.body.as_str()), (StatusCode::OK, "Fails."));
            assert!(reply.headers.get(header::SET_COOKIE).is_none());
        }
        // The right one starts the count again.
        let cookie = server.login().await;

        for _ in 0..auth::TRIES {
            assert_eq!(server.log_in(USER, "guess guess").await.body, "Fails.");
        }
        let turned_away = server.log_in(USER, PASSWORD).await;
        assert_eq!(turned_away.status, StatusCode::FORBIDDEN);
        assert!(turned_away.body.contains("banned"));
        assert!(turned_away.headers.get(header::SET_COOKIE).is_none());
        // A session opened before goes on working.
        assert_eq!(server.get(&cookie, "app/version").await.status, StatusCode::OK);

        // Setting the password lets everyone try again.
        server.state().remote.set_password(PASSWORD).unwrap();
        server.login().await;
    });
}

#[test]
fn changing_the_password_or_the_username_logs_everyone_out() {
    tauri::async_runtime::block_on(async {
        let server = server("changed").await;
        let cookie = server.login().await;
        server.state().remote.set_password("another horse").unwrap();
        assert_eq!(server.get(&cookie, "app/version").await.status, StatusCode::FORBIDDEN);
        assert_eq!(server.log_in(USER, PASSWORD).await.body, "Fails.");
        let cookie = server.log_in(USER, "another horse").await.session().unwrap();
        assert_eq!(server.get(&cookie, "app/version").await.status, StatusCode::OK);

        server.state().settings.write().remote.username = "grace".into();
        apply(server.app.handle()).await;
        assert_eq!(server.get(&cookie, "app/version").await.status, StatusCode::FORBIDDEN);
        assert_eq!(server.log_in(USER, "another horse").await.body, "Fails.");
        assert_eq!(server.log_in("grace", "another horse").await.body, "Ok.");
    });
}

#[test]
fn a_request_sent_to_another_name_is_refused() {
    tauri::async_runtime::block_on(async {
        let server = server("host").await;
        let cookie = server.login().await;
        let as_host = |host: String| {
            let request = server.http.get(server.url("app/version"));
            server.send(request.header(header::COOKIE, &cookie).header(header::HOST, host))
        };
        let port = server.port;

        for host in [
            "evil.example".to_string(),
            format!("evil.example:{port}"),
            format!("127.0.0.1.evil.example:{port}"),
            format!("127.0.0.1:{}", port.wrapping_add(1)),
            "127.0.0.1".to_string(),
            format!("192.168.1.20:{port}"),
        ] {
            let reply = as_host(host.clone()).await;
            assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{host}");
        }
        // A login sent to another name is not even looked at.
        let login = server.http.post(server.url("auth/login")).header(header::HOST, "evil.example");
        let body = format!("username={USER}&password=correct%20horse");
        let kind = "application/x-www-form-urlencoded";
        let reply = server.send(login.header(header::CONTENT_TYPE, kind).body(body)).await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
        assert!(reply.headers.get(header::SET_COOKIE).is_none());

        for host in [format!("127.0.0.1:{port}"), format!("localhost:{port}")] {
            assert_eq!(as_host(host).await.status, StatusCode::OK);
        }
        // A name the user has listed is answered to.
        server.state().settings.write().remote.hosts = vec!["greenhouse.example.org".into()];
        assert_eq!(as_host("greenhouse.example.org".into()).await.status, StatusCode::OK);
        assert_eq!(as_host("other.example.org".into()).await.status, StatusCode::UNAUTHORIZED);
    });
}

#[test]
fn a_request_from_a_web_page_elsewhere_is_refused_and_no_site_is_given_leave() {
    tauri::async_runtime::block_on(async {
        let server = server("origin").await;
        let cookie = server.login().await;
        let own = format!("http://127.0.0.1:{}", server.port);
        let from = |name: header::HeaderName, value: &str| {
            let request = server
                .http
                .post(server.url("torrents/pause"))
                .header(header::COOKIE, &cookie)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header(name, value)
                .body("hashes=all");
            server.send(request)
        };

        for origin in ["https://evil.example", "http://localhost:1", "null"] {
            let reply = from(header::ORIGIN, origin).await;
            assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{origin}");
        }
        let reply = from(header::REFERER, "https://evil.example/page.html").await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
        assert_eq!(from(header::ORIGIN, &own).await.status, StatusCode::OK);
        assert_eq!(from(header::REFERER, &format!("{own}/")).await.status, StatusCode::OK);

        // A login from elsewhere is not counted against the address either.
        for _ in 0..auth::TRIES + 1 {
            let request = server
                .http
                .post(server.url("auth/login"))
                .header(header::ORIGIN, "https://evil.example")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body("username=ada&password=guess");
            assert_eq!(server.send(request).await.status, StatusCode::UNAUTHORIZED);
        }
        server.login().await;

        // A browser asking leave to send from another site gets none.
        let ask = server
            .http
            .request(reqwest::Method::OPTIONS, server.url("torrents/add"))
            .header(header::ORIGIN, "https://evil.example")
            .header("access-control-request-method", "POST");
        let preflight = server.send(ask).await;
        assert_eq!(preflight.status, StatusCode::UNAUTHORIZED);
        let quiet = server
            .send(server.http.request(reqwest::Method::OPTIONS, server.url("torrents/add")))
            .await;
        assert_eq!(quiet.status, StatusCode::METHOD_NOT_ALLOWED);
        for reply in [preflight, quiet, server.get(&cookie, "torrents/info").await] {
            let leave = reply.headers.keys().any(|name| name.as_str().starts_with("access-control"));
            assert!(!leave);
        }
    });
}

#[test]
fn more_than_is_taken_is_refused() {
    tauri::async_runtime::block_on(async {
        let server = server("limits").await;
        let long = format!("username={USER}&password={}", "x".repeat(16 * 1024));
        assert_eq!(server.post("", "auth/login", &long).await.status, StatusCode::PAYLOAD_TOO_LARGE);
        // Refused for its size, it was not a guess at the password.
        let cookie = server.login().await;

        let form = "application/x-www-form-urlencoded";
        let too_large = |status: Option<StatusCode>| {
            status.is_none_or(|status| status == StatusCode::PAYLOAD_TOO_LARGE)
        };
        let many = format!("hashes={}", "a".repeat(1024 * 1024 + 1)).into_bytes();
        assert!(too_large(server.cut_short(&cookie, "torrents/pause", form, many).await));

        let fields: Vec<String> = (0..80).map(|n| format!("field{n}")).collect();
        let parts: Vec<Part<'_>> = fields.iter().map(|name| Part::Text(name, "x")).collect();
        let (kind, body) = multipart("limits", &parts);
        let reply = server.post_as(&cookie, "torrents/add", &kind, body).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);

        // A torrent file past the size the app itself fetches is not taken.
        let huge = vec![b'x'; commands::TEXT_LIMIT + 1];
        let file =
            Part::File { name: "torrents", file_name: "a.torrent", kind: "application/x-bittorrent", data: &huge };
        let (kind, body) = multipart("limits", &[file]);
        assert!(too_large(server.cut_short(&cookie, "torrents/add", &kind, body).await));
        // One within that size is read whole, and then found not to be a torrent.
        let large = vec![b'x'; 3 * 1024 * 1024];
        let file =
            Part::File { name: "torrents", file_name: "a.torrent", kind: "application/x-bittorrent", data: &large };
        let (kind, body) = multipart("limits", &[file]);
        let reply = server.post_as(&cookie, "torrents/add", &kind, body).await;
        assert_eq!(reply.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        // Nothing of it was added, and the listener is none the worse.
        assert_eq!(server.get(&cookie, "torrents/info").await.json(), serde_json::json!([]));

        // Without a session none of it is read at all.
        let (kind, body) = multipart("limits", &[Part::Text("urls", &"m".repeat(4 * 1024 * 1024))]);
        let unread = server.cut_short("", "torrents/add", &kind, body).await;
        assert!(unread.is_none_or(|status| status == StatusCode::FORBIDDEN));
    });
}

#[test]
fn only_so_many_connections_are_open_at_once() {
    tauri::async_runtime::block_on(async {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let server = server("connections").await;
        let address = ("127.0.0.1", server.port);
        let mut held = Vec::new();
        for _ in 0..guard::MOST_CONNECTIONS {
            held.push(tokio::net::TcpStream::connect(address).await.unwrap());
        }
        // Each of them is answered. One more is closed unheard.
        let ask = format!("GET /api/v2/app/version HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n", server.port);
        let last = held.last_mut().unwrap();
        last.write_all(ask.as_bytes()).await.unwrap();
        let mut answer = [0u8; 12];
        last.read_exact(&mut answer).await.unwrap();
        assert_eq!(&answer, b"HTTP/1.1 403");

        let mut extra = tokio::net::TcpStream::connect(address).await.unwrap();
        let _ = extra.write_all(ask.as_bytes()).await;
        let mut said = Vec::new();
        let read = tokio::time::timeout(Duration::from_secs(5), extra.read_to_end(&mut said)).await;
        assert!(read.is_ok(), "the extra connection was left open");
        assert!(said.is_empty());

        held.clear();
        for _ in 0..100 {
            if server.http.get(server.url("app/version")).send().await.is_ok() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no connection was let in after the others closed");
    });
}

#[test]
fn a_folder_from_a_client_has_to_be_a_full_plain_path() {
    tauri::async_runtime::block_on(async {
        let server = server("paths").await;
        let cookie = server.login().await;
        let magnet = format!("magnet:?xt=urn:btih:{:0>40}&tr={QUIET}", "1");
        let elsewhere = server.root.join("elsewhere");
        let inside = format!("{}/../../etc", elsewhere.display());

        for bad in ["relative/folder", "../up", "./here", "~/home", inside.as_str()] {
            let add = go_form(&[("urls", &magnet), ("savepath", bad)]);
            let reply = server.post(&cookie, "torrents/add", &add).await;
            assert_eq!(reply.status, StatusCode::BAD_REQUEST, "savepath {bad}");
            let category = go_form(&[("category", "films"), ("savePath", bad)]);
            let reply = server.post(&cookie, "torrents/createCategory", &category).await;
            assert_eq!(reply.status, StatusCode::BAD_REQUEST, "savePath {bad}");
            let moved = go_form(&[("hashes", "all"), ("location", bad)]);
            let reply = server.post(&cookie, "torrents/setLocation", &moved).await;
            assert_eq!(reply.status, StatusCode::BAD_REQUEST, "location {bad}");
        }
        let nul = format!("urls={}&savepath=%2Fdata%00%2Ftv", escape_data_string(&magnet));
        assert_eq!(server.post(&cookie, "torrents/add", &nul).await.status, StatusCode::BAD_REQUEST);
        assert_eq!(server.post(&cookie, "torrents/setLocation", "hashes=all").await.status, StatusCode::BAD_REQUEST);
        // Nothing came of any of it.
        assert!(commands::pending_adds(&server.state()).is_empty());
        assert!(server.state().settings.read().labels.is_empty());

        // A full path is used as it is given, written the short way.
        let odd = format!("{}//./tv/", elsewhere.display());
        let add = go_form(&[("urls", &magnet), ("savepath", &odd), ("category", "tv")]);
        assert_eq!(server.post(&cookie, "torrents/add", &add).await.body, "Ok.");
        let listed = server.torrent(&cookie, &format!("{:0>40}", "1")).await;
        assert_eq!(string(&listed, "save_path"), elsewhere.join("tv").to_string_lossy());
    });
}

#[test]
fn deleting_files_takes_only_the_torrents_own() {
    tauri::async_runtime::block_on(async {
        let server = server("delete").await;
        let cookie = server.login().await;
        let downloads = server.downloads();
        let (torrent, hash) = show(&downloads, "Show.S01", 16 * 1024).await;
        let folder = downloads.join("Show.S01");
        std::fs::write(folder.join("mine.nfo"), b"not the torrent's").unwrap();
        std::fs::write(downloads.join("beside.txt"), b"not the torrent's either").unwrap();

        let file = Part::File { name: "torrents", file_name: "x", kind: "application/octet-stream", data: &torrent };
        let (kind, body) = multipart("delete", &[file]);
        assert_eq!(server.post_as(&cookie, "torrents/add", &kind, body).await.body, "Ok.");
        server.settled(&cookie, &hash, &["stalledUP"]).await;

        let gone = format!("hashes={hash}&deleteFiles=true");
        assert_eq!(server.post(&cookie, "torrents/delete", &gone).await.status, StatusCode::OK);
        assert!(server.torrent(&cookie, &hash).await.is_null());
        assert!(!folder.join("episode.mkv").exists());
        assert!(!folder.join("Extras").join("notes.txt").exists());
        assert!(folder.join("mine.nfo").exists());
        assert!(downloads.join("beside.txt").exists());

        let log = server.activity();
        assert_eq!(log[0].kind, "removed");
        assert_eq!(log[0].title, "Show.S01");
        let detail = log[0].detail.as_deref().unwrap();
        assert!(detail.contains("remote control") && detail.contains("files deleted"), "{detail}");
    });
}

#[test]
fn a_taken_port_is_said_and_another_is_moved_to_without_the_engine_noticing() {
    tauri::async_runtime::block_on(async {
        let server = server("port").await;
        let state = server.state();
        let engine = std::sync::Arc::as_ptr(&state.engine.get());
        let taken = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let taken_port = taken.local_addr().unwrap().port();

        state.settings.write().remote.port = taken_port;
        apply(server.app.handle()).await;
        let status = state.remote.status(&state.settings.read().remote);
        assert!(!status.listening);
        let problem = status.problem.unwrap();
        assert_eq!(problem, format!("Port {taken_port} is in use by another program. Choose another port."));
        // The old port is closed, and the app is otherwise as it was.
        assert!(server.http.get(server.url("app/version")).send().await.is_err());
        assert!(commands::rows_with_totals(&state).is_empty());

        drop(taken);
        apply(server.app.handle()).await;
        let status = state.remote.status(&state.settings.read().remote);
        assert!(status.listening && status.problem.is_none());
        assert_eq!(status.port, Some(taken_port));
        assert!(status.since.is_some());
        let url = format!("http://127.0.0.1:{taken_port}/api/v2/app/version");
        assert_eq!(server.send(server.http.get(url)).await.status, StatusCode::FORBIDDEN);

        // Turned off, nothing answers, and what was logged in is gone.
        state.settings.write().remote.enabled = false;
        apply(server.app.handle()).await;
        assert!(!state.remote.status(&state.settings.read().remote).listening);
        let url = format!("http://127.0.0.1:{taken_port}/api/v2/app/version");
        assert!(server.http.get(url).send().await.is_err());
        assert_eq!(std::sync::Arc::as_ptr(&state.engine.get()), engine);
    });
}

#[test]
fn a_call_that_is_not_there_is_not_found() {
    tauri::async_runtime::block_on(async {
        let server = server("unknown").await;
        let cookie = server.login().await;
        for call in ["sync/maindata", "torrents/renameFile", "app/shutdown", "rss/items", ""] {
            assert_eq!(server.get(&cookie, call).await.status, StatusCode::NOT_FOUND, "{call}");
            assert_eq!(server.post(&cookie, call, "").await.status, StatusCode::NOT_FOUND, "{call}");
        }
        let outside = format!("http://127.0.0.1:{}/", server.port);
        let request = server.http.get(outside).header(header::COOKIE, &cookie);
        assert_eq!(server.send(request).await.status, StatusCode::NOT_FOUND);
        // A call that changes something is not made by following a link.
        for call in ["torrents/delete?hashes=all", "torrents/pause?hashes=all", "torrents/add?urls=x"] {
            let reply = server.get(&cookie, call).await;
            assert_eq!(reply.status, StatusCode::METHOD_NOT_ALLOWED, "{call}");
        }
        let properties = server.get(&cookie, &format!("torrents/properties?hash={:0>40}", "9")).await;
        assert_eq!(properties.status, StatusCode::NOT_FOUND);
    });
}

#[test]
fn nothing_secret_reaches_the_activity_log_or_an_answer() {
    tauri::async_runtime::block_on(async {
        let server = server("secrets").await;
        let cookie = server.login().await;
        // Nothing answers there, so the add fails once it is tried.
        let link = "http://127.0.0.1:1/download.php?id=7&passkey=PASSKEY123";
        let add = go_form(&[("urls", link)]);
        assert_eq!(server.post(&cookie, "torrents/add", &add).await.body, "Ok.");
        let mut log = Vec::new();
        for _ in 0..400 {
            log = server.activity();
            if log.iter().any(|entry| entry.kind == "failed") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(log.iter().any(|entry| entry.kind == "failed"), "the add never failed");

        let moved = go_form(&[("hashes", "all"), ("location", "relative")]);
        let refused = server.post(&cookie, "torrents/setLocation", &moved).await;
        let told = serde_json::to_string(&log).unwrap() + &refused.body;
        let id = cookie.strip_prefix("SID=").unwrap();
        for secret in ["PASSKEY123", "passkey", PASSWORD, id] {
            assert!(!told.contains(secret), "{secret} in {told}");
        }
        // The hash on disk is not the password either.
        let kept = std::fs::read_to_string(server.state().paths.remote_password_file()).unwrap();
        assert!(!kept.contains(PASSWORD));
        let settings = serde_json::to_string(&*server.state().settings.read()).unwrap();
        assert!(!settings.contains(PASSWORD) && !settings.contains("pbkdf2"));
    });
}

// --------------------------------------------------------- as Sonarr does

/// How Sonarr reads a state, as its qBittorrent client has it.
fn sonarr_status(state: &str, dht: bool) -> &'static str {
    match state {
        "error" | "stalledDL" | "missingFiles" => "warning",
        "stoppedDL" | "pausedDL" => "paused",
        "queuedDL" | "checkingDL" | "checkingUP" | "checkingResumeData" => "queued",
        "pausedUP" | "stoppedUP" | "uploading" | "stalledUP" | "queuedUP" | "forcedUP" => "completed",
        "metaDL" | "forcedMetaDL" if dht => "queued",
        "metaDL" | "forcedMetaDL" => "warning",
        "forcedDL" | "moving" | "downloading" => "downloading",
        _ => "unknown",
    }
}

/// Sonarr's `HasReachedSeedLimit`, given the seeding time it reads from the
/// torrent's properties.
fn sonarr_reached_seed_limit(torrent: &Value, config: &Value, seeding_time: i64) -> bool {
    let number = |of: &Value, key: &str| of[key].as_f64().unwrap();
    let ratio_limit = number(torrent, "ratio_limit");
    if ratio_limit >= 0.0 {
        if ratio_limit - number(torrent, "ratio") <= 0.001 {
            return true;
        }
    } else if ratio_limit == -2.0
        && config["max_ratio_enabled"].as_bool().unwrap()
        && number(config, "max_ratio") - number(torrent, "ratio") <= 0.001
    {
        return true;
    }
    let time_limit = whole(torrent, "seeding_time_limit");
    let limit = if time_limit >= 0 {
        Some(time_limit * 60)
    } else if time_limit == -2 && config["max_seeding_time_enabled"].as_bool().unwrap() {
        Some(whole(config, "max_seeding_time") * 60)
    } else {
        None
    };
    limit.is_some_and(|limit| seeding_time >= limit)
}

/// Sonarr's test of the connection, a grab by magnet link and one by file,
/// its polling, the import and the removal, each request as it sends it.
#[test]
fn sonarr_connects_adds_polls_imports_and_removes() {
    tauri::async_runtime::block_on(async {
        let agent = "Sonarr/4.0.14.2939 (ubuntu 24.04)";
        let sonarr = reqwest::Client::builder().no_proxy().user_agent(agent).build().unwrap();
        let server = Server { http: sonarr, ..server("sonarr").await };
        let state = server.state();
        state.settings.write().seed_time_limit_minutes = 1;

        // It asks for the API version before it logs in, and reads a refusal
        // as "this is qBittorrent".
        assert_eq!(server.get("", "app/webapiVersion").await.status, StatusCode::FORBIDDEN);
        let body = format!(
            "username={}&password={}",
            escape_data_string(USER),
            escape_data_string(PASSWORD)
        );
        let login = server
            .http
            .post(server.url("auth/login"))
            // It sends the login as HTTP credentials too.
            .basic_auth(USER, Some(PASSWORD))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(body);
        let reply = server.send(login).await;
        assert_eq!(reply.body, "Ok.");
        let cookie = reply.session().unwrap();

        let version: Vec<u32> = server
            .get(&cookie, "app/webapiVersion")
            .await
            .body
            .split('.')
            .map(|part| part.parse().unwrap())
            .collect();
        // New enough for a content path and share limits in the add, and old
        // enough that pausing is still called pausing.
        assert!(version >= vec![2, 9, 2] && version < vec![2, 11, 0]);
        let config = server.get(&cookie, "app/preferences").await.json();
        assert_eq!(string(&config, "save_path"), server.downloads().to_string_lossy());
        assert_eq!(config["max_ratio_enabled"], false);
        assert_eq!(config["max_seeding_time_enabled"], true);
        assert_eq!(whole(&config, "max_seeding_time"), 1);
        assert_eq!(config["max_inactive_seeding_time_enabled"], false);
        // Zero is "pause", so Sonarr does not warn that torrents get removed.
        assert_eq!(whole(&config, "max_ratio_act"), 0);
        assert_eq!(config["queueing_enabled"], false);
        let dht = config["dht"].as_bool().unwrap();

        // The category it is set up with is made when it is not there.
        assert_eq!(server.get(&cookie, "torrents/categories").await.json(), serde_json::json!({}));
        for category in ["tv-sonarr", "tv-imported"] {
            let make = format!("category={}", escape_data_string(category));
            assert_eq!(server.post(&cookie, "torrents/createCategory", &make).await.status, StatusCode::OK);
        }
        let labels = server.get(&cookie, "torrents/categories").await.json();
        assert_eq!(labels["tv-sonarr"]["savePath"], "");
        assert_eq!(server.get(&cookie, "torrents/info?category=tv-sonarr").await.json(), serde_json::json!([]));

        // A magnet link short enough goes as a plain form.
        let magnet_hash = format!("{:0>40}", "5a");
        let magnet = format!(
            "magnet:?xt=urn:btih:{}&dn=Some.Show.S01E01&tr=udp%3A%2F%2F127.0.0.1%3A1%2Fannounce",
            magnet_hash.to_uppercase()
        );
        let add = format!(
            "urls={}&category=tv-sonarr&paused=False&ratioLimit=1.5&seedingTimeLimit=2880",
            escape_data_string(&magnet)
        );
        assert_eq!(server.post(&cookie, "torrents/add", &add).await.body, "Ok.");
        // It waits for the torrent to show before it sets anything more.
        let shown = server.get(&cookie, &format!("torrents/properties?hash={magnet_hash}")).await;
        assert_eq!(shown.status, StatusCode::OK);
        for (call, form) in [
            ("torrents/topPrio", format!("hashes={magnet_hash}")),
            ("torrents/setForceStart", format!("hashes={magnet_hash}&value=true")),
            ("torrents/addTags", format!("hashes={magnet_hash}&tags=anime%2Ckids")),
            ("torrents/setShareLimits", format!("hashes={magnet_hash}&ratioLimit=1.5&seedingTimeLimit=-2")),
        ] {
            assert_eq!(server.post(&cookie, call, &form).await.status, StatusCode::OK, "{call}");
        }
        let waiting = server.torrent(&cookie, &magnet_hash).await;
        assert_eq!(string(&waiting, "state"), "metaDL");
        assert_eq!(string(&waiting, "category"), "tv-sonarr");
        assert_eq!(string(&waiting, "name"), "Some.Show.S01E01");
        assert_eq!(string(&waiting, "tags"), "anime, kids");
        assert_eq!(sonarr_status("metaDL", dht), if dht { "queued" } else { "warning" });
        // The same grab again adds nothing, as qBittorrent says of it.
        assert_eq!(server.post(&cookie, "torrents/add", &add).await.body, "Fails.");

        // A torrent file goes as a multipart form, with the seed limits of
        // the indexer in it.
        let (torrent, hash) = show(&server.downloads(), "Some.Show.S01", 16 * 1024).await;
        let boundary = "-----------------------------8dd4f2a6c2e1b40";
        let (kind, body) = multipart(
            boundary,
            &[
                Part::File {
                    name: "torrents",
                    file_name: "Some.Show.S01.torrent",
                    kind: "application/octet-stream",
                    data: &torrent,
                },
                Part::Text("category", "tv-sonarr"),
                Part::Text("paused", "False"),
                Part::Text("ratioLimit", "1.5"),
                Part::Text("seedingTimeLimit", "2880"),
            ],
        );
        assert_eq!(server.post_as(&cookie, "torrents/add", &kind, body.clone()).await.body, "Ok.");
        assert_eq!(server.post_as(&cookie, "torrents/add", &kind, body).await.body, "Fails.");

        // The queue is polled by category, and both grabs are in it.
        server.settled(&cookie, &hash, &["stalledUP"]).await;
        let queue = server.get(&cookie, "torrents/info?category=tv-sonarr").await.json();
        let queue = queue.as_array().unwrap();
        assert_eq!(queue.len(), 2);
        let item = queue.iter().find(|item| item["hash"] == hash.as_str()).unwrap();
        assert_eq!(string(item, "hash").to_uppercase(), hash.to_uppercase());
        assert_eq!(string(item, "name"), "Some.Show.S01");
        assert_eq!(string(item, "category"), "tv-sonarr");
        assert_eq!(whole(item, "size"), 49_000);
        assert_eq!(item["progress"].as_f64(), Some(1.0));
        assert_eq!(whole(item, "amount_left"), 0);
        assert_eq!(whole(item, "eta"), 8_640_000);
        assert_eq!(item["ratio"].as_f64(), Some(0.0));
        assert_eq!(sonarr_status(string(item, "state"), dht), "completed");
        // Limits it sent with the grab are not held, and are not claimed.
        assert_eq!(item["ratio_limit"].as_f64(), Some(-2.0));
        assert_eq!(whole(item, "seeding_time_limit"), -2);
        assert_eq!(whole(item, "inactive_seeding_time_limit"), -1);
        whole(item, "last_activity");

        // It imports from the content path, which must not be the save path.
        let content = PathBuf::from(string(item, "content_path"));
        assert_eq!(content, server.downloads().join("Some.Show.S01"));
        assert_eq!(string(item, "save_path"), server.downloads().to_string_lossy());
        assert!(content.join("episode.mkv").is_file());
        let files = server.get(&cookie, &format!("torrents/files?hash={hash}")).await.json();
        let names: Vec<&str> = files.as_array().unwrap().iter().map(|file| string(file, "name")).collect();
        assert_eq!(names.len(), 2);
        for name in &names {
            assert!(name.starts_with("Some.Show.S01/"), "{name}");
            assert!(Path::new(string(item, "save_path")).join(name).is_file(), "{name}");
        }

        // Seeding is not done yet, so it may not be removed.
        let properties = server.get(&cookie, &format!("torrents/properties?hash={hash}")).await.json();
        assert_eq!(string(&properties, "save_path"), string(item, "save_path"));
        assert!(!sonarr_reached_seed_limit(item, &config, whole(&properties, "seeding_time")));

        // Greenhouse stops it at its own limit, and Sonarr then sees a
        // torrent that is paused and has seeded as long as it must.
        let rows = commands::rows_with_totals(&state);
        let seeding = rows.iter().find(|row| row.info_hash == hash).unwrap();
        state.seeding.lock().record(seeding, 61_000);
        let mut supervisor = crate::supervisor::Supervisor::default();
        supervisor.enforce_seed_limits(server.app.handle(), &state, &rows).await;
        let item = server.settled(&cookie, &hash, &["pausedUP"]).await;
        let properties = server.get(&cookie, &format!("torrents/properties?hash={hash}")).await.json();
        assert!(whole(&properties, "seeding_time") >= 60);
        assert!(sonarr_reached_seed_limit(&item, &config, whole(&properties, "seeding_time")));

        // Imported, it is moved to the category for that.
        let imported = format!("hashes={hash}&category=tv-imported");
        assert_eq!(server.post(&cookie, "torrents/setCategory", &imported).await.status, StatusCode::OK);
        assert_eq!(string(&server.torrent(&cookie, &hash).await, "category"), "tv-imported");
        let unknown = format!("hashes={hash}&category=no-such");
        assert_eq!(server.post(&cookie, "torrents/setCategory", &unknown).await.status, StatusCode::CONFLICT);

        // Removed with its data, and the magnet without.
        let gone = format!("hashes={hash}&deleteFiles=true");
        assert_eq!(server.post(&cookie, "torrents/delete", &gone).await.status, StatusCode::OK);
        let gone = format!("hashes={magnet_hash}");
        assert_eq!(server.post(&cookie, "torrents/delete", &gone).await.status, StatusCode::OK);
        assert_eq!(server.get(&cookie, "torrents/info").await.json(), serde_json::json!([]));
        assert!(!content.join("episode.mkv").exists());
        assert!(commands::pending_adds(&state).is_empty());

        // What it asked for is in the activity log under its name.
        let log = server.activity();
        let added = log.iter().find(|entry| entry.kind == "added").unwrap();
        assert_eq!(added.title, "Some.Show.S01");
        assert_eq!(added.detail.as_deref(), Some("Added by Sonarr through remote control"));
        assert_eq!(log.iter().filter(|entry| entry.kind == "removed").count(), 2);
    });
}

// -------------------------------------------------------- as autobrr does

/// autobrr's test of the connection, its look at what is downloading, an
/// add by magnet link and one by file, and the wait for a working tracker.
#[test]
fn autobrr_connects_adds_and_waits_for_a_tracker() {
    tauri::async_runtime::block_on(async {
        let go = reqwest::Client::builder().no_proxy().user_agent("Go-http-client/1.1").build().unwrap();
        let server = Server { http: go, ..server("autobrr").await };
        let state = server.state();

        let login = go_form(&[("username", USER), ("password", PASSWORD)]);
        assert_eq!(login, "password=correct+horse&username=ada");
        let reply = server.post("", "auth/login", &login).await;
        assert_eq!((reply.status, reply.body.as_str()), (StatusCode::OK, "Ok."));
        let cookie = reply.session().unwrap();
        assert_eq!(server.get(&cookie, "torrents/info?filter=all").await.json(), serde_json::json!([]));

        // Its rules count what is downloading and how fast.
        assert_eq!(server.get(&cookie, "torrents/info?filter=downloading").await.json(), serde_json::json!([]));
        let transfer = server.get(&cookie, "transfer/info").await.json();
        for key in ["dl_info_speed", "up_info_speed", "dl_info_data", "up_info_data", "dl_rate_limit", "up_rate_limit", "dht_nodes"] {
            whole(&transfer, key);
        }
        string(&transfer, "connection_status");

        // A magnet link, with every option its action can set.
        let magnet_hash = format!("{:0>40}", "ab");
        let magnet = format!("magnet:?xt=urn:btih:{magnet_hash}&dn=A+Release&tr=udp://127.0.0.1:1/announce");
        let films = server.root.join("films");
        let films_text = films.to_string_lossy();
        let add = go_form(&[
            ("urls", &magnet),
            ("paused", "true"),
            ("stopped", "true"),
            ("skip_checking", "true"),
            ("seedMode", "true"),
            ("contentLayout", "Subfolder"),
            ("root_folder", "true"),
            ("savepath", &films_text),
            ("autoTMM", "false"),
            ("category", "films"),
            ("tags", "autobrr,race"),
            ("upLimit", "1048576"),
            ("ratioLimit", "2.00"),
            ("seedingTimeLimit", "600"),
            ("firstLastPiecePrio", "false"),
        ]);
        let reply = server.post(&cookie, "torrents/add", &add).await;
        assert_eq!((reply.status, reply.body.as_str()), (StatusCode::OK, "Ok."));
        // Its client goes by the content type before it reads the answer.
        assert!(reply.headers[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/plain"));
        let waiting = server.torrent(&cookie, &magnet_hash).await;
        assert_eq!(string(&waiting, "save_path"), films_text);
        assert_eq!(string(&waiting, "category"), "films");
        assert_eq!(string(&waiting, "tags"), "autobrr, race");
        // The category it named is a label now, with no folder of its own.
        let label = state.settings.read().labels[0].clone();
        assert_eq!((label.name.as_str(), label.download_dir.as_str()), ("films", ""));

        // A torrent file, in the multipart form Go writes.
        let payload = server.root.join("made").join("A.Release.mkv");
        std::fs::create_dir_all(payload.parent().unwrap()).unwrap();
        std::fs::write(&payload, bytes_of(50_000, 3)).unwrap();
        let torrent = torrent_of(&payload, 16 * 1024, "http://127.0.0.1:1/PASSKEY123/announce").await;
        let hash = hash_of(&torrent);
        let boundary = "3f1c7a9b2d4e6f8091a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d5e6";
        let (kind, body) = multipart(
            boundary,
            &[
                Part::File {
                    name: "torrents",
                    file_name: "QwErTyUiOpAsDfGh",
                    kind: "application/octet-stream",
                    data: &torrent,
                },
                Part::Text("paused", "false"),
                Part::Text("stopped", "false"),
                Part::Text("category", "films"),
                Part::Text("firstLastPiecePrio", "false"),
            ],
        );
        let reply = server.post_as(&cookie, "torrents/add", &kind, body).await;
        assert_eq!(reply.body, "Ok.");
        assert!(reply.headers[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/plain"));

        // With a priority set it looks at the queue, turns it on and asks
        // for the top of it. None of that changes anything here.
        let preferences = server.get(&cookie, "app/preferences").await.json();
        assert_eq!(preferences["queueing_enabled"], false);
        for key in ["max_active_downloads", "max_active_uploads", "max_ratio_act", "listen_port", "dl_limit", "up_limit"] {
            whole(&preferences, key);
        }
        let turn_on = go_form(&[("json", r#"{"queueing_enabled":true}"#)]);
        assert_eq!(server.post(&cookie, "app/setPreferences", &turn_on).await.status, StatusCode::OK);
        for call in ["torrents/topPrio", "torrents/bottomPrio"] {
            let reply = server.post(&cookie, call, &go_form(&[("hashes", &hash)])).await;
            assert_eq!(reply.status, StatusCode::OK, "{call}");
        }
        assert_eq!(state.settings.read().max_active_downloads, 0);

        // It is downloading with nothing arriving, which its rules count.
        let listed = server.settled(&cookie, &hash, &["stalledDL"]).await;
        let downloading = server.get(&cookie, "torrents/info?filter=downloading").await.json();
        assert_eq!(downloading.as_array().unwrap().len(), 2);
        assert_eq!(string(&listed, "category"), "films");
        assert_eq!(string(&listed, "content_path"), server.downloads().join("A.Release.mkv").to_string_lossy());
        for key in ["added_on", "amount_left", "completed", "dlspeed", "eta", "num_leechs", "priority", "seeding_time_limit", "max_seeding_time", "size", "total_size", "trackers_count", "upspeed"] {
            whole(&listed, key);
        }
        for key in ["progress", "ratio", "ratio_limit", "max_ratio", "availability"] {
            assert!(listed[key].is_number(), "{key}");
        }
        assert_eq!(listed["auto_tmm"], false);

        // It asks for the trackers until one works, announcing again each
        // time none does. Nothing answers here, so none ever works.
        let trackers = server.get(&cookie, &format!("torrents/trackers?hash={hash}")).await.json();
        let trackers = trackers.as_array().unwrap();
        assert_eq!(trackers.len(), 4);
        for tracker in trackers {
            whole(tracker, "status");
            for key in ["num_peers", "num_seeds", "num_leeches", "num_downloaded"] {
                whole(tracker, key);
            }
            string(tracker, "msg");
        }
        assert_eq!(string(&trackers[3], "url"), "http://127.0.0.1:1/PASSKEY123/announce");
        // No DHT in an offline engine, so that entry is off.
        assert_eq!((string(&trackers[0], "url"), whole(&trackers[0], "status")), ("** [DHT] **", 0));
        assert!(matches!(whole(&trackers[3], "status"), 3 | 4), "{}", trackers[3]);
        let again = server.post(&cookie, "torrents/reannounce", &go_form(&[("hashes", &hash)])).await;
        assert_eq!(again.status, StatusCode::OK);

        // Given up on, it is removed and its files are left.
        let remove = go_form(&[("hashes", &format!("{hash}|{magnet_hash}")), ("deleteFiles", "false")]);
        assert_eq!(remove, format!("deleteFiles=false&hashes={hash}%7C{magnet_hash}"));
        assert_eq!(server.post(&cookie, "torrents/delete", &remove).await.status, StatusCode::OK);
        assert_eq!(server.get(&cookie, "torrents/info?filter=all").await.json(), serde_json::json!([]));

        let log = server.activity();
        let added = log.iter().find(|entry| entry.kind == "added").unwrap();
        assert_eq!(added.detail.as_deref(), Some("Added by Go-http-client through remote control"));
        assert!(!serde_json::to_string(&log).unwrap().contains("PASSKEY123"));
    });
}

// ----------------------------------------------------- as cross-seed does

/// cross-seed logging in, reading the list, injecting a torrent beside the
/// one whose files it shares, and resuming it once its files are checked.
#[test]
fn cross_seed_logs_in_lists_injects_and_resumes() {
    tauri::async_runtime::block_on(async {
        let node = reqwest::Client::builder().no_proxy().user_agent("CrossSeed/6.13.1").build().unwrap();
        let server = Server { http: node, ..server("cross-seed").await };
        let plain = "application/x-www-form-urlencoded";

        let login = server
            .http
            .post(server.url("auth/login"))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8")
            .body("username=ada&password=correct+horse");
        let reply = server.send(login).await;
        assert!(reply.status.is_success());
        // It sends the whole Set-Cookie line back as its cookie.
        let cookie = reply.headers[header::SET_COOKIE].to_str().unwrap().to_string();
        assert!(cookie.contains("; HttpOnly"));

        // Every call is a POST, the ones that only read included.
        let version = server.post_as(&cookie, "app/version", plain, Vec::new()).await.body;
        let numbers: Vec<u32> = version
            .trim_start_matches('v')
            .split('.')
            .map(|part| part.parse().unwrap())
            .collect();
        assert!(numbers >= vec![4, 3, 1] && numbers[0] < 5, "{version}");
        assert_eq!(server.post(&cookie, "torrents/createTags", "tags=cross-seed").await.status, StatusCode::OK);
        let preferences = server.post_as(&cookie, "app/preferences", plain, Vec::new()).await.json();
        assert!(preferences.get("resume_data_storage_type").is_none());

        // The torrent it will find a match for is in the client, complete.
        let tv = server.root.join("tv");
        let (searchee, searchee_hash) = show(&tv, "Some.Show.S01", 16 * 1024).await;
        commands::store_settings(&server.state(), {
            let mut next = server.state().settings.read().clone();
            let folder = tv.to_string_lossy().into_owned();
            next.labels.push(Label { name: "tv".into(), download_dir: folder, ..Default::default() });
            next
        })
        .unwrap();
        let file = Part::File { name: "torrents", file_name: "a.torrent", kind: "application/x-bittorrent", data: &searchee };
        let (kind, body) = multipart("----formdata-undici-012345678901", &[file, Part::Text("category", "tv")]);
        assert_eq!(server.post_as(&cookie, "torrents/add", &kind, body).await.body, "Ok.");
        server.settled(&cookie, &searchee_hash, &["stalledUP"]).await;

        // It reads the whole list, then the files and trackers of each.
        let all = server
            .post_as(&cookie, "torrents/info", "application/x-www-form-urlencoded;charset=UTF-8", b"includeTrackers=true".to_vec())
            .await
            .json();
        let found = &all.as_array().unwrap()[0];
        assert_eq!(string(found, "hash"), searchee_hash);
        assert_eq!(string(found, "infohash_v1"), searchee_hash);
        assert_eq!(string(found, "infohash_v2"), "");
        assert_eq!(string(found, "name"), "Some.Show.S01");
        assert_eq!(string(found, "category"), "tv");
        assert_eq!(string(found, "tags"), "");
        assert_eq!(string(found, "tracker"), "");
        assert_eq!(string(found, "save_path"), tv.to_string_lossy());
        assert_eq!(whole(found, "total_size"), 49_000);
        assert_eq!(found["auto_tmm"], false);
        let files = server.post(&cookie, "torrents/files", &format!("hash={searchee_hash}")).await.json();
        let files: Vec<(&str, i64)> = files
            .as_array()
            .unwrap()
            .iter()
            .map(|file| (string(file, "name"), whole(file, "size")))
            .collect();
        assert!(files.contains(&("Some.Show.S01/episode.mkv", 40_000)), "{files:?}");
        assert!(files.contains(&("Some.Show.S01/Extras/notes.txt", 9_000)), "{files:?}");
        let trackers = server.post(&cookie, "torrents/trackers", &format!("hash={searchee_hash}")).await.json();
        let urls: Vec<&str> = trackers.as_array().unwrap().iter().map(|t| string(t, "url")).collect();
        assert!(urls.contains(&QUIET), "{urls:?}");

        // The match is the same files under another tracker. It is not in
        // the client yet, and the searchee says where the files are.
        let matched = torrent_of(&tv.join("Some.Show.S01"), 32 * 1024, "http://127.0.0.1:1/announce").await;
        let matched_hash = hash_of(&matched);
        assert_ne!(matched_hash, searchee_hash);
        let by_hash = server.post(&cookie, "torrents/info", &format!("hashes={matched_hash}")).await;
        assert_eq!(by_hash.json(), serde_json::json!([]));
        let searchee_info = server.post(&cookie, "torrents/info", &format!("hashes={searchee_hash}")).await.json();
        let save_path = string(&searchee_info[0], "save_path").to_string();

        // Injected paused, to be checked before it is let loose.
        let (kind, body) = multipart(
            "----formdata-undici-098765432109",
            &[
                Part::File {
                    name: "torrents",
                    file_name: "Some.Show.S01.cross-seed.torrent",
                    kind: "application/x-bittorrent",
                    data: &matched,
                },
                Part::Text("downloadPath", &save_path),
                Part::Text("savepath", &save_path),
                Part::Text("autoTMM", "false"),
                Part::Text("category", "tv"),
                Part::Text("tags", "cross-seed"),
                Part::Text("contentLayout", "Original"),
                Part::Text("skip_checking", "false"),
                Part::Text("paused", "true"),
                Part::Text("foo", "bar"),
            ],
        );
        assert_eq!(server.post_as(&cookie, "torrents/add", &kind, body).await.body, "Ok.");
        let injected = server.post(&cookie, "torrents/info", &format!("hashes={matched_hash}")).await.json();
        assert_eq!(string(&injected[0], "hash"), matched_hash);

        // It pauses and asks for a check, then waits for the check to end.
        // The files are checked when a torrent is added, so the answer is
        // already on its way.
        for call in ["torrents/pause", "torrents/recheck"] {
            let reply = server.post(&cookie, call, &format!("hashes={matched_hash}")).await;
            assert_eq!(reply.status, StatusCode::OK, "{call}");
        }
        let checked = server.settled(&cookie, &matched_hash, &["pausedUP"]).await;
        assert_eq!(whole(&checked, "amount_left"), 0);
        assert_eq!(string(&checked, "save_path"), save_path);
        assert_eq!(string(&checked, "content_path"), tv.join("Some.Show.S01").to_string_lossy());
        assert_eq!(string(&checked, "category"), "tv");
        // Its tag is how it knows the torrents it injected from the rest.
        assert_eq!(string(&checked, "tags"), "cross-seed");

        let resume = server.post(&cookie, "torrents/resume", &format!("hashes={matched_hash}")).await;
        assert_eq!(resume.status, StatusCode::OK);
        server.settled(&cookie, &matched_hash, &["stalledUP", "uploading"]).await;
        // Both seed from the one copy of the files.
        assert!(tv.join("Some.Show.S01").join("episode.mkv").is_file());
        assert!(!server.downloads().join("Some.Show.S01").exists());
    });
}

// ------------------------------------------------- states and where files are

/// The states an offline engine can be put in, each by the app's own means.
#[test]
fn the_states_of_a_real_engine_are_named_as_qbittorrent_names_them() {
    tauri::async_runtime::block_on(async {
        let server = server("states").await;
        let state = server.state();
        let cookie = server.login().await;
        let add = |torrent: Bytes, paused: &'static str| {
            let cookie = cookie.clone();
            let server = &server;
            async move {
                let file = Part::File { name: "torrents", file_name: "x", kind: "application/octet-stream", data: &torrent };
                let (kind, body) = multipart("states", &[file, Part::Text("paused", paused)]);
                assert_eq!(server.post_as(&cookie, "torrents/add", &kind, body).await.body, "Ok.");
            }
        };
        let made = server.root.join("made");
        std::fs::create_dir_all(&made).unwrap();
        let absent = |name: &str, seed: usize| {
            let file = made.join(name);
            std::fs::write(&file, bytes_of(30_000, seed)).unwrap();
            file
        };

        // Waiting for its details.
        let magnet_hash = format!("{:0>40}", "c1");
        let magnet = go_form(&[("urls", &format!("magnet:?xt=urn:btih:{magnet_hash}&tr={QUIET}"))]);
        assert_eq!(server.post(&cookie, "torrents/add", &magnet).await.body, "Ok.");
        assert_eq!(string(&server.torrent(&cookie, &magnet_hash).await, "state"), "metaDL");

        // Downloads with nothing on disk: paused, running, and held by the queue.
        let paused = torrent_of(&absent("paused.bin", 1), 16 * 1024, QUIET).await;
        let first = torrent_of(&absent("first.bin", 2), 16 * 1024, QUIET).await;
        let second = torrent_of(&absent("second.bin", 3), 16 * 1024, QUIET).await;
        add(paused.clone(), "true").await;
        add(first.clone(), "false").await;
        add(second.clone(), "false").await;
        let listed = server.settled(&cookie, &hash_of(&paused), &["pausedDL"]).await;
        assert_eq!(whole(&listed, "amount_left"), 30_000);
        server.settled(&cookie, &hash_of(&first), &["stalledDL"]).await;
        server.settled(&cookie, &hash_of(&second), &["stalledDL"]).await;

        state.settings.write().max_active_downloads = 1;
        let mut supervisor = crate::supervisor::Supervisor::default();
        supervisor.enforce_queue(&state, &engine::rows_of(&state.engine.get())).await;
        server.settled(&cookie, &hash_of(&second), &["queuedDL"]).await;
        assert_eq!(string(&server.torrent(&cookie, &hash_of(&first)).await, "state"), "stalledDL");
        let preferences = server.get(&cookie, "app/preferences").await.json();
        assert_eq!(preferences["queueing_enabled"], true);
        assert_eq!(whole(&preferences, "max_active_downloads"), 1);
        // A client that pauses one the queue holds makes it stay paused.
        let hold = format!("hashes={}", hash_of(&second));
        assert_eq!(server.post(&cookie, "torrents/stop", &hold).await.status, StatusCode::OK);
        assert_eq!(string(&server.torrent(&cookie, &hash_of(&second)).await, "state"), "pausedDL");

        // Complete: seeding, paused, and waiting its turn to seed.
        let (complete, complete_hash) = show(&server.downloads(), "Done", 16 * 1024).await;
        add(complete, "false").await;
        server.settled(&cookie, &complete_hash, &["stalledUP"]).await;
        let one = format!("hashes={complete_hash}");
        assert_eq!(server.post(&cookie, "torrents/pause", &one).await.status, StatusCode::OK);
        server.settled(&cookie, &complete_hash, &["pausedUP"]).await;
        state.queue_paused.lock().insert(complete_hash.clone());
        assert_eq!(string(&server.torrent(&cookie, &complete_hash).await, "state"), "queuedUP");
        state.queue_paused.lock().remove(&complete_hash);
        assert_eq!(server.post(&cookie, "torrents/start", &one).await.status, StatusCode::OK);
        server.settled(&cookie, &complete_hash, &["stalledUP"]).await;

        // Its files on the move.
        let row = commands::rows_with_totals(&state)
            .into_iter()
            .find(|row| row.info_hash == complete_hash)
            .unwrap();
        state.moving.lock().insert(complete_hash.clone(), row);
        assert_eq!(string(&server.torrent(&cookie, &complete_hash).await, "state"), "moving");
        state.moving.lock().clear();

        // The filters clients poll with go by the same states.
        let count = |filter: &'static str| {
            let cookie = cookie.clone();
            let server = &server;
            async move {
                let list = server.get(&cookie, &format!("torrents/info?filter={filter}")).await.json();
                list.as_array().unwrap().len()
            }
        };
        assert_eq!(count("all").await, 5);
        assert_eq!(count("completed").await, 1);
        assert_eq!(count("seeding").await, 1);
        assert_eq!(count("downloading").await, 4);
        assert_eq!(count("paused").await, 2);
        assert_eq!(count("stopped").await, 2);
        assert_eq!(count("running").await, 3);
        assert_eq!(count("active").await, 0);
        assert_eq!(count("errored").await, 0);
    });
}

/// The save path and content path lead to the files wherever they are: in
/// the incomplete folder while a download is there, and in the folder a
/// move took them to.
#[test]
fn paths_lead_to_the_files_in_the_incomplete_folder_and_after_a_move() {
    tauri::async_runtime::block_on(async {
        let server = server("where").await;
        let state = server.state();
        let cookie = server.login().await;
        let incomplete = server.root.join("incomplete");
        state.settings.write().incomplete_dir = incomplete.to_string_lossy().into_owned();
        let add = |torrent: Bytes| {
            let cookie = cookie.clone();
            let server = &server;
            async move {
                let file = Part::File { name: "torrents", file_name: "x", kind: "application/octet-stream", data: &torrent };
                let (kind, body) = multipart("where", &[file, Part::Text("paused", "true")]);
                assert_eq!(server.post_as(&cookie, "torrents/add", &kind, body).await.body, "Ok.");
            }
        };
        /// Every file the API lists, by the path it gives it.
        async fn files(server: &Server, cookie: &str, hash: &str, torrent: &Value) -> Vec<PathBuf> {
            let files = server.get(cookie, &format!("torrents/files?hash={hash}")).await.json();
            let under = Path::new(string(torrent, "save_path"));
            files.as_array().unwrap().iter().map(|file| under.join(string(file, "name"))).collect()
        }

        // Several files, still downloading into the incomplete folder.
        let made = server.root.join("made");
        let (several, several_hash) = show(&made, "Pack", 16 * 1024).await;
        add(several).await;
        let listed = server.settled(&cookie, &several_hash, &["pausedDL"]).await;
        let folder = incomplete.join(format!("Pack ({})", &several_hash[..8]));
        assert_eq!(string(&listed, "save_path"), incomplete.to_string_lossy());
        assert_eq!(string(&listed, "content_path"), folder.to_string_lossy());
        let handle = state.session().get(librqbit::api::TorrentIdOrHash::parse(&several_hash).unwrap()).unwrap();
        assert_eq!(handle.output_folder(), folder);
        let mut listed_files = files(&server, &cookie, &several_hash, &listed).await;
        listed_files.sort();
        assert_eq!(
            listed_files,
            [folder.join("Extras").join("notes.txt"), folder.join("episode.mkv")]
        );

        // One file, likewise.
        let single = made.join("film.mkv");
        std::fs::write(&single, bytes_of(30_000, 5)).unwrap();
        let one = torrent_of(&single, 16 * 1024, QUIET).await;
        let one_hash = hash_of(&one);
        add(one).await;
        let listed = server.settled(&cookie, &one_hash, &["pausedDL"]).await;
        let folder = incomplete.join(format!("film.mkv ({})", &one_hash[..8]));
        assert_eq!(string(&listed, "save_path"), folder.to_string_lossy());
        assert_eq!(string(&listed, "content_path"), folder.join("film.mkv").to_string_lossy());
        assert_eq!(files(&server, &cookie, &one_hash, &listed).await, [folder.join("film.mkv")]);

        // Complete torrents, moved by a client to another folder.
        state.settings.write().incomplete_dir.clear();
        let (done, done_hash) = show(&server.downloads(), "Done", 16 * 1024).await;
        let lone = server.downloads().join("lone.mkv");
        std::fs::write(&lone, bytes_of(30_000, 6)).unwrap();
        let lone_torrent = torrent_of(&lone, 16 * 1024, QUIET).await;
        let lone_hash = hash_of(&lone_torrent);
        add(done).await;
        add(lone_torrent).await;
        let before = server.settled(&cookie, &done_hash, &["pausedUP"]).await;
        assert_eq!(string(&before, "content_path"), server.downloads().join("Done").to_string_lossy());
        server.settled(&cookie, &lone_hash, &["pausedUP"]).await;

        let library = server.root.join("library");
        let moved = go_form(&[
            ("hashes", &format!("{done_hash}|{lone_hash}")),
            ("location", &library.to_string_lossy()),
        ]);
        assert_eq!(server.post(&cookie, "torrents/setLocation", &moved).await.status, StatusCode::OK);
        for (hash, content) in [(&done_hash, library.join("Done")), (&lone_hash, library.join("lone.mkv"))] {
            let mut after = Value::Null;
            for _ in 0..400 {
                after = server.torrent(&cookie, hash).await;
                if after["content_path"] == content.to_string_lossy().as_ref() && after["state"] == "pausedUP" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert_eq!(string(&after, "content_path"), content.to_string_lossy(), "{after}");
            assert_eq!(string(&after, "save_path"), library.to_string_lossy());
            assert!(content.exists());
            for file in files(&server, &cookie, hash, &after).await {
                assert!(file.is_file(), "{}", file.display());
            }
        }
        assert!(!server.downloads().join("Done").join("episode.mkv").exists());
        assert!(!lone.exists());
    });
}

/// Categories are labels, matched without regard to case as labels are.
#[test]
fn categories_are_labels() {
    tauri::async_runtime::block_on(async {
        let server = server("categories").await;
        let state = server.state();
        let cookie = server.login().await;
        let films = server.root.join("films");
        let films_text = films.to_string_lossy();

        let make = go_form(&[("category", "Films"), ("savePath", &films_text)]);
        assert_eq!(server.post(&cookie, "torrents/createCategory", &make).await.status, StatusCode::OK);
        let label = state.settings.read().labels[0].clone();
        assert_eq!((label.name.as_str(), label.download_dir.as_str()), ("Films", films_text.as_ref()));
        assert!(label.id.starts_with("label-"));

        // The same name in another case is the same label, under its own spelling.
        let other = server.root.join("other");
        let again = go_form(&[("category", "films"), ("savePath", &other.to_string_lossy())]);
        assert_eq!(server.post(&cookie, "torrents/createCategory", &again).await.status, StatusCode::OK);
        let listed = server.get(&cookie, "torrents/categories").await.json();
        assert_eq!(listed, serde_json::json!({ "Films": { "name": "Films", "savePath": films_text } }));
        for bad in ["category=", "category=a%2F%2Fb", "category=%2Flead"] {
            assert!(server.post(&cookie, "torrents/createCategory", bad).await.status.is_client_error(), "{bad}");
        }

        // A torrent added under it in any case gets it, and its folder.
        let magnet_hash = format!("{:0>40}", "f1");
        let link = format!("magnet:?xt=urn:btih:{magnet_hash}&tr={QUIET}");
        let add = go_form(&[("urls", &link), ("category", "FILMS")]);
        assert_eq!(server.post(&cookie, "torrents/add", &add).await.body, "Ok.");
        let waiting = server.torrent(&cookie, &magnet_hash).await;
        assert_eq!(string(&waiting, "category"), "Films");
        assert_eq!(string(&waiting, "save_path"), films_text);
        let by_category = server.get(&cookie, "torrents/info?category=fILMS").await.json();
        assert_eq!(by_category.as_array().unwrap().len(), 1);
        assert_eq!(server.get(&cookie, "torrents/info?category=").await.json(), serde_json::json!([]));

        let elsewhere = server.root.join("elsewhere");
        let edit = go_form(&[("category", "films"), ("savePath", &elsewhere.to_string_lossy())]);
        assert_eq!(server.post(&cookie, "torrents/editCategory", &edit).await.status, StatusCode::OK);
        assert_eq!(state.settings.read().labels[0].download_dir, elsewhere.to_string_lossy());
        let missing = go_form(&[("category", "nope"), ("savePath", &films_text)]);
        assert_eq!(server.post(&cookie, "torrents/editCategory", &missing).await.status, StatusCode::CONFLICT);

        // Removing it deletes the label and takes it off what carried it.
        let remove = go_form(&[("categories", "films\nnope")]);
        assert_eq!(server.post(&cookie, "torrents/removeCategories", &remove).await.status, StatusCode::OK);
        assert!(state.settings.read().labels.is_empty());
        assert_eq!(server.get(&cookie, "torrents/categories").await.json(), serde_json::json!({}));
        assert_eq!(string(&server.torrent(&cookie, &magnet_hash).await, "category"), "");
    });
}
