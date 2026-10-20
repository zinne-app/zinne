mod common;

use std::fs;
use std::path::Path;
use std::time::Duration;

use tempfile::TempDir;
use tokio::runtime::Handle;
use zinne_core::collection::RelPath;
use zinne_core::model::{Auth, KeyValue};
use zinne_core::vars::VarSource;
use zinne_http::HttpError;
use zinne_runner::RunError;
use zinne_testserver::TestServer;
use zinne_workspace::runs::{FinishEffect, Runner};
use zinne_workspace::sent_mask::MASK;
use zinne_workspace::settings::{ProxyPref, Settings};
use zinne_workspace::workspace::{CollectionId, RunState, Workspace};

fn p(s: &str) -> RelPath {
    RelPath::from(s)
}

fn rewrite(root: &Path, rel: &str, from: &str, to: &str) {
    let file = p(rel).to_path(root);
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains(from), "{rel} has no `{from}`");
    fs::write(&file, text.replace(from, to)).unwrap();
}

/// A temp copy of the sample collection whose `baseUrl`s all point at the
/// test server, opened in a workspace that bypasses any system proxy.
async fn setup() -> (TestServer, TempDir, Workspace, CollectionId) {
    let server = zinne_testserver::spawn().await;
    let dir = TempDir::new().unwrap();
    common::copy_fixture(dir.path());
    let base = &server.base_url;
    for (rel, url) in [
        ("collection.toml", "https://api.example.com"),
        ("environments/local.toml", "http://localhost:8080"),
        ("environments/staging.toml", "https://staging.example.com"),
    ] {
        rewrite(dir.path(), rel, url, base);
    }
    // The test server serves the token at `/login`.
    rewrite(dir.path(), "auth/login.toml", "/auth/login", "/login");
    let mut settings = Settings::default();
    settings.http.proxy = ProxyPref::Off;
    let mut ws = Workspace::new(settings);
    let c = ws.open_collection(dir.path()).unwrap();
    ws.set_active_env(c, Some("local".to_string()));
    (server, dir, ws, c)
}

/// Every file under `dir` whose contents mention `needle`, skipping `.local/`.
fn files_containing(dir: &Path, needle: &str, out: &mut Vec<String>) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        if entry.file_name() == ".local" {
            continue;
        }
        if entry.file_type().unwrap().is_dir() {
            files_containing(&entry.path(), needle, out);
        } else if fs::read_to_string(entry.path()).is_ok_and(|t| t.contains(needle)) {
            out.push(entry.path().display().to_string());
        }
    }
}

fn token(ws: &Workspace, c: CollectionId, env: &str) -> Option<String> {
    ws.collection(c)
        .unwrap()
        .runtime
        .env_vars(env)
        .and_then(|vars| vars.get("token").cloned())
}

