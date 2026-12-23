//! Pre- and post-response scripts inside `run` (R4–R7), against zinne-testserver.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio_util::sync::CancellationToken;
use zinne_core::collection::{Collection, RelPath};
use zinne_core::data_file::DataRow;
use zinne_core::runtime::{RuntimeOp, RuntimeScope, RuntimeVars};
use zinne_http::{HttpEngine, HttpError, HttpSettings, ProxySetting};
use zinne_runner::{
    FailureKind, Iteration, Limits, NextRequest, Phase, RunError, RunInput, RunResult, TestOutcome,
    apply_captures, run, step_passed,
};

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

/// Runs `rel` with `limits` and `cancel`.
async fn run_with(
    c: &Collection,
    rel: &str,
    env: Option<&str>,
    rt: &RuntimeVars,
    limits: Limits,
    cancel: CancellationToken,
) -> RunResult {
    run_iter(c, rel, env, rt, limits, cancel, None, Iteration::default()).await
}

#[allow(clippy::too_many_arguments)]
async fn run_iter(
    c: &Collection,
    rel: &str,
    env: Option<&str>,
    rt: &RuntimeVars,
    limits: Limits,
    cancel: CancellationToken,
    data: Option<&DataRow>,
    iteration: Iteration,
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
            env,
            limits,
            data,
            iteration,
            browser: None,
        },
        rt,
        &engine,
        &s,
        cancel,
    )
    .await
}

async fn run_req(c: &Collection, rel: &str, env: Option<&str>, rt: &RuntimeVars) -> RunResult {
    run_with(c, rel, env, rt, Limits::default(), CancellationToken::new()).await
}

/// A request `GET {{baseUrl}}<path>` with the given pre and post scripts and
/// any extra TOML (asserts, captures) appended.
fn request_toml(path: &str, pre: &str, post: &str, extra: &str) -> String {
    format!(
        "name = \"R\"\nurl = \"{{{{baseUrl}}}}{path}\"\n\n[script]\npre = '''{pre}'''\npost = '''{post}'''\n{extra}"
    )
}

fn echoed(r: &RunResult) -> Value {
    let resp = r.response.as_ref().expect("response ok");
    serde_json::from_slice(&resp.body).expect("echo json")
}

fn env_op(name: &str, value: &str) -> RuntimeOp {
    RuntimeOp {
        scope: RuntimeScope::Env("local".into()),
        name: name.into(),
        value: Some(value.into()),
    }
}

#[tokio::test]
async fn pre_script_mutates_request_on_the_wire() {
    let srv = zinne_testserver::spawn().await;
    let pre = "pm.request.headers.add({key: 'X-From-Script', value: '1'});\n\
               pm.request.url.query.upsert({key: 'q', value: '2'});\n\
               pm.request.method = 'POST';";
    let (_d, c) = make_collection(
        &srv.base_url,
        &[("r.toml", &request_toml("/echo", pre, "", ""))],
    );
    let r = run_req(&c, "r.toml", Some("local"), &RuntimeVars::default()).await;
    assert!(r.scripts.failures.is_empty(), "{:?}", r.scripts.failures);
    let echo = echoed(&r);
    assert_eq!(echo["method"], "POST");
    assert_eq!(echo["query"], "q=2");
    assert_eq!(echo["headers"]["x-from-script"], "1");
}

#[tokio::test]
async fn pre_script_env_set_resolves_in_same_request() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[(
            "r.toml",
            &request_toml("/echo?id={{id}}", "pm.environment.set('id','42')", "", ""),
        )],
    );
    let r = run_req(&c, "r.toml", Some("local"), &RuntimeVars::default()).await;
    assert!(r.unresolved.is_empty(), "{:?}", r.unresolved);
    assert_eq!(echoed(&r)["query"], "id=42");
    assert_eq!(r.runtime_ops, [env_op("id", "42")]);
}

#[tokio::test]
async fn env_set_without_env_writes_collection_scope() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[(
            "r.toml",
            &format!(
                "name = \"R\"\nurl = \"{}/echo?id={{{{id}}}}\"\n\n[script]\npre = \"pm.environment.set('id','7')\"\n",
                srv.base_url
            ),
        )],
    );
    let r = run_req(&c, "r.toml", None, &RuntimeVars::default()).await;
    assert_eq!(echoed(&r)["query"], "id=7");
    assert_eq!(
        r.runtime_ops,
        [RuntimeOp {
            scope: RuntimeScope::Collection,
            name: "id".into(),
            value: Some("7".into()),
        }]
    );
}

