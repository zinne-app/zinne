//! The in-memory token cache: tokens per resolved settings, the browser
//! sign-ins under way, single flight per settings, and the change counter
//! the editor polls.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use zinne_core::model::OAuth2;
use zinne_core::vars::VarContext;

use super::{Answer, Resolved};

/// A cached token is fetched again this long before its `expires_in` ends,
/// so it doesn't expire on the way to the server.
const REFRESH_MARGIN: Duration = Duration::from_secs(30);

/// What the cache holds for one set of settings: an access token, a refresh
/// token, or both.
struct Cached {
    /// `None` once it expired or the server refused it.
    token: Option<String>,
    /// `None`: the server gave no `expires_in`; kept until a 401 or restart.
    refresh_at: Option<Instant>,
    /// When the server said the token expires, for the status line.
    expires_at: Option<Instant>,
    refresh_token: Option<String>,
    /// Which [`store`] put it here, so a caller that waited on another's
    /// fetch can tell it ended with a token.
    stored: u64,
}

impl Cached {
    fn usable_token(&self, now: Instant) -> Option<&str> {
        if self.refresh_at.is_some_and(|at| now >= at) {
            return None;
        }
        self.token.as_deref()
    }
}

fn lock<T>(m: &'static Mutex<T>) -> MutexGuard<'static, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn cache() -> &'static Mutex<HashMap<Resolved, Cached>> {
    static CACHE: OnceLock<Mutex<HashMap<Resolved, Cached>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Counts [`store`] calls, to stamp each entry.
static STORES: AtomicU64 = AtomicU64::new(0);

fn changed() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// Bumped on every cache change (insert, refresh, forget, clear), for the
/// editor.
pub fn token_generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

/// The usable access token cached for `key`, and the refresh token held for
/// it. An expired access token is dropped on the way.
pub(super) fn cached(key: &Resolved) -> (Option<String>, Option<String>) {
    let mut map = lock(cache());
    let Some(entry) = map.get_mut(key) else {
        return (None, None);
    };
    let token = entry.usable_token(Instant::now()).map(str::to_string);
    if token.is_none() && entry.token.is_some() {
        entry.token = None;
        if entry.refresh_token.is_none() {
            map.remove(key);
        }
        changed();
    }
    let refresh = map.get(key).and_then(|e| e.refresh_token.clone());
    (token, refresh)
}

/// The refresh token held for `key`.
pub(super) fn held_refresh_token(key: &Resolved) -> Option<String> {
    lock(cache()).get(key)?.refresh_token.clone()
}

/// Where a token answer came from: the full grant or a refresh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Obtained {
    Grant,
    Refresh,
}

/// Caches `answer` for `key`. A full grant's answer replaces the refresh
/// token held; a refresh answer without a new one keeps it (RFC 6749 §6).
pub(super) fn store(key: &Resolved, answer: Answer, from: Obtained) {
    let now = Instant::now();
    let life = answer.expires_in.map(Duration::from_secs);
    let mut map = lock(cache());
    let held = map.remove(key).and_then(|e| e.refresh_token);
    let refresh_token = match from {
        Obtained::Grant => answer.refresh_token,
        Obtained::Refresh => answer.refresh_token.or(held),
    };
    map.insert(
        key.clone(),
        Cached {
            token: Some(answer.token),
            // A short-lived token is used once rather than never.
            refresh_at: life.map(|life| now + life.saturating_sub(REFRESH_MARGIN.min(life / 2))),
            expires_at: life.map(|life| now + life),
            refresh_token,
            stored: STORES.fetch_add(1, Ordering::Relaxed) + 1,
        },
    );
    changed();
}

/// Which [`store`] put `key`'s entry in the cache; `None` when there is none.
pub(super) fn stored(key: &Resolved) -> Option<u64> {
    lock(cache()).get(key).map(|e| e.stored)
}

/// Drops the refresh token held for `key`: the server refused it.
pub(super) fn drop_refresh_token(key: &Resolved) {
    let mut map = lock(cache());
    if let Some(entry) = map.get_mut(key) {
        entry.refresh_token = None;
        if entry.token.is_none() {
            map.remove(key);
        }
        changed();
    }
}

/// Drops every cached token, so each OAuth 2.0 request fetches a new one.
pub fn clear_token_cache() {
    lock(cache()).clear();
    changed();
}

/// Drops the access token cached for `key`, keeping the refresh token: the
/// server refused it, so the next send refreshes.
pub(crate) fn forget(key: &Resolved) {
    let mut map = lock(cache());
    if let Some(entry) = map.get_mut(key) {
        entry.token = None;
        if entry.refresh_token.is_none() {
            map.remove(key);
        }
        changed();
    }
}

