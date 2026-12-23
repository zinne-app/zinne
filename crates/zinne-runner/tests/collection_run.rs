//! The collection run loop (`run_collection`), against zinne-testserver.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use zinne_core::collection::{Collection, RelPath};
use zinne_core::data_file::{DataFile, DataFormat, parse};
use zinne_core::runtime::RuntimeVars;
use zinne_http::{HttpEngine, HttpSettings, ProxySetting};
use zinne_runner::{
    CollectionRunEnd, CollectionRunInput, IterationStop, Limits, RunEndReason, StepDone,
    run_collection,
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

/// Temp collection with environment `local` pointing at `base_url`.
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

fn order(paths: &[&str]) -> Vec<RelPath> {
    paths.iter().map(|p| RelPath::from(*p)).collect()
}

/// `GET {{baseUrl}}<path>` named `name`, with a post script and extra TOML.
fn req(name: &str, path: &str, post: &str, extra: &str) -> String {
    format!(
        "name = \"{name}\"\nurl = \"{{{{baseUrl}}}}{path}\"\n\n[script]\npost = '''{post}'''\n{extra}"
    )
}

struct Outcome {
    end: CollectionRunEnd,
    steps: Vec<StepDone>,
}

impl Outcome {
    fn names(&self) -> Vec<&str> {
        self.steps.iter().map(|s| s.request.name.as_str()).collect()
    }
}

async fn run_all(
    c: &Collection,
    order: &[RelPath],
    start: RuntimeVars,
    stop_on_failure: bool,
    cancel: CancellationToken,
) -> Outcome {
    run_iter(c, order, start, stop_on_failure, None, 1, cancel).await
}

async fn run_iter(
    c: &Collection,
    order: &[RelPath],
    start: RuntimeVars,
    stop_on_failure: bool,
    data: Option<&DataFile>,
    iterations: usize,
    cancel: CancellationToken,
) -> Outcome {
    let s = settings();
    let engine = HttpEngine::new(s.clone()).expect("engine");
    let mut steps = Vec::new();
    let end = run_collection(
        CollectionRunInput {
            collection: c,
            order,
            env: Some("local"),
            limits: Limits::default(),
            stop_on_failure,
            data,
            iterations,
            delay: Duration::ZERO,
            browser: None,
        },
        start,
        &engine,
        &s,
        cancel,
        |step| {
            steps.push(step);
            async {}
        },
    )
    .await;
    Outcome { end, steps }
}

async fn go(c: &Collection, o: &[RelPath]) -> Outcome {
    run_all(
        c,
        o,
        RuntimeVars::default(),
        false,
        CancellationToken::new(),
    )
    .await
}

fn echoed(step: &StepDone) -> Value {
    let resp = step.result.response.as_ref().expect("response ok");
    serde_json::from_slice(&resp.body).expect("echo json")
}

/// The token script at folder level: the first step fetches the token and
/// the second reuses it from the same run.
#[tokio::test]
async fn collection_run_fetches_once() {
    let srv = zinne_testserver::spawn().await;
    let script = include_str!("fixtures/token_script.js");
    let env = format!(
        "[vars]\nbaseUrl = \"{base}\"\nauthUrl = \"{{{{baseUrl}}}}/token\"\n\
         clientId = \"id\"\nclientSecret = \"secret\"\n",
        base = srv.base_url
    );
    let me = "name = \"Me\"\nurl = \"{{baseUrl}}/echo\"\n\n\
              [auth]\ntype = \"bearer\"\ntoken = \"{{token}}\"\n";
    let (_d, c) = make_collection(
        &srv.base_url,
        &[
            ("environments/local.toml", &env),
            (
                "api/_folder.toml",
                &format!("[script]\npre = '''{script}'''\n"),
            ),
            ("api/a.toml", me),
            ("api/b.toml", me),
        ],
    );
    let out = go(&c, &order(&["api/a.toml", "api/b.toml"])).await;
    assert_eq!(out.steps.len(), 2);
    assert_eq!(out.steps[0].result.scripts.requests.len(), 1);
    assert!(out.steps[1].result.scripts.requests.is_empty());
    for step in &out.steps {
        assert_eq!(echoed(step)["headers"]["authorization"], "Bearer tok-123");
    }
}

#[tokio::test]
async fn runs_in_order() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[
            ("a.toml", &req("A", "/echo", "", "")),
            ("b.toml", &req("B", "/echo", "", "")),
            ("c.toml", &req("C", "/echo", "", "")),
        ],
    );
    let o = order(&["a.toml", "b.toml", "c.toml"]);
    let out = go(&c, &o).await;
    let got: Vec<_> = out.steps.iter().map(|s| s.location.clone()).collect();
    assert_eq!(got, o);
    assert_eq!(out.end.reason, RunEndReason::Finished);
    assert_eq!(out.end.steps, 3);
    assert_eq!(
        out.steps.iter().map(|s| s.index).collect::<Vec<_>>(),
        [0, 1, 2]
    );
}

