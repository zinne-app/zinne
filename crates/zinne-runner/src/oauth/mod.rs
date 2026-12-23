//! OAuth 2.0 (RFC 6749): fetching a token before a request is sent with the
//! client credentials, password or authorization code grant (the last with a
//! browser sign-in, PKCE and a loopback redirect), keeping it in memory until
//! it is about to expire, and refreshing it with a refresh token when one is
//! held.
//!
//! Tokens are never written anywhere: the cache lives as long as the
//! process, so the app and each `zinne-cli` run start without one.

mod cache;
mod loopback;
mod pkce;
mod request;

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio_util::sync::CancellationToken;
use zinne_core::model::{ClientAuth, OAuth2, OAuth2Grant};
use zinne_core::vars::VarContext;
use zinne_http::{HttpEngine, HttpError, HttpSettings, PreparedRequest};
use zinne_script::{ExchangeStatus, Phase, REDACTED, ScriptExchange};

use crate::prepare::PrepareError;
use crate::run::RunError;
pub(crate) use cache::forget;
use cache::{
    Flight, Obtained, SigningIn, cached, drop_refresh_token, held_refresh_token, store, stored,
};
pub use cache::{TokenStatus, clear_token, clear_token_cache, token_generation, token_status};
use loopback::{Listener, SIGN_IN_TIMEOUT, WaitError};
use request::{client_credentials_request, code_request, password_request, refresh_request};

/// Opens `url` in a browser. Called on the runtime; must not block.
pub type BrowserOpener = Arc<dyn Fn(&str) -> std::io::Result<()> + Send + Sync>;

/// What the Timeline names the token request after.
pub const TOKEN_ORIGIN: &str = "OAuth 2.0 token";

/// What the Timeline names the refresh token request after.
pub const REFRESH_ORIGIN: &str = "OAuth 2.0 token refresh";

/// What the Timeline names the browser sign-in after.
pub const AUTHORIZE_ORIGIN: &str = "OAuth 2.0 authorization";

/// The redirect URI an empty one stands for: any free port.
pub const DEFAULT_REDIRECT_URI: &str = "http://127.0.0.1:0/callback";

const NO_BROWSER: &str = "OAuth 2.0 authorization code needs a browser sign-in, which \
    zinne-cli can't do; use the password or client credentials grant, or set the \
    Authorization header from an environment variable";

/// The grant's own settings with their variables resolved.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) enum ResolvedGrant {
    ClientCredentials,
    AuthorizationCode(CodeGrant),
    Password { username: String, password: String },
}

/// The authorization code grant's settings with their variables resolved.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct CodeGrant {
    auth_url: String,
    /// `false` when `auth_url` has a variable that didn't resolve.
    auth_url_resolved: bool,
    /// Never empty: an empty setting is [`DEFAULT_REDIRECT_URI`].
    redirect_uri: String,
    pkce: bool,
}

/// OAuth 2.0 settings with their variables resolved. Also the cache key: a
/// token belongs to exactly these settings.
#[derive(Clone, PartialEq, Eq, Hash)]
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
        // The text, and whether all of its variables resolved.
        let mut resolve = |s: &str| {
            let out = vars.interpolate(s);
            let resolved = out.unresolved.is_empty();
            for name in out.unresolved {
                if !unresolved.contains(&name) {
                    unresolved.push(name);
                }
            }
            (out.text, resolved)
        };
        let mut token_url = resolve(&o.token_url).0.trim().to_string();
        if !token_url.is_empty() && !token_url.contains("://") {
            token_url = format!("http://{token_url}");
        }
        let client_id = resolve(&o.client_id).0;
        let client_secret = resolve(&o.client_secret).0;
        let scope = resolve(&o.scope).0.trim().to_string();
        let grant = match &o.grant {
            OAuth2Grant::ClientCredentials => ResolvedGrant::ClientCredentials,
            OAuth2Grant::AuthorizationCode {
                auth_url,
                redirect_uri,
                pkce,
            } => {
                let (auth_url, auth_url_resolved) = resolve(auth_url);
                let redirect_uri = match resolve(redirect_uri).0.trim() {
                    "" => DEFAULT_REDIRECT_URI.to_string(),
                    uri => uri.to_string(),
                };
                ResolvedGrant::AuthorizationCode(CodeGrant {
                    auth_url: auth_url.trim().to_string(),
                    auth_url_resolved,
                    redirect_uri,
                    pkce: *pkce,
                })
            }
            OAuth2Grant::Password { username, password } => ResolvedGrant::Password {
                username: resolve(username).0,
                password: resolve(password).0,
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

/// `REDACTED` for a set secret, so `Debug` output can't leak it.
fn redacted(secret: &str) -> &str {
    if secret.is_empty() { "" } else { REDACTED }
}

impl fmt::Debug for Resolved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Resolved")
            .field("token_url", &self.token_url)
            .field("client_id", &self.client_id)
            .field("client_secret", &redacted(&self.client_secret))
            .field("scope", &self.scope)
            .field("client_auth", &self.client_auth)
            .field("grant", &self.grant)
            .finish()
    }
}

