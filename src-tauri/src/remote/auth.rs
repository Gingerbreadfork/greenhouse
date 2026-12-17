//! Who may use remote control: the password, the sessions a login hands out,
//! and the addresses turned away after too many wrong tries.

use std::collections::HashMap;
use std::net::IpAddr;
use std::num::NonZeroU32;
use std::path::Path;
use std::time::{Duration, Instant};

use ring::rand::{SecureRandom, SystemRandom};
use ring::{digest, hmac, pbkdf2};
use serde::{Deserialize, Serialize};

/// Rounds of PBKDF2 a new password is hashed with.
pub const ROUNDS: u32 = if cfg!(test) { 2_000 } else { 600_000 };
const SCHEME: &str = "pbkdf2-sha256";
const SALT_LEN: usize = 16;
const HASH_LEN: usize = digest::SHA256_OUTPUT_LEN;

/// The shortest password that is taken.
pub const SHORTEST_PASSWORD: usize = 8;
/// The longest password or username that is hashed.
pub const LONGEST_LOGIN: usize = 1024;

/// How long a session lasts without being used.
pub const SESSION_IDLE: Duration = Duration::from_secs(60 * 60);
/// The most sessions kept at once. The one unused longest makes room.
pub const MOST_SESSIONS: usize = 64;

/// Wrong logins from one address before it is turned away.
pub const TRIES: u32 = 5;
/// How long an address is turned away for.
pub const LOCKED_FOR: Duration = Duration::from_secs(30 * 60);
/// The most addresses whose tries are remembered.
const MOST_ADDRESSES: usize = 1024;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).ok())
        .collect()
}

/// Bytes from the operating system's random source.
fn random<const N: usize>() -> Option<[u8; N]> {
    let mut bytes = [0u8; N];
    SystemRandom::new().fill(&mut bytes).ok()?;
    Some(bytes)
}

/// The password as it is kept: a salted hash that is slow to try guesses on.
#[derive(Serialize, Deserialize, Clone)]
pub struct Password {
    scheme: String,
    rounds: u32,
    salt: String,
    hash: String,
}

impl Password {
    /// Hashes a new password with a salt of its own.
    pub fn new(password: &str) -> Result<Self, String> {
        if password.chars().count() < SHORTEST_PASSWORD {
            return Err(format!("A password needs at least {SHORTEST_PASSWORD} characters."));
        }
        if password.len() > LONGEST_LOGIN {
            return Err("That password is too long.".into());
        }
        let salt: [u8; SALT_LEN] =
            random().ok_or("The system gave no random numbers to make a password with.")?;
        let rounds = NonZeroU32::new(ROUNDS).ok_or("no rounds")?;
        let mut hash = [0u8; HASH_LEN];
        pbkdf2::derive(pbkdf2::PBKDF2_HMAC_SHA256, rounds, &salt, password.as_bytes(), &mut hash);
        Ok(Self { scheme: SCHEME.into(), rounds: ROUNDS, salt: hex(&salt), hash: hex(&hash) })
    }

    /// Whether this is the password, compared in constant time.
    pub fn matches(&self, password: &str) -> bool {
        let (Some(salt), Some(hash), Some(rounds)) =
            (unhex(&self.salt), unhex(&self.hash), NonZeroU32::new(self.rounds))
        else {
            return false;
        };
        password.len() <= LONGEST_LOGIN
            && pbkdf2::verify(pbkdf2::PBKDF2_HMAC_SHA256, rounds, &salt, password.as_bytes(), &hash)
                .is_ok()
    }

    /// Whether a record read from disk is one this version made.
    fn usable(&self) -> bool {
        self.scheme == SCHEME
            && self.rounds > 0
            && unhex(&self.salt).is_some_and(|salt| salt.len() == SALT_LEN)
            && unhex(&self.hash).is_some_and(|hash| hash.len() == HASH_LEN)
    }

    pub fn load(file: &Path) -> Option<Self> {
        let record: Self = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
        record.usable().then_some(record)
    }

    /// Writes the record where only the user who runs Greenhouse can read it.
    pub fn save(&self, file: &Path) -> std::io::Result<()> {
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let mut tmp = file.as_os_str().to_os_string();
        tmp.push(".tmp");
        let _ = std::fs::remove_file(&tmp);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let json = serde_json::to_vec_pretty(self)?;
        std::io::Write::write_all(&mut options.open(&tmp)?, &json)?;
        std::fs::rename(&tmp, file)
    }
}

/// Compares names without the time taken saying how much of one matched.
pub struct Names(hmac::Key);

impl Names {
    pub fn new() -> Self {
        let key = random::<32>().unwrap_or([0x5a; 32]);
        Self(hmac::Key::new(hmac::HMAC_SHA256, &key))
    }