#[tokio::test(flavor = "multi_thread")]
async fn run_result_lands_in_tab() {
    let (_server, _dir, mut ws, c) = setup().await;
    let t = ws.open_request(c, &p("auth/login.toml")).unwrap();
    let ticket = ws.start_run(t, &Handle::current()).unwrap();
    assert_eq!(ticket.tab, t);
    assert!(matches!(
        ws.tab(t).unwrap().run,
        RunState::Running { run_id, .. } if run_id == ticket.run_id
    ));
    let finished = ticket.join.await.unwrap();
    let effect = ws.finish_run(t, ticket.run_id, ticket.env_at_send, finished);
    assert_eq!(effect, FinishEffect::Applied);
    let RunState::Done(result) = &ws.tab(t).unwrap().run else {
        panic!("expected Done, got {:?}", ws.tab(t).unwrap().run);
    };
    assert_eq!(result.response.as_ref().unwrap().status, 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn login_capture_written_and_saved() {
    let (_server, dir, mut ws, c) = setup().await;
    let t = ws.open_request(c, &p("auth/login.toml")).unwrap();
    let ticket = ws.start_run(t, &Handle::current()).unwrap();
    let finished = ticket.join.await.unwrap();
    let effect = ws.finish_run(t, ticket.run_id, ticket.env_at_send, finished);
    assert_eq!(effect, FinishEffect::Applied);
    assert_eq!(token(&ws, c, "local").as_deref(), Some("T1"));
    let state = fs::read_to_string(dir.path().join(".local/state.toml")).unwrap();
    assert!(state.contains("T1"), "state.toml: {state}");
    let mut leaked = Vec::new();
    files_containing(dir.path(), "T1", &mut leaked);
    assert!(leaked.is_empty(), "token outside .local/: {leaked:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn stale_run_result_ignored() {
    let (_server, _dir, mut ws, c) = setup().await;
    let t = ws.open_request(c, &p("auth/login.toml")).unwrap();
    let first = ws.start_run(t, &Handle::current()).unwrap();
    let second = ws.start_run(t, &Handle::current()).unwrap();
    assert_ne!(first.run_id, second.run_id);
    let finished = first.join.await.unwrap();
    let effect = ws.finish_run(t, first.run_id, first.env_at_send, finished);
    assert_eq!(effect, FinishEffect::Stale);
    assert!(matches!(
        ws.tab(t).unwrap().run,
        RunState::Running { run_id, .. } if run_id == second.run_id
    ));
    assert_eq!(token(&ws, c, "local"), None);
    let finished = second.join.await.unwrap();
    let effect = ws.finish_run(t, second.run_id, second.env_at_send, finished);
    assert_eq!(effect, FinishEffect::Applied);
}

#[tokio::test(flavor = "multi_thread")]
async fn captures_apply_to_env_at_send_time() {
    let (_server, _dir, mut ws, c) = setup().await;
    let t = ws.open_request(c, &p("auth/login.toml")).unwrap();
    let ticket = ws.start_run(t, &Handle::current()).unwrap();
    assert_eq!(ticket.env_at_send.as_deref(), Some("local"));
    ws.set_active_env(c, Some("staging".to_string()));
    let finished = ticket.join.await.unwrap();
    let effect = ws.finish_run(t, ticket.run_id, ticket.env_at_send, finished);
    assert_eq!(effect, FinishEffect::Applied);
    assert_eq!(token(&ws, c, "local").as_deref(), Some("T1"));
    assert_eq!(token(&ws, c, "staging"), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_tab_cancels_run() {
    let (_server, _dir, mut ws, c) = setup().await;
    let t = ws.open_request(c, &p("users/list.toml")).unwrap();
    ws.update_draft(t, |r| r.url = "{{baseUrl}}/slow/1000".into());
    let ticket = ws.start_run(t, &Handle::current()).unwrap();
    ws.force_close_tab(t);
    let finished = tokio::time::timeout(Duration::from_millis(200), ticket.join)
        .await
        .expect("cancelled run should finish within 200 ms")
        .unwrap();
    assert_eq!(
        finished.result.response,
        Err(RunError::Http(HttpError::Cancelled))
    );
    let effect = ws.finish_run(t, ticket.run_id, ticket.env_at_send, finished);
    assert_eq!(effect, FinishEffect::Stale);
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_run_delivers_cancelled_result() {
    let (_server, _dir, mut ws, c) = setup().await;
    let t = ws.open_request(c, &p("users/list.toml")).unwrap();
    ws.update_draft(t, |r| r.url = "{{baseUrl}}/slow/1000".into());
    let ticket = ws.start_run(t, &Handle::current()).unwrap();
    ws.cancel_run(t);
    let finished = tokio::time::timeout(Duration::from_millis(200), ticket.join)
        .await
        .expect("cancelled run should finish within 200 ms")
        .unwrap();
    let effect = ws.finish_run(t, ticket.run_id, ticket.env_at_send, finished);
    assert_eq!(effect, FinishEffect::Applied);
    let RunState::Done(result) = &ws.tab(t).unwrap().run else {
        panic!("expected Done");
    };
    assert_eq!(result.response, Err(RunError::Http(HttpError::Cancelled)));
}

#[tokio::test(flavor = "multi_thread")]
async fn unsaved_draft_sends() {
    let (_server, _dir, mut ws, c) = setup().await;
    let t = ws.new_draft(c);
    ws.update_draft(t, |r| r.url = "{{baseUrl}}/echo".into());
    let ticket = ws.start_run(t, &Handle::current()).unwrap();
    let finished = ticket.join.await.unwrap();
    let effect = ws.finish_run(t, ticket.run_id, ticket.env_at_send, finished);
    assert_eq!(effect, FinishEffect::Applied);
    let RunState::Done(result) = &ws.tab(t).unwrap().run else {
        panic!("expected Done");
    };
    let response = result.response.as_ref().unwrap();
    assert_eq!(response.status, 200);
    let echo: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(echo["path"], "/echo");
    // Collection-level headers reach drafts too.
    assert_eq!(echo["headers"]["accept"], "application/json");
}

#[tokio::test(flavor = "multi_thread")]
async fn start_run_on_missing_tab_is_none() {
    let (_server, _dir, mut ws, c) = setup().await;
    let t = ws.new_draft(c);
    ws.force_close_tab(t);
    assert!(ws.start_run(t, &Handle::current()).is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn runtime_save_failure_reported() {
    let (_server, dir, mut ws, c) = setup().await;
    let t = ws.open_request(c, &p("auth/login.toml")).unwrap();
    let ticket = ws.start_run(t, &Handle::current()).unwrap();
    let finished = ticket.join.await.unwrap();
    fs::write(dir.path().join(".local/state.toml"), "not = [valid").unwrap();
    let effect = ws.finish_run(t, ticket.run_id, ticket.env_at_send, finished);
    assert!(
        matches!(&effect, FinishEffect::RuntimeSaveFailed(msg) if msg.contains("malformed")),
        "{effect:?}"
    );
    assert_eq!(token(&ws, c, "local").as_deref(), Some("T1"));
}

#[test]
fn runner_owns_a_runtime() {
    let runner = Runner::new().unwrap();
    let rt = runner.handle();
    let (_server, _dir, mut ws, c) = rt.block_on(setup());
    let t = ws.open_request(c, &p("auth/login.toml")).unwrap();
    let ticket = ws.start_run(t, &rt).unwrap();
    let finished = rt.block_on(ticket.join).unwrap();
    assert_eq!(finished.result.response.as_ref().unwrap().status, 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn runs_without_captures_leave_state_alone() {
    let (_server, dir, mut ws, c) = setup().await;
    let state = dir.path().join(".local/state.toml");
    let t = ws.open_request(c, &p("users/list.toml")).unwrap();
    let ticket = ws.start_run(t, &Handle::current()).unwrap();
    let finished = ticket.join.await.unwrap();
    assert!(finished.result.response.is_ok());
    let (effect, save) =
        ws.apply_run_result(t, ticket.run_id, ticket.env_at_send, ticket.key, finished);
    assert_eq!(effect, FinishEffect::Applied);
    assert!(save.is_none());

    let t = ws.open_request(c, &p("auth/login.toml")).unwrap();
    ws.update_draft(t, |r| r.url = "{{baseUrl}}/slow/1000".into());
    let ticket = ws.start_run(t, &Handle::current()).unwrap();
    ws.cancel_run(t);
    let finished = ticket.join.await.unwrap();
    assert_eq!(
        finished.result.response,
        Err(RunError::Http(HttpError::Cancelled))
    );
    let effect = ws.finish_run(t, ticket.run_id, ticket.env_at_send, finished);
    assert_eq!(effect, FinishEffect::Applied);
    assert!(!state.exists(), "state.toml should not be written");
}

#[tokio::test(flavor = "multi_thread")]
async fn captures_without_env_go_to_collection_set() {
    let (_server, _dir, mut ws, c) = setup().await;
    ws.set_active_env(c, None);
    let t = ws.open_request(c, &p("auth/login.toml")).unwrap();
    let ticket = ws.start_run(t, &Handle::current()).unwrap();
    assert_eq!(ticket.env_at_send, None);
    let finished = ticket.join.await.unwrap();
    let effect = ws.finish_run(t, ticket.run_id, ticket.env_at_send, finished);
    assert_eq!(effect, FinishEffect::Applied);
    let runtime = &ws.collection(c).unwrap().runtime;
    assert_eq!(
        runtime.collection.get("token").map(String::as_str),
        Some("T1")
    );
    assert!(runtime.env.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn apply_run_result_defers_save() {
    let (_server, dir, mut ws, c) = setup().await;
    let state = dir.path().join(".local/state.toml");
    let t = ws.open_request(c, &p("auth/login.toml")).unwrap();
    let ticket = ws.start_run(t, &Handle::current()).unwrap();
    let finished = ticket.join.await.unwrap();
    let (effect, save) =
        ws.apply_run_result(t, ticket.run_id, ticket.env_at_send, ticket.key, finished);
    assert_eq!(effect, FinishEffect::Applied);
    assert!(matches!(ws.tab(t).unwrap().run, RunState::Done(_)));
    assert_eq!(token(&ws, c, "local").as_deref(), Some("T1"));
    assert!(!state.exists(), "apply_run_result must not write");
    save.expect("captures applied, so a save is due")
        .run()
        .unwrap();
    assert!(fs::read_to_string(&state).unwrap().contains("T1"));
}

#[tokio::test(flavor = "multi_thread")]
async fn abandoned_run_returns_tab_to_idle() {
    let (_server, _dir, mut ws, c) = setup().await;
    let t = ws.open_request(c, &p("users/list.toml")).unwrap();
    ws.update_draft(t, |r| r.url = "{{baseUrl}}/slow/1000".into());
    let first = ws.start_run(t, &Handle::current()).unwrap();
    let second = ws.start_run(t, &Handle::current()).unwrap();
    // Only the current run can be abandoned.
    assert!(!ws.abandon_run(t, first.run_id));
    assert!(matches!(ws.tab(t).unwrap().run, RunState::Running { .. }));
    assert!(ws.abandon_run(t, second.run_id));
    assert!(matches!(ws.tab(t).unwrap().run, RunState::Idle));
    // Its result, should it still arrive, is stale.
    second.join.abort();
    assert!(!ws.abandon_run(t, second.run_id));
}

#[tokio::test(flavor = "multi_thread")]
async fn captured_value_of_a_secret_name_stays_masked() {
    let (_server, dir, mut ws, c) = setup().await;
    rewrite(
        dir.path(),
        "environments/local.toml",
        r#"secrets = ["password"]"#,
        r#"secrets = ["password", "token"]"#,
    );
    ws.reload_collection(c).unwrap();
    let t = ws.open_request(c, &p("auth/login.toml")).unwrap();
    let ticket = ws.start_run(t, &Handle::current()).unwrap();
    let finished = ticket.join.await.unwrap();
    ws.finish_run(t, ticket.run_id, ticket.env_at_send, finished);

    // The capture outranks the secrets file, but `token` is still a secret.
    let chips = ws.var_chips(t, "{{token}}");
    assert_eq!(chips[0].source, Some(VarSource::RuntimeEnv));
    assert_eq!(chips[0].value.as_deref(), Some("T1"));
    assert!(chips[0].secret);

    let t = ws.new_draft(c);
    ws.update_draft(t, |r| {
        r.url = "{{baseUrl}}/echo".into();
        r.headers = vec![KeyValue {
            name: "X-Token".into(),
            value: "{{token}}".into(),
            enabled: true,
        }];
        r.auth = Auth::Bearer {
            token: "{{token}}".into(),
        };
    });
    let ticket = ws.start_run(t, &Handle::current()).unwrap();
    let finished = ticket.join.await.unwrap();
    ws.finish_run(t, ticket.run_id, ticket.env_at_send, finished);
    let mask = &ws.tab(t).unwrap().sent_mask;
    assert_eq!(mask.header_value("Authorization", "Bearer T1"), MASK);
    assert_eq!(mask.header_value("X-Token", "T1"), MASK);
}