impl fmt::Debug for ResolvedGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ResolvedGrant::ClientCredentials => f.write_str("ClientCredentials"),
            ResolvedGrant::AuthorizationCode(g) => {
                f.debug_tuple("AuthorizationCode").field(g).finish()
            }
            ResolvedGrant::Password { username, password } => f
                .debug_struct("Password")
                .field("username", username)
                .field("password", &redacted(password))
                .finish(),
        }
    }
}

/// A token, the requests sent for it (none on a cache hit), and the secrets
/// beyond the settings' own that they carried or that came back: every
/// refresh token sent (even one then refused or rotated), the authorization
/// code and PKCE code verifier, and the refresh token held after the fetch.
pub(crate) struct Fetched {
    pub token: String,
    pub exchanges: Vec<ScriptExchange>,
    pub secrets: Vec<String>,
}

/// A failed token fetch, the requests sent for it, and the secrets they
/// carried (as for [`Fetched`]): an error message from the server may echo
/// them.
pub(crate) struct Failed {
    pub error: RunError,
    pub exchanges: Vec<ScriptExchange>,
    pub secrets: Vec<String>,
}

/// How a token is fetched: the token requests' transport and the browser
/// for a sign-in.
pub(crate) struct Fetch<'a> {
    pub engine: &'a HttpEngine,
    pub timeout: Option<Duration>,
    pub skip_tls_verify: bool,
    pub browser: Option<&'a BrowserOpener>,
    pub cancel: &'a CancellationToken,
}

fn auth_error(message: impl Into<String>) -> RunError {
    RunError::Auth(message.into())
}

/// The cached token for `o`, else one from the refresh token, else one from
/// the full grant; with `fresh`, the full grant, unless a fetch already
/// under way for these settings stores a token, which is then used. One
/// fetch per settings at a time.
pub(crate) async fn token(
    o: &Resolved,
    via: &Fetch<'_>,
    fresh: bool,
) -> Result<Fetched, Box<Failed>> {
    let mut exchanges = Vec::new();
    let mut secrets = Vec::new();
    match fetch(o, via, fresh, &mut exchanges, &mut secrets).await {
        Ok(token) => {
            secrets.extend(held_refresh_token(o));
            secrets.dedup();
            Ok(Fetched {
                token,
                exchanges,
                secrets,
            })
        }
        Err(error) => Err(Box::new(Failed {
            error,
            exchanges,
            secrets,
        })),
    }
}