#[tokio::test]
async fn token_chains_by_capture() {
    let srv = zinne_testserver::spawn().await;
    let login = "name = \"Login\"\nmethod = \"POST\"\nurl = \"{{baseUrl}}/login\"\n\n\
                 [[capture]]\nvar = \"token\"\nfrom = \"res.body.access_token\"\n";
    let me = "name = \"Me\"\nurl = \"{{baseUrl}}/echo\"\n\n\
              [headers]\nAuthorization = \"Bearer {{token}}\"\n";
    let (_d, c) = make_collection(&srv.base_url, &[("login.toml", login), ("me.toml", me)]);
    let out = go(&c, &order(&["login.toml", "me.toml"])).await;
    assert_eq!(out.steps.len(), 2);
    assert_eq!(
        echoed(&out.steps[1])["headers"]["authorization"],
        "Bearer T1"
    );
}

#[tokio::test]
async fn script_set_chains() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[
            (
                "a.toml",
                &req("A", "/echo", "pm.environment.set('x','1');", ""),
            ),
            ("b.toml", &req("B", "/echo?x={{x}}", "", "")),
        ],
    );
    let out = go(&c, &order(&["a.toml", "b.toml"])).await;
    assert_eq!(echoed(&out.steps[1])["query"], "x=1");
    assert_eq!(out.end.end.env_vars("local").unwrap()["x"], "1");
}

const FAIL: &str = "pm.test('ok', () => pm.response.to.have.status(200));";

#[tokio::test]
async fn failing_step_continues() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[
            ("a.toml", &req("A", "/status/500", FAIL, "")),
            ("b.toml", &req("B", "/echo", "", "")),
        ],
    );
    let out = go(&c, &order(&["a.toml", "b.toml"])).await;
    assert_eq!(out.steps.len(), 2);
    assert!(!out.steps[0].passed);
    assert!(out.steps[1].passed);
    assert_eq!(out.end.reason, RunEndReason::Finished);
}

#[tokio::test]
async fn stop_on_failure_stops() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[
            ("a.toml", &req("A", "/status/500", FAIL, "")),
            ("b.toml", &req("B", "/echo", "", "")),
        ],
    );
    let out = run_all(
        &c,
        &order(&["a.toml", "b.toml"]),
        RuntimeVars::default(),
        true,
        CancellationToken::new(),
    )
    .await;
    assert_eq!(out.end.steps, 1);
    assert_eq!(out.end.reason, RunEndReason::StoppedOnFailure);
}

fn abc(base: &str, a_post: &str) -> (tempfile::TempDir, Collection) {
    make_collection(
        base,
        &[
            ("a.toml", &req("A", "/echo", a_post, "")),
            ("b.toml", &req("B", "/echo", "", "")),
            ("c.toml", &req("C", "/echo", "", "")),
        ],
    )
}

const ABC: [&str; 3] = ["a.toml", "b.toml", "c.toml"];

#[tokio::test]
async fn next_jump_forward() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = abc(&srv.base_url, "pm.setNextRequest('C');");
    let out = go(&c, &order(&ABC)).await;
    assert_eq!(out.names(), ["A", "C"]);
    assert_eq!(out.end.reason, RunEndReason::Finished);
}

