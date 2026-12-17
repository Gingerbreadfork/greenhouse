//! The SOCKS5 proxy: its settings, the address the engine is given, and a
//! check that a proxy is there.

use std::net::{Ipv6Addr, SocketAddr};
use std::sync::LazyLock;
use std::time::Duration;

use percent_encoding::{utf8_percent_encode, AsciiSet, CONTROLS};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{timeout_at, Instant};

/// How long a proxy gets to answer a test.
pub const TEST_BUDGET: Duration = Duration::from_secs(5);

/// Whether this system can turn off everything that goes around the proxy.
/// UDP trackers can only be kept in by tying their socket to loopback.
pub const ONLY_SUPPORTED: bool = cfg!(target_os = "linux");

/// An address nothing answers at, for when the proxy settings are no use.
/// Connections meant for the proxy fail there and never go out directly.
const NOWHERE: &str = "socks5://127.0.0.1:1";

/// The longest a username or a password may be. RFC 1929.
const LOGIN_LIMIT: usize = 255;

/// The characters an address writes in escaped form inside a login.
const ESCAPED: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'/')
    .add(b':')
    .add(b';')
    .add(b'<')
    .add(b'=')
    .add(b'>')
    .add(b'?')
    .add(b'@')
    .add(b'[')
    .add(b'\\')
    .add(b']')
    .add(b'^')
    .add(b'`')
    .add(b'{')
    .add(b'|')
    .add(b'}');

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(default)]
pub struct Proxy {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    /// Empty, with the password, for a proxy that asks for neither.
    pub username: String,
    pub password: String,
    /// Turn off everything that would go around the proxy.
    pub only: bool,
}

impl Default for Proxy {
    fn default() -> Self {
        Self {
            enabled: false,
            host: String::new(),
            port: 1080,
            username: String::new(),
            password: String::new(),
            only: false,
        }
    }
}

/// Leaves the password out of anything that prints the settings.
impl std::fmt::Debug for Proxy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Proxy")
            .field("enabled", &self.enabled)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("only", &self.only)
            .finish_non_exhaustive()
    }
}

impl Proxy {
    /// Trims what was typed and, while the proxy is on, checks it can be used.
    pub fn tidy(&mut self) -> Result<(), String> {
        self.host = self.host.trim().to_string();
        self.username = self.username.trim().to_string();
        if self.enabled {
            self.check()?;
        }
        Ok(())
    }

    fn has_login(&self) -> bool {
        !self.username.is_empty() || !self.password.is_empty()
    }

    /// The proxy as an address, `socks5://user:password@host:port`. A login
    /// is escaped where it must be, so it can never change where this points.
    pub fn url(&self) -> String {
        let login = if self.has_login() {
            format!(
                "{}:{}@",
                utf8_percent_encode(&self.username, ESCAPED),
                utf8_percent_encode(&self.password, ESCAPED)
            )
        } else {
            String::new()
        };
        format!("socks5://{login}{}:{}", self.host, self.port)
    }

    /// Whether the engine can use these settings, and why not. The engine
    /// sends a login to the proxy as the address spells it, so one that
    /// needs escaping there cannot be used.
    pub fn check(&self) -> Result<(), String> {
        if self.host.is_empty() {
            return Err("Give the proxy's host name or address.".into());
        }
        if self.port == 0 {
            return Err("Give the proxy's port, from 1 to 65535.".into());
        }
        if self.host.trim_matches(['[', ']']).parse::<Ipv6Addr>().is_ok() {
            return Err("The engine cannot reach a proxy given as an IPv6 address. \
                 Use its host name or its IPv4 address."
                .into());
        }
        if self.has_login() {
            for (what, text) in [("username", &self.username), ("password", &self.password)] {
                if text.is_empty() {
                    return Err(format!(
                        "A proxy login needs a {what} too. Leave both empty for a proxy without one."
                    ));
                }
                if text.len() > LOGIN_LIMIT {
                    return Err(format!("A proxy {what} can be at most {LOGIN_LIMIT} bytes long."));
                }
                if let Some(character) = escaped_in(text) {
                    return Err(format!(
                        "The engine cannot send {character} in a proxy {what}. \
                         Use a {what} without it."
                    ));
                }
            }
        }

        let not_a_host = || format!("{} is not a host name or an address.", self.host);
        let read = url::Url::parse(&self.url()).map_err(|_| not_a_host())?;
        let same_place = read.host_str().is_some_and(|host| host.eq_ignore_ascii_case(&self.host))
            && read.port() == Some(self.port)
            && matches!(read.path(), "" | "/")
            && read.query().is_none()
            && read.fragment().is_none();
        if !same_place {
            return Err(not_a_host());
        }
        if read.username() != self.username || read.password().unwrap_or("") != self.password {
            return Err("The engine cannot send that proxy login as it is written.".into());
        }
        Ok(())
    }

