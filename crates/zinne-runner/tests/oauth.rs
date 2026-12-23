//! OAuth 2.0 against the test server's `/token` and `/authorize`: client
//! credentials (client `id`, secret `secret`, Basic client auth, token
//! `tok-123`), the password grant (`alice` / `pw`), refresh tokens and the
//! authorization code grant, its browser driven headlessly.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::Value;
use tokio_util::sync::CancellationToken;
use zinne_core::collection::{Collection, RelPath};
use zinne_core::model::{Auth, OAuth2};
use zinne_core::runtime::RuntimeVars;
use zinne_core::vars::VarContext;
use zinne_http::{
    HttpEngine, HttpError, HttpSettings, PreparedBody, PreparedRequest, ProxySetting,
};
use zinne_runner::{
    AUTHORIZE_ORIGIN, BrowserOpener, ExchangeStatus, Iteration, Limits, REDACTED, REFRESH_ORIGIN,
    RunError, RunInput, RunResult, TOKEN_ORIGIN, TokenStatus, fetch_new_token, run, token_status,
};

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

/// A collection whose `local` environment points at `base_url`, with the
/// client secret declared secret in `.local/secrets/`.
fn collection(
    base_url: &str,
    secret: &str,
    files: &[(&str, &str)],
) -> (tempfile::TempDir, Collection) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "collection.toml", "version = 1\nname = \"T\"\n");
    write(
        root,
        "environments/local.toml",
        &format!(
            "secrets = [\"clientSecret\"]\n\n[vars]\nbaseUrl = \"{base_url}\"\nclientId = \"id\"\n"
        ),
    );
    write(
        root,
        ".local/secrets/local.toml",
        &format!("[vars]\nclientSecret = \"{secret}\"\n"),
    );
    for (rel, text) in files {
        write(root, rel, text);
    }
    let c = Collection::load(root).unwrap();
    (dir, c)
}

async fn send(c: &Collection, rel: &str) -> RunResult {
    send_in(c, rel, "local").await
}

async fn send_in(c: &Collection, rel: &str, env: &str) -> RunResult {
    send_with(c, rel, env, None, CancellationToken::new()).await
}

fn settings() -> HttpSettings {
    HttpSettings {
        proxy: ProxySetting::Off,
        ..HttpSettings::default()
    }
}

async fn send_with(
    c: &Collection,
    rel: &str,
    env: &str,
    browser: Option<BrowserOpener>,
    cancel: CancellationToken,
) -> RunResult {
    let loc = RelPath::from(rel);
    let request = c.request(&loc).expect("request loaded").clone();
    let s = settings();
    let engine = HttpEngine::new(s.clone()).unwrap();
    run(
        RunInput {
            collection: c,
            location: &loc,
            request: &request,
            env: Some(env),
            limits: Limits::default(),
            data: None,
            iteration: Iteration::default(),
            browser,
        },
        &RuntimeVars::default(),
        &engine,
        &s,
        cancel,
    )
    .await
}

fn request(path: &str, extra: &str) -> String {
    format!(
        r#"name = "R"
url = "{{{{baseUrl}}}}{path}"

[auth]
type = "oauth2"
token_url = "{{{{baseUrl}}}}/token"
client_id = "{{{{clientId}}}}"
client_secret = "{{{{clientSecret}}}}"
{extra}"#
    )
}