#[tokio::test]
async fn variables_set_is_local_only() {
    let srv = zinne_testserver::spawn().await;
    let toml = request_toml("/echo", "pm.variables.set('x','1')", "", "")
        + "\n[headers]\nX-Local = \"{{x}}\"\n";
    let (_d, c) = make_collection(&srv.base_url, &[("r.toml", &toml)]);
    let r = run_req(&c, "r.toml", Some("local"), &RuntimeVars::default()).await;
    assert_eq!(echoed(&r)["headers"]["x-local"], "1");
    assert!(r.runtime_ops.is_empty(), "{:?}", r.runtime_ops);
}

#[tokio::test]
async fn scripts_run_outermost_first_both_phases() {
    let srv = zinne_testserver::spawn().await;
    let level = |name: &str| {
        format!("[script]\npre = \"console.log('{name}')\"\npost = \"console.log('{name}')\"\n")
    };
    let (_d, c) = make_collection(
        &srv.base_url,
        &[
            (
                "collection.toml",
                &format!("version = 1\nname = \"T\"\n\n{}", level("collection")),
            ),
            ("auth/_folder.toml", &level("auth")),
            (
                "auth/r.toml",
                &request_toml(
                    "/echo",
                    "console.log('request')",
                    "console.log('request')",
                    "",
                ),
            ),
        ],
    );
    let r = run_req(&c, "auth/r.toml", Some("local"), &RuntimeVars::default()).await;
    assert!(r.scripts.failures.is_empty(), "{:?}", r.scripts.failures);
    let texts: Vec<&str> = r.scripts.console.iter().map(|e| e.text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "collection",
            "auth",
            "request",
            "collection",
            "auth",
            "request"
        ]
    );
    let origins: Vec<&str> = r
        .scripts
        .console
        .iter()
        .map(|e| e.origin.as_str())
        .collect();
    assert_eq!(origins, texts);
    let phases: Vec<Phase> = r.scripts.console.iter().map(|e| e.phase).collect();
    assert_eq!(
        phases,
        [
            Phase::Pre,
            Phase::Pre,
            Phase::Pre,
            Phase::Post,
            Phase::Post,
            Phase::Post
        ]
    );
}

const STATUS_ASSERT: &str = "\n[[assert]]\nexpr = \"res.status\"\nop = \"eq\"\nvalue = 200\n";

#[tokio::test]
async fn post_script_tests_and_asserts_together() {
    let srv = zinne_testserver::spawn().await;
    let post = "pm.test('status', () => pm.response.to.have.status(200))";
    let (_d, c) = make_collection(
        &srv.base_url,
        &[("r.toml", &request_toml("/echo", "", post, STATUS_ASSERT))],
    );
    let r = run_req(&c, "r.toml", Some("local"), &RuntimeVars::default()).await;
    assert_eq!(r.scripts.tests.len(), 1, "{:?}", r.scripts);
    assert_eq!(r.scripts.tests[0].name, "status");
    assert_eq!(r.scripts.tests[0].outcome, TestOutcome::Passed);
    assert_eq!(r.asserts.len(), 1);
    assert!(r.asserts[0].passed, "{}", r.asserts[0].message);
}

#[tokio::test]
async fn assert_sees_post_script_variable() {
    let srv = zinne_testserver::spawn().await;
    let extra = "\n[[assert]]\nexpr = \"res.status\"\nop = \"eq\"\nvalue = \"{{expected}}\"\n";
    let (_d, c) = make_collection(
        &srv.base_url,
        &[(
            "r.toml",
            &request_toml("/echo", "", "pm.environment.set('expected', 200)", extra),
        )],
    );
    let r = run_req(&c, "r.toml", Some("local"), &RuntimeVars::default()).await;
    assert_eq!(r.asserts.len(), 1);
    assert!(r.asserts[0].passed, "{}", r.asserts[0].message);
    assert_eq!(r.runtime_ops, [env_op("expected", "200")]);
}

#[tokio::test]
async fn post_ops_return_when_asserts_fail() {
    let srv = zinne_testserver::spawn().await;
    let extra = "\n[[assert]]\nexpr = \"res.status\"\nop = \"eq\"\nvalue = 201\n";
    let (_d, c) = make_collection(
        &srv.base_url,
        &[(
            "r.toml",
            &request_toml("/echo", "", "pm.environment.set('seen', 'yes')", extra),
        )],
    );
    let r = run_req(&c, "r.toml", Some("local"), &RuntimeVars::default()).await;
    assert!(!r.asserts[0].passed);
    assert_eq!(r.runtime_ops, [env_op("seen", "yes")]);
}

