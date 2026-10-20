mod common;

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tempfile::TempDir;
use tokio::runtime::Handle;
use zinne_core::model::{Assert, AssertOp};
use zinne_core::runtime::RuntimeVars;
use zinne_runner::{FailureKind, RunResult, TestOutcome};
use zinne_testserver::TestServer;
use zinne_workspace::runs::FinishEffect;
use zinne_workspace::sent_mask::MASK;
use zinne_workspace::settings::{ProxyPref, Settings};
use zinne_workspace::workspace::{CollectionId, RunState, TabId, Workspace};

const TOKEN: &str = "tok-123456";

fn rewrite(root: &Path, rel: &str, from: &str, to: &str) {
    let file = root.join(rel);
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains(from), "{rel} has no `{from}`");
    fs::write(&file, text.replace(from, to)).unwrap();
}

/// A temp copy of the sample collection pointing at the test server, with
/// `token` declared secret in `local`, opened with `local` active.
async fn setup(settings: Settings) -> (TestServer, TempDir, Workspace, CollectionId) {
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
    rewrite(
        dir.path(),
        "environments/local.toml",
        r#"secrets = ["password"]"#,
        r#"secrets = ["password", "token"]"#,
    );
    let mut settings = settings;
    settings.http.proxy = ProxyPref::Off;
    let mut ws = Workspace::new(settings);
    let c = ws.open_collection(dir.path()).unwrap();
    ws.set_active_env(c, Some("local".to_string()));
    (server, dir, ws, c)
}

/// A new draft tab `GET {{baseUrl}}/echo` with these scripts.
fn scripted(ws: &mut Workspace, c: CollectionId, pre: &str, post: &str) -> TabId {
    let t = ws.new_draft(c);
    ws.update_draft(t, |r| {
        r.url = "{{baseUrl}}/echo".into();
        r.scripts.pre = pre.into();
        r.scripts.post = post.into();
    });
    t
}

/// Send the tab, wait for it and finish the run.
async fn send(ws: &mut Workspace, t: TabId) -> FinishEffect {
    let ticket = ws.start_run(t, &Handle::current()).unwrap();
    let finished = ticket.join.await.unwrap();
    ws.finish_run(t, ticket.run_id, ticket.env_at_send, finished)
}