fn echoed_auth(r: &RunResult) -> String {
    let resp = r.response.as_ref().expect("response ok");
    let v: Value = serde_json::from_slice(&resp.body).unwrap();
    v["headers"]["authorization"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

fn token_calls(r: &RunResult) -> usize {
    r.scripts
        .requests
        .iter()
        .filter(|x| x.origin == TOKEN_ORIGIN)
        .count()
}

#[tokio::test]
async fn fetches_token_and_sends_it_as_bearer() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = collection(
        &srv.base_url,
        "secret",
        &[("r.toml", &request("/echo", ""))],
    );
    let r = send(&c, "r.toml").await;
    assert_eq!(echoed_auth(&r), "Bearer tok-123");

    // The token call is in the report, its Basic credentials redacted.
    let call = &r.scripts.requests[0];
    assert_eq!(call.origin, TOKEN_ORIGIN);
    assert_eq!(call.method, "POST");
    assert!(call.url.ends_with("/token"));
    assert!(matches!(
        call.outcome,
        Ok(ExchangeStatus { status: 200, .. })
    ));
    let auth = call
        .headers
        .iter()
        .find(|(n, _)| n == "Authorization")
        .unwrap();
    assert_eq!(auth.1, REDACTED);

    // The token and the client secret are masked as secrets.
    assert!(r.secret_values.contains(&"tok-123".to_string()));
    assert!(r.secret_values.contains(&"secret".to_string()));
}

#[tokio::test]
async fn token_is_reused_until_refused() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = collection(
        &srv.base_url,
        "secret",
        &[
            ("ok.toml", &request("/echo", "")),
            ("denied.toml", &request("/status/401", "")),
        ],
    );
    let first = send(&c, "ok.toml").await;
    assert_eq!(token_calls(&first), 1);
    let second = send(&c, "ok.toml").await;
    assert_eq!(token_calls(&second), 0, "cached token reused");
    assert_eq!(echoed_auth(&second), "Bearer tok-123");

    // A 401 drops the cached token; the next send fetches a new one.
    let denied = send(&c, "denied.toml").await;
    assert_eq!(denied.response.as_ref().unwrap().status, 401);
    assert_eq!(token_calls(&denied), 0);
    let after = send(&c, "ok.toml").await;
    assert_eq!(token_calls(&after), 1);
}

#[tokio::test]
async fn refused_credentials_fail_without_sending() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = collection(&srv.base_url, "wrong", &[("r.toml", &request("/echo", ""))]);
    let r = send(&c, "r.toml").await;
    assert!(r.sent.is_none(), "the request itself isn't sent");
    match &r.response {
        Err(RunError::Auth(m)) => {
            assert!(m.contains("401"), "{m}");
            assert!(m.contains("invalid_client"), "{m}");
        }
        other => panic!("expected an auth error, got {other:?}"),
    }
    assert_eq!(token_calls(&r), 1);
}

#[tokio::test]
async fn explicit_authorization_header_wins() {
    let srv = zinne_testserver::spawn().await;
    let text = request("/echo", "").replace(
        "\n[auth]",
        "\n[headers]\nAuthorization = \"Bearer mine\"\n\n[auth]",
    );
    let (_d, c) = collection(&srv.base_url, "secret", &[("r.toml", &text)]);
    let r = send(&c, "r.toml").await;
    assert_eq!(echoed_auth(&r), "Bearer mine");
    assert_eq!(token_calls(&r), 0, "no token fetched");
}

#[tokio::test]
async fn body_client_auth_sends_credentials_as_form_fields() {
    // The test server's `/token` wants Basic, so point the token URL at
    // `/echo` and look at what was posted.
    let srv = zinne_testserver::spawn().await;
    let text = request("/echo", "client_auth = \"body\"\nscope = \"read write\"\n")
        .replace("/token\"", "/echo?t=1\"");
    let (_d, c) = collection(&srv.base_url, "secret", &[("r.toml", &text)]);
    let r = send(&c, "r.toml").await;
    // `/echo` has no access_token, so the fetch fails after posting.
    assert!(matches!(&r.response, Err(RunError::Auth(m)) if m.contains("access_token")));
    let call = &r.scripts.requests[0];
    assert!(!call.headers.iter().any(|(n, _)| n == "Authorization"));
}

#[tokio::test]
async fn empty_token_url_is_an_auth_error() {
    let text = request("/echo", "").replace("token_url = \"{{baseUrl}}/token\"\n", "");
    let (_d, c) = collection("http://127.0.0.1:9", "secret", &[("r.toml", &text)]);
    let r = send(&c, "r.toml").await;
    assert!(matches!(&r.response, Err(RunError::Auth(m)) if m.contains("token URL")));
    assert_eq!(token_calls(&r), 0);
}

/// A password-grant request for `alice` / `pw`, its token URL suffixed with
/// `token_query` (such as `?expires_in=1`).
fn password_request(path: &str, token_query: &str, scope: &str) -> String {
    request(
        path,
        &format!(
            "grant = \"password\"\nusername = \"alice\"\npassword = \"pw\"\nscope = \"{scope}\"\n"
        ),
    )
    .replace("/token\"", &format!("/token{token_query}\""))
}

fn origins(r: &RunResult) -> Vec<&str> {
    r.scripts
        .requests
        .iter()
        .map(|x| x.origin.as_str())
        .collect()
}