#[tokio::test]
async fn capture_wins_over_script_write() {
    let srv = zinne_testserver::spawn().await;
    let extra = "\n[[capture]]\nvar = \"token\"\nfrom = \"res.body.method\"\n";
    let (_d, c) = make_collection(
        &srv.base_url,
        &[(
            "r.toml",
            &request_toml("/echo", "", "pm.environment.set('token', 'a')", extra),
        )],
    );
    let mut rt = RuntimeVars::default();
    let r = run_req(&c, "r.toml", Some("local"), &rt).await;
    assert_eq!(r.runtime_ops, [env_op("token", "a")]);
    rt.apply(&r.runtime_ops);
    apply_captures(&mut rt, Some("local"), &r.captures);
    assert_eq!(rt.env_vars("local").unwrap()["token"], "GET");
}

#[tokio::test]
async fn pre_script_error_still_sends() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[(
            "r.toml",
            &request_toml("/echo", "throw new Error('x')", "", ""),
        )],
    );
    let r = run_req(&c, "r.toml", Some("local"), &RuntimeVars::default()).await;
    assert!(r.response.is_ok(), "{:?}", r.response);
    assert!(r.sent.is_some());
    assert_eq!(r.scripts.failures.len(), 1, "{:?}", r.scripts.failures);
    assert_eq!(r.scripts.failures[0].kind, FailureKind::Error);
    assert_eq!(r.scripts.failures[0].phase, Phase::Pre);
}

#[tokio::test]
async fn cancel_during_pre_script_stops_quickly() {
    let srv = zinne_testserver::spawn().await;
    let pre = "pm.environment.set('leak', '1'); pm.variables.set('l', '2'); while(true){}";
    let (_d, c) = make_collection(
        &srv.base_url,
        &[
            ("r.toml", &request_toml("/echo", pre, "", "")),
            ("ok.toml", "name = \"Ok\"\nurl = \"{{baseUrl}}/echo\"\n"),
        ],
    );
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        trigger.cancel();
    });
    let start = Instant::now();
    let r = run_with(
        &c,
        "r.toml",
        Some("local"),
        &RuntimeVars::default(),
        Limits::default(),
        cancel,
    )
    .await;
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(r.response, Err(RunError::Http(HttpError::Cancelled)));
    assert!(r.sent.is_none());
    assert!(r.runtime_ops.is_empty(), "{:?}", r.runtime_ops);
    assert!(r.asserts.is_empty() && r.captures.is_empty());
    assert_eq!(r.scripts.failures.len(), 1, "{:?}", r.scripts.failures);
    assert_eq!(r.scripts.failures[0].kind, FailureKind::Cancelled);

    // The next send works.
    let r = run_req(&c, "ok.toml", Some("local"), &RuntimeVars::default()).await;
    assert!(r.response.is_ok());
}

#[tokio::test]
async fn post_script_timeout_keeps_response() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[("r.toml", &request_toml("/echo", "", "while(true){}", ""))],
    );
    let limits = Limits {
        timeout: Duration::from_millis(200),
        ..Limits::default()
    };
    let r = run_with(
        &c,
        "r.toml",
        Some("local"),
        &RuntimeVars::default(),
        limits,
        CancellationToken::new(),
    )
    .await;
    assert!(r.response.is_ok(), "{:?}", r.response);
    assert_eq!(r.scripts.failures.len(), 1, "{:?}", r.scripts.failures);
    assert_eq!(r.scripts.failures[0].kind, FailureKind::Timeout);
    assert_eq!(r.scripts.failures[0].phase, Phase::Post);
}

#[tokio::test]
async fn huge_body_oom_reported_response_kept() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[(
            "r.toml",
            &request_toml("/bytes/50000000", "", "pm.response.text().length", ""),
        )],
    );
    let limits = Limits {
        memory_bytes: 16 * 1024 * 1024,
        ..Limits::default()
    };
    let r = run_with(
        &c,
        "r.toml",
        Some("local"),
        &RuntimeVars::default(),
        limits,
        CancellationToken::new(),
    )
    .await;
    let resp = r.response.as_ref().expect("response kept");
    assert_eq!(resp.body.len(), 50_000_000);
    assert_eq!(r.scripts.failures.len(), 1, "{:?}", r.scripts.failures);
    assert_eq!(r.scripts.failures[0].kind, FailureKind::OutOfMemory);
}