#[tokio::test]
async fn next_loop_until() {
    let srv = zinne_testserver::spawn().await;
    let post = "const n = Number(pm.environment.get('n') || 0) + 1;\n\
                pm.environment.set('n', String(n));\n\
                pm.setNextRequest(n < 3 ? 'A' : 'B');";
    let (_d, c) = abc(&srv.base_url, post);
    let out = go(&c, &order(&["a.toml", "b.toml"])).await;
    assert_eq!(out.names(), ["A", "A", "A", "B"]);
}

#[tokio::test]
async fn next_null_stops() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = abc(&srv.base_url, "pm.setNextRequest(null);");
    let out = go(&c, &order(&ABC)).await;
    assert_eq!(out.names(), ["A"]);
    assert_eq!(out.end.reason, RunEndReason::StoppedByScript);
}

#[tokio::test]
async fn next_unknown_stops() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = abc(&srv.base_url, "pm.setNextRequest('Nope');");
    let out = go(&c, &order(&ABC)).await;
    assert_eq!(out.names(), ["A"]);
    assert_eq!(out.end.reason, RunEndReason::UnknownNext("Nope".into()));
}

#[tokio::test]
async fn next_first_match_wins() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[
            (
                "a.toml",
                &req("A", "/echo", "pm.setNextRequest('Dup');", ""),
            ),
            ("b.toml", &req("Dup", "/echo?w=b", "", "")),
            ("c.toml", &req("Dup", "/echo?w=c", "", "")),
        ],
    );
    let out = go(&c, &order(&ABC)).await;
    // The jump lands on b (the first Dup); c then runs in sequence.
    let wheres: Vec<String> = out.steps[1..]
        .iter()
        .map(|s| echoed(s)["query"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(wheres, ["w=b", "w=c"]);
}

#[tokio::test]
async fn cancel_mid_run() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[
            ("a.toml", &req("A", "/echo", "", "")),
            ("b.toml", &req("B", "/slow/10000", "", "")),
            ("c.toml", &req("C", "/echo", "", "")),
        ],
    );
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    // Counted from the end of A, however long that took.
    let (end, _) = run_delayed(&c, &order(&ABC), 1, Duration::ZERO, cancel, move || {
        let c3 = c2.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            c3.cancel();
        });
    })
    .await;
    assert_eq!(end.reason, RunEndReason::Cancelled);
    assert_eq!(end.steps, 2);
}

#[tokio::test]
async fn start_unchanged_end_changed() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[(
            "a.toml",
            &req("A", "/echo", "pm.environment.set('x','1');", ""),
        )],
    );
    let start = RuntimeVars::default();
    let kept = start.clone();
    let out = run_all(
        &c,
        &order(&["a.toml"]),
        start,
        false,
        CancellationToken::new(),
    )
    .await;
    assert_eq!(kept, RuntimeVars::default());
    assert_eq!(out.end.end.env_vars("local").unwrap()["x"], "1");
    assert_eq!(out.steps[0].before, kept);
}

