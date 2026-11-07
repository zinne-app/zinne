//! OAuth 2.0 client credentials (RFC 6749 §4.4): fetching a token before a
//! request is sent, and keeping it in memory until it is about to expire.
//!
//! Tokens are never written anywhere: the cache lives as long as the
//! process, so the app and each `zinne-cli` run start without one.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use zinne_core::model::{ClientAuth, OAuth2};
use zinne_core::vars::VarContext;
use zinne_http::{HttpEngine, HttpError, PreparedBody, PreparedRequest};
use zinne_script::{ExchangeStatus, Phase, REDACTED, ScriptExchange};

use crate::run::RunError;

/// A cached token is fetched again this long before its `expires_in` ends,
/// so it doesn't expire on the way to the server.
const REFRESH_MARGIN: Duration = Duration::from_secs(30);

/// What the Timeline names the token request after.
pub const TOKEN_ORIGIN: &str = "OAuth 2.0 token";

/// OAuth 2.0 settings with their variables resolved. Also the cache key: a
/// token belongs to exactly these credentials.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Resolved {
    token_url: String,
    client_id: String,
    client_secret: String,
    scope: String,
    client_auth: ClientAuth,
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
        Resolved {
            token_url,
            client_id: text(&o.client_id),
            client_secret: text(&o.client_secret),
            scope: text(&o.scope).trim().to_string(),
            client_auth: o.client_auth,
        }
    }

    /// The secret parts of the settings, for masking.
    pub(crate) fn secrets(&self) -> impl Iterator<Item = &str> {
        [self.client_secret.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
    }
}

struct Cached {
    token: String,
    /// `None`: the server gave no `expires_in`; kept until a 401 or restart.
    refresh_at: Option<Instant>,
}

fn cache() -> &'static Mutex<HashMap<Resolved, Cached>> {
    static CACHE: OnceLock<Mutex<HashMap<Resolved, Cached>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

fn cached(key: &Resolved) -> Option<String> {
    let mut map = cache().lock().unwrap_or_else(|e| e.into_inner());
    let entry = map.get(key)?;
    if entry.refresh_at.is_some_and(|at| Instant::now() >= at) {
        map.remove(key);
        return None;
    }
    Some(entry.token.clone())
}