/// `environments/local.toml` for `base_url` declaring `secrets`.
fn env_with_secrets(base_url: &str, secrets: &str) -> String {
    format!("secrets = [{secrets}]\n\n[vars]\nbaseUrl = \"{base_url}\"\n")
}

/// Runtime values with `local`'s `name` set to `value`.
fn runtime_with(name: &str, value: &str) -> RuntimeVars {
    let mut rt = RuntimeVars::default();
    rt.set_env("local", name, value.into());
    rt
}

/// Runs `rel` and cancels it after `after`.
async fn run_cancelled_after(c: &Collection, rel: &str, after: Duration) -> RunResult {
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(after).await;
        trigger.cancel();
    });
    run_with(
        c,
        rel,
        Some("local"),
        &RuntimeVars::default(),
        Limits::default(),
        cancel,
    )
    .await
}

#[tokio::test]
async fn cancelled_pre_phase_still_reports_its_secrets() {
    let srv = zinne_testserver::spawn().await;
    let pre = "pm.environment.set('token', 's3cr3t-pre');\n\
               pm.variables.set('pass', 'l0cal-pre');\n\
               console.log(pm.environment.get('token'), pm.variables.get('pass'));\n\
               while(true){}";
    let (_d, c) = make_collection(
        &srv.base_url,
        &[
            (
                "environments/local.toml",
                &env_with_secrets(&srv.base_url, "\"token\", \"pass\""),
            ),
            ("r.toml", &request_toml("/echo", pre, "", "")),
        ],
    );
    let r = run_cancelled_after(&c, "r.toml", Duration::from_millis(100)).await;
    assert_eq!(r.response, Err(RunError::Http(HttpError::Cancelled)));
    assert_eq!(r.scripts.console[0].text, "s3cr3t-pre l0cal-pre");
    assert!(r.runtime_ops.is_empty(), "{:?}", r.runtime_ops);
    assert_eq!(r.secret_values, ["s3cr3t-pre", "l0cal-pre"]);
}

/// A one-request HTTP server on a std thread: it answers `{"method":"GET"}`
/// with `Connection: close`, then waits for the client to close its end,
/// which it does only once it has read the whole response. Its address and
/// a receiver that fires then.
fn serve_once() -> (String, tokio::sync::oneshot::Receiver<()>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (done, served) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut seen = Vec::new();
        let mut buf = [0u8; 1024];
        while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = stream.read(&mut buf).unwrap();
            assert!(n > 0, "request ended early");
            seen.extend_from_slice(&buf[..n]);
        }
        let body = r#"{"method":"GET"}"#;
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).unwrap();
        stream.write_all(body.as_bytes()).unwrap();
        stream.flush().unwrap();
        // EOF (or a reset): the client has the response and dropped the
        // connection.
        while matches!(stream.read(&mut buf), Ok(n) if n > 0) {}
        let _ = done.send(());
    });
    (base, served)
}

/// T7b: a cancelled post phase keeps the response, asserts and captures and
/// drops only its own writes; the secrets it set are still reported.
///
/// M4: cancelled once the client has read the whole response (the test
/// server sees it close the connection) plus a margin for the post phase to
/// start; the post script's own timeout (30 s) is far beyond that margin, so
/// neither a slow send nor a slow machine changes the outcome.
#[tokio::test]
async fn cancelled_post_phase_keeps_response_and_reports_secrets() {
    let (base, served) = serve_once();
    let post = "pm.environment.set('token', 's3cr3t-post');\n\
                console.log(pm.environment.get('token'));\n\
                while(true){}";
    let extra = format!("{STATUS_ASSERT}\n[[capture]]\nvar = \"m\"\nfrom = \"res.body.method\"\n");
    let (_d, c) = make_collection(
        &base,
        &[
            (
                "environments/local.toml",
                &env_with_secrets(&base, "\"token\""),
            ),
            (
                "r.toml",
                &request_toml("/echo", "pm.environment.set('pre', '1')", post, &extra),
            ),
        ],
    );
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    tokio::spawn(async move {
        served.await.expect("the request was served");
        tokio::time::sleep(Duration::from_millis(500)).await;
        trigger.cancel();
    });
    let limits = Limits {
        timeout: Duration::from_secs(30),
        ..Limits::default()
    };
    let start = Instant::now();
    let r = run_with(
        &c,
        "r.toml",
        Some("local"),
        &RuntimeVars::default(),
        limits,
        cancel,
    )
    .await;
    assert!(start.elapsed() < Duration::from_secs(10));
    assert!(r.response.is_ok(), "{:?}", r.response);
    assert_eq!(r.scripts.failures.len(), 1, "{:?}", r.scripts.failures);
    assert_eq!(r.scripts.failures[0].kind, FailureKind::Cancelled);
    assert_eq!(r.scripts.failures[0].phase, Phase::Post);
    assert_eq!(r.asserts.len(), 1);
    assert!(r.asserts[0].passed);
    assert_eq!(r.captures.len(), 1);
    assert_eq!(r.captures[0].value.as_deref(), Some("GET"));
    // The pre phase's write stays; the cancelled post phase's is dropped.
    assert_eq!(r.runtime_ops, [env_op("pre", "1")]);
    assert_eq!(r.secret_values, ["s3cr3t-post"]);
}