/// A Postman flow, imported: login stores a token, Me uses it and jumps to
/// Done, skipping the request that would fail.
#[tokio::test]
async fn postman_flow_all_pass() {
    let srv = zinne_testserver::spawn().await;
    let script = |lines: &[&str]| {
        json!([{
            "listen": "test",
            "script": { "type": "text/javascript", "exec": lines }
        }])
    };
    let item = |name: &str, method: &str, path: &str, headers: Value, lines: &[&str]| {
        json!({
            "name": name,
            "event": script(lines),
            "request": {
                "method": method,
                "header": headers,
                "url": { "raw": format!("{{{{baseUrl}}}}{path}") }
            }
        })
    };
    let collection = json!({
        "info": {
            "name": "Flow",
            "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"
        },
        "variable": [{ "key": "baseUrl", "value": srv.base_url }],
        "item": [
            item("Login", "POST", "/login", json!([]), &[
                "pm.test('logged in', () => pm.response.to.have.status(200));",
                "pm.collectionVariables.set('token', pm.response.json().access_token);",
            ]),
            item("Me", "GET", "/echo",
                json!([{ "key": "Authorization", "value": "Bearer {{token}}" }]), &[
                "pm.test('token used', () => {",
                "  pm.expect(pm.response.json().headers.authorization).to.eql('Bearer T1');",
                "});",
                "pm.setNextRequest('Done');",
            ]),
            item("Skipped", "GET", "/status/500", json!([]), &[
                "pm.test('would fail', () => pm.response.to.have.status(200));",
            ]),
            item("Done", "GET", "/status/204", json!([]), &[
                "pm.test('no content', () => pm.response.to.have.status(204));",
            ]),
        ]
    });

    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("flow.postman_collection.json");
    fs::write(&src, serde_json::to_vec(&collection).unwrap()).unwrap();
    let import = zinne_postman::PostmanImport::prepare(&src, &[]).unwrap();
    let dest = tmp.path().join("imported");
    import.write(&dest).unwrap();
    let c = Collection::load(&dest).unwrap();
    let plan = zinne_core::run_plan::plan(&c, &RelPath::root());
    assert_eq!(plan.requests.len(), 4);

    let out = run_all(
        &c,
        &plan.requests,
        RuntimeVars::default(),
        false,
        CancellationToken::new(),
    )
    .await;
    assert_eq!(out.names(), ["Login", "Me", "Done"]);
    for s in &out.steps {
        assert!(s.passed, "{}: {:?}", s.request.name, s.result);
    }
    assert_eq!(out.end.reason, RunEndReason::Finished);
}

/// A cancel during a post script keeps the response `Ok`, but the run still
/// ends `Cancelled` and takes no further step, even though the script asked
/// to stop, to jump on, or the step was the last one.
#[tokio::test]
async fn cancel_during_post_script_ends_cancelled() {
    for post in [
        "pm.setNextRequest(null); while(true){}",
        "pm.setNextRequest('B'); while(true){}",
        "while(true){}",
    ] {
        let srv = zinne_testserver::spawn().await;
        let (_d, c) = make_collection(
            &srv.base_url,
            &[
                ("a.toml", &req("A", "/echo", post, "")),
                ("b.toml", &req("B", "/echo", "", "")),
            ],
        );
        let cancel = CancellationToken::new();
        let c2 = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            c2.cancel();
        });
        let out = run_all(
            &c,
            &order(&["a.toml", "b.toml"]),
            RuntimeVars::default(),
            false,
            cancel,
        )
        .await;
        assert_eq!(out.end.reason, RunEndReason::Cancelled, "{post}");
        assert_eq!(out.names(), ["A"], "{post}");
    }
}

fn csv(text: &str) -> DataFile {
    parse(DataFormat::Csv, text.as_bytes()).unwrap()
}

/// The `u` query value each step echoed.
fn echoed_u(out: &Outcome) -> Vec<String> {
    out.steps
        .iter()
        .map(|s| {
            let q = echoed(s)["query"].as_str().unwrap().to_owned();
            q.strip_prefix("u=").unwrap().to_owned()
        })
        .collect()
}

fn iterations_of(out: &Outcome) -> Vec<usize> {
    out.steps.iter().map(|s| s.iteration).collect()
}

async fn run_data(c: &Collection, o: &[RelPath], data: Option<&DataFile>, n: usize) -> Outcome {
    run_iter(
        c,
        o,
        RuntimeVars::default(),
        false,
        data,
        n,
        CancellationToken::new(),
    )
    .await
}

fn u_collection(base: &str) -> (tempfile::TempDir, Collection) {
    make_collection(base, &[("a.toml", &req("A", "/echo?u={{u}}", "", ""))])
}

#[tokio::test]
async fn three_rows_three_iterations() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = u_collection(&srv.base_url);
    let data = csv("u\na\nb\nc\n");
    let out = run_data(&c, &order(&["a.toml"]), Some(&data), 3).await;
    assert_eq!(echoed_u(&out), ["a", "b", "c"]);
    assert_eq!(iterations_of(&out), [0, 1, 2]);
    assert_eq!(out.end.reason, RunEndReason::Finished);
}

#[tokio::test]
async fn iterations_beyond_rows_reuse_last() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = u_collection(&srv.base_url);
    let data = csv("u\na\nb\n");
    let out = run_data(&c, &order(&["a.toml"]), Some(&data), 4).await;
    assert_eq!(echoed_u(&out), ["a", "b", "b", "b"]);
}

