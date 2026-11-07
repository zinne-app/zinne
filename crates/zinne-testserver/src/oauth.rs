//! OAuth 2.0 endpoints: `/authorize` and `/token`.
//!
//! Fixed values the integration tests rely on:
//! - Clients: `id` with secret `secret` (Basic auth or `client_id` and
//!   `client_secret` in the form body) and the public client `public`
//!   (`client_id=public`, no secret).
//! - Refresh tokens: `ref-1` and `ref-2` are valid any number of times, `ref-3`
//!   is never valid. Authorization codes are single use.
//! - Every issued code and access token ends in `<n>` from one process-wide
//!   counter, so all of them are distinct.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use axum::{
    extract::Query,
    http::{HeaderMap, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

static COUNTER: AtomicU64 = AtomicU64::new(1);

/// Issued authorization codes: code to `(code_challenge, redirect_uri)`.
type CodeTable = HashMap<String, (Option<String>, String)>;
static CODES: LazyLock<Mutex<CodeTable>> = LazyLock::new(Default::default);

fn next() -> u64 {
    COUNTER.fetch_add(1, Ordering::Relaxed)
}

fn enc(s: &str) -> String {
    utf8_percent_encode(s, NON_ALPHANUMERIC).to_string()
}

/// Decode one `application/x-www-form-urlencoded` component.
fn dec(s: &str) -> String {
    percent_decode_str(&s.replace('+', " "))
        .decode_utf8_lossy()
        .into_owned()
}

fn parse_form(s: &str) -> Vec<(String, String)> {
    s.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (dec(k), dec(v))
        })
        .collect()
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn oauth_error(status: StatusCode, error: &str) -> Response {
    (status, axum::Json(json!({ "error": error }))).into_response()
}

/// Only `http://` on a loopback host is an acceptable redirect target.
fn loopback_redirect(uri: &str) -> bool {
    let Some(rest) = uri.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return false;
    }
    let host = if authority.starts_with('[') {
        authority.split_once(']').map_or("", |(h, _)| &h[1..])
    } else {
        authority.split(':').next().unwrap_or("")
    };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

/// `GET /authorize?response_type=code&client_id&redirect_uri&state`
/// `[&code_challenge&code_challenge_method=S256]`: `302` to
/// `redirect_uri?code=code-<n>&state=<state>`, remembering the challenge and
/// redirect URI for the code. `&error=access_denied` redirects to
/// `redirect_uri?error=access_denied&error_description=User+denied&state=<state>`
/// instead. `&form=1` answers `200` HTML with a single
/// `<a id="approve">Approve</a>` linking to the same URL without `form=1`.
/// A client other than `id` or `public`, a `response_type` other than `code`,
/// a challenge method other than `S256`, or a `redirect_uri` that is not
/// `http://` on 127.0.0.1, localhost or [::1] answers `400`.
pub async fn authorize(uri: Uri, Query(q): Query<HashMap<String, String>>) -> Response {
    let get = |k: &str| q.get(k).map(String::as_str);
    let redirect = get("redirect_uri").unwrap_or("");
    if get("response_type") != Some("code")
        || !matches!(get("client_id"), Some("id" | "public"))
        || !loopback_redirect(redirect)
    {
        return (StatusCode::BAD_REQUEST, "bad authorize request").into_response();
    }
    let challenge = get("code_challenge").map(str::to_owned);
    if challenge.is_some() && get("code_challenge_method") != Some("S256") {
        return (StatusCode::BAD_REQUEST, "unsupported code_challenge_method").into_response();
    }

    if get("form") == Some("1") {
        let rest = uri
            .query()
            .unwrap_or("")
            .split('&')
            .filter(|p| *p != "form=1")
            .collect::<Vec<_>>()
            .join("&");
        let href = html_escape(&format!("/authorize?{rest}"));
        let html = format!(
            "<!doctype html><html><body><h1>Authorize</h1>\
             <p>client {} wants access.</p>\
             <a id=\"approve\" href=\"{href}\">Approve</a></body></html>",
            html_escape(get("client_id").unwrap_or(""))
        );
        return ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response();
    }

    let sep = if redirect.contains('?') { '&' } else { '?' };
    let state = get("state")
        .map(|s| format!("&state={}", enc(s)))
        .unwrap_or_default();
    let location = if get("error") == Some("access_denied") {
        format!("{redirect}{sep}error=access_denied&error_description=User+denied{state}")
    } else {
        let code = format!("code-{}", next());
        CODES
            .lock()
            .expect("codes lock")
            .insert(code.clone(), (challenge, redirect.to_owned()));
        format!("{redirect}{sep}code={code}{state}")
    };
    (StatusCode::FOUND, [(header::LOCATION, location)]).into_response()
}