    /// Whether everything that goes around the proxy is to be turned off,
    /// on a system where that can be done.
    pub fn only_in_force(&self) -> bool {
        self.enabled && self.only && ONLY_SUPPORTED
    }
}

/// The first character of a login that an address would write in escaped
/// form, named as it should be shown.
fn escaped_in(text: &str) -> Option<String> {
    let character = text.chars().find(|c| {
        let mut bytes = [0u8; 4];
        let written: &str = c.encode_utf8(&mut bytes);
        utf8_percent_encode(written, ESCAPED).to_string() != written
    })?;
    Some(if character.is_whitespace() {
        "a space".to_string()
    } else if character.is_control() {
        "a control character".to_string()
    } else {
        format!("the character {character}")
    })
}

/// The proxy an engine sends its outgoing connections through.
#[derive(Clone)]
pub struct Route {
    /// The proxy as the engine takes it.
    pub url: String,
    /// The same proxy for Greenhouse's own requests.
    pub http: reqwest::Proxy,
    /// Everything that would go around the proxy is off.
    pub only: bool,
}

impl Route {
    fn to(url: &str, only: bool) -> anyhow::Result<Self> {
        Ok(Self { url: url.to_string(), http: reqwest::Proxy::all(url)?, only })
    }
}

/// The proxy to start an engine with, and what to warn about. Settings that
/// cannot be used lead nowhere, so nothing meant for the proxy goes out
/// directly in its place.
pub fn route(proxy: &Proxy) -> anyhow::Result<(Option<Route>, Vec<String>)> {
    if !proxy.enabled {
        return Ok((None, Vec::new()));
    }
    let mut warnings = Vec::new();
    if proxy.only && !ONLY_SUPPORTED {
        warnings.push(
            "Using nothing but the proxy only works on Linux, so that setting was ignored. \
             UDP trackers, DHT, local peer discovery and incoming connections still go around \
             the proxy."
                .into(),
        );
    }
    let only = proxy.only_in_force();
    let usable = proxy
        .check()
        .and_then(|()| Route::to(&proxy.url(), only).map_err(|e| scrub(&e.to_string())));
    match usable {
        Ok(route) => Ok((Some(route), warnings)),
        Err(why) => {
            warnings.push(format!(
                "The proxy settings cannot be used, so connections meant for the proxy are \
                 blocked. {why}"
            ));
            Ok((Some(Route::to(NOWHERE, only)?), warnings))
        }
    }
}

/// What an engine is doing about the proxy, as the window is told.
#[derive(Serialize, Clone, Copy, Debug, Default, PartialEq)]
pub struct InUse {
    /// Outgoing connections go through a proxy.
    pub active: bool,
    /// Everything that would go around it is off.
    pub only: bool,
}

impl InUse {
    pub fn of(route: Option<&Route>) -> Self {
        Self { active: route.is_some(), only: route.is_some_and(|r| r.only) }
    }
}

/// Text with the login taken out of any proxy address in it. The engine
/// quotes the whole address in some of its errors.
pub fn scrub(text: &str) -> String {
    static LOGIN: LazyLock<Option<regex::Regex>> =
        LazyLock::new(|| regex::Regex::new(r"(?i)(socks[45][ah]?://)[^/\s]*@").ok());
    match LOGIN.as_ref() {
        Some(login) => login.replace_all(text, "$1").into_owned(),
        None => text.to_string(),
    }
}

/// What a proxy did when it was tried.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct ProxyTest {
    /// "ok", "not_found", "refused", "unreachable", "no_reply", "not_socks",
    /// "login_refused", "login_needed" or "login_unsupported".
    pub status: &'static str,
    /// Whether it asked for the username and password before saying yes.
    pub asked_for_login: bool,
    /// How long it took to say yes, in milliseconds.
    pub ms: Option<u32>,
}

/// Connects to the proxy and goes through its greeting and its login, and no
/// further: it is not asked to connect anywhere.
pub async fn test(proxy: &Proxy, budget: Duration) -> ProxyTest {
    let started = Instant::now();
    let (status, asked_for_login) = greet(proxy, started + budget).await;
    let ms = (status == "ok")
        .then(|| started.elapsed().as_millis().clamp(1, u32::MAX as u128) as u32);
    ProxyTest { status, asked_for_login, ms }
}