#[tokio::test]
async fn iterations_without_data() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[
            ("a.toml", &req("A", "/echo", "", "")),
            ("b.toml", &req("B", "/echo", "", "")),
        ],
    );
    let out = run_data(&c, &order(&["a.toml", "b.toml"]), None, 3).await;
    assert_eq!(out.steps.len(), 6);
    assert_eq!(iterations_of(&out), [0, 0, 1, 1, 2, 2]);
    assert_eq!(
        out.steps.iter().map(|s| s.index).collect::<Vec<_>>(),
        [0, 1, 2, 3, 4, 5]
    );
}

#[tokio::test]
async fn working_copy_carries_across_iterations() {
    let srv = zinne_testserver::spawn().await;
    let post = "pm.environment.set('n', String(Number(pm.environment.get('n') || 0) + 1));";
    let (_d, c) = make_collection(&srv.base_url, &[("a.toml", &req("A", "/echo", post, ""))]);
    let out = run_data(&c, &order(&["a.toml"]), None, 3).await;
    assert_eq!(out.end.end.env_vars("local").unwrap()["n"], "3");
}

fn ab(base: &str, a_post: &str) -> (tempfile::TempDir, Collection) {
    make_collection(
        base,
        &[
            ("a.toml", &req("A", "/echo", a_post, "")),
            ("b.toml", &req("B", "/echo", "", "")),
        ],
    )
}

#[tokio::test]
async fn null_ends_only_iteration() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = ab(&srv.base_url, "pm.setNextRequest(null);");
    let out = run_data(&c, &order(&["a.toml", "b.toml"]), None, 2).await;
    assert_eq!(out.names(), ["A", "A"]);
    assert_eq!(out.steps[0].ended_iteration, Some(IterationStop::ByScript));
    assert_eq!(out.end.reason, RunEndReason::StoppedByScript);
}

#[tokio::test]
async fn null_in_first_iteration_only() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = ab(
        &srv.base_url,
        "if (pm.info.iteration === 0) pm.setNextRequest(null);",
    );
    let out = run_data(&c, &order(&["a.toml", "b.toml"]), None, 2).await;
    assert_eq!(out.names(), ["A", "A", "B"]);
    assert_eq!(out.steps[0].ended_iteration, Some(IterationStop::ByScript));
    assert_eq!(out.steps[1].ended_iteration, None);
    assert_eq!(out.end.reason, RunEndReason::Finished);
}

#[tokio::test]
async fn unknown_ends_only_iteration() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = ab(
        &srv.base_url,
        "if (pm.info.iteration === 0) pm.setNextRequest('Nope');",
    );
    let out = run_data(&c, &order(&["a.toml", "b.toml"]), None, 2).await;
    assert_eq!(out.names(), ["A", "A", "B"]);
    assert_eq!(
        out.steps[0].ended_iteration,
        Some(IterationStop::UnknownNext("Nope".into()))
    );
    assert_eq!(out.end.reason, RunEndReason::Finished);
}

#[tokio::test]
async fn stop_on_failure_ends_run() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[(
            "a.toml",
            &req(
                "A",
                "/echo",
                "pm.test('no', () => pm.expect(1).to.equal(2));",
                "",
            ),
        )],
    );
    let out = run_iter(
        &c,
        &order(&["a.toml"]),
        RuntimeVars::default(),
        true,
        None,
        3,
        CancellationToken::new(),
    )
    .await;
    assert_eq!(out.steps.len(), 1);
    assert_eq!(out.end.reason, RunEndReason::StoppedOnFailure);
}

async fn run_delayed(
    c: &Collection,
    o: &[RelPath],
    iterations: usize,
    delay: Duration,
    cancel: CancellationToken,
    mut on_step: impl FnMut(),
) -> (CollectionRunEnd, Duration) {
    let s = settings();
    let engine = HttpEngine::new(s.clone()).expect("engine");
    let t0 = Instant::now();
    let end = run_collection(
        CollectionRunInput {
            collection: c,
            order: o,
            env: Some("local"),
            limits: Limits::default(),
            stop_on_failure: false,
            data: None,
            iterations,
            delay,
            browser: None,
        },
        RuntimeVars::default(),
        &engine,
        &s,
        cancel,
        |_| {
            on_step();
            async {}
        },
    )
    .await;
    (end, t0.elapsed())
}

