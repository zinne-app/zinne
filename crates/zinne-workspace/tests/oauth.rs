use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tempfile::TempDir;
use tokio::runtime::Handle;
use tokio_util::sync::CancellationToken;
use zinne_core::collection::RelPath;
use zinne_http::{HttpEngine, HttpSettings, PreparedBody, PreparedRequest, ProxySetting};
use zinne_runner::{BrowserOpener, TokenStatus};
use zinne_testserver::TestServer;
use zinne_workspace::runner::{RunnerEvent, RunnerState};
use zinne_workspace::settings::{ProxyPref, Settings};
use zinne_workspace::workspace::{CollectionId, TabId, Workspace};

fn write(dir: &TempDir, rel: &str, text: &str) {
    let p = dir.path().join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

const PASSWORD_AUTH: &str = r#"[auth]
type = "oauth2"
grant = "password"
token_url = "{{baseUrl}}/token"
client_id = "id"
client_secret = "secret"
username = "alice"
password = "pw"
"#;

/// An authorization-code auth for a public client: a send needs the browser.
const CODE_AUTH: &str = r#"[auth]
type = "oauth2"
grant = "authorization_code"
token_url = "{{baseUrl}}/token"
auth_url = "{{baseUrl}}/authorize"
client_id = "public"
"#;

/// A collection with the password-grant auth on request `r` (own) and on
/// folder `f` (inherited by `f/i`), plus a bearer request and one that hits
/// `/status/500`. `baseUrl` is unique per test server, so token cache
/// entries never collide between tests.
async fn setup() -> (TestServer, TempDir, Workspace, CollectionId) {
    let server = zinne_testserver::spawn().await;
    let dir = TempDir::new().unwrap();
    write(&dir, "collection.toml", "version = 1\nname = \"T\"\n");
    write(
        &dir,
        "environments/local.toml",
        &format!("[vars]\nbaseUrl = \"{}\"\n", server.base_url),
    );
    write(
        &dir,
        "r.toml",
        &format!("name = \"R\"\nurl = \"{{{{baseUrl}}}}/echo\"\n\n{PASSWORD_AUTH}"),
    );
    write(
        &dir,
        "f/_folder.toml",
        &format!("name = \"F\"\n\n{PASSWORD_AUTH}"),
    );
    write(
        &dir,
        "f/i.toml",
        "name = \"I\"\nurl = \"{{baseUrl}}/echo\"\n\n[auth]\ntype = \"inherit\"\n",
    );
    write(
        &dir,
        "b.toml",
        "name = \"B\"\nurl = \"{{baseUrl}}/echo\"\n\n[auth]\ntype = \"bearer\"\ntoken = \"x\"\n",
    );
    write(
        &dir,
        "fail.toml",
        &format!("name = \"X\"\nurl = \"{{{{baseUrl}}}}/status/500\"\n\n{PASSWORD_AUTH}"),
    );
    write(
        &dir,
        "ac/c.toml",
        &format!("name = \"C\"\nurl = \"{{{{baseUrl}}}}/echo\"\n\n{CODE_AUTH}"),
    );
    let mut settings = Settings::default();
    settings.http.proxy = ProxyPref::Off;
    let mut ws = Workspace::new(settings);
    let c = ws.open_collection(dir.path()).unwrap();
    ws.set_active_env(c, Some("local".to_string()));
    (server, dir, ws, c)
}

fn open(ws: &mut Workspace, c: CollectionId, rel: &str) -> TabId {
    ws.open_request(c, &RelPath::from(rel)).unwrap()
}

/// A browser that follows the authorization URL's redirects, as a user
/// approving at once would.
fn headless() -> BrowserOpener {
    recording(&Arc::new(AtomicUsize::new(0)))
}

/// [`headless`], counting its calls in `calls`.
fn recording(calls: &Arc<AtomicUsize>) -> BrowserOpener {
    let calls = Arc::clone(calls);
    Arc::new(move |url: &str| {
        calls.fetch_add(1, Ordering::SeqCst);
        let url = url.to_owned();
        tokio::spawn(async move {
            let engine = HttpEngine::new(HttpSettings {
                proxy: ProxySetting::Off,
                ..HttpSettings::default()
            })
            .unwrap();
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

#[tokio::test(flavor = "multi_thread")]
async fn status_none_then_held_after_send() {
    let (_s, _d, mut ws, c) = setup().await;
    ws.set_browser_opener(headless());
    let tab = open(&mut ws, c, "r.toml");
    assert_eq!(ws.oauth_status(tab), Some(TokenStatus::None));
    let ticket = ws.start_run(tab, &Handle::current()).unwrap();
    let finished = ticket.join.await.unwrap();
    ws.finish_run(tab, ticket.run_id, ticket.env_at_send, finished);
    assert!(matches!(
        ws.oauth_status(tab),
        Some(TokenStatus::Held { .. })
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn status_for_inherited_auth() {
    let (_s, _d, mut ws, c) = setup().await;
    let tab = open(&mut ws, c, "f/i.toml");
    assert_eq!(ws.oauth_status(tab), Some(TokenStatus::None));
    let status = ws
        .oauth_fetch(tab, &Handle::current())
        .unwrap()
        .await
        .unwrap();
    assert!(matches!(status, Ok(TokenStatus::Held { .. })));
    assert!(matches!(
        ws.oauth_status(tab),
        Some(TokenStatus::Held { .. })
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn clear_drops_token() {
    let (_s, _d, mut ws, c) = setup().await;
    let tab = open(&mut ws, c, "r.toml");
    ws.oauth_fetch(tab, &Handle::current())
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        ws.oauth_status(tab),
        Some(TokenStatus::Held { .. })
    ));
    ws.oauth_clear(tab);
    assert_eq!(ws.oauth_status(tab), Some(TokenStatus::None));
}

#[tokio::test(flavor = "multi_thread")]
async fn fetch_runs_grant_without_sending() {
    let (_s, _d, mut ws, c) = setup().await;
    // The request itself would answer 500; fetching never sends it.
    let tab = open(&mut ws, c, "fail.toml");
    let status = ws
        .oauth_fetch(tab, &Handle::current())
        .unwrap()
        .await
        .unwrap();
    assert!(matches!(status, Ok(TokenStatus::Held { .. })));
}

#[tokio::test(flavor = "multi_thread")]
async fn status_none_for_bearer_auth() {
    let (_s, _d, mut ws, c) = setup().await;
    let tab = open(&mut ws, c, "b.toml");
    assert_eq!(ws.oauth_status(tab), None);
    assert!(ws.oauth_fetch(tab, &Handle::current()).is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn fetch_error_is_masked() {
    let dir = TempDir::new().unwrap();
    write(&dir, "collection.toml", "version = 1\nname = \"T\"\n");
    write(
        &dir,
        "environments/local.toml",
        "secrets = [\"apiKey\"]\n\n[vars]\n",
    );
    write(
        &dir,
        ".local/secrets/local.toml",
        "[vars]\napiKey = \"ak-secret-1\"\n",
    );
    // An invalid token URL is quoted in the error, with an environment
    // secret and the password in it.
    write(
        &dir,
        "m.toml",
        "name = \"M\"\nurl = \"http://h/x\"\n\n[auth]\ntype = \"oauth2\"\n\
         grant = \"password\"\ntoken_url = \"not a url {{apiKey}} pw-secret-1\"\n\
         client_id = \"id\"\nusername = \"alice\"\npassword = \"pw-secret-1\"\n",
    );
    let mut settings = Settings::default();
    settings.http.proxy = ProxyPref::Off;
    let mut ws = Workspace::new(settings);
    let c = ws.open_collection(dir.path()).unwrap();
    ws.set_active_env(c, Some("local".to_string()));
    let tab = open(&mut ws, c, "m.toml");
    let got = ws
        .oauth_fetch(tab, &Handle::current())
        .unwrap()
        .await
        .unwrap();
    let message = got.unwrap_err().to_string();
    assert!(message.contains("token URL is invalid"), "{message}");
    assert!(!message.contains("ak-secret-1"), "{message}");
    assert!(!message.contains("pw-secret-1"), "{message}");
}

#[tokio::test(flavor = "multi_thread")]
async fn send_signs_in_with_the_browser_opener() {
    let (_s, _d, mut ws, c) = setup().await;
    let calls = Arc::new(AtomicUsize::new(0));
    ws.set_browser_opener(recording(&calls));
    let tab = open(&mut ws, c, "ac/c.toml");
    let ticket = ws.start_run(tab, &Handle::current()).unwrap();
    let finished = ticket.join.await.unwrap();
    ws.finish_run(tab, ticket.run_id, ticket.env_at_send, finished);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(matches!(
        ws.oauth_status(tab),
        Some(TokenStatus::Held { .. })
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn collection_run_signs_in_with_the_browser_opener() {
    let (_s, _d, mut ws, c) = setup().await;
    let calls = Arc::new(AtomicUsize::new(0));
    ws.set_browser_opener(recording(&calls));
    let tab = ws.open_runner(c, RelPath::from("ac"));
    let mut ticket = ws
        .start_collection_run(tab, &Handle::current())
        .expect("run started");
    while let Some(event) = ticket.events.recv().await {
        match event {
            RunnerEvent::Step(step) => ws.apply_runner_step(ticket.tab, ticket.run_id, step),
            RunnerEvent::Ended(end) => {
                ws.finish_collection_run(ticket.tab, ticket.run_id, end);
                break;
            }
        }
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let RunnerState::Done { steps, .. } = &ws.runner(tab).unwrap().state else {
        panic!("run not done");
    };
    let step = &steps.steps()[0];
    let response = step.result.response.as_ref().expect("signed in and sent");
    assert_eq!(response.status, 200);
}
