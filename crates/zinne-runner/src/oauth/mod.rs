//! OAuth 2.0 (RFC 6749): fetching a token before a request is sent with the
//! client credentials or password grant, keeping it in memory until it is
//! about to expire, and refreshing it with a refresh token when one is held.
//!
//! Tokens are never written anywhere: the cache lives as long as the
//! process, so the app and each `zinne-cli` run start without one.

mod cache;
mod request;

use std::time::Duration;

use serde_json::Value;
use tokio_util::sync::CancellationToken;
use zinne_core::model::{ClientAuth, OAuth2, OAuth2Grant};
use zinne_core::vars::VarContext;
use zinne_http::{HttpEngine, HttpError, PreparedRequest};
use zinne_script::{ExchangeStatus, Phase, REDACTED, ScriptExchange};

use crate::run::RunError;
pub(crate) use cache::forget;
use cache::{Flight, cached, drop_refresh_token, store};
pub use cache::{TokenStatus, clear_token, clear_token_cache, token_generation, token_status};
use request::{grant_request, refresh_request};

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
