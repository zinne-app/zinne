//! OAuth 2.0 client credentials against the test server's `/token`
//! (client `id`, secret `secret`, Basic client auth, token `tok-123`).

use std::fs;
use std::path::Path;

use serde_json::Value;
use tokio_util::sync::CancellationToken;
use zinne_core::collection::{Collection, RelPath};
use zinne_core::runtime::RuntimeVars;
use zinne_http::{HttpEngine, HttpSettings, ProxySetting};
use zinne_runner::{
    ExchangeStatus, Iteration, Limits, REDACTED, RunError, RunInput, RunResult, TOKEN_ORIGIN, run,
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
    let loc = RelPath::from(rel);
    let request = c.request(&loc).expect("request loaded").clone();
    let s = HttpSettings {
        proxy: ProxySetting::Off,
        ..HttpSettings::default()
    };
    let engine = HttpEngine::new(s.clone()).unwrap();
    run(
        RunInput {
            collection: c,
            location: &loc,
            request: &request,
            env: Some("local"),
            limits: Limits::default(),
            data: None,
            iteration: Iteration::default(),
        },
        &RuntimeVars::default(),
        &engine,
        &s,
        CancellationToken::new(),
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