    pub fn same(&self, a: &str, b: &str) -> bool {
        let tag = hmac::sign(&self.0, a.as_bytes());
        hmac::verify(&self.0, b.as_bytes(), tag.as_ref()).is_ok()
    }
}

/// The sessions that are logged in. An id is kept only as its hash.
#[derive(Default)]
pub struct Sessions {
    last_used: HashMap<[u8; HASH_LEN], Instant>,
}

fn key_of(id: &str) -> [u8; HASH_LEN] {
    let mut key = [0u8; HASH_LEN];
    key.copy_from_slice(digest::digest(&digest::SHA256, id.as_bytes()).as_ref());
    key
}

impl Sessions {
    /// Opens a session and returns its id, 256 random bits as hex.
    pub fn open(&mut self, now: Instant) -> Option<String> {
        self.expire(now);
        if self.last_used.len() >= MOST_SESSIONS {
            let oldest = self.last_used.iter().min_by_key(|(_, used)| **used).map(|(key, _)| *key);
            if let Some(oldest) = oldest {
                self.last_used.remove(&oldest);
            }
        }
        let id = hex(&random::<32>()?);
        self.last_used.insert(key_of(&id), now);
        Some(id)
    }

    /// Whether an id belongs to a session that is still open, which counts
    /// as using it.
    pub fn check(&mut self, id: &str, now: Instant) -> bool {
        self.expire(now);
        match self.last_used.get_mut(&key_of(id)) {
            Some(used) => {
                *used = now;
                true
            }
            None => false,
        }
    }

    pub fn close(&mut self, id: &str) {
        self.last_used.remove(&key_of(id));
    }

    pub fn clear(&mut self) {
        self.last_used.clear();
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.last_used.len()
    }

    fn expire(&mut self, now: Instant) {
        self.last_used.retain(|_, used| now.saturating_duration_since(*used) < SESSION_IDLE);
    }
}

struct Tried {
    failures: u32,
    last: Instant,
    locked_until: Option<Instant>,
}

/// Wrong logins counted by the address they came from.
#[derive(Default)]
pub struct Lockouts {
    tried: HashMap<IpAddr, Tried>,
}

impl Lockouts {
    /// Whether an address is being turned away.
    pub fn locked(&self, address: IpAddr, now: Instant) -> bool {
        self.tried
            .get(&address)
            .and_then(|tried| tried.locked_until)
            .is_some_and(|until| now < until)
    }

    /// Counts a wrong login. Too many in a row turn the address away.
    pub fn failed(&mut self, address: IpAddr, now: Instant) {
        if !self.tried.contains_key(&address) && self.tried.len() >= MOST_ADDRESSES {
            self.make_room(now);
        }
        let tried = self
            .tried
            .entry(address)
            .or_insert(Tried { failures: 0, last: now, locked_until: None });
        if now.saturating_duration_since(tried.last) >= LOCKED_FOR {
            tried.failures = 0;
        }
        tried.failures += 1;
        tried.last = now;
        if tried.failures >= TRIES {
            tried.failures = 0;
            tried.locked_until = Some(now + LOCKED_FOR);
        }
    }

    pub fn succeeded(&mut self, address: IpAddr) {
        self.tried.remove(&address);
    }

    pub fn clear(&mut self) {
        self.tried.clear();
    }