fn oauth_of(c: &Collection, rel: &str) -> OAuth2 {
    match &c.request(&RelPath::from(rel)).unwrap().auth {
        Auth::OAuth2(o) => o.clone(),
        other => panic!("{other:?}"),
    }
}

fn status(c: &Collection, rel: &str, env: &str) -> TokenStatus {
    let rt = RuntimeVars::default();
    token_status(&oauth_of(c, rel), &VarContext::new(c, Some(env), &rt))
}

/// Just past a 1 s token's refresh point (its margin is half its life).
async fn outlive_short_token() {
    tokio::time::sleep(Duration::from_millis(1100)).await;
}

#[tokio::test]
async fn password_grant_sends_with_bearer() {
    let srv = zinne_testserver::spawn().await;
    let text = password_request("/echo", "", "");
    let (_d, c) = collection(&srv.base_url, "secret", &[("r.toml", &text)]);
    assert_eq!(status(&c, "r.toml", "local"), TokenStatus::None);
    let r = send(&c, "r.toml").await;
    assert!(echoed_auth(&r).starts_with("Bearer tok-pw-"), "{r:?}");
    assert_eq!(origins(&r), [TOKEN_ORIGIN]);
    assert!(matches!(
        status(&c, "r.toml", "local"),
        TokenStatus::Held {
            expires_in: Some(_),
            refresh_token: true
        }
    ));
}

#[tokio::test]
async fn expired_token_is_refreshed() {
    let srv = zinne_testserver::spawn().await;
    let text = password_request("/echo", "?expires_in=1", "");
    let (_d, c) = collection(&srv.base_url, "secret", &[("r.toml", &text)]);
    let first = send(&c, "r.toml").await;
    assert_eq!(origins(&first), [TOKEN_ORIGIN]);
    outlive_short_token().await;
    assert_eq!(status(&c, "r.toml", "local"), TokenStatus::RefreshOnly);
    let second = send(&c, "r.toml").await;
    assert_eq!(origins(&second), [REFRESH_ORIGIN]);
    assert!(echoed_auth(&second).starts_with("Bearer tok-rf-"));
}

#[tokio::test]
async fn refresh_rotation_keeps_new_refresh_token() {
    let srv = zinne_testserver::spawn().await;
    // `scope = rotate`: the server issues `ref-2`, which refreshes to `ref-3`.
    let text = password_request("/echo", "?expires_in=1", "rotate");
    let (_d, c) = collection(&srv.base_url, "secret", &[("r.toml", &text)]);
    let first = send(&c, "r.toml").await;
    assert_eq!(origins(&first), [TOKEN_ORIGIN]);
    outlive_short_token().await;
    let second = send(&c, "r.toml").await;
    assert_eq!(origins(&second), [REFRESH_ORIGIN]);
    assert!(echoed_auth(&second).starts_with("Bearer tok-rf-"));
    assert!(matches!(
        second.scripts.requests[0].outcome,
        Ok(ExchangeStatus { status: 200, .. })
    ));
    // The rotated `ref-3` is refused, so the full grant runs again.
    outlive_short_token().await;
    let third = send(&c, "r.toml").await;
    assert_eq!(origins(&third), [REFRESH_ORIGIN, TOKEN_ORIGIN]);
    assert!(matches!(
        third.scripts.requests[0].outcome,
        Ok(ExchangeStatus { status: 400, .. })
    ));
    assert!(echoed_auth(&third).starts_with("Bearer tok-pw-"));
    // Every refresh token sent is masked, even one rotated away or refused.
    assert!(second.secret_values.iter().any(|v| v == "ref-2"));
    assert!(third.secret_values.iter().any(|v| v == "ref-3"));
    // failed_refresh_falls_back_to_full_grant: a fresh refresh token is held.
    assert!(matches!(
        status(&c, "r.toml", "local"),
        TokenStatus::Held {
            refresh_token: true,
            ..
        }
    ));
}

#[tokio::test]
async fn unauthorized_drops_only_access_token() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = collection(
        &srv.base_url,
        "secret",
        &[
            ("denied.toml", &password_request("/status/401", "", "")),
            ("ok.toml", &password_request("/echo", "", "")),
        ],
    );
    let denied = send(&c, "denied.toml").await;
    assert_eq!(denied.response.as_ref().unwrap().status, 401);
    assert_eq!(origins(&denied), [TOKEN_ORIGIN]);
    assert_eq!(status(&c, "ok.toml", "local"), TokenStatus::RefreshOnly);
    let next = send(&c, "ok.toml").await;
    assert_eq!(origins(&next), [REFRESH_ORIGIN]);
    assert!(echoed_auth(&next).starts_with("Bearer tok-rf-"));
}