async fn greet(proxy: &Proxy, deadline: Instant) -> (&'static str, bool) {
    let lookup = tokio::net::lookup_host((proxy.host.as_str(), proxy.port));
    let found: Vec<SocketAddr> = match timeout_at(deadline, lookup).await {
        Err(_) => return ("no_reply", false),
        Ok(Err(_)) => return ("not_found", false),
        Ok(Ok(found)) => found.collect(),
    };
    if found.is_empty() {
        return ("not_found", false);
    }
    let mut stream = match timeout_at(deadline, TcpStream::connect(found.as_slice())).await {
        Err(_) => return ("no_reply", false),
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
            return ("refused", false)
        }
        Ok(Err(_)) => return ("unreachable", false),
        Ok(Ok(stream)) => stream,
    };
    // Something is there. If it says nothing sensible it is not a proxy.
    timeout_at(deadline, log_in(&mut stream, proxy)).await.unwrap_or(("not_socks", false))
}

/// The SOCKS5 greeting, and the username and password step when the proxy
/// asks for it. RFC 1928 and RFC 1929.
async fn log_in(stream: &mut TcpStream, proxy: &Proxy) -> (&'static str, bool) {
    const NO_LOGIN: u8 = 0;
    const PASSWORD: u8 = 2;
    const NONE_ACCEPTABLE: u8 = 0xff;

    let offers_login = proxy.has_login();
    let hello: &[u8] = if offers_login { &[5, 2, NO_LOGIN, PASSWORD] } else { &[5, 1, NO_LOGIN] };
    let mut chosen = [0u8; 2];
    if stream.write_all(hello).await.is_err() || stream.read_exact(&mut chosen).await.is_err() {
        return ("not_socks", false);
    }
    match chosen {
        [5, NO_LOGIN] => ("ok", false),
        [5, PASSWORD] if offers_login => {
            let (username, password) = (proxy.username.as_bytes(), proxy.password.as_bytes());
            let mut login = vec![1, username.len().min(LOGIN_LIMIT) as u8];
            login.extend_from_slice(&username[..username.len().min(LOGIN_LIMIT)]);
            login.push(password.len().min(LOGIN_LIMIT) as u8);
            login.extend_from_slice(&password[..password.len().min(LOGIN_LIMIT)]);
            let mut verdict = [0u8; 2];
            // A proxy may hang up on a wrong login without a word.
            let answered = stream.write_all(&login).await.is_ok()
                && stream.read_exact(&mut verdict).await.is_ok();
            if answered && verdict[1] == 0 {
                ("ok", true)
            } else {
                ("login_refused", true)
            }
        }
        [5, PASSWORD | NONE_ACCEPTABLE] if !offers_login => ("login_needed", true),
        [5, _] => ("login_unsupported", true),
        _ => ("not_socks", false),
    }
}

/// Proxies and servers on this machine for tests to talk to.
#[cfg(test)]
pub(crate) mod fake {
    use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
    use std::sync::Arc;

    use parking_lot::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    /// The addresses a proxy was asked to connect to, in order, with a note
    /// for each login it turned down.
    pub type Asked = Arc<Mutex<Vec<String>>>;

    pub const LOGIN_REFUSED: &str = "login refused";