/// [`token`]'s work: the token, adding the requests sent to `exchanges` and
/// the secrets they carried to `secrets`.
async fn fetch(
    o: &Resolved,
    via: &Fetch<'_>,
    fresh: bool,
    exchanges: &mut Vec<ScriptExchange>,
    secrets: &mut Vec<String>,
) -> Result<String, RunError> {
    if !fresh && let (Some(token), _) = cached(o) {
        return Ok(token);
    }

    // What the cache held before waiting: with `fresh`, a token stored while
    // waiting came from a fetch already running (a send's sign-in), which is
    // as new as one fetched now.
    let before = stored(o);
    let flight = Flight::join(o);
    let _turn = tokio::select! {
        turn = flight.lock.lock() => turn,
        () = via.cancel.cancelled() => return Err(RunError::Http(HttpError::Cancelled)),
    };
    // Whoever held the lock may have just fetched one.
    let (token, refresh) = cached(o);
    if let Some(token) = token
        && (!fresh || stored(o) != before)
    {
        return Ok(token);
    }

    if o.token_url.is_empty() {
        return Err(auth_error("OAuth 2.0 token URL is empty"));
    }
    if url::Url::parse(&o.token_url).is_err() {
        let message = format!("OAuth 2.0 token URL is invalid: {}", o.token_url);
        return Err(auth_error(message));
    }

    if !fresh && let Some(held) = refresh {
        let request = refresh_request(o, &held, via.timeout, via.skip_tls_verify);
        secrets.push(held);
        match exchange(request, REFRESH_ORIGIN, via, exchanges).await {
            Ok(answer) => return Ok(keep(o, answer, Obtained::Refresh)),
            Err(e @ RunError::Http(HttpError::Cancelled)) => return Err(e),
            // Refused or unreadable: the full grant runs instead.
            Err(_) => drop_refresh_token(o),
        }
    }

    let (timeout, skip) = (via.timeout, via.skip_tls_verify);
    let request = match &o.grant {
        ResolvedGrant::ClientCredentials => client_credentials_request(o, timeout, skip),
        ResolvedGrant::Password { username, password } => {
            password_request(o, username, password, timeout, skip)
        }
        ResolvedGrant::AuthorizationCode(g) => {
            let signed = sign_in(o, g, via, exchanges).await?;
            secrets.push(signed.code.clone());
            secrets.extend(signed.verifier.clone());
            let verifier = signed.verifier.as_deref();
            code_request(
                o,
                &signed.code,
                &signed.redirect_uri,
                verifier,
                timeout,
                skip,
            )
        }
    };
    let answer = exchange(request, TOKEN_ORIGIN, via, exchanges).await?;
    Ok(keep(o, answer, Obtained::Grant))
}

/// Caches `answer` for `o` and returns its access token.
fn keep(o: &Resolved, answer: Answer, from: Obtained) -> String {
    let token = answer.token.clone();
    store(o, answer, from);
    token
}

/// A browser sign-in's result: the code, the redirect URI it was issued
/// for, and the PKCE code verifier.
struct SignedIn {
    code: String,
    redirect_uri: String,
    verifier: Option<String>,
}

/// The authorization code grant's browser step (RFC 6749 §4.1.1, RFC 7636,
/// RFC 8252): listens on the loopback redirect URI, opens the browser at the
/// authorization URL and waits for the redirect. Adds an [`AUTHORIZE_ORIGIN`]
/// exchange once the browser has opened.
async fn sign_in(
    o: &Resolved,
    g: &CodeGrant,
    via: &Fetch<'_>,
    exchanges: &mut Vec<ScriptExchange>,
) -> Result<SignedIn, RunError> {
    // Nothing listens or opens for settings that can't work.
    if !g.auth_url_resolved {
        return Err(auth_error(format!(
            "OAuth 2.0 auth URL is invalid: {}",
            g.auth_url
        )));
    }
    pkce::parse_auth_url(&g.auth_url).map_err(auth_error)?;
    let Some(browser) = via.browser else {
        return Err(auth_error(NO_BROWSER));
    };
    let listener = Listener::bind(&g.redirect_uri).map_err(auth_error)?;
    let redirect_uri = listener.redirect_uri.clone();
    let state = pkce::random_token();
    let verifier = g.pkce.then(pkce::random_token);
    let challenge = verifier.as_deref().map(pkce::challenge);
    let url = pkce::authorize_url(
        &g.auth_url,
        &o.client_id,
        &redirect_uri,
        &o.scope,
        &state,
        challenge.as_deref(),
    )
    .map_err(auth_error)?;

    let _signing_in = SigningIn::begin(o);
    let started = Instant::now();
    let mut step = ScriptExchange {
        phase: Phase::Pre,
        origin: AUTHORIZE_ORIGIN.to_string(),
        method: "GET".to_string(),
        url: url.clone(),
        headers: Vec::new(),
        outcome: Err(String::new()),
    };
    if let Err(e) = browser(&url) {
        let message = format!("OAuth 2.0 couldn't open the browser: {e}");
        step.outcome = Err(message.clone());
        exchanges.push(step);
        return Err(auth_error(message));
    }
    let waited = listener.wait(&state, SIGN_IN_TIMEOUT, via.cancel).await;
    let (outcome, result) = match waited {
        Ok(code) => {
            let status = ExchangeStatus {
                status: 200,
                reason: "Signed in".to_string(),
                elapsed: started.elapsed(),
            };
            (Ok(status), Ok(code))
        }
        Err(WaitError::Cancelled) => {
            let e = HttpError::Cancelled;
            (Err(e.to_string()), Err(RunError::Http(e)))
        }
        Err(e) => (Err(e.to_string()), Err(auth_error(e.to_string()))),
    };
    step.outcome = outcome;
    exchanges.push(step);
    Ok(SignedIn {
        code: result?,
        redirect_uri,
        verifier,
    })
}