    /// Drops what no longer matters, or else the address heard from longest ago.
    fn make_room(&mut self, now: Instant) {
        self.tried.retain(|_, tried| {
            tried.locked_until.is_some_and(|until| now < until)
                || now.saturating_duration_since(tried.last) < LOCKED_FOR
        });
        if self.tried.len() >= MOST_ADDRESSES {
            let oldest = self.tried.iter().min_by_key(|(_, tried)| tried.last).map(|(ip, _)| *ip);
            if let Some(oldest) = oldest {
                self.tried.remove(&oldest);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("gh-remote-auth-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_password_is_kept_as_a_salted_hash_and_checked_against_it() {
        let kept = Password::new("correct horse").unwrap();
        assert!(kept.matches("correct horse"));
        assert!(!kept.matches("correct horsf"));
        assert!(!kept.matches(""));

        let json = serde_json::to_string(&kept).unwrap();
        assert!(!json.contains("correct horse"));
        // The same password hashes differently each time it is set.
        let again = Password::new("correct horse").unwrap();
        assert_ne!(kept.salt, again.salt);
        assert_ne!(kept.hash, again.hash);
    }

    #[test]
    fn the_hash_is_pbkdf2_with_hmac_sha256() {
        // RFC 7914, section 11: "passwd" with the salt "salt", one round.
        let known = Password {
            scheme: SCHEME.into(),
            rounds: 1,
            salt: hex(b"salt"),
            hash: "55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc".into(),
        };
        assert!(known.matches("passwd"));
        assert!(!known.matches("passwe"));
    }

    #[test]
    fn a_short_or_endless_password_is_refused() {
        assert!(Password::new("seven77").is_err());
        assert!(Password::new("eight888").is_ok());
        assert!(Password::new(&"x".repeat(LONGEST_LOGIN + 1)).is_err());
    }

    #[test]
    fn the_record_survives_a_restart_and_a_broken_one_counts_as_none() {
        let file = scratch("record").join("config").join("remote-password.json");
        let kept = Password::new("correct horse").unwrap();
        kept.save(&file).unwrap();
        // Saved again over itself, as a changed password is.
        kept.save(&file).unwrap();
        assert!(Password::load(&file).unwrap().matches("correct horse"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        std::fs::write(&file, r#"{"scheme":"plain","rounds":1,"salt":"00","hash":"00"}"#).unwrap();
        assert!(Password::load(&file).is_none());
        std::fs::write(&file, "not json").unwrap();
        assert!(Password::load(&file).is_none());
    }

    #[test]
    fn names_are_compared_whole() {
        let names = Names::new();
        assert!(names.same("ada", "ada"));
        assert!(!names.same("ada", "adb"));
        assert!(!names.same("ada", "ad"));
        assert!(!names.same("", "ada"));
    }

    #[test]
    fn a_session_id_is_long_and_random_and_dies_when_unused() {
        let mut sessions = Sessions::default();
        let start = Instant::now();
        let one = sessions.open(start).unwrap();
        let two = sessions.open(start).unwrap();
        assert_eq!(one.len(), 64);
        assert_ne!(one, two);

        assert!(sessions.check(&one, start + SESSION_IDLE / 2));
        // Used halfway, so it lasts as long again. The other was not.
        let later = start + SESSION_IDLE + Duration::from_secs(1);
        assert!(sessions.check(&one, later));
        assert!(!sessions.check(&two, later));
        assert!(!sessions.check("", later));

        sessions.close(&one);
        assert!(!sessions.check(&one, later));
    }

    #[test]
    fn the_session_unused_longest_makes_room_for_a_new_one() {
        let mut sessions = Sessions::default();
        let start = Instant::now();
        let first = sessions.open(start).unwrap();
        let second = sessions.open(start + Duration::from_secs(1)).unwrap();
        for n in 2..MOST_SESSIONS {
            sessions.open(start + Duration::from_secs(n as u64)).unwrap();
        }
        assert_eq!(sessions.len(), MOST_SESSIONS);

        let now = start + Duration::from_secs(600);
        assert!(sessions.check(&first, now));
        sessions.open(now).unwrap();
        assert_eq!(sessions.len(), MOST_SESSIONS);
        assert!(sessions.check(&first, now));
        assert!(!sessions.check(&second, now));

        sessions.clear();
        assert!(!sessions.check(&first, now));
    }

    #[test]
    fn an_address_is_turned_away_after_five_wrong_tries_and_let_back_later() {
        let mut lockouts = Lockouts::default();
        let start = Instant::now();
        let bad: IpAddr = "192.168.1.9".parse().unwrap();
        let other: IpAddr = "192.168.1.10".parse().unwrap();
        for _ in 0..TRIES - 1 {
            lockouts.failed(bad, start);
            assert!(!lockouts.locked(bad, start));
        }
        lockouts.failed(bad, start);
        assert!(lockouts.locked(bad, start));
        assert!(!lockouts.locked(other, start));
        assert!(lockouts.locked(bad, start + LOCKED_FOR - Duration::from_secs(1)));
        assert!(!lockouts.locked(bad, start + LOCKED_FOR));
    }

    #[test]
    fn a_right_login_or_a_long_pause_starts_the_count_again() {
        let mut lockouts = Lockouts::default();
        let start = Instant::now();
        let address: IpAddr = "::1".parse().unwrap();
        for _ in 0..TRIES - 1 {
            lockouts.failed(address, start);
        }
        lockouts.succeeded(address);
        lockouts.failed(address, start);
        assert!(!lockouts.locked(address, start));

        for _ in 0..TRIES - 2 {
            lockouts.failed(address, start);
        }
        // The last try comes long after the others.
        lockouts.failed(address, start + LOCKED_FOR);
        assert!(!lockouts.locked(address, start + LOCKED_FOR));
    }

    #[test]
    fn the_count_of_addresses_is_bounded() {
        let mut lockouts = Lockouts::default();
        let start = Instant::now();
        for n in 0..(MOST_ADDRESSES as u32 + 50) {
            lockouts.failed(IpAddr::V4(n.into()), start + Duration::from_millis(u64::from(n)));
        }
        assert!(lockouts.tried.len() <= MOST_ADDRESSES);
    }
}
