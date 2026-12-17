//! The HTTP side of remote control: which requests are let in, how their
//! parameters are read, and which call each one is.

use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use axum::extract::{ConnectInfo, DefaultBodyLimit, FromRequest, Multipart, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;
use bytes::Bytes;
use tauri::{Manager, Runtime};

use super::api;
use super::guard::Peer;
use crate::commands::{AppState, TEXT_LIMIT};

const API: &str = "/api/v2/";
/// The most a login may send.
const LOGIN_BODY: usize = 8 * 1024;
/// The most any other call may send, apart from adding torrents.
const SMALL_BODY: usize = 1024 * 1024;
/// The most a call that adds torrents may send, files and all.
const ADD_BODY: usize = 40 * 1024 * 1024;
/// The most parts a multipart form may have, and the most of them files.
const MOST_PARTS: usize = 64;
const MOST_FILES: usize = 32;
/// The most one text field of a multipart form may hold.
const MOST_TEXT: usize = 1024 * 1024;

const NOT_HERE: &str = "This is not an address Greenhouse answers to. \
                        Add the host name to Remote control in its settings.";
const BANNED: &str =
    "Your IP address has been banned after too many failed authentication attempts.";

/// What every request handler is given.
pub struct Shared<R: Runtime> {
    pub app: tauri::AppHandle<R>,
    /// Cleared once this listener has been closed.
    pub open: Arc<AtomicBool>,
    /// The port it listens on.
    pub port: u16,
}

impl<R: Runtime> Clone for Shared<R> {
    fn clone(&self) -> Self {
        Self { app: self.app.clone(), open: self.open.clone(), port: self.port }
    }
}

pub fn router<R: Runtime>(shared: Shared<R>) -> Router {
    Router::new()
        .fallback(answer::<R>)
        .layer(DefaultBodyLimit::max(ADD_BODY))
        .with_state(shared)
}

pub fn text(status: StatusCode, body: impl Into<String>) -> Response {
    (status, [(header::CONTENT_TYPE, "text/plain; charset=UTF-8")], body.into()).into_response()
}

pub fn json(value: &serde_json::Value) -> Response {
    ([(header::CONTENT_TYPE, "application/json")], value.to_string()).into_response()
}

/// The parameters of a request, from its body and its address.
#[derive(Default)]
pub struct Form {
    fields: Vec<(String, String)>,
    /// The files it uploaded.
    pub files: Vec<Bytes>,
}

impl Form {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.fields.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }

    /// A parameter that says yes or no, however the client spells it.
    pub fn flag(&self, name: &str) -> Option<bool> {
        match self.get(name)?.trim().to_ascii_lowercase().as_str() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        }
    }

    #[cfg(test)]
    pub fn of(fields: &[(&str, &str)]) -> Self {
        let fields = fields.iter().map(|(key, value)| (key.to_string(), value.to_string()));
        Self { fields: fields.collect(), files: Vec::new() }
    }
}

/// The answer to a request that is turned down before its call is made.
pub type Refused = Box<Response>;

fn too_large() -> Refused {
    let said = "That is more than Greenhouse takes in one request.";
    Box::new(text(StatusCode::PAYLOAD_TOO_LARGE, said))
}

fn unreadable() -> Refused {
    Box::new(text(StatusCode::BAD_REQUEST, "The form could not be read."))
}