/// R7: before pre, after pre and after post, deduplicated in that order.
#[tokio::test]
async fn secret_values_cover_script_writes() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[
            (
                "environments/local.toml",
                &env_with_secrets(&srv.base_url, "\"token\", \"other\""),
            ),
            (
                "r.toml",
                &request_toml(
                    "/echo",
                    "pm.environment.set('token', 's3cr3t-1'); pm.environment.set('other', 's3cr3t-0')",
                    "pm.environment.set('token', 's3cr3t-2')",
                    "",
                ),
            ),
        ],
    );
    let rt = runtime_with("token", "s3cr3t-0");
    let r = run_req(&c, "r.toml", Some("local"), &rt).await;
    assert!(r.scripts.failures.is_empty(), "{:?}", r.scripts.failures);
    assert_eq!(r.secret_values, ["s3cr3t-0", "s3cr3t-1", "s3cr3t-2"]);
}

/// I1: a script's scope can read a layer the full priority shadows, so
/// every layer's value of a secret name is reported, not only the winner's.
#[tokio::test]
async fn secret_values_include_shadowed_layers() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[
            (
                "environments/local.toml",
                &env_with_secrets(&srv.base_url, "\"token\""),
            ),
            (
                ".local/secrets/local.toml",
                "[vars]\ntoken = \"S-file-secret\"\n",
            ),
            (
                "r.toml",
                &request_toml("/echo", "console.log(pm.environment.get('token'));", "", ""),
            ),
        ],
    );
    // An earlier `pm.collectionVariables.set('token', ..)` shadows the
    // secrets file for the whole run.
    let mut rt = RuntimeVars::default();
    rt.set_collection("token", "B-collvar".into());
    let r = run_req(&c, "r.toml", Some("local"), &rt).await;
    assert!(r.scripts.failures.is_empty(), "{:?}", r.scripts.failures);
    assert_eq!(r.scripts.console[0].text, "S-file-secret");
    assert!(
        r.secret_values.contains(&"S-file-secret".to_string())
            && r.secret_values.contains(&"B-collvar".to_string()),
        "{:?}",
        r.secret_values
    );
}

/// T7a: without scripts no secret values are collected (`SentMask` covers
/// that case), even when the environment has some.
#[tokio::test]
async fn no_scripts_no_report() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[
            (
                "environments/local.toml",
                &env_with_secrets(&srv.base_url, "\"token\""),
            ),
            ("r.toml", "name = \"R\"\nurl = \"{{baseUrl}}/echo\"\n"),
        ],
    );
    let rt = runtime_with("token", "s3cr3t-0");
    let r = run_req(&c, "r.toml", Some("local"), &rt).await;
    assert!(r.response.is_ok());
    assert!(r.scripts.is_empty());
    assert!(r.runtime_ops.is_empty());
    assert!(r.secret_values.is_empty(), "{:?}", r.secret_values);
}