/// Drops every cached token, so each OAuth 2.0 request fetches a new one.
pub fn clear_token_cache() {
    cache().lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// Drops the token cached for `key`: the server refused it.
pub(crate) fn forget(key: &Resolved) {
    cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(key);
}

/// A token, and the token request when one was sent (none on a cache hit).
pub(crate) struct Fetched {
    pub token: String,
    pub exchange: Option<ScriptExchange>,
}

/// A failed token fetch, and the token request when one was sent.
pub(crate) struct Failed {
    pub error: RunError,
    pub exchange: Option<ScriptExchange>,
}

fn auth_error(message: impl Into<String>) -> RunError {
    RunError::Auth(message.into())
}

/// The cached token for `o`, else a new one from its token endpoint.
pub(crate) async fn token(
    o: &Resolved,
    engine: &HttpEngine,
    timeout: Option<Duration>,
    skip_tls_verify: bool,
    cancel: &CancellationToken,
) -> Result<Fetched, Box<Failed>> {
    if let Some(token) = cached(o) {
        return Ok(Fetched {
            token,
            exchange: None,
        });
    }
    let fail = |error: RunError| {
        Box::new(Failed {
            error,
            exchange: None,
        })
    };
    if o.token_url.is_empty() {
        return Err(fail(auth_error("OAuth 2.0 token URL is empty")));
    }
    if url::Url::parse(&o.token_url).is_err() {
        return Err(fail(auth_error(format!(
            "OAuth 2.0 token URL is invalid: {}",
            o.token_url
        ))));
    }

    let request = token_request(o, timeout, skip_tls_verify);
    let mut exchange = ScriptExchange {
        phase: Phase::Pre,
        origin: TOKEN_ORIGIN.to_string(),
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
    let response = match engine.send(request, cancel.clone()).await {
        Ok(r) => r,
        Err(HttpError::Cancelled) => {
            exchange.outcome = Err(HttpError::Cancelled.to_string());
            return Err(Box::new(Failed {
                error: RunError::Http(HttpError::Cancelled),
                exchange: Some(exchange),
            }));
        }
        Err(e) => {
            exchange.outcome = Err(e.to_string());
            return Err(Box::new(Failed {
                error: auth_error(format!("OAuth 2.0 token request failed: {e}")),
                exchange: Some(exchange),
            }));
        }
    };
    exchange.outcome = Ok(ExchangeStatus {
        status: response.status,
        reason: response.reason.clone(),
        elapsed: response.elapsed,
    });
    let exchange = Some(exchange);
    let json: Option<Value> = serde_json::from_slice(&response.body).ok();

    if !(200..300).contains(&response.status) {
        let mut message = format!(
            "OAuth 2.0 token endpoint answered {} {}",
            response.status, response.reason
        );
        // RFC 6749 §5.2 error fields; never the raw body, which may echo secrets.
        if let Some(code) = json.as_ref().and_then(|j| j.get("error")?.as_str()) {
            message.push_str(&format!(": {code}"));
            if let Some(d) = json
                .as_ref()
                .and_then(|j| j.get("error_description")?.as_str())
            {
                message.push_str(&format!(" ({d})"));
            }
        }
        return Err(Box::new(Failed {
            error: auth_error(message),
            exchange,
        }));
    }
    let Some(token) = json
        .as_ref()
        .and_then(|j| j.get("access_token")?.as_str())
        .filter(|t| !t.is_empty())
        .map(str::to_string)
    else {
        return Err(Box::new(Failed {
            error: auth_error("OAuth 2.0 token response has no access_token"),
            exchange,
        }));
    };
    let expires_in = json.as_ref().and_then(|j| match j.get("expires_in")? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    });
    let refresh_at = expires_in.map(|secs| {
        let life = Duration::from_secs(secs);
        // A short-lived token is used once rather than never.
        Instant::now() + life.saturating_sub(REFRESH_MARGIN.min(life / 2))
    });
    cache().lock().unwrap_or_else(|e| e.into_inner()).insert(
        o.clone(),
        Cached {
            token: token.clone(),
            refresh_at,
        },
    );
    Ok(Fetched { token, exchange })
}

/// The `client_credentials` token request for `o`.
fn token_request(
    o: &Resolved,
    timeout: Option<Duration>,
    skip_tls_verify: bool,
) -> PreparedRequest {
    let mut form = url::form_urlencoded::Serializer::new(String::new());
    form.append_pair("grant_type", "client_credentials");
    if !o.scope.is_empty() {
        form.append_pair("scope", &o.scope);
    }
    let mut headers = vec![
        (
            "Content-Type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        ),
        ("Accept".to_string(), "application/json".to_string()),
    ];
    match o.client_auth {
        ClientAuth::Basic => {
            let creds = format!("{}:{}", o.client_id, o.client_secret);
            headers.push((
                "Authorization".to_string(),
                format!("Basic {}", STANDARD.encode(creds)),
            ));
        }
        ClientAuth::Body => {
            form.append_pair("client_id", &o.client_id);
            if !o.client_secret.is_empty() {
                form.append_pair("client_secret", &o.client_secret);
            }
        }
    }
    PreparedRequest {
        method: "POST".to_string(),
        url: o.token_url.clone(),
        headers,
        body: PreparedBody::Bytes(form.finish().into_bytes()),
        timeout,
        follow_redirects: true,
        skip_tls_verify,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolved(client_auth: ClientAuth, scope: &str) -> Resolved {
        Resolved {
            token_url: "http://h/token".into(),
            client_id: "id".into(),
            client_secret: "s&1".into(),
            scope: scope.into(),
            client_auth,
        }
    }

    fn body(r: &PreparedRequest) -> String {
        match &r.body {
            PreparedBody::Bytes(b) => String::from_utf8(b.clone()).unwrap(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn basic_client_auth_uses_the_header() {
        let r = token_request(&resolved(ClientAuth::Basic, ""), None, false);
        assert_eq!(r.method, "POST");
        assert_eq!(body(&r), "grant_type=client_credentials");
        let auth = r
            .headers
            .iter()
            .find(|(n, _)| n == "Authorization")
            .unwrap();
        assert_eq!(auth.1, format!("Basic {}", STANDARD.encode("id:s&1")));
    }

    #[test]
    fn body_client_auth_uses_form_fields() {
        let r = token_request(&resolved(ClientAuth::Body, "read write"), None, true);
        assert_eq!(
            body(&r),
            "grant_type=client_credentials&scope=read+write&client_id=id&client_secret=s%261"
        );
        assert!(!r.headers.iter().any(|(n, _)| n == "Authorization"));
        assert!(r.skip_tls_verify);
    }
}
