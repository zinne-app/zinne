//! The collection run loop (`run_collection`), against zinne-testserver.

use std::fs;
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use zinne_core::collection::{Collection, RelPath};
use zinne_core::runtime::RuntimeVars;
use zinne_http::{HttpEngine, HttpSettings, ProxySetting};
use zinne_runner::{
    CollectionRunEnd, CollectionRunInput, Limits, RunEndReason, StepDone, run_collection,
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
            ("b.toml", &req("B", "/slow/2000", "", "")),
            ("c.toml", &req("C", "/echo", "", "")),
        ],
    );
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        c2.cancel();
    });
    let out = run_all(&c, &order(&ABC), RuntimeVars::default(), false, cancel).await;
    assert_eq!(out.end.reason, RunEndReason::Cancelled);
    assert_eq!(out.names(), ["A", "B"]);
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