    /// A SOCKS5 proxy that carries each connection to where it was asked
    /// to. With a login it lets in only that username and password.
    pub async fn socks(login: Option<(&'static str, &'static str)>) -> (SocketAddr, Asked) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let asked = Asked::default();
        let seen = asked.clone();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let seen = seen.clone();
                tokio::spawn(async move {
                    let _ = carry(client, login, seen).await;
                });
            }
        });
        (address, asked)
    }

    async fn carry(
        mut client: TcpStream,
        login: Option<(&'static str, &'static str)>,
        asked: Asked,
    ) -> std::io::Result<()> {
        let mut head = [0u8; 2];
        client.read_exact(&mut head).await?;
        let mut methods = vec![0u8; head[1] as usize];
        client.read_exact(&mut methods).await?;
        match login {
            None => client.write_all(&[5, 0]).await?,
            Some(_) if !methods.contains(&2) => return client.write_all(&[5, 0xff]).await,
            Some((username, password)) => {
                client.write_all(&[5, 2]).await?;
                let given_name = read_field(&mut client, 1).await?;
                let given_password = read_field(&mut client, 0).await?;
                if given_name != username.as_bytes() || given_password != password.as_bytes() {
                    asked.lock().push(LOGIN_REFUSED.into());
                    return client.write_all(&[1, 1]).await;
                }
                client.write_all(&[1, 0]).await?;
            }
        }

        let mut request = [0u8; 4];
        client.read_exact(&mut request).await?;
        let host = match request[3] {
            1 => {
                let mut ip = [0u8; 4];
                client.read_exact(&mut ip).await?;
                Ipv4Addr::from(ip).to_string()
            }
            4 => {
                let mut ip = [0u8; 16];
                client.read_exact(&mut ip).await?;
                format!("[{}]", Ipv6Addr::from(ip))
            }
            _ => String::from_utf8_lossy(&read_field(&mut client, 0).await?).into_owned(),
        };
        let target = format!("{host}:{}", client.read_u16().await?);
        asked.lock().push(target.clone());

        let mut server = match TcpStream::connect(&target).await {
            Ok(server) => server,
            Err(_) => return client.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]).await,
        };
        client.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
        Ok(())
    }

    /// A field that comes after its own length, past `skip` bytes.
    async fn read_field(client: &mut TcpStream, skip: usize) -> std::io::Result<Vec<u8>> {
        let mut head = vec![0u8; skip + 1];
        client.read_exact(&mut head).await?;
        let mut field = vec![0u8; head[skip] as usize];
        client.read_exact(&mut field).await?;
        Ok(field)
    }

    /// A server that answers whatever it is sent with `reply`, and notes
    /// what each caller sent first.
    pub async fn server(reply: Vec<u8>) -> (SocketAddr, Arc<Mutex<Vec<Vec<u8>>>>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let noted = heard.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let (reply, noted) = (reply.clone(), noted.clone());
                tokio::spawn(async move {
                    let mut sent = vec![0u8; 2048];
                    let length = socket.read(&mut sent).await.unwrap_or(0);
                    sent.truncate(length);
                    noted.lock().push(sent);
                    let _ = socket.write_all(&reply).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        (address, heard)
    }

    /// An HTTP reply with this body.
    pub fn http_reply(body: &[u8]) -> Vec<u8> {
        let mut reply =
            format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len())
                .into_bytes();
        reply.extend_from_slice(body);
        reply
    }

    /// Settings for a proxy at `address`.
    pub fn settings(address: SocketAddr, login: Option<(&str, &str)>) -> super::Proxy {
        super::Proxy {
            enabled: true,
            host: address.ip().to_string(),
            port: address.port(),
            username: login.map(|l| l.0.to_string()).unwrap_or_default(),
            password: login.map(|l| l.1.to_string()).unwrap_or_default(),
            only: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use percent_encoding::percent_decode_str;

    const QUICK: Duration = Duration::from_secs(3);

    fn proxy(host: &str, port: u16) -> Proxy {
        Proxy { enabled: true, host: host.into(), port, ..Default::default() }
    }

    fn with_login(username: &str, password: &str) -> Proxy {
        Proxy { username: username.into(), password: password.into(), ..proxy("proxy.example", 1080) }
    }

    #[test]
    fn the_address_is_built_from_the_fields() {
        assert_eq!(proxy("proxy.example", 1080).url(), "socks5://proxy.example:1080");
        assert_eq!(proxy("10.8.0.1", 9050).url(), "socks5://10.8.0.1:9050");
        assert_eq!(with_login("ada", "s3cret").url(), "socks5://ada:s3cret@proxy.example:1080");
        assert_eq!(proxy("proxy.example", 1080).check(), Ok(()));
        assert_eq!(with_login("ada", "s3cret").check(), Ok(()));
    }

    /// The engine reads a login as the address spells it and Greenhouse's own
    /// requests read it unescaped, so both must come to what was typed.
    #[test]
    fn punctuation_that_needs_no_escaping_reaches_the_proxy_as_typed() {
        let login = with_login("ada.l-1_x~", "p!ss$w&rd'(1)*+,-._~");
        assert_eq!(login.check(), Ok(()));

        let read = url::Url::parse(&login.url()).unwrap();
        assert_eq!(read.username(), login.username);
        assert_eq!(read.password(), Some(login.password.as_str()));
        let unescaped = percent_decode_str(read.password().unwrap()).decode_utf8().unwrap();
        assert_eq!(unescaped, login.password);
        assert_eq!((read.host_str(), read.port()), (Some("proxy.example"), Some(1080)));
    }

    /// A login never changes where the address points, whatever is in it.
    #[test]
    fn awkward_characters_are_escaped_and_then_turned_down() {
        for password in ["p@ss", "a:b", "a/b", "a#b", "a?b", "50%", "two words", "pä55", "a\\b"] {
            let login = with_login("ada", password);
            let read = url::Url::parse(&login.url()).unwrap();
            assert_eq!((read.host_str(), read.port()), (Some("proxy.example"), Some(1080)));
            let unescaped = percent_decode_str(read.password().unwrap()).decode_utf8().unwrap();
            assert_eq!(unescaped, password, "{password}");

            let refused = login.check().unwrap_err();
            assert!(refused.contains("proxy password"), "{password}: {refused}");
        }
        assert_eq!(with_login("ada", "p@ss").url(), "socks5://ada:p%40ss@proxy.example:1080");
        let refused = with_login("a d a", "secret").check().unwrap_err();
        assert_eq!(
            refused,
            "The engine cannot send a space in a proxy username. Use a username without it."
        );
        let refused = with_login("ada", "p@ss").check().unwrap_err();
        assert!(refused.contains("the character @"), "{refused}");
    }

    #[test]
    fn settings_that_cannot_reach_a_proxy_are_turned_down() {
        assert!(proxy("", 1080).check().unwrap_err().contains("host name"));
        assert!(proxy("proxy.example", 0).check().unwrap_err().contains("port"));
        for host in ["::1", "[::1]", "2001:db8::1"] {
            assert!(proxy(host, 1080).check().unwrap_err().contains("IPv6"), "{host}");
        }
        let not_hosts =
            ["proxy.example/path", "ada@proxy.example", "two words", "socks5://proxy.example", "proxy.example:9"];
        for host in not_hosts {
            let refused = proxy(host, 1080).check().unwrap_err();
            assert!(refused.contains("is not a host name"), "{host}: {refused}");
        }
        assert!(with_login("ada", "").check().unwrap_err().contains("needs a password"));
        assert!(with_login("", "secret").check().unwrap_err().contains("needs a username"));
        assert!(with_login("ada", &"x".repeat(256)).check().unwrap_err().contains("255"));
    }

    #[test]
    fn what_was_typed_is_trimmed_and_checked_only_while_the_proxy_is_on() {
        let mut off = Proxy { host: "  ".into(), username: " ada ".into(), ..Default::default() };
        assert_eq!(off.tidy(), Ok(()));
        assert_eq!((off.host.as_str(), off.username.as_str()), ("", "ada"));

        let mut on = Proxy { enabled: true, host: " proxy.example ".into(), ..Default::default() };
        assert_eq!(on.tidy(), Ok(()));
        assert_eq!(on.url(), "socks5://proxy.example:1080");

        let mut empty = Proxy { enabled: true, ..Default::default() };
        assert!(empty.tidy().is_err());
    }

    #[test]
    fn a_proxy_that_is_off_routes_nothing() {
        let off = Proxy { host: "proxy.example".into(), ..Default::default() };
        let (route, warnings) = route(&off).unwrap();
        assert!(route.is_none());
        assert!(warnings.is_empty());
        assert_eq!(InUse::of(None), InUse { active: false, only: false });
    }

    #[test]
    fn a_proxy_that_is_on_is_what_the_engine_is_given() {
        let (found, warnings) = route(&with_login("ada", "s3cret")).unwrap();
        let found = found.unwrap();
        assert_eq!(found.url, "socks5://ada:s3cret@proxy.example:1080");
        assert!(!found.only);
        assert!(warnings.is_empty());

        let strict = Proxy { only: true, ..proxy("proxy.example", 1080) };
        let (found, warnings) = route(&strict).unwrap();
        assert_eq!(found.as_ref().unwrap().only, ONLY_SUPPORTED);
        assert_eq!(warnings.is_empty(), ONLY_SUPPORTED);
        assert_eq!(InUse::of(found.as_ref()), InUse { active: true, only: ONLY_SUPPORTED });
    }

    /// A proxy that is wanted but unusable must not be skipped over.
    #[test]
    fn settings_that_cannot_be_used_lead_nowhere_rather_than_around_the_proxy() {
        let (found, warnings) = route(&with_login("ada", "p@ss")).unwrap();
        assert_eq!(found.unwrap().url, NOWHERE);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("blocked"), "{}", warnings[0]);
        assert!(!warnings[0].contains("p@ss"));
    }

    #[test]
    fn a_login_is_taken_out_of_any_address_in_a_message() {
        let said = "error parsing proxy url socks5://ada:s3cret@proxy.example:1080: missing port";
        assert_eq!(
            scrub(said),
            "error parsing proxy url socks5://proxy.example:1080: missing port"
        );
        assert_eq!(
            scrub("via SOCKS5H://a:p@ss@h:1/ and socks5://b:q@i:2"),
            "via SOCKS5H://h:1/ and socks5://i:2"
        );
        let plain = "error sending request for url (http://tracker.example/announce?passkey=1)";
        assert_eq!(scrub(plain), plain);
        assert_eq!(scrub("socks5://proxy.example:1080 refused"), "socks5://proxy.example:1080 refused");
    }

    #[test]
    fn the_password_is_left_out_when_settings_are_printed() {
        let printed = format!("{:?}", with_login("ada", "s3cret"));
        assert!(printed.contains("ada") && !printed.contains("s3cret"), "{printed}");
    }

    /// A reply for the interface is read by `ProxyTest` in `src/lib/types.ts`.
    #[test]
    fn a_test_reports_in_the_agreed_shape() {
        let passed = ProxyTest { status: "ok", asked_for_login: true, ms: Some(12) };
        assert_eq!(
            serde_json::to_value(&passed).unwrap(),
            serde_json::json!({ "status": "ok", "asked_for_login": true, "ms": 12 })
        );
        let sent = serde_json::json!({
            "enabled": true, "host": "proxy.example", "port": 1080,
            "username": "ada", "password": "s3cret", "only": false
        });
        assert_eq!(serde_json::from_value::<Proxy>(sent).unwrap(), with_login("ada", "s3cret"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_proxy_without_a_login_is_reachable() {
        let (address, asked) = fake::socks(None).await;

        let plain = test(&fake::settings(address, None), QUICK).await;
        assert_eq!((plain.status, plain.asked_for_login), ("ok", false));
        assert!(plain.ms.is_some());

        // It takes a login it never asks for.
        let with = test(&fake::settings(address, Some(("ada", "s3cret"))), QUICK).await;
        assert_eq!((with.status, with.asked_for_login), ("ok", false));
        assert!(asked.lock().is_empty(), "the test asked the proxy to connect somewhere");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_proxy_with_a_login_takes_the_right_one_only() {
        let (address, asked) = fake::socks(Some(("ada", "s3cret"))).await;

        let right = test(&fake::settings(address, Some(("ada", "s3cret"))), QUICK).await;
        assert_eq!((right.status, right.asked_for_login), ("ok", true));

        let wrong = test(&fake::settings(address, Some(("ada", "guess"))), QUICK).await;
        assert_eq!((wrong.status, wrong.ms), ("login_refused", None));

        let none = test(&fake::settings(address, None), QUICK).await;
        assert_eq!(none.status, "login_needed");
        assert_eq!(*asked.lock(), [fake::LOGIN_REFUSED]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn something_that_is_not_a_proxy_is_told_apart() {
        let (web, _) = fake::server(b"HTTP/1.1 400 Bad Request\r\n\r\n".to_vec()).await;
        assert_eq!(test(&fake::settings(web, None), QUICK).await.status, "not_socks");

        let (closes, _) = fake::server(Vec::new()).await;
        assert_eq!(test(&fake::settings(closes, None), QUICK).await.status, "not_socks");

        // Takes the connection and then says nothing.
        let quiet = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = quiet.local_addr().unwrap();
        let held = tokio::spawn(async move {
            let mut kept = Vec::new();
            while let Ok((socket, _)) = quiet.accept().await {
                kept.push(socket);
            }
        });
        let silent = test(&fake::settings(address, None), Duration::from_millis(400)).await;
        assert_eq!(silent.status, "not_socks");
        held.abort();

        let (other_login, _) = fake::server(vec![5, 1]).await;
        let asked = test(&fake::settings(other_login, Some(("ada", "s3cret"))), QUICK).await;
        assert_eq!(asked.status, "login_unsupported");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_proxy_that_is_not_there_is_refused_or_not_found() {
        let gone = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = gone.local_addr().unwrap();
        drop(gone);
        assert_eq!(test(&fake::settings(address, None), QUICK).await.status, "refused");

        // A label this long is no name, so nothing is asked of a name server.
        let no_name = proxy(&format!("{}.example", "x".repeat(70)), 1080);
        assert_eq!(test(&no_name, QUICK).await.status, "not_found");
    }
}