/// Reads a request's parameters, taking in no more than `limit` bytes.
async fn read_form(request: Request, limit: usize) -> Result<Form, Refused> {
    let mut form = Form::default();
    let query = request.uri().query().map(str::to_string);
    let (declared, multipart) = {
        let header_text = |name| request.headers().get(name).and_then(|value| value.to_str().ok());
        let length = header_text(header::CONTENT_LENGTH).and_then(|length| length.parse::<u64>().ok());
        let kind = header_text(header::CONTENT_TYPE).unwrap_or_default().trim().to_ascii_lowercase();
        (length, kind.starts_with("multipart/form-data"))
    };
    if declared.is_some_and(|length| length > limit as u64) {
        return Err(too_large());
    }

    if multipart {
        let mut parts = Multipart::from_request(request, &()).await.map_err(|_| unreadable())?;
        let (mut taken, mut count) = (0usize, 0usize);
        let failed = |error: axum::extract::multipart::MultipartError| {
            if error.status() == StatusCode::PAYLOAD_TOO_LARGE { too_large() } else { unreadable() }
        };
        while let Some(mut field) = parts.next_field().await.map_err(failed)? {
            count += 1;
            if count > MOST_PARTS {
                return Err(unreadable());
            }
            let name = field.name().unwrap_or_default().to_string();
            let is_file = field.file_name().is_some() || name == "torrents";
            let room = if is_file { TEXT_LIMIT } else { MOST_TEXT };
            let mut data = Vec::new();
            while let Some(chunk) = field.chunk().await.map_err(failed)? {
                taken += chunk.len();
                if taken > limit || data.len() + chunk.len() > room {
                    return Err(too_large());
                }
                data.extend_from_slice(&chunk);
            }
            if !is_file {
                form.fields.push((name, String::from_utf8_lossy(&data).into_owned()));
            } else if form.files.len() < MOST_FILES {
                form.files.push(Bytes::from(data));
            } else {
                return Err(too_large());
            }
        }
    } else {
        let body = axum::body::to_bytes(request.into_body(), limit)
            .await
            .map_err(|_| too_large())?;
        form.fields.extend(url::form_urlencoded::parse(&body).into_owned());
    }
    if let Some(query) = query {
        form.fields.extend(url::form_urlencoded::parse(query.as_bytes()).into_owned());
    }
    Ok(form)
}

/// A host and port as written in a Host or Origin header: the name in lower
/// case without brackets or a final dot, and the port if one is given.
fn split_authority(authority: &str) -> Option<(String, Option<u16>)> {
    let authority = authority.trim();
    if authority.is_empty() || authority.contains(['@', ' ', '/']) {
        return None;
    }
    let (name, port) = match authority.strip_prefix('[') {
        Some(bracketed) => {
            let (address, after) = bracketed.split_once(']')?;
            let address: std::net::Ipv6Addr = address.parse().ok()?;
            let port = match after {
                "" => None,
                after => Some(after.strip_prefix(':')?),
            };
            (address.to_string(), port)
        }
        None => match authority.rsplit_once(':') {
            Some((name, port)) => (name.to_ascii_lowercase(), Some(port)),
            None => (authority.to_ascii_lowercase(), None),
        },
    };
    let port = match port {
        Some(port) => Some(port.parse::<u16>().ok()?),
        None => None,
    };
    let name = name.trim_end_matches('.').to_string();
    (!name.is_empty()).then_some((name, port))
}

/// Whether a request was sent to an address this listener answers to: the
/// one its connection came in on, with the port listened on, or a name the
/// user has listed. A web page that reaches the port under a name of its own
/// making, by changing where that name points, is told no.
pub fn host_allowed(host: &str, local: IpAddr, port: u16, listed: &[String]) -> bool {
    let Some((name, given)) = split_authority(host) else {
        return false;
    };
    if listed.contains(&name) {
        return true;
    }
    if given.unwrap_or(80) != port {
        return false;
    }
    let local = local.to_canonical();
    if name == "localhost" {
        return local.is_loopback();
    }
    name.parse::<IpAddr>().is_ok_and(|address| address.to_canonical() == local)
}

/// The host and port an Origin or Referer names.
fn origin_of(value: &str) -> Option<(String, Option<u16>)> {
    let (scheme, rest) = value.trim().split_once("://")?;
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
        return None;
    }
    split_authority(rest.split(['/', '?', '#']).next()?)
}