/// What the cache holds for some OAuth 2.0 settings, for the editor's status
/// line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokenStatus {
    None,
    /// A browser sign-in for these settings is under way.
    SigningIn,
    /// The access token expired or was refused, a refresh token remains.
    RefreshOnly,
    /// A usable access token. `expires_in`: until the server said it expires,
    /// `None` when it didn't say.
    Held {
        expires_in: Option<Duration>,
        refresh_token: bool,
    },
}

/// The token status for `o` resolved against `vars`, as a send would resolve
/// it. Never sends anything.
pub fn token_status(o: &OAuth2, vars: &VarContext) -> TokenStatus {
    status(&Resolved::new(o, vars, &mut Vec::new()))
}

/// The token status for `key`.
pub(super) fn status(key: &Resolved) -> TokenStatus {
    if lock(signing_in()).contains(key) {
        return TokenStatus::SigningIn;
    }
    let map = lock(cache());
    let Some(entry) = map.get(key) else {
        return TokenStatus::None;
    };
    let now = Instant::now();
    match (entry.usable_token(now), &entry.refresh_token) {
        (Some(_), refresh) => TokenStatus::Held {
            expires_in: entry.expires_at.map(|at| at.saturating_duration_since(now)),
            refresh_token: refresh.is_some(),
        },
        (None, Some(_)) => TokenStatus::RefreshOnly,
        (None, None) => TokenStatus::None,
    }
}

/// Drops the access and refresh token cached for `o` resolved against `vars`.
pub fn clear_token(o: &OAuth2, vars: &VarContext) {
    let key = Resolved::new(o, vars, &mut Vec::new());
    if lock(cache()).remove(&key).is_some() {
        changed();
    }
}

/// Settings whose browser sign-in is under way.
fn signing_in() -> &'static Mutex<HashSet<Resolved>> {
    static SET: OnceLock<Mutex<HashSet<Resolved>>> = OnceLock::new();
    SET.get_or_init(Default::default)
}

/// Marks `key` as signing in until dropped. Held by the authorization code
/// grant's browser step.
pub(super) struct SigningIn(Resolved);

impl SigningIn {
    pub(super) fn begin(key: &Resolved) -> SigningIn {
        lock(signing_in()).insert(key.clone());
        changed();
        SigningIn(key.clone())
    }
}

impl Drop for SigningIn {
    fn drop(&mut self) {
        lock(signing_in()).remove(&self.0);
        changed();
    }
}

type Flights = HashMap<Resolved, Arc<tokio::sync::Mutex<()>>>;

fn flights() -> &'static Mutex<Flights> {
    static FLIGHTS: OnceLock<Mutex<Flights>> = OnceLock::new();
    FLIGHTS.get_or_init(Default::default)
}

/// One key's fetch lock: callers for the same settings fetch one at a time,
/// so a later one finds the earlier one's token in the cache.
pub(super) struct Flight {
    key: Resolved,
    pub(super) lock: Arc<tokio::sync::Mutex<()>>,
}

impl Flight {
    pub(super) fn join(key: &Resolved) -> Flight {
        let lock = lock(flights()).entry(key.clone()).or_default().clone();
        Flight {
            key: key.clone(),
            lock,
        }
    }
}

impl Drop for Flight {
    fn drop(&mut self) {
        let mut map = lock(flights());
        // Only the map and this flight hold it: nobody else is waiting.
        if Arc::strong_count(&self.lock) == 2 {
            map.remove(&self.key);
        }
    }
}

#[cfg(test)]
mod tests {
    use zinne_core::model::ClientAuth;

    use super::super::ResolvedGrant;
    use super::*;

    fn key(name: &str) -> Resolved {
        Resolved {
            token_url: format!("http://cache-test/{name}"),
            client_id: "id".into(),
            client_secret: String::new(),
            scope: String::new(),
            client_auth: ClientAuth::Basic,
            grant: ResolvedGrant::ClientCredentials,
        }
    }

    fn answer(token: &str, refresh_token: Option<&str>) -> Answer {
        Answer {
            token: token.into(),
            expires_in: None,
            refresh_token: refresh_token.map(str::to_string),
        }
    }

    #[test]
    fn full_grant_replaces_the_refresh_token() {
        let k = key("full");
        store(&k, answer("t1", Some("r1")), Obtained::Grant);
        store(&k, answer("t2", None), Obtained::Grant);
        assert_eq!(held_refresh_token(&k), None);
        assert_eq!(cached(&k).0.as_deref(), Some("t2"));
    }

    #[test]
    fn refresh_answer_without_one_keeps_the_refresh_token() {
        let k = key("refresh");
        store(&k, answer("t1", Some("r1")), Obtained::Grant);
        store(&k, answer("t2", None), Obtained::Refresh);
        assert_eq!(held_refresh_token(&k).as_deref(), Some("r1"));
        store(&k, answer("t3", Some("r2")), Obtained::Refresh);
        assert_eq!(held_refresh_token(&k).as_deref(), Some("r2"));
    }
}