/// Fetches a new token for `o` resolved against `vars` with the full grant,
/// ignoring the cached access and refresh tokens: the editor's Get new
/// token. Opens the browser for the authorization code grant. An error
/// comes back with the secrets the fetch sent (code, verifier, client
/// secret, password) masked.
pub async fn fetch_new_token(
    o: &OAuth2,
    vars: &VarContext<'_>,
    engine: &HttpEngine,
    defaults: &HttpSettings,
    browser: Option<BrowserOpener>,
    cancel: CancellationToken,
) -> Result<TokenStatus, RunError> {
    let key = Resolved::new(o, vars, &mut Vec::new());
    let via = Fetch {
        engine,
        timeout: None,
        skip_tls_verify: defaults.skip_tls_verify,
        browser: browser.as_ref(),
        cancel: &cancel,
    };
    if let Err(failed) = token(&key, &via, true).await {
        let mut secrets = failed.secrets;
        secrets.extend(key.secrets().map(str::to_string));
        return Err(mask_error(failed.error, &secrets));
    }
    Ok(cache::status(&key))
}

/// Secret values shorter than this are not masked, as in the app's mask, so
/// a secret `a` doesn't mask every `a`.
const MIN_SECRET_LEN: usize = 3;

/// `text` with each of `secrets` replaced by [`REDACTED`], longest first so
/// a longer secret masks before its parts.
fn mask_text(text: &str, secrets: &[String]) -> String {
    let mut secrets: Vec<&String> = secrets
        .iter()
        .filter(|s| s.chars().count() >= MIN_SECRET_LEN)
        .collect();
    secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    secrets
        .into_iter()
        .fold(text.to_string(), |t, s| t.replace(s.as_str(), REDACTED))
}

/// `e` with each of `secrets` masked in its text.
pub(crate) fn mask_error(e: RunError, secrets: &[String]) -> RunError {
    let t = |s: String| mask_text(&s, secrets);
    match e {
        RunError::Prepare(PrepareError::InvalidUrl(s)) => PrepareError::InvalidUrl(t(s)).into(),
        RunError::Prepare(other) => other.into(),
        RunError::Auth(s) => RunError::Auth(t(s)),
        RunError::Grpc(s) => RunError::Grpc(t(s)),
        RunError::NoWebSocket { status, reason } => RunError::NoWebSocket {
            status,
            reason: t(reason),
        },
        RunError::Http(h) => RunError::Http(match h {
            HttpError::Connect(s) => HttpError::Connect(t(s)),
            HttpError::Tls(s) => HttpError::Tls(t(s)),
            HttpError::InvalidRequest(s) => HttpError::InvalidRequest(t(s)),
            HttpError::Io(s) => HttpError::Io(t(s)),
            other => other,
        }),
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
    via: &Fetch<'_>,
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
    let sent = via.engine.send(request, via.cancel.clone()).await;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_error_masks_secrets_longest_first() {
        let secrets = [
            "code-1".to_string(),
            "code-1-long".to_string(),
            "pw".to_string(),
        ];
        let e = mask_error(
            RunError::Auth("refused code-1-long and code-1, pw".into()),
            &secrets,
        );
        assert_eq!(
            e,
            RunError::Auth(format!("refused {REDACTED} and {REDACTED}, pw"))
        );
        let e = mask_error(
            RunError::Http(HttpError::Connect("at code-1".into())),
            &secrets,
        );
        assert_eq!(
            e,
            RunError::Http(HttpError::Connect(format!("at {REDACTED}")))
        );
    }

    #[test]
    fn debug_redacts_secrets() {
        let o = Resolved {
            token_url: "http://h/token".into(),
            client_id: "id".into(),
            client_secret: "s3cret".into(),
            scope: String::new(),
            client_auth: ClientAuth::Basic,
            grant: ResolvedGrant::Password {
                username: "alice".into(),
                password: "pw-1".into(),
            },
        };
        let shown = format!("{o:?}");
        assert!(!shown.contains("s3cret"), "{shown}");
        assert!(!shown.contains("pw-1"), "{shown}");
        assert!(shown.contains("alice"), "{shown}");
        assert!(shown.contains(REDACTED), "{shown}");
    }
}