/// Who is calling `/token`: the confidential client `id`, or `public`.
fn client_ok(headers: &HeaderMap, form: &HashMap<String, String>) -> bool {
    if headers
        .get(header::AUTHORIZATION)
        .is_some_and(|v| v.as_bytes() == b"Basic aWQ6c2VjcmV0")
    {
        return true;
    }
    let get = |k: &str| form.get(k).map(String::as_str);
    matches!(
        (get("client_id"), get("client_secret")),
        (Some("id"), Some("secret")) | (Some("public"), None)
    )
}

fn grant_response(prefix: &str, expires_in: u64, refresh: Option<&str>) -> Response {
    let mut body = json!({
        "access_token": format!("{prefix}-{}", next()),
        "expires_in": expires_in,
    });
    if let Some(r) = refresh {
        body["refresh_token"] = Value::String(r.to_owned());
    }
    axum::Json(body).into_response()
}

fn invalid_grant() -> Response {
    oauth_error(StatusCode::BAD_REQUEST, "invalid_grant")
}

/// `POST /token` (form body). `?slow=<ms>` delays the answer and
/// `?expires_in=<s>` (default 3600) sets the reported lifetime.
///
/// - `client_credentials`: Basic `id:secret` only, answers
///   `{"access_token":"tok-123","expires_in":3600}`.
/// - `authorization_code`: the code must be known, unused and issued for the
///   same `redirect_uri`, and when a challenge was stored
///   `BASE64URL(SHA256(code_verifier))` must equal it. Answers
///   `tok-ac-<n>` and `refresh_token: "ref-1"`.
/// - `password`: `alice` / `pw` answers `tok-pw-<n>` and `ref-1`, or `ref-2`
///   when the form has `scope=rotate`.
/// - `refresh_token`: `ref-1` answers `tok-rf-<n>` without a new refresh
///   token, `ref-2` answers `tok-rf-<n>` and `refresh_token: "ref-3"`, anything
///   else is `400 invalid_grant`.
///
/// An unknown client is `401 invalid_client`, other failures `400
/// invalid_grant`.
pub async fn token(
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if let Some(ms) = q.get("slow").and_then(|s| s.parse::<u64>().ok()) {
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }
    let expires_in = q
        .get("expires_in")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(3600);
    let form: HashMap<String, String> = parse_form(&body).into_iter().collect();
    let get = |k: &str| form.get(k).map(String::as_str);

    if get("grant_type") == Some("client_credentials") {
        let basic_ok = headers
            .get(header::AUTHORIZATION)
            .is_some_and(|v| v.as_bytes() == b"Basic aWQ6c2VjcmV0");
        return if basic_ok {
            axum::Json(json!({"access_token": "tok-123", "expires_in": 3600})).into_response()
        } else {
            oauth_error(StatusCode::UNAUTHORIZED, "invalid_client")
        };
    }
    if !client_ok(&headers, &form) {
        return oauth_error(StatusCode::UNAUTHORIZED, "invalid_client");
    }

    match get("grant_type") {
        Some("authorization_code") => {
            let Some(code) = get("code") else {
                return invalid_grant();
            };
            let stored = CODES.lock().expect("codes lock").remove(code);
            let Some((challenge, redirect)) = stored else {
                return invalid_grant();
            };
            if get("redirect_uri") != Some(redirect.as_str()) {
                return invalid_grant();
            }
            if let Some(challenge) = challenge {
                let verifier = get("code_verifier").unwrap_or("");
                let digest = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
                if digest != challenge {
                    return invalid_grant();
                }
            }
            grant_response("tok-ac", expires_in, Some("ref-1"))
        }
        Some("password") => {
            if get("username") != Some("alice") || get("password") != Some("pw") {
                return invalid_grant();
            }
            let refresh = if get("scope") == Some("rotate") {
                "ref-2"
            } else {
                "ref-1"
            };
            grant_response("tok-pw", expires_in, Some(refresh))
        }
        Some("refresh_token") => match get("refresh_token") {
            Some("ref-1") => grant_response("tok-rf", expires_in, None),
            Some("ref-2") => grant_response("tok-rf", expires_in, Some("ref-3")),
            _ => invalid_grant(),
        },
        _ => invalid_grant(),
    }
}