/// Review Focus #3: a real Postman export, imported, then run.
#[tokio::test]
async fn imported_nested_entities_runs_scripts_in_order() {
    let srv = zinne_testserver::spawn().await;
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../zinne-postman/tests/fixtures/postman/nested-entities.v2.1.json");
    let plan = zinne_postman::PostmanImport::prepare(&source, &[]).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let root = plan.write(&tmp.path().join("imported")).unwrap().root;
    let echo = format!("{}/echo", srv.base_url);
    for rel in ["f1/basic.toml", "oauth1.toml"] {
        let p = root.join(rel);
        let text = fs::read_to_string(&p).unwrap();
        assert!(
            text.contains("https://postman-echo.com/get"),
            "{rel}: {text}"
        );
        fs::write(&p, text.replace("https://postman-echo.com/get", &echo)).unwrap();
    }
    let c = Collection::load(&root).unwrap();
    assert!(c.problems.is_empty(), "{:?}", c.problems);
    let texts = |r: &RunResult| -> Vec<String> {
        r.scripts.console.iter().map(|e| e.text.clone()).collect()
    };

    let basic = run_req(&c, "f1/basic.toml", None, &RuntimeVars::default()).await;
    assert!(
        basic.scripts.failures.is_empty(),
        "{:?}",
        basic.scripts.failures
    );
    assert_eq!(
        texts(&basic),
        [
            "Collection level pre request script",
            "Folder level pre request script",
            "Request level pre request script",
            "Collection level test script",
            "Folder level test script",
            "Request level test script",
        ]
    );
    let auth = echoed(&basic)["headers"]["authorization"]
        .as_str()
        .expect("an Authorization header")
        .to_string();
    use base64::Engine as _;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(auth.strip_prefix("Basic ").expect("Basic auth"))
        .unwrap();
    assert_eq!(
        String::from_utf8(decoded).unwrap(),
        "{{username}}:{{token}}"
    );

    let oauth = run_req(&c, "oauth1.toml", None, &RuntimeVars::default()).await;
    assert!(
        oauth.scripts.failures.is_empty(),
        "{:?}",
        oauth.scripts.failures
    );
    assert!(
        echoed(&oauth)["headers"].get("authorization").is_none(),
        "{}",
        echoed(&oauth)
    );
    assert_eq!(
        texts(&oauth),
        [
            "Collection level pre request script",
            "Request level pre request script",
            "Collection level test script",
            "Request level test script",
        ]
    );
}

/// Review Focus #3: an imported request inherits its folder's auth at run
/// time, and a `noauth` request under that folder sends none.
#[tokio::test]
async fn imported_edge_cases_inherit_folder_auth() {
    let srv = zinne_testserver::spawn().await;
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../zinne-postman/tests/fixtures/postman/edge-cases.v2.1.json");
    let plan = zinne_postman::PostmanImport::prepare(&source, &[]).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let root = plan.write(&tmp.path().join("imported")).unwrap().root;
    let echo = format!("{}/echo", srv.base_url);
    for (rel, url) in [
        ("admin/list-users.toml", "{{baseUrl}}/admin/users"),
        ("admin/public-status.toml", "{{baseUrl}}/status"),
    ] {
        let p = root.join(rel);
        let text = fs::read_to_string(&p).unwrap();
        assert!(text.contains(url), "{rel}: {text}");
        fs::write(&p, text.replace(url, &echo)).unwrap();
    }
    let c = Collection::load(&root).unwrap();
    assert!(c.problems.is_empty(), "{:?}", c.problems);

    let inherited = run_req(&c, "admin/list-users.toml", None, &RuntimeVars::default()).await;
    assert!(
        inherited.scripts.failures.is_empty(),
        "{:?}",
        inherited.scripts.failures
    );
    let headers = &echoed(&inherited)["headers"];
    assert_eq!(
        headers["authorization"], "Bearer {{adminToken}}",
        "{headers}"
    );
    assert!(
        headers.get("x-api-key").is_none(),
        "folder auth replaces the collection's: {headers}"
    );
    let texts: Vec<&str> = inherited
        .scripts
        .console
        .iter()
        .map(|e| e.text.as_str())
        .collect();
    assert_eq!(texts, ["Admin pre-request script"]);

    let public = run_req(
        &c,
        "admin/public-status.toml",
        None,
        &RuntimeVars::default(),
    )
    .await;
    let headers = &echoed(&public)["headers"];
    assert!(headers.get("authorization").is_none(), "{headers}");
    assert!(headers.get("x-api-key").is_none(), "{headers}");
}

fn named(n: &str) -> Option<NextRequest> {
    Some(NextRequest::Name(n.into()))
}

#[tokio::test]
async fn next_request_from_post() {
    let srv = zinne_testserver::spawn().await;
    let post = "pm.setNextRequest('B')";
    let (_d, c) = make_collection(
        &srv.base_url,
        &[("r.toml", &request_toml("/echo", "", post, ""))],
    );
    let r = run_req(&c, "r.toml", Some("local"), &RuntimeVars::default()).await;
    assert_eq!(r.next_request, named("B"));
}

#[tokio::test]
async fn post_overrides_pre() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[(
            "r.toml",
            &request_toml(
                "/echo",
                "pm.setNextRequest('A')",
                "pm.setNextRequest('B')",
                "",
            ),
        )],
    );
    let r = run_req(&c, "r.toml", Some("local"), &RuntimeVars::default()).await;
    assert_eq!(r.next_request, named("B"));
}

