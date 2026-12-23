//! `pm.sendRequest` served by `run` through the collection's engine, with the
//! spec's reference token script (§1), against zinne-testserver.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;
use zinne_core::collection::{Collection, RelPath};
use zinne_core::runtime::RuntimeVars;
use zinne_http::{HttpEngine, HttpError, HttpSettings, ProxySetting};
use zinne_runner::{
    ConsoleLevel, Iteration, Limits, Phase, RunError, RunInput, RunResult, ScriptExchange, run,
};

/// The spec's reference fixture (§1), verbatim.
const TOKEN_SCRIPT: &str = include_str!("fixtures/token_script.js");

const MAIN_REQUEST: &str = "name = \"R\"\nurl = \"{{baseUrl}}/echo\"\n\n[auth]\ntype = \"bearer\"\ntoken = \"{{token}}\"\n";

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

fn settings() -> HttpSettings {
    HttpSettings {
        proxy: ProxySetting::Off,
        ..HttpSettings::default()
    }
}

/// Temp collection with environment `local` pointing at `base_url`. `files`
/// are written after it, so they can replace `environments/local.toml` or
/// `collection.toml`.
fn make_collection(base_url: &str, files: &[(&str, &str)]) -> (tempfile::TempDir, Collection) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "collection.toml", "version = 1\nname = \"T\"\n");
    write(
        root,
        "environments/local.toml",
        &format!("[vars]\nbaseUrl = \"{base_url}\"\n"),
    );
    for (rel, text) in files {
        write(root, rel, text);
    }
    let c = Collection::load(root).unwrap();
    (dir, c)
}

/// `local` with the token script's inputs.
fn token_env(base_url: &str, auth_url: &str, secret: &str) -> String {
    format!(
        "[vars]\nbaseUrl = \"{base_url}\"\nauthUrl = \"{auth_url}\"\n\
         clientId = \"id\"\nclientSecret = \"{secret}\"\n"
    )
}

/// The reference script at collection level, the main request at `r.toml`.
fn token_collection(
    base_url: &str,
    auth_url: &str,
    secret: &str,
) -> (tempfile::TempDir, Collection) {
    make_collection(
        base_url,
        &[
            (
                "collection.toml",
                &format!("version = 1\nname = \"T\"\n\n[script]\npre = '''{TOKEN_SCRIPT}'''\n"),
            ),
            (
                "environments/local.toml",
                &token_env(base_url, auth_url, secret),
            ),
            ("r.toml", MAIN_REQUEST),
        ],
    )
}

async fn run_with(
    c: &Collection,
    rel: &str,
    rt: &RuntimeVars,
    cancel: CancellationToken,
) -> RunResult {
    let loc = RelPath::from(rel);
    let request = c.request(&loc).expect("request loaded").clone();
    let s = settings();
    let engine = HttpEngine::new(s.clone()).expect("engine");
    run(
        RunInput {
            collection: c,
            location: &loc,
            request: &request,
            env: Some("local"),
            limits: Limits::default(),
            data: None,
            iteration: Iteration::default(),
            browser: None,
        },
        rt,
        &engine,
        &s,
        cancel,
    )
    .await
}

async fn run_req(c: &Collection, rt: &RuntimeVars) -> RunResult {
    run_with(c, "r.toml", rt, CancellationToken::new()).await
}

fn sent_auth(r: &RunResult) -> Option<String> {
    r.sent
        .as_ref()?
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
        .map(|(_, v)| v.clone())
}

fn status_of(x: &ScriptExchange) -> u16 {
    x.outcome.as_ref().expect("script call answered").status
}

fn op_names(r: &RunResult) -> Vec<&str> {
    r.runtime_ops.iter().map(|o| o.name.as_str()).collect()
}

fn auth_url(base: &str) -> String {
    format!("{base}/token")
}

#[tokio::test]
async fn first_send_fetches_token() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = token_collection(&srv.base_url, "{{baseUrl}}/token", "secret");
    let r = run_req(&c, &RuntimeVars::default()).await;
    assert!(r.scripts.failures.is_empty(), "{:?}", r.scripts.failures);
    assert_eq!(r.scripts.requests.len(), 1, "{:?}", r.scripts.requests);
    let x = &r.scripts.requests[0];
    assert_eq!(status_of(x), 200);
    assert_eq!(x.method, "POST");
    assert_eq!(x.url, auth_url(&srv.base_url));
    assert_eq!(r.response.as_ref().expect("main response").status, 200);
    assert_eq!(sent_auth(&r).as_deref(), Some("Bearer tok-123"));
    assert_eq!(op_names(&r), ["token", "tokenExpiry"]);
}