/// Whether a request that says where it comes from comes from this server's
/// own address. One that does not say passes: programs do not, browsers do.
pub fn same_origin(headers: &HeaderMap, host: &str) -> bool {
    let Some(ours) = split_authority(host) else {
        return false;
    };
    [header::ORIGIN, header::REFERER].iter().all(|name| {
        headers.get_all(name).iter().all(|value| {
            value.to_str().ok().and_then(origin_of).is_some_and(|theirs| theirs == ours)
        })
    })
}

/// The host a request was sent to. None when it names none, or two.
fn host_of(request: &Request) -> Option<String> {
    if let Some(authority) = request.uri().authority() {
        return Some(authority.as_str().to_string());
    }
    let mut hosts = request.headers().get_all(header::HOST).iter();
    let host = hosts.next()?.to_str().ok()?.to_string();
    hosts.next().is_none().then_some(host)
}

/// The session id a request carries in its cookie.
fn session_id(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == "SID")
        .map(|(_, id)| id.trim().to_string())
        .filter(|id| !id.is_empty() && id.len() <= 128)
}

/// The program a request came from, going by the first word of its
/// User-Agent, kept to letters, digits and a few marks.
pub fn client_name(headers: &HeaderMap) -> String {
    let agent = headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let name: String = agent
        .trim()
        .split(['/', ' ', '(', ';'])
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .take(32)
        .collect();
    if name.is_empty() { "a remote client".into() } else { name }
}

async fn answer<R: Runtime>(
    State(shared): State<Shared<R>>,
    ConnectInfo(peer): ConnectInfo<Peer>,
    request: Request,
) -> Response {
    let mut response = respond(&shared, peer, request).await;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    response
}