#[tokio::test]
async fn pre_kept_when_post_silent() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[(
            "r.toml",
            &request_toml("/echo", "pm.setNextRequest('A')", "console.log('x')", ""),
        )],
    );
    let r = run_req(&c, "r.toml", Some("local"), &RuntimeVars::default()).await;
    assert_eq!(r.next_request, named("A"));
}

#[tokio::test]
async fn cancelled_pre_drops_next() {
    let srv = zinne_testserver::spawn().await;
    let pre = "pm.setNextRequest('A'); while(true){}";
    let (_d, c) = make_collection(
        &srv.base_url,
        &[("r.toml", &request_toml("/echo", pre, "", ""))],
    );
    let r = run_cancelled_after(&c, "r.toml", Duration::from_millis(100)).await;
    assert_eq!(r.response, Err(RunError::Http(HttpError::Cancelled)));
    assert_eq!(r.next_request, None);
}

#[tokio::test]
async fn cancelled_post_drops_next() {
    let (base, served) = serve_once();
    let post = "pm.setNextRequest('A'); while(true){}";
    let (_d, c) = make_collection(&base, &[("r.toml", &request_toml("/echo", "", post, ""))]);
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    tokio::spawn(async move {
        served.await.expect("the request was served");
        tokio::time::sleep(Duration::from_millis(500)).await;
        trigger.cancel();
    });
    let limits = Limits {
        timeout: Duration::from_secs(30),
        ..Limits::default()
    };
    let r = run_with(
        &c,
        "r.toml",
        Some("local"),
        &RuntimeVars::default(),
        limits,
        cancel,
    )
    .await;
    assert!(r.response.is_ok(), "{:?}", r.response);
    assert_eq!(r.next_request, None);
}

#[tokio::test]
async fn step_passed_404_without_tests() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[("r.toml", &request_toml("/status/404", "", "", ""))],
    );
    let r = run_req(&c, "r.toml", Some("local"), &RuntimeVars::default()).await;
    assert_eq!(r.response.as_ref().unwrap().status, 404);
    assert!(step_passed(&r));
}

#[tokio::test]
async fn step_fails_on_failed_test() {
    let srv = zinne_testserver::spawn().await;
    let post = "pm.test('t', function(){ throw new Error('no') })";
    let (_d, c) = make_collection(
        &srv.base_url,
        &[("r.toml", &request_toml("/echo", "", post, ""))],
    );
    let r = run_req(&c, "r.toml", Some("local"), &RuntimeVars::default()).await;
    assert!(!step_passed(&r));
}

#[tokio::test]
async fn step_fails_on_failed_assert() {
    let srv = zinne_testserver::spawn().await;
    let extra = "\n[[assert]]\nexpr = \"res.status\"\nop = \"eq\"\nvalue = 201\n";
    let (_d, c) = make_collection(
        &srv.base_url,
        &[("r.toml", &request_toml("/echo", "", "", extra))],
    );
    let r = run_req(&c, "r.toml", Some("local"), &RuntimeVars::default()).await;
    assert!(!r.asserts[0].passed);
    assert!(!step_passed(&r));
}

#[tokio::test]
async fn step_fails_on_script_failure() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[(
            "r.toml",
            &request_toml("/echo", "throw new Error('x')", "", ""),
        )],
    );
    let r = run_req(&c, "r.toml", Some("local"), &RuntimeVars::default()).await;
    assert!(r.response.is_ok());
    assert!(!step_passed(&r));
}

#[tokio::test]
async fn step_fails_on_prepare_error() {
    let srv = zinne_testserver::spawn().await;
    let toml = "name = \"R\"\nurl = \"{{baseUrl}}/echo\"\n\n[body]\ntype = \"file\"\npath = \"missing.bin\"\n";
    let (_d, c) = make_collection(&srv.base_url, &[("r.toml", toml)]);
    let r = run_req(&c, "r.toml", Some("local"), &RuntimeVars::default()).await;
    assert!(matches!(r.response, Err(RunError::Prepare(_))));
    assert!(!step_passed(&r));
}

#[tokio::test]
async fn step_fails_on_connection_refused() {
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let (_d, c) = make_collection(
        &format!("http://127.0.0.1:{port}"),
        &[("r.toml", &request_toml("/echo", "", "", ""))],
    );
    let r = run_req(&c, "r.toml", Some("local"), &RuntimeVars::default()).await;
    assert!(matches!(r.response, Err(RunError::Http(_))));
    assert!(!step_passed(&r));
}