fn done(ws: &Workspace, t: TabId) -> Arc<RunResult> {
    match &ws.tab(t).unwrap().run {
        RunState::Done(r) => Arc::clone(r),
        other => panic!("not done: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn pre_script_secret_is_masked_everywhere_and_persisted() {
    let (_server, dir, mut ws, c) = setup(Settings::default()).await;
    let t = scripted(
        &mut ws,
        c,
        &format!(
            "pm.environment.set('token','{TOKEN}');\n\
             pm.request.headers.add({{key:'X-T', value: pm.environment.get('token')}});\n\
             console.log('t=' + pm.environment.get('token'));"
        ),
        "pm.test('got ' + pm.environment.get('token'),\n\
           () => pm.expect(pm.environment.get('token')).to.equal('x'));\n\
         pm.test('plain  name ✓ τ', () => {});\n\
         throw new Error('boom ' + pm.environment.get('token'));",
    );
    ws.update_draft(t, |r| {
        r.asserts = vec![Assert {
            expr: "res.status".into(),
            op: AssertOp::Eq,
            value: Some("{{token}}".into()),
            enabled: true,
        }]
    });
    assert_eq!(send(&mut ws, t).await, FinishEffect::Applied);

    let result = done(&ws, t);
    let message = &result.asserts[0].message;
    assert!(
        message.contains(MASK) && !message.contains(TOKEN),
        "{message}"
    );
    // The header was really sent.
    let echo: serde_json::Value =
        serde_json::from_slice(&result.response.as_ref().unwrap().body).unwrap();
    assert_eq!(echo["headers"]["x-t"], TOKEN);

    let console: Vec<&str> = result
        .scripts
        .console
        .iter()
        .map(|e| e.text.as_str())
        .collect();
    assert_eq!(console, [format!("t={MASK}")]);
    assert_eq!(result.scripts.tests.len(), 2);
    let test = &result.scripts.tests[0];
    assert_eq!(test.name, format!("got {MASK}"));
    // A passing test name without a secret is left byte-identical.
    assert_eq!(result.scripts.tests[1].name, "plain  name ✓ τ");
    assert_eq!(result.scripts.tests[1].outcome, TestOutcome::Passed);
    // The script's own error is masked too.
    let failures: Vec<&str> = result
        .scripts
        .failures
        .iter()
        .map(|f| f.message.as_str())
        .collect();
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert!(
        failures[0].contains(&format!("boom {MASK}")) && !failures[0].contains(TOKEN),
        "{}",
        failures[0]
    );
    match &test.outcome {
        TestOutcome::Failed(message) => assert!(
            message.contains(MASK) && !message.contains(TOKEN),
            "{message}"
        ),
        other => panic!("expected a failure, got {other:?}"),
    }
    let mask = &ws.tab(t).unwrap().sent_mask;
    assert_eq!(mask.header_value("X-T", TOKEN), MASK);

    let state = fs::read_to_string(dir.path().join(".local/state.toml")).unwrap();
    let section = state
        .split("[runtime.env.local]")
        .nth(1)
        .unwrap_or_else(|| panic!("no [runtime.env.local] in state.toml: {state}"));
    assert!(
        section.contains(&format!("token = \"{TOKEN}\"")),
        "state.toml: {state}"
    );
    let loaded = RuntimeVars::load(dir.path()).unwrap();
    assert_eq!(
        loaded.env_vars("local").and_then(|v| v.get("token")),
        Some(&TOKEN.to_string())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn script_writes_saved_without_captures() {
    let (_server, dir, mut ws, c) = setup(Settings::default()).await;
    let t = scripted(&mut ws, c, "pm.collectionVariables.set('a','1')", "");
    assert_eq!(send(&mut ws, t).await, FinishEffect::Applied);
    assert_eq!(
        ws.collection(c).unwrap().runtime.collection.get("a"),
        Some(&"1".to_string())
    );
    let state = fs::read_to_string(dir.path().join(".local/state.toml")).unwrap();
    let section = state
        .split("[runtime.collection]")
        .nth(1)
        .unwrap_or_else(|| panic!("no [runtime.collection] in state.toml: {state}"));
    assert!(section.contains("a = \"1\""), "state.toml: {state}");
}

#[tokio::test(flavor = "multi_thread")]
async fn close_tab_during_script_is_stale() {
    let (_server, dir, mut ws, c) = setup(Settings::default()).await;
    let t = scripted(
        &mut ws,
        c,
        "pm.environment.set('token','x-123'); pm.collectionVariables.set('b','2'); while(true){}",
        "",
    );
    let before = ws.collection(c).unwrap().runtime.clone();
    let ticket = ws.start_run(t, &Handle::current()).unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;
    ws.force_close_tab(t);
    let finished = tokio::time::timeout(Duration::from_secs(1), ticket.join)
        .await
        .expect("the run ends within 1 s")
        .unwrap();
    let effect = ws.finish_run(t, ticket.run_id, ticket.env_at_send, finished);
    assert_eq!(effect, FinishEffect::Stale);
    assert_eq!(ws.collection(c).unwrap().runtime, before);
    assert!(!dir.path().join(".local/state.toml").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn runs_do_not_share_script_state() {
    let (_server, _dir, mut ws, c) = setup(Settings::default()).await;
    let first = scripted(&mut ws, c, "globalThis.x = 1; console.log(typeof x)", "");
    let second = scripted(&mut ws, c, "console.log(typeof x)", "");
    send(&mut ws, first).await;
    send(&mut ws, second).await;
    let text = |t| {
        done(&ws, t)
            .scripts
            .console
            .iter()
            .map(|e| e.text.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(text(first), ["number"]);
    assert_eq!(text(second), ["undefined"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn script_limits_from_settings() {
    let mut settings = Settings::default();
    settings.scripts.timeout_ms = 300;
    let (_server, _dir, mut ws, c) = setup(settings).await;
    let t = scripted(&mut ws, c, "", "while(true){}");
    send(&mut ws, t).await;
    let result = done(&ws, t);
    assert!(result.response.is_ok(), "{:?}", result.response);
    assert_eq!(
        result.scripts.failures.len(),
        1,
        "{:?}",
        result.scripts.failures
    );
    let failure = &result.scripts.failures[0];
    assert_eq!(failure.kind, FailureKind::Timeout);
    assert!(failure.message.contains("300 ms"), "{}", failure.message);
}

/// I1: `pm.environment.get` reads the secrets file even when a collection
/// variable shadows it in the full priority; the printed value is masked.
#[tokio::test(flavor = "multi_thread")]
async fn shadowed_secret_printed_by_a_script_is_masked() {
    let (_server, _dir, mut ws, c) = setup(Settings::default()).await;
    // An earlier run shadows the secrets file's `password` for later runs.
    let first = scripted(
        &mut ws,
        c,
        "pm.collectionVariables.set('password', 'B-collvar-pw');",
        "",
    );
    assert_eq!(send(&mut ws, first).await, FinishEffect::Applied);
    let t = scripted(
        &mut ws,
        c,
        "console.log('env=' + pm.environment.get('password'));\n\
         console.log('coll=' + pm.collectionVariables.get('password'));",
        "",
    );
    assert_eq!(send(&mut ws, t).await, FinishEffect::Applied);
    let result = done(&ws, t);
    let console: Vec<&str> = result
        .scripts
        .console
        .iter()
        .map(|e| e.text.as_str())
        .collect();
    assert_eq!(console, [format!("env={MASK}"), format!("coll={MASK}")]);
}

/// I2 + M3: a secret printed by `console.log` of an object (JSON-escaped),
/// by a failing `pm.expect` (quoted, cut at 120 chars), and an assert's
/// expected and actual values are masked.
#[tokio::test(flavor = "multi_thread")]
async fn printed_forms_of_secrets_are_masked() {
    let (_server, _dir, mut ws, c) = setup(Settings::default()).await;
    let long: String = (0..300)
        .map(|i| char::from(b'a' + (i % 26) as u8))
        .collect();
    let odd = r#"q"u\o'te-secret"#;
    let t = scripted(
        &mut ws,
        c,
        &format!(
            "pm.environment.set('token', '{long}');\n\
             pm.environment.set('password', {odd_js});\n\
             pm.request.headers.add({{key: 'Xt', value: pm.environment.get('password')}});\n\
             console.log({{p: pm.environment.get('password')}});",
            odd_js = serde_json::to_string(odd).unwrap(),
        ),
        "pm.test('long', () => pm.expect(pm.environment.get('token')).to.be.a('number'));\n\
         pm.test('odd', () => pm.expect(pm.environment.get('password')).to.equal('x'));",
    );
    ws.update_draft(t, |r| {
        r.asserts = vec![Assert {
            expr: "res.body.headers.xt".into(),
            op: AssertOp::Eq,
            value: Some("{{token}}".into()),
            enabled: true,
        }]
    });
    assert_eq!(send(&mut ws, t).await, FinishEffect::Applied);
    let result = done(&ws, t);

    let console: Vec<&str> = result
        .scripts
        .console
        .iter()
        .map(|e| e.text.as_str())
        .collect();
    assert_eq!(console, [format!(r#"{{"p":"{MASK}"}}"#)]);
    assert_eq!(result.scripts.tests.len(), 2);
    for test in &result.scripts.tests {
        match &test.outcome {
            TestOutcome::Failed(message) => assert!(
                message.contains(MASK)
                    && !message.contains(&long[..40])
                    && !message.contains("te-secret"),
                "{}: {message}",
                test.name
            ),
            other => panic!("{}: expected a failure, got {other:?}", test.name),
        }
    }
    let a = &result.asserts[0];
    assert!(!a.passed);
    let shown = |v: &Option<serde_json::Value>| serde_json::to_string(v).unwrap();
    assert_eq!(shown(&a.expected), format!("\"{MASK}\""));
    assert_eq!(shown(&a.actual), format!("\"{MASK}\""));
}