/// Lets a request through each check in turn: the address it was sent to,
/// where it says it came from, and whether it is logged in. Its body is only
/// read after that.
async fn respond<R: Runtime>(shared: &Shared<R>, peer: Peer, request: Request) -> Response {
    if !shared.open.load(Ordering::SeqCst) {
        let closing = [(header::CONNECTION, "close")];
        return (StatusCode::SERVICE_UNAVAILABLE, closing).into_response();
    }
    let state = shared.app.state::<AppState>();
    let listed = state.settings.read().remote.hosts.clone();
    let host = host_of(&request).unwrap_or_default();
    if !host_allowed(&host, peer.local.ip(), shared.port, &listed) {
        return text(StatusCode::UNAUTHORIZED, NOT_HERE);
    }
    let Some(name) = request.uri().path().strip_prefix(API).map(str::to_string) else {
        return text(StatusCode::NOT_FOUND, "Not Found");
    };
    if !same_origin(request.headers(), &host) {
        return text(StatusCode::UNAUTHORIZED, "Unauthorized");
    }
    let posted = match *request.method() {
        Method::POST => true,
        Method::GET => false,
        _ => return text(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed"),
    };
    let wrong_method = || text(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed");

    if name == "auth/login" {
        return if posted { login(shared, peer, request).await } else { wrong_method() };
    }
    let session = session_id(request.headers());
    let logged_in = session
        .as_deref()
        .is_some_and(|id| state.remote.sessions.lock().check(id, Instant::now()));
    if !logged_in {
        return text(StatusCode::FORBIDDEN, "Forbidden");
    }
    if name == "auth/logout" {
        if !posted {
            return wrong_method();
        }
        state.remote.sessions.lock().close(&session.unwrap_or_default());
        return text(StatusCode::OK, "");
    }

    let Some((changes, call)) = api::call(&name) else {
        return text(StatusCode::NOT_FOUND, "Not Found");
    };
    if changes && !posted {
        return wrong_method();
    }
    let client = client_name(request.headers());
    let limit = if matches!(call, api::Call::Add) { ADD_BODY } else { SMALL_BODY };
    match read_form(request, limit).await {
        Ok(form) => api::run(call, &shared.app, &form, &client, shared.port).await,
        Err(refused) => *refused,
    }
}

/// Checks a username and password and opens a session for the right ones.
/// An address that has been wrong too often is turned away unheard.
async fn login<R: Runtime>(shared: &Shared<R>, peer: Peer, request: Request) -> Response {
    let state = shared.app.state::<AppState>();
    let remote = &state.remote;
    let address = peer.remote.ip().to_canonical();
    if remote.lockouts.lock().locked(address, Instant::now()) {
        return text(StatusCode::FORBIDDEN, BANNED);
    }
    let old = session_id(request.headers());
    let form = match read_form(request, LOGIN_BODY).await {
        Ok(form) => form,
        Err(refused) => return *refused,
    };
    // One at a time from here, so no guess is checked beside the one that
    // gets its address turned away.
    let _turn = remote.login.lock().await;
    if remote.lockouts.lock().locked(address, Instant::now()) {
        return text(StatusCode::FORBIDDEN, BANNED);
    }
    let username = form.get("username").unwrap_or_default().to_string();
    let password = form.get("password").unwrap_or_default().to_string();
    let expected = state.settings.read().remote.username.clone();
    let kept = remote.password.lock().clone();

    // The password is checked whatever the username, so a wrong name takes
    // as long as a wrong password.
    let password_right = tokio::task::spawn_blocking(move || {
        kept.is_some_and(|kept| kept.matches(&password))
    })
    .await
    .unwrap_or(false);
    let name_right = !expected.is_empty()
        && username.len() <= super::auth::LONGEST_LOGIN
        && remote.names.same(&expected, &username);
    if !(password_right && name_right) {
        remote.lockouts.lock().failed(address, Instant::now());
        return text(StatusCode::OK, "Fails.");
    }

    remote.lockouts.lock().succeeded(address);
    let mut sessions = remote.sessions.lock();
    if let Some(old) = old {
        sessions.close(&old);
    }
    let Some(id) = sessions.open(Instant::now()) else {
        return text(StatusCode::INTERNAL_SERVER_ERROR, "No session could be opened.");
    };
    let cookie = format!("SID={id}; HttpOnly; SameSite=Strict; path=/");
    match HeaderValue::from_str(&cookie) {
        Ok(cookie) => {
            let mut response = text(StatusCode::OK, "Ok.");
            response.headers_mut().insert(header::SET_COOKIE, cookie);
            response
        }
        Err(_) => text(StatusCode::INTERNAL_SERVER_ERROR, "No session could be opened."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn a_request_has_to_name_the_address_it_arrived_at() {
        let none: [String; 0] = [];
        let local = ip("127.0.0.1");
        for host in ["127.0.0.1:8073", "localhost:8073", "LOCALHOST:8073", "localhost.:8073"] {
            assert!(host_allowed(host, local, 8073, &none), "{host}");
        }
        assert!(host_allowed("[::1]:8073", ip("::1"), 8073, &none));
        assert!(host_allowed("192.168.1.20:8073", ip("192.168.1.20"), 8073, &none));
        assert!(host_allowed("192.168.1.20", ip("192.168.1.20"), 80, &none));

        for host in [
            "",
            "evil.example:8073",
            "evil.example",
            "127.0.0.1",
            "127.0.0.1:8080",
            "127.0.0.1:notaport",
            "user@127.0.0.1:8073",
            "192.168.1.21:8073",
            "[::1]:8073",
            "localhost:8073.evil.example",
        ] {
            assert!(!host_allowed(host, ip("192.168.1.20"), 8073, &none), "{host}");
        }
        // A name that only means this machine is no use from another one.
        assert!(!host_allowed("localhost:8073", ip("192.168.1.20"), 8073, &none));
    }

    #[test]
    fn a_listed_name_is_answered_to_on_any_port() {
        let listed = ["greenhouse.example.org".to_string(), "2001:db8::1".to_string()];
        let local = ip("127.0.0.1");
        assert!(host_allowed("greenhouse.example.org", local, 8073, &listed));
        assert!(host_allowed("Greenhouse.Example.org:443", local, 8073, &listed));
        assert!(host_allowed("[2001:db8::1]:8073", local, 8073, &listed));
        assert!(!host_allowed("other.example.org", local, 8073, &listed));
        assert!(!host_allowed("greenhouse.example.org.evil.example", local, 8073, &listed));
    }

    fn from(origin: Option<&str>, referer: Option<&str>) -> HeaderMap {
        let mut headers = HeaderMap::new();
        if let Some(origin) = origin {
            headers.insert(header::ORIGIN, HeaderValue::from_str(origin).unwrap());
        }
        if let Some(referer) = referer {
            headers.insert(header::REFERER, HeaderValue::from_str(referer).unwrap());
        }
        headers
    }

    #[test]
    fn a_request_from_another_site_is_told_apart_from_one_from_here() {
        let host = "127.0.0.1:8073";
        assert!(same_origin(&from(None, None), host));
        assert!(same_origin(&from(Some("http://127.0.0.1:8073"), None), host));
        assert!(same_origin(&from(None, Some("http://127.0.0.1:8073/some/page?x=1")), host));
        assert!(same_origin(&from(Some("https://greenhouse.example.org"), None), "greenhouse.example.org"));

        assert!(!same_origin(&from(Some("https://evil.example"), None), host));
        assert!(!same_origin(&from(Some("http://127.0.0.1:9000"), None), host));
        assert!(!same_origin(&from(Some("http://localhost:8073"), None), host));
        assert!(!same_origin(&from(Some("null"), None), host));
        assert!(!same_origin(&from(None, Some("https://evil.example/page")), host));
        assert!(!same_origin(&from(Some("http://127.0.0.1:8073"), Some("https://evil.example/")), host));
    }

    #[test]
    fn the_session_is_found_in_a_cookie_among_others() {
        let cookie = |value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::COOKIE, HeaderValue::from_str(value).unwrap());
            session_id(&headers)
        };
        assert_eq!(cookie("SID=abc").as_deref(), Some("abc"));
        assert_eq!(cookie("theme=dark; SID=abc; x=1").as_deref(), Some("abc"));
        // cross-seed sends the Set-Cookie line back as it came.
        assert_eq!(cookie("SID=abc; HttpOnly; SameSite=Strict; path=/").as_deref(), Some("abc"));
        assert_eq!(cookie("XSID=abc"), None);
        assert_eq!(cookie("SID="), None);
        assert_eq!(session_id(&HeaderMap::new()), None);
    }

    #[test]
    fn a_client_is_named_by_the_first_word_of_its_user_agent() {
        let named = |agent: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::USER_AGENT, HeaderValue::from_str(agent).unwrap());
            client_name(&headers)
        };
        assert_eq!(named("Sonarr/4.0.9.2244 (ubuntu 22.04)"), "Sonarr");
        assert_eq!(named("CrossSeed/6.13.1"), "CrossSeed");
        assert_eq!(named("Go-http-client/1.1"), "Go-http-client");
        assert_eq!(named("<script>alert(1)</script>"), "scriptalert");
        assert_eq!(named(&"x".repeat(200)).len(), 32);
        assert_eq!(named("/"), "a remote client");
        assert_eq!(client_name(&HeaderMap::new()), "a remote client");
    }

    #[test]
    fn a_flag_is_read_however_it_is_spelled() {
        let form = Form::of(&[("a", "true"), ("b", "False"), ("c", "1"), ("d", "maybe")]);
        assert_eq!(form.flag("a"), Some(true));
        assert_eq!(form.flag("b"), Some(false));
        assert_eq!(form.flag("c"), Some(true));
        assert_eq!(form.flag("d"), None);
        assert_eq!(form.flag("e"), None);
    }
}
