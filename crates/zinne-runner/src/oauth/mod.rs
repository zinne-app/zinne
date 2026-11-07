//! OAuth 2.0 (RFC 6749): fetching a token before a request is sent with the
//! client credentials or password grant, keeping it in memory until it is
//! about to expire, and refreshing it with a refresh token when one is held.
//!
//! Tokens are never written anywhere: the cache lives as long as the
//! process, so the app and each `zinne-cli` run start without one.

mod request;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio_util::sync::CancellationToken;
use zinne_core::model::{ClientAuth, OAuth2, OAuth2Grant};
use zinne_core::vars::VarContext;
use zinne_http::{HttpEngine, HttpError, PreparedRequest};
use zinne_script::{ExchangeStatus, Phase, REDACTED, ScriptExchange};

use crate::run::RunError;
use request::{grant_request, refresh_request};

/// A cached token is fetched again this long before its `expires_in` ends,
/// so it doesn't expire on the way to the server.
const REFRESH_MARGIN: Duration = Duration::from_secs(30);

/// What the Timeline names the token request after.
pub const TOKEN_ORIGIN: &str = "OAuth 2.0 token";

/// What the Timeline names the refresh token request after.
pub const REFRESH_ORIGIN: &str = "OAuth 2.0 token refresh";

/// The grant's own settings with their variables resolved.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ResolvedGrant {
    ClientCredentials,
    AuthorizationCode {
        auth_url: String,
        redirect_uri: String,
        pkce: bool,
    },
    Password {
        username: String,
        password: String,
    },
}

/// OAuth 2.0 settings with their variables resolved. Also the cache key: a
/// token belongs to exactly these settings.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Resolved {
    token_url: String,
    client_id: String,
    client_secret: String,
    scope: String,
    client_auth: ClientAuth,
    grant: ResolvedGrant,
}

impl Resolved {
    /// Interpolates `o`, adding unresolved names to `unresolved` once each.
    pub(crate) fn new(o: &OAuth2, vars: &VarContext, unresolved: &mut Vec<String>) -> Resolved {
        let mut text = |s: &str| {
            let out = vars.interpolate(s);
            for name in out.unresolved {
                if !unresolved.contains(&name) {
                    unresolved.push(name);
                }
            }
            out.text
        };
        let mut token_url = text(&o.token_url).trim().to_string();
        if !token_url.is_empty() && !token_url.contains("://") {
            token_url = format!("http://{token_url}");
        }
        let client_id = text(&o.client_id);
        let client_secret = text(&o.client_secret);
        let scope = text(&o.scope).trim().to_string();
        let grant = match &o.grant {
            OAuth2Grant::ClientCredentials => ResolvedGrant::ClientCredentials,
            OAuth2Grant::AuthorizationCode {
                auth_url,
                redirect_uri,
                pkce,
            } => ResolvedGrant::AuthorizationCode {
                auth_url: text(auth_url).trim().to_string(),
                redirect_uri: text(redirect_uri).trim().to_string(),
                pkce: *pkce,
            },
            OAuth2Grant::Password { username, password } => ResolvedGrant::Password {
                username: text(username),
                password: text(password),
            },
        };
        Resolved {
            token_url,
            client_id,
            client_secret,
            scope,
            client_auth: o.client_auth,
            grant,
        }
    }