#[tokio::test]
async fn step_passes_with_skipped_test() {
    let srv = zinne_testserver::spawn().await;
    let post = "pm.test('a', function(){});\npm.test.skip('b', function(){});";
    let (_d, c) = make_collection(
        &srv.base_url,
        &[("r.toml", &request_toml("/echo", "", post, ""))],
    );
    let r = run_req(&c, "r.toml", Some("local"), &RuntimeVars::default()).await;
    assert!(
        r.scripts
            .tests
            .iter()
            .any(|t| t.outcome == TestOutcome::Skipped),
        "{:?}",
        r.scripts.tests
    );
    assert!(step_passed(&r));
}

fn row(pairs: &[(&str, &str)]) -> DataRow {
    DataRow(
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), serde_json::Value::String((*v).to_owned())))
            .collect(),
    )
}

#[tokio::test]
async fn data_row_interpolates_url_header_body() {
    let srv = zinne_testserver::spawn().await;
    let toml = "name = \"R\"\nmethod = \"POST\"\nurl = \"{{baseUrl}}/echo?id={{id}}\"\n\n[headers]\nX-Tok = \"{{tok}}\"\n\n[body]\ntype = \"text\"\ncontent = \"{{id}}\"\n";
    let (_d, c) = make_collection(&srv.base_url, &[("r.toml", toml)]);
    let data = row(&[("id", "7"), ("tok", "T")]);
    let r = run_iter(
        &c,
        "r.toml",
        Some("local"),
        &RuntimeVars::default(),
        Limits::default(),
        CancellationToken::new(),
        Some(&data),
        Iteration::default(),
    )
    .await;
    assert!(r.unresolved.is_empty(), "{:?}", r.unresolved);
    let echo = echoed(&r);
    assert_eq!(echo["query"], "id=7");
    assert_eq!(echo["headers"]["x-tok"], "T");
    assert_eq!(echo["body_utf8"], "7");
}

#[tokio::test]
async fn data_row_visible_to_scripts_and_info() {
    let srv = zinne_testserver::spawn().await;
    let pre = r#"pm.test(pm.iterationData.get("id") + "/" + pm.info.iteration + "/" + pm.info.iterationCount, () => {})"#;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[("r.toml", &request_toml("/echo", pre, "", ""))],
    );
    let data = row(&[("id", "7")]);
    let r = run_iter(
        &c,
        "r.toml",
        Some("local"),
        &RuntimeVars::default(),
        Limits::default(),
        CancellationToken::new(),
        Some(&data),
        Iteration { index: 1, count: 3 },
    )
    .await;
    assert_eq!(r.scripts.tests.len(), 1, "{:?}", r.scripts);
    assert_eq!(r.scripts.tests[0].name, "7/1/3");
}

#[tokio::test]
async fn no_data_is_send() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[(
            "r.toml",
            &request_toml(
                "/echo?id={{id}}",
                r#"pm.test(pm.info.iteration + "/" + pm.info.iterationCount, () => {})"#,
                "",
                "",
            ),
        )],
    );
    let r = run_iter(
        &c,
        "r.toml",
        Some("local"),
        &RuntimeVars::default(),
        Limits::default(),
        CancellationToken::new(),
        None,
        Iteration::default(),
    )
    .await;
    assert_eq!(r.unresolved, ["id"]);
    assert_eq!(r.response.as_ref().unwrap().status, 200);
    assert!(r.scripts.failures.is_empty(), "{:?}", r.scripts.failures);
    assert_eq!(r.scripts.tests.len(), 1, "{:?}", r.scripts);
    assert_eq!(r.scripts.tests[0].name, "0/1");
}

#[tokio::test]
async fn data_row_resolves_in_bearer_auth() {
    let srv = zinne_testserver::spawn().await;
    let toml = "name = \"R\"\nurl = \"{{baseUrl}}/echo\"\n\n[auth]\ntype = \"bearer\"\ntoken = \"{{tok}}\"\n";
    let (_d, c) = make_collection(&srv.base_url, &[("r.toml", toml)]);
    let data = row(&[("tok", "T")]);
    let r = run_iter(
        &c,
        "r.toml",
        Some("local"),
        &RuntimeVars::default(),
        Limits::default(),
        CancellationToken::new(),
        Some(&data),
        Iteration::default(),
    )
    .await;
    assert!(r.unresolved.is_empty(), "{:?}", r.unresolved);
    assert_eq!(echoed(&r)["headers"]["authorization"], "Bearer T");
}