#[tokio::test]
async fn secrets_are_masked() {
    let srv = zinne_testserver::spawn().await;
    let text = password_request("/echo", "?expires_in=1", "");
    let (_d, c) = collection(&srv.base_url, "secret", &[("r.toml", &text)]);
    let first = send(&c, "r.toml").await;
    outlive_short_token().await;
    let second = send(&c, "r.toml").await;
    for (r, prefix) in [(&first, "tok-pw-"), (&second, "tok-rf-")] {
        let access = echoed_auth(r).strip_prefix("Bearer ").unwrap().to_owned();
        assert!(access.starts_with(prefix), "{access}");
        for secret in ["pw", "secret", "ref-1", access.as_str()] {
            assert!(
                r.secret_values.iter().any(|v| v == secret),
                "{secret} not among {:?}",
                r.secret_values
            );
        }
        // Masked as `SentMask` does: by value, everywhere in the result.
        let mut shown = serde_json::to_string(r).unwrap();
        assert!(shown.contains(&access), "the echo shows the token");
        for v in &r.secret_values {
            shown = shown.replace(v.as_str(), REDACTED);
        }
        for secret in ["ref-1", access.as_str()] {
            assert!(!shown.contains(secret), "{secret} in {shown}");
        }
    }
}

#[tokio::test]
async fn environments_have_separate_tokens() {
    let srv = zinne_testserver::spawn().await;
    let other = format!(
        "secrets = [\"clientSecret\"]\n\n[vars]\nbaseUrl = \"{}\"\nclientId = \"other\"\n",
        srv.base_url
    );
    let (_d, c) = collection(
        &srv.base_url,
        "secret",
        &[
            ("r.toml", &password_request("/echo", "", "")),
            ("environments/other.toml", &other),
            (
                ".local/secrets/other.toml",
                "[vars]\nclientSecret = \"secret\"\n",
            ),
        ],
    );
    let r = send(&c, "r.toml").await;
    assert_eq!(origins(&r), [TOKEN_ORIGIN]);
    assert!(matches!(
        status(&c, "r.toml", "local"),
        TokenStatus::Held { .. }
    ));
    assert_eq!(status(&c, "r.toml", "other"), TokenStatus::None);
}

#[tokio::test]
async fn concurrent_sends_fetch_one_token() {
    let srv = zinne_testserver::spawn().await;
    let text = password_request("/echo", "?slow=300", "");
    let (_d, c) = collection(&srv.base_url, "secret", &[("r.toml", &text)]);
    let (a, b) = tokio::join!(send(&c, "r.toml"), send(&c, "r.toml"));
    assert_eq!(token_calls(&a) + token_calls(&b), 1);
    assert_eq!(echoed_auth(&a), echoed_auth(&b));
}

/// A browser that follows the authorization URL's redirects to the loopback
/// listener, as a user approving at once would. Counts its calls.
fn headless(calls: &Arc<AtomicUsize>) -> BrowserOpener {
    let calls = Arc::clone(calls);
    Arc::new(move |url: &str| {
        calls.fetch_add(1, Ordering::SeqCst);
        let url = url.to_owned();
        tokio::spawn(async move {
            let engine = HttpEngine::new(settings()).unwrap();
            let get = PreparedRequest {
                method: "GET".into(),
                url,
                headers: Vec::new(),
                body: PreparedBody::None,
                timeout: None,
                follow_redirects: true,
                skip_tls_verify: false,
            };
            let _ = engine.send(get, CancellationToken::new()).await;
        });
        Ok(())
    })
}

/// A browser nobody signs in with. Counts its calls.
fn idle(calls: &Arc<AtomicUsize>) -> BrowserOpener {
    let calls = Arc::clone(calls);
    Arc::new(move |_: &str| {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    })
}

/// An authorization-code request for `client` (`public`, or `id` with its
/// secret) sent to `/echo`.
fn code_request(client: &str, extra: &str) -> String {
    let secret = if client == "id" {
        "client_secret = \"{{clientSecret}}\"\n"
    } else {
        ""
    };
    format!(
        r#"name = "R"
url = "{{{{baseUrl}}}}/echo"

[auth]
type = "oauth2"
grant = "authorization_code"
token_url = "{{{{baseUrl}}}}/token"
auth_url = "{{{{baseUrl}}}}/authorize"
client_id = "{client}"
{secret}{extra}"#
    )
}