    /// The secret parts of the settings, for masking.
    pub(crate) fn secrets(&self) -> impl Iterator<Item = &str> {
        let password = match &self.grant {
            ResolvedGrant::Password { password, .. } => Some(password.as_str()),
            _ => None,
        };
        [Some(self.client_secret.as_str()), password]
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
    }
}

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
fn cached(key: &Resolved) -> (Option<String>, Option<String>) {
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

/// Caches `answer` for `key`. Without a new refresh token the one held is
/// kept (RFC 6749 §6).
fn store(key: &Resolved, answer: Answer) {
    let now = Instant::now();
    let life = answer.expires_in.map(Duration::from_secs);
    let mut map = lock(cache());
    let held = map.remove(key).and_then(|e| e.refresh_token);
    map.insert(
        key.clone(),
        Cached {
            token: Some(answer.token),
            // A short-lived token is used once rather than never.
            refresh_at: life.map(|life| now + life.saturating_sub(REFRESH_MARGIN.min(life / 2))),
            expires_at: life.map(|life| now + life),
            refresh_token: answer.refresh_token.or(held),
        },
    );
    changed();
}

/// Drops the refresh token held for `key`: the server refused it.
fn drop_refresh_token(key: &Resolved) {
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
    let key = Resolved::new(o, vars, &mut Vec::new());
    if lock(signing_in()).contains(&key) {
        return TokenStatus::SigningIn;
    }
    let map = lock(cache());
    let Some(entry) = map.get(&key) else {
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
#[allow(dead_code)]
pub(crate) struct SigningIn(Resolved);

#[allow(dead_code)]
impl SigningIn {
    pub(crate) fn begin(key: &Resolved) -> SigningIn {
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
struct Flight {
    key: Resolved,
    lock: Arc<tokio::sync::Mutex<()>>,
}

impl Flight {
    fn join(key: &Resolved) -> Flight {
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

/// A token, the token requests sent for it (none on a cache hit), and the
/// secrets they carried beyond the settings' own (the refresh token).
pub(crate) struct Fetched {
    pub token: String,
    pub exchanges: Vec<ScriptExchange>,
    pub secrets: Vec<String>,
}

/// A failed token fetch, and the token requests sent for it.
pub(crate) struct Failed {
    pub error: RunError,
    pub exchanges: Vec<ScriptExchange>,
}

fn auth_error(message: impl Into<String>) -> RunError {
    RunError::Auth(message.into())
}

/// The cached token for `o`, else one from the refresh token, else one from
/// the full grant. One fetch per settings at a time.
pub(crate) async fn token(
    o: &Resolved,
    engine: &HttpEngine,
    timeout: Option<Duration>,
    skip_tls_verify: bool,
    cancel: &CancellationToken,
) -> Result<Fetched, Box<Failed>> {
    let mut exchanges = Vec::new();
    let hit = |token, refresh: Option<String>, exchanges| Fetched {
        token,
        exchanges,
        secrets: refresh.into_iter().collect(),
    };
    if let (Some(token), refresh) = cached(o) {
        return Ok(hit(token, refresh, exchanges));
    }

    let flight = Flight::join(o);
    let _turn = tokio::select! {
        turn = flight.lock.lock() => turn,
        () = cancel.cancelled() => {
            return Err(Box::new(Failed {
                error: RunError::Http(HttpError::Cancelled),
                exchanges,
            }));
        }
    };
    // Whoever held the lock may have just fetched one.
    let (token, mut refresh) = cached(o);
    if let Some(token) = token {
        return Ok(hit(token, refresh, exchanges));
    }

    let fail = |error, exchanges| Err(Box::new(Failed { error, exchanges }));
    if o.token_url.is_empty() {
        return fail(auth_error("OAuth 2.0 token URL is empty"), exchanges);
    }
    if url::Url::parse(&o.token_url).is_err() {
        let message = format!("OAuth 2.0 token URL is invalid: {}", o.token_url);
        return fail(auth_error(message), exchanges);
    }

    if let Some(held) = refresh.take() {
        let request = refresh_request(o, &held, timeout, skip_tls_verify);
        match exchange(request, REFRESH_ORIGIN, engine, cancel, &mut exchanges).await {
            Ok(answer) => {
                let token = answer.token.clone();
                store(o, answer);
                let (_, refresh) = cached(o);
                return Ok(hit(token, refresh, exchanges));
            }
            Err(e @ RunError::Http(HttpError::Cancelled)) => return fail(e, exchanges),
            // Refused or unreadable: the full grant runs instead.
            Err(_) => drop_refresh_token(o),
        }
    }

    if let ResolvedGrant::AuthorizationCode { .. } = o.grant {
        let message = "OAuth 2.0 authorization_code grant isn't supported yet";
        return fail(auth_error(message), exchanges);
    }
    let request = grant_request(o, timeout, skip_tls_verify);
    match exchange(request, TOKEN_ORIGIN, engine, cancel, &mut exchanges).await {
        Ok(answer) => {
            let token = answer.token.clone();
            store(o, answer);
            let (_, refresh) = cached(o);
            Ok(hit(token, refresh, exchanges))
        }
        Err(e) => fail(e, exchanges),
    }
}

/// A token endpoint's successful answer.
struct Answer {
    token: String,
    expires_in: Option<u64>,
    refresh_token: Option<String>,
}

/// Sends `request` to the token endpoint, adding it to `exchanges` (its
/// `Authorization` header redacted), and reads the answer.
async fn exchange(
    request: PreparedRequest,
    origin: &str,
    engine: &HttpEngine,
    cancel: &CancellationToken,
    exchanges: &mut Vec<ScriptExchange>,
) -> Result<Answer, RunError> {
    let mut exchange = ScriptExchange {
        phase: Phase::Pre,
        origin: origin.to_string(),
        method: request.method.clone(),
        url: request.url.clone(),
        headers: request
            .headers
            .iter()
            .map(|(n, v)| {
                let v = if n.eq_ignore_ascii_case("authorization") {
                    REDACTED.to_string()
                } else {
                    v.clone()
                };
                (n.clone(), v)
            })
            .collect(),
        outcome: Err(String::new()),
    };
    let sent = engine.send(request, cancel.clone()).await;
    let response = match sent {
        Ok(r) => {
            exchange.outcome = Ok(ExchangeStatus {
                status: r.status,
                reason: r.reason.clone(),
                elapsed: r.elapsed,
            });
            exchanges.push(exchange);
            r
        }
        Err(e) => {
            exchange.outcome = Err(e.to_string());
            exchanges.push(exchange);
            return Err(match e {
                HttpError::Cancelled => RunError::Http(HttpError::Cancelled),
                e => auth_error(format!("{origin} request failed: {e}")),
            });
        }
    };
    let json: Option<Value> = serde_json::from_slice(&response.body).ok();
    let field = |name: &str| {
        json.as_ref()
            .and_then(|j| j.get(name)?.as_str())
            .filter(|t| !t.is_empty())
            .map(str::to_string)
    };

    if !(200..300).contains(&response.status) {
        let mut message = format!(
            "OAuth 2.0 token endpoint answered {} {}",
            response.status, response.reason
        );
        // RFC 6749 §5.2 error fields; never the raw body, which may echo secrets.
        if let Some(code) = field("error") {
            message.push_str(&format!(": {code}"));
            if let Some(d) = field("error_description") {
                message.push_str(&format!(" ({d})"));
            }
        }
        return Err(auth_error(message));
    }
    let Some(token) = field("access_token") else {
        return Err(auth_error("OAuth 2.0 token response has no access_token"));
    };
    let expires_in = json.as_ref().and_then(|j| match j.get("expires_in")? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    });
    Ok(Answer {
        token,
        expires_in,
        refresh_token: field("refresh_token"),
    })
}