#[tokio::test]
async fn delay_between_steps_not_after_last() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = u_collection(&srv.base_url);
    let delay = Duration::from_secs(1);
    let mut steps = Vec::new();
    let (end, _) = run_delayed(
        &c,
        &order(&["a.toml"]),
        2,
        delay,
        CancellationToken::new(),
        || steps.push(Instant::now()),
    )
    .await;
    let after_last = steps[1].elapsed();
    assert_eq!(end.steps, 2);
    let between = steps[1] - steps[0];
    assert!(between >= delay, "{between:?}");
    assert!(after_last < delay, "{after_last:?}");
}

#[tokio::test]
async fn cancel_during_delay_is_immediate() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = u_collection(&srv.base_url);
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    let cancelled_at = std::sync::Arc::new(std::sync::Mutex::new(None::<Instant>));
    let at = cancelled_at.clone();
    let (end, _) = run_delayed(
        &c,
        &order(&["a.toml"]),
        100,
        Duration::from_secs(10),
        cancel,
        move || {
            let c3 = c2.clone();
            let at = at.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(100)).await;
                *at.lock().unwrap() = Some(Instant::now());
                c3.cancel();
            });
        },
    )
    .await;
    let returned = Instant::now();
    assert_eq!(end.reason, RunEndReason::Cancelled);
    assert_eq!(end.steps, 1);
    let cancelled_at = cancelled_at.lock().unwrap().expect("cancel fired");
    let after_cancel = returned.duration_since(cancelled_at);
    assert!(after_cancel < Duration::from_secs(3), "{after_cancel:?}");
}

/// A Postman collection run once per CSV row: the data row reaches the body
/// (`{{user}}`) and the scripts (`pm.iterationData`, `pm.info`).
#[tokio::test]
async fn postman_csv_login_flow_all_pass() {
    let srv = zinne_testserver::spawn().await;
    let test = |lines: &[&str]| json!([{ "listen": "test", "script": { "type": "text/javascript", "exec": lines } }]);
    let collection = json!({
        "info": {
            "name": "Data flow",
            "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"
        },
        "variable": [{ "key": "baseUrl", "value": srv.base_url }],
        "item": [
            {
                "name": "Login",
                "event": test(&[
                    "pm.test('echo user', () => {",
                    "  const sent = JSON.parse(pm.response.json().body_utf8).user;",
                    "  pm.expect(sent).to.eql(pm.iterationData.get('user'));",
                    "});",
                ]),
                "request": {
                    "method": "POST",
                    "header": [{ "key": "Content-Type", "value": "application/json" }],
                    "body": { "mode": "raw", "raw": "{\"user\":\"{{user}}\"}" },
                    "url": { "raw": "{{baseUrl}}/echo" }
                }
            },
            {
                "name": "Me",
                "event": test(&[
                    "pm.test('iteration in range', () => {",
                    "  pm.expect(pm.info.iteration).to.be.below(pm.info.iterationCount);",
                    "});",
                ]),
                "request": { "method": "GET", "url": { "raw": "{{baseUrl}}/echo" } }
            }
        ]
    });

    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("flow.postman_collection.json");
    fs::write(&src, serde_json::to_vec(&collection).unwrap()).unwrap();
    let import = zinne_postman::PostmanImport::prepare(&src, &[]).unwrap();
    let dest = tmp.path().join("imported");
    import.write(&dest).unwrap();
    let c = Collection::load(&dest).unwrap();
    let plan = zinne_core::run_plan::plan(&c, &RelPath::root());
    let data = csv("user\nann\nbob\ncy\n");
    let out = run_data(&c, &plan.requests, Some(&data), 3).await;
    assert_eq!(out.steps.len(), 6);
    for s in &out.steps {
        assert!(s.passed, "{}: {:?}", s.request.name, s.result);
    }
    assert_eq!(out.end.reason, RunEndReason::Finished);
}