#[tokio::test]
async fn valid_token_is_reused() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = token_collection(&srv.base_url, "{{baseUrl}}/token", "secret");
    let mut rt = RuntimeVars::default();
    let first = run_req(&c, &rt).await;
    assert_eq!(first.scripts.requests.len(), 1);
    rt.apply(&first.runtime_ops);

    let second = run_req(&c, &rt).await;
    assert!(
        second.scripts.requests.is_empty(),
        "{:?}",
        second.scripts.requests
    );
    assert_eq!(sent_auth(&second).as_deref(), Some("Bearer tok-123"));
}

#[tokio::test]
async fn expired_token_is_refetched() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = token_collection(&srv.base_url, "{{baseUrl}}/token", "secret");
    let mut rt = RuntimeVars::default();
    rt.set_env("local", "token", "stale".into());
    rt.set_env("local", "tokenExpiry", "0".into());
    let r = run_req(&c, &rt).await;
    assert_eq!(r.scripts.requests.len(), 1, "{:?}", r.scripts.requests);
    assert_eq!(status_of(&r.scripts.requests[0]), 200);
    assert_eq!(sent_auth(&r).as_deref(), Some("Bearer tok-123"));
}

#[tokio::test]
async fn token_401_still_sends_main_request() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = token_collection(&srv.base_url, "{{baseUrl}}/token", "wrong");
    let r = run_req(&c, &RuntimeVars::default()).await;
    assert_eq!(r.scripts.requests.len(), 1, "{:?}", r.scripts.requests);
    assert_eq!(status_of(&r.scripts.requests[0]), 401);
    assert!(r.response.is_ok(), "{:?}", r.response);
}

/// `authUrl` names a variable nobody defines: the call goes out with the
/// `{{authHost}}` left in, the engine rejects it, and the callback gets `err`.
#[tokio::test]
async fn unresolved_url_reaches_err_and_main_request_still_sends() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = token_collection(&srv.base_url, "{{authHost}}/token", "secret");
    let r = run_req(&c, &RuntimeVars::default()).await;
    assert_eq!(r.scripts.requests.len(), 1, "{:?}", r.scripts.requests);
    assert!(
        r.scripts.requests[0].outcome.is_err(),
        "{:?}",
        r.scripts.requests[0]
    );
    assert!(
        r.scripts
            .console
            .iter()
            .any(|e| e.level == ConsoleLevel::Warn),
        "{:?}",
        r.scripts.console
    );
    assert!(r.response.is_ok(), "{:?}", r.response);
}

#[tokio::test]
async fn send_request_in_post_phase() {
    let srv = zinne_testserver::spawn().await;
    let post = "pm.sendRequest('{{baseUrl}}/status/204', (err, res) => { pm.test('204', () => pm.expect(res.code).to.equal(204)); });";
    let (_d, c) = make_collection(
        &srv.base_url,
        &[(
            "r.toml",
            &format!(
                "name = \"R\"\nurl = \"{{{{baseUrl}}}}/echo\"\n\n[script]\npost = '''{post}'''\n"
            ),
        )],
    );
    let r = run_req(&c, &RuntimeVars::default()).await;
    assert!(r.scripts.failures.is_empty(), "{:?}", r.scripts.failures);
    assert_eq!(r.scripts.requests.len(), 1, "{:?}", r.scripts.requests);
    assert_eq!(r.scripts.requests[0].phase, Phase::Post);
    assert_eq!(status_of(&r.scripts.requests[0]), 204);
}

#[tokio::test]
async fn cancel_during_slow_token_call() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = token_collection(&srv.base_url, "{{baseUrl}}/token?slow=5000", "secret");
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        trigger.cancel();
    });
    let start = Instant::now();
    let r = run_with(&c, "r.toml", &RuntimeVars::default(), cancel).await;
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(r.response, Err(RunError::Http(HttpError::Cancelled)));
    assert!(!op_names(&r).contains(&"token"), "{:?}", r.runtime_ops);
}