#[tokio::test]
async fn authorization_code_sends_with_bearer() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = collection(
        &srv.base_url,
        "secret",
        &[("r.toml", &code_request("public", ""))],
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let r = send_with(
        &c,
        "r.toml",
        "local",
        Some(headless(&calls)),
        CancellationToken::new(),
    )
    .await;
    assert!(echoed_auth(&r).starts_with("Bearer tok-ac-"), "{r:?}");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(origins(&r), [AUTHORIZE_ORIGIN, TOKEN_ORIGIN]);
    let authorize = &r.scripts.requests[0];
    assert_eq!(authorize.method, "GET");
    assert!(
        authorize.url.contains("code_challenge_method=S256"),
        "{}",
        authorize.url
    );
    assert!(authorize.url.contains("client_id=public"));
    assert!(
        authorize
            .url
            .contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A")
    );
    assert!(matches!(
        &authorize.outcome,
        Ok(ExchangeStatus { status: 200, reason, .. }) if reason == "Signed in"
    ));
    // The code, the refresh token and the token are masked.
    assert!(r.secret_values.iter().any(|v| v.starts_with("code-")));
    assert!(r.secret_values.iter().any(|v| v == "ref-1"));
    assert!(matches!(
        status(&c, "r.toml", "local"),
        TokenStatus::Held {
            refresh_token: true,
            ..
        }
    ));

    // The cached token is reused without a browser.
    let again = send_with(
        &c,
        "r.toml",
        "local",
        Some(headless(&calls)),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(origins(&again), Vec::<&str>::new());
    assert_eq!(echoed_auth(&again), echoed_auth(&r));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn confidential_client_without_pkce() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = collection(
        &srv.base_url,
        "secret",
        &[("r.toml", &code_request("id", "pkce = false\n"))],
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let r = send_with(
        &c,
        "r.toml",
        "local",
        Some(headless(&calls)),
        CancellationToken::new(),
    )
    .await;
    assert!(echoed_auth(&r).starts_with("Bearer tok-ac-"), "{r:?}");
    let authorize = &r.scripts.requests[0];
    assert_eq!(authorize.origin, AUTHORIZE_ORIGIN);
    assert!(
        !authorize.url.contains("code_challenge"),
        "{}",
        authorize.url
    );
    assert!(r.secret_values.iter().any(|v| v == "secret"));
}

#[tokio::test]
async fn error_redirect_fails_without_sending() {
    let srv = zinne_testserver::spawn().await;
    let text =
        code_request("public", "").replace("/authorize\"", "/authorize?error=access_denied\"");
    let (_d, c) = collection(&srv.base_url, "secret", &[("r.toml", &text)]);
    let calls = Arc::new(AtomicUsize::new(0));
    let r = send_with(
        &c,
        "r.toml",
        "local",
        Some(headless(&calls)),
        CancellationToken::new(),
    )
    .await;
    assert!(r.sent.is_none());
    assert_eq!(
        r.response,
        Err(RunError::Auth(
            "OAuth 2.0 authorization failed: access_denied (User denied)".into()
        ))
    );
    assert_eq!(origins(&r), [AUTHORIZE_ORIGIN]);
    assert!(r.scripts.requests[0].outcome.is_err());
    assert_eq!(status(&c, "r.toml", "local"), TokenStatus::None);
}

#[tokio::test]
async fn no_browser_fails_with_cli_message() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = collection(
        &srv.base_url,
        "secret",
        &[("r.toml", &code_request("public", ""))],
    );
    let r = send(&c, "r.toml").await;
    assert!(r.sent.is_none());
    assert_eq!(
        r.response,
        Err(RunError::Auth(
            "OAuth 2.0 authorization code needs a browser sign-in, which zinne-cli can't do; \
             use the password or client credentials grant, or set the Authorization header \
             from an environment variable"
                .into()
        ))
    );
    assert!(origins(&r).is_empty());
}

#[tokio::test]
async fn unresolved_auth_url_fails_before_opening() {
    let srv = zinne_testserver::spawn().await;
    for auth_url in ["{{authUrl}}", "{{baseUrl}}/{{authPath}}"] {
        let text = code_request("public", "").replace("{{baseUrl}}/authorize", auth_url);
        let (_d, c) = collection(&srv.base_url, "secret", &[("r.toml", &text)]);
        let calls = Arc::new(AtomicUsize::new(0));
        let r = send_with(
            &c,
            "r.toml",
            "local",
            Some(headless(&calls)),
            CancellationToken::new(),
        )
        .await;
        assert!(
            matches!(&r.response, Err(RunError::Auth(m)) if m.starts_with("OAuth 2.0 auth URL is invalid: ")),
            "{:?}",
            r.response
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0, "{auth_url}");
        assert!(r.unresolved.iter().any(|n| n.starts_with("auth")));
    }
}

#[tokio::test]
async fn concurrent_sends_open_one_browser() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = collection(
        &srv.base_url,
        "secret",
        &[("r.toml", &code_request("public", ""))],
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let (a, b) = tokio::join!(
        send_with(
            &c,
            "r.toml",
            "local",
            Some(headless(&calls)),
            CancellationToken::new()
        ),
        send_with(
            &c,
            "r.toml",
            "local",
            Some(headless(&calls)),
            CancellationToken::new()
        ),
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(echoed_auth(&a).starts_with("Bearer tok-ac-"));
    assert_eq!(echoed_auth(&a), echoed_auth(&b));
}

#[tokio::test]
async fn cancel_while_waiting() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = collection(
        &srv.base_url,
        "secret",
        &[("r.toml", &code_request("public", ""))],
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let cancel = CancellationToken::new();
    let (r, ()) = tokio::join!(
        send_with(&c, "r.toml", "local", Some(idle(&calls)), cancel.clone()),
        async {
            // Until the browser is asked to open, which it does only once.
            while calls.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert_eq!(status(&c, "r.toml", "local"), TokenStatus::SigningIn);
            cancel.cancel();
        }
    );
    assert_eq!(r.response, Err(RunError::Http(HttpError::Cancelled)));
    assert!(r.sent.is_none());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(origins(&r), [AUTHORIZE_ORIGIN]);
    assert_eq!(status(&c, "r.toml", "local"), TokenStatus::None);
}

#[tokio::test]
async fn fetch_new_token_ignores_cache() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = collection(
        &srv.base_url,
        "secret",
        &[("r.toml", &code_request("public", ""))],
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let first = send_with(
        &c,
        "r.toml",
        "local",
        Some(headless(&calls)),
        CancellationToken::new(),
    )
    .await;
    assert!(echoed_auth(&first).starts_with("Bearer tok-ac-"));

    let rt = RuntimeVars::default();
    let s = settings();
    let engine = HttpEngine::new(s.clone()).unwrap();
    let got = fetch_new_token(
        &oauth_of(&c, "r.toml"),
        &VarContext::new(&c, Some("local"), &rt),
        &engine,
        &s,
        Some(headless(&calls)),
        CancellationToken::new(),
    )
    .await;
    assert!(
        matches!(
            got,
            Ok(TokenStatus::Held {
                refresh_token: true,
                ..
            })
        ),
        "{got:?}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let next = send_with(&c, "r.toml", "local", None, CancellationToken::new()).await;
    assert!(echoed_auth(&next).starts_with("Bearer tok-ac-"));
    assert_ne!(
        echoed_auth(&next),
        echoed_auth(&first),
        "the new token is used"
    );
}

#[tokio::test]
async fn failed_code_exchange_masks_code_and_verifier() {
    let srv = zinne_testserver::spawn().await;
    // Client `id` with the wrong secret: the sign-in works, the exchange is
    // refused.
    let (_d, c) = collection(
        &srv.base_url,
        "wrong",
        &[("r.toml", &code_request("id", ""))],
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let r = send_with(
        &c,
        "r.toml",
        "local",
        Some(headless(&calls)),
        CancellationToken::new(),
    )
    .await;
    assert!(r.sent.is_none());
    assert!(
        matches!(&r.response, Err(RunError::Auth(m)) if m.contains("401")),
        "{:?}",
        r.response
    );
    assert_eq!(origins(&r), [AUTHORIZE_ORIGIN, TOKEN_ORIGIN]);
    assert!(
        r.secret_values.iter().any(|v| v.starts_with("code-")),
        "{:?}",
        r.secret_values
    );
    // The PKCE verifier: 43 base64url characters.
    assert!(
        r.secret_values
            .iter()
            .any(|v| v.len() == 43 && !v.starts_with("code-")),
        "{:?}",
        r.secret_values
    );
}

#[tokio::test]
async fn fetch_new_token_masks_its_error() {
    // The token URL is invalid and quotes the client secret and the
    // password, as a provider's error description could.
    let request = "name = \"R\"\nurl = \"http://h/x\"\n\n[auth]\ntype = \"oauth2\"\n\
         grant = \"password\"\ntoken_url = \"not a url {{clientSecret}} pw-secret-1\"\n\
         client_id = \"id\"\nclient_secret = \"{{clientSecret}}\"\n\
         username = \"alice\"\npassword = \"pw-secret-1\"\n";
    let (_d, c) = collection("http://h", "cs-secret-1", &[("r.toml", request)]);
    let rt = RuntimeVars::default();
    let s = settings();
    let engine = HttpEngine::new(s.clone()).unwrap();
    let got = fetch_new_token(
        &oauth_of(&c, "r.toml"),
        &VarContext::new(&c, Some("local"), &rt),
        &engine,
        &s,
        None,
        CancellationToken::new(),
    )
    .await;
    let Err(RunError::Auth(message)) = got else {
        panic!("{got:?}");
    };
    assert!(message.contains("token URL is invalid"), "{message}");
    assert!(!message.contains("cs-secret-1"), "{message}");
    assert!(!message.contains("pw-secret-1"), "{message}");
    assert!(message.contains(REDACTED), "{message}");
}

/// A browser whose first sign-in waits until the test approves it (its URL
/// goes to `pending`); any later one is approved at once, as by
/// [`headless`]. Counts its calls.
fn gated(
    calls: &Arc<AtomicUsize>,
    pending: &Arc<std::sync::Mutex<Option<String>>>,
) -> BrowserOpener {
    let calls = Arc::clone(calls);
    let pending = Arc::clone(pending);
    let later = headless(&Arc::new(AtomicUsize::new(0)));
    Arc::new(move |url: &str| {
        if calls.fetch_add(1, Ordering::SeqCst) == 0 {
            *pending.lock().unwrap() = Some(url.to_owned());
            Ok(())
        } else {
            later(url)
        }
    })
}

/// Follows an authorization URL to the loopback listener: the user approves.
async fn approve(url: String) {
    let engine = HttpEngine::new(settings()).unwrap();
    let get = PreparedRequest {
        method: "GET".into(),
        url,
        headers: Vec::new(),
        body: PreparedBody::None,
        timeout: None,
        follow_redirects: true,
        skip_tls_verify: false,
    };
    let _ = engine.send(get, CancellationToken::new()).await;
}

#[tokio::test]
async fn fetch_new_token_during_a_send_waits_for_its_sign_in() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = collection(
        &srv.base_url,
        "secret",
        &[("r.toml", &code_request("public", ""))],
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let pending = Arc::new(std::sync::Mutex::new(None));
    let browser = gated(&calls, &pending);
    let rt = RuntimeVars::default();
    let s = settings();
    let engine = HttpEngine::new(s.clone()).unwrap();
    let o = oauth_of(&c, "r.toml");
    let vars = VarContext::new(&c, Some("local"), &rt);

    let signing_in = || async {
        while status(&c, "r.toml", "local") != TokenStatus::SigningIn {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let (sent, got, ()) = tokio::join!(
        send_with(
            &c,
            "r.toml",
            "local",
            Some(Arc::clone(&browser)),
            CancellationToken::new()
        ),
        async {
            // Get new token while the send's sign-in is under way.
            signing_in().await;
            fetch_new_token(
                &o,
                &vars,
                &engine,
                &s,
                Some(Arc::clone(&browser)),
                CancellationToken::new(),
            )
            .await
        },
        async {
            signing_in().await;
            // Let Get new token reach the flight lock, then approve.
            tokio::time::sleep(Duration::from_millis(200)).await;
            let url = pending.lock().unwrap().take().expect("browser opened");
            approve(url).await;
        },
    );
    assert!(matches!(got, Ok(TokenStatus::Held { .. })), "{got:?}");
    assert_eq!(calls.load(Ordering::SeqCst), 1, "one sign-in");
    assert!(echoed_auth(&sent).starts_with("Bearer tok-ac-"), "{sent:?}");
    // Get new token got the send's token: the next send uses it.
    let next = send_with(&c, "r.toml", "local", None, CancellationToken::new()).await;
    assert_eq!(echoed_auth(&next), echoed_auth(&sent));
}
