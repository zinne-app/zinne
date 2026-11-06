//! Running a collection from a runner tab: masking, history, keep-values,
//! the body budget, and runs that outlive their collection's state.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use tempfile::TempDir;
use tokio::runtime::Handle;
use zinne_core::collection::RelPath;
use zinne_core::model::Method;
use zinne_history::{HistoryHandle, Owner};
use zinne_http::{HttpResponse, PreparedBody, PreparedRequest};
use zinne_runner::{
    ConsoleEntry, ConsoleLevel, Phase, RunEndReason, RunResult, TestOutcome, TestResult,
};
use zinne_testserver::TestServer;
use zinne_workspace::env_edit::EnvEdit;
use zinne_workspace::history::HistoryKey;
use zinne_workspace::runner::{
    CollectionRunTicket, RunOptions, RunStep, RunSteps, RunSummary, RunnerEvent, RunnerState,
};
use zinne_workspace::runs::RuntimeSave;
use zinne_workspace::sent_mask::SentMask;
use zinne_workspace::settings::{ProxyPref, Settings};
use zinne_workspace::workspace::{CollectionId, TabId, Workspace};

const PASSWORD: &str = "hunter2";
/// What the test server's `/login` returns as `access_token`.
const TOKEN: &str = "T1";
/// A captured token long enough to be masked.
const CAPTURED: &str = "access=tok-CAPTURED-77";

fn p(s: &str) -> RelPath {
    RelPath::from(s)
}

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

struct Setup {
    _server: TestServer,
    dir: TempDir,
    _hist_dir: TempDir,
    ws: Workspace,
    c: CollectionId,
    h: HistoryHandle,
}

/// A collection whose `local` environment points at the test server and
/// declares `password` (set to [`PASSWORD`]) and `token` secret, with
/// `files` written into it, opened with `local` active and a history store.
async fn setup(files: &[(&str, &str)]) -> Setup {
    let server = zinne_testserver::spawn().await;
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    write(root, "collection.toml", "version = 1\nname = \"Run\"\n");
    write(
        root,
        "environments/local.toml",
        &format!(
            "secrets = [\"password\", \"token\"]\n\n[vars]\nbaseUrl = \"{}\"\n",
            server.base_url
        ),
    );
    write(
        root,
        ".local/secrets/local.toml",
        &format!("[vars]\npassword = \"{PASSWORD}\"\n"),
    );
    for (rel, text) in files {
        write(root, rel, text);
    }
    let hist_dir = TempDir::new().unwrap();
    let mut settings = Settings::default();
    settings.http.proxy = ProxyPref::Off;
    let mut ws = Workspace::new(settings);
    let h = HistoryHandle::new(hist_dir.path().join("history.sqlite"));
    ws.set_history(h.clone());
    let c = ws.open_collection(root).unwrap();
    ws.set_active_env(c, Some("local".to_string()));
    Setup {
        _server: server,
        dir,
        _hist_dir: hist_dir,
        ws,
        c,
        h,
    }
}

/// A request named `name` with an optional post script and extra TOML.
fn req(name: &str, method: &str, path: &str, post: &str, extra: &str) -> String {
    format!(
        "name = \"{name}\"\nmethod = \"{method}\"\nurl = \"{{{{baseUrl}}}}{path}\"\n\n\
         [script]\npost = '''{post}'''\n{extra}"
    )
}

fn json_body(content: &str) -> String {
    format!("[body]\ntype = \"json\"\ncontent = '''{content}'''\n")
}

const LOGIN_CAPTURE: &str = "[[capture]]\nvar = \"token\"\nfrom = \"res.body.access_token\"\n";

/// `flow/`, run in the order `a`, `b`, ...
fn order(names: &[&str]) -> String {
    let list: Vec<String> = names.iter().map(|n| format!("\"{n}\"")).collect();
    format!("order = [{}]\n", list.join(", "))
}

/// Drain the ticket, landing each step, until the run ends; returns the save.
async fn drain(ws: &mut Workspace, ticket: &mut CollectionRunTicket) -> Option<RuntimeSave> {
    while let Some(event) = ticket.events.recv().await {
        match event {
            RunnerEvent::Step(step) => ws.apply_runner_step(ticket.tab, ticket.run_id, step),
            RunnerEvent::Ended(end) => {
                return ws.finish_collection_run(ticket.tab, ticket.run_id, end);
            }
        }
    }
    panic!("the run ended without an Ended event");
}

/// Land the next event, which must be a step.
async fn next_step(ws: &mut Workspace, ticket: &mut CollectionRunTicket) {
    match ticket.events.recv().await {
        Some(RunnerEvent::Step(step)) => ws.apply_runner_step(ticket.tab, ticket.run_id, step),
        _ => panic!("expected a step"),
    }
}

fn start(ws: &mut Workspace, t: TabId) -> CollectionRunTicket {
    ws.start_collection_run(t, &Handle::current())
        .expect("run started")
}

fn done(ws: &Workspace, t: TabId) -> (&RunSteps, &RunSummary) {
    match &ws.runner(t).unwrap().state {
        RunnerState::Done { steps, end, .. } => (steps, end),
        other => panic!("expected Done, got {other:?}"),
    }
}

fn console(step: &RunStep) -> Vec<String> {
    let s = &step.result.scripts;
    s.console.iter().map(|e| e.text.clone()).collect()
}

/// The step's response body as the runner tab shows it: masked.
fn masked_body(step: &RunStep) -> String {
    let body = &step.result.response.as_ref().expect("response").body;
    step.mask.text(&String::from_utf8_lossy(body))
}

fn env_var(ws: &Workspace, c: CollectionId, name: &str) -> Option<String> {
    let runtime = &ws.collection(c).unwrap().runtime;
    runtime.env_vars("local").and_then(|v| v.get(name).cloned())
}

#[tokio::test(flavor = "multi_thread")]
async fn run_records_masked_history() {
    let a = req(
        "A",
        "POST",
        "/echo",
        "",
        &json_body("{\"p\": \"{{password}}\"}"),
    );
    let b = req(
        "B",
        "GET",
        "/echo",
        "console.log(pm.environment.get(\"password\"))",
        "",
    );
    let mut s = setup(&[
        ("flow/_folder.toml", &order(&["a", "b"])),
        ("flow/a.toml", &a),
        ("flow/b.toml", &b),
    ])
    .await;
    let t = s.ws.open_runner(s.c, p("flow"));
    let mut ticket = start(&mut s.ws, t);
    drain(&mut s.ws, &mut ticket).await;

    let (steps, summary) = done(&s.ws, t);
    assert_eq!(summary.reason, RunEndReason::Finished);
    assert_eq!(steps.steps().len(), 2);
    let printed = console(&steps.steps()[1]);
    assert_eq!(printed.len(), 1, "{printed:?}");
    assert!(
        !printed[0].contains(PASSWORD),
        "runner console: {printed:?}"
    );
    assert!(!masked_body(&steps.steps()[0]).contains(PASSWORD));

    s.h.flush().recv().unwrap();
    let rows = s.h.list(10).recv().unwrap().unwrap();
    assert_eq!(rows.len(), 2);
    for row in rows {
        let stored = s.h.load(row.id).recv().unwrap().unwrap().unwrap();
        assert!(!stored.written.contains(PASSWORD), "{}", stored.written);
        let body = &stored.result.response.as_ref().unwrap().body;
        assert!(!String::from_utf8_lossy(body).contains(PASSWORD));
        for e in &stored.result.scripts.console {
            assert!(!e.text.contains(PASSWORD), "stored console: {}", e.text);
        }
        assert!(matches!(row.meta.owner, Owner::Request(_)));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn captured_secret_masked_in_later_step() {
    // `/login`'s `T1` is shorter than `MIN_SECRET_LEN`, which Send never
    // masks either, so the "login" here captures a longer token: the echoed
    // query string.
    let login = req(
        "Login",
        "GET",
        &format!("/echo?{CAPTURED}"),
        "",
        "[[capture]]\nvar = \"token\"\nfrom = \"res.body.query\"\n",
    );
    let echo = req(
        "Echo",
        "POST",
        "/echo",
        "console.log(pm.environment.get(\"token\"))",
        &json_body("{\"t\": \"{{token}}\"}"),
    );
    let mut s = setup(&[
        ("flow/_folder.toml", &order(&["a", "b"])),
        ("flow/a.toml", &login),
        ("flow/b.toml", &echo),
    ])
    .await;
    let t = s.ws.open_runner(s.c, p("flow"));
    let mut ticket = start(&mut s.ws, t);
    drain(&mut s.ws, &mut ticket).await;

    let (steps, _) = done(&s.ws, t);
    let second = &steps.steps()[1];
    let raw = &second.result.response.as_ref().unwrap().body;
    assert!(
        String::from_utf8_lossy(raw).contains(CAPTURED),
        "the echo sent it"
    );
    assert!(!masked_body(second).contains(CAPTURED));
    let printed = console(second);
    assert_eq!(printed.len(), 1);
    assert!(!printed[0].contains(CAPTURED), "{printed:?}");

    s.h.flush().recv().unwrap();
    let mut matched = 0;
    for row in s.h.list(10).recv().unwrap().unwrap() {
        let stored = s.h.load(row.id).recv().unwrap().unwrap().unwrap();
        if row.meta.location == "flow/b.toml" {
            matched += 1;
            assert!(!stored.written.contains(CAPTURED), "{}", stored.written);
            let body = &stored.result.response.as_ref().unwrap().body;
            assert!(!String::from_utf8_lossy(body).contains(CAPTURED));
        }
    }
    assert_eq!(matched, 1, "step 2's history row");
}

#[tokio::test(flavor = "multi_thread")]
async fn steps_not_in_session_history() {
    let mut s = setup(&[("flow/a.toml", &req("A", "GET", "/echo", "", ""))]).await;
    let t = s.ws.open_runner(s.c, p("flow"));
    let mut ticket = start(&mut s.ws, t);
    drain(&mut s.ws, &mut ticket).await;
    assert_eq!(done(&s.ws, t).0.steps().len(), 1);
    let key = HistoryKey {
        collection: s.c,
        owner: Owner::Request("flow/a.toml".into()),
    };
    assert!(s.ws.session().sends(&key).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn keep_on_applies_net_changes() {
    let login = req("Login", "POST", "/login", "", LOGIN_CAPTURE);
    let mut s = setup(&[("flow/a.toml", &login)]).await;
    let t = s.ws.open_runner(s.c, p("flow"));
    let mut ticket = start(&mut s.ws, t);
    let save = drain(&mut s.ws, &mut ticket).await;
    assert_eq!(env_var(&s.ws, s.c, "token").as_deref(), Some(TOKEN));
    let save = save.expect("a save");
    save.run().unwrap();
    let state = fs::read_to_string(s.dir.path().join(".local/state.toml")).unwrap();
    assert!(state.contains(TOKEN), "{state}");
}

#[tokio::test(flavor = "multi_thread")]
async fn keep_off_discards() {
    let login = req("Login", "POST", "/login", "", LOGIN_CAPTURE);
    let mut s = setup(&[("flow/a.toml", &login)]).await;
    let t = s.ws.open_runner(s.c, p("flow"));
    s.ws.set_run_options(
        t,
        RunOptions {
            keep_values: false,
            ..RunOptions::default()
        },
    );
    let before = s.ws.collection(s.c).unwrap().runtime.clone();
    let mut ticket = start(&mut s.ws, t);
    let save = drain(&mut s.ws, &mut ticket).await;
    assert!(save.is_none());
    assert_eq!(s.ws.collection(s.c).unwrap().runtime, before);
    assert_eq!(done(&s.ws, t).0.steps().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn options_toggled_mid_run_apply_to_next_run() {
    let login = req("Login", "POST", "/login", "", LOGIN_CAPTURE);
    let mut s = setup(&[("flow/a.toml", &login)]).await;
    let t = s.ws.open_runner(s.c, p("flow"));
    let mut ticket = start(&mut s.ws, t);
    s.ws.set_run_options(
        t,
        RunOptions {
            keep_values: false,
            ..RunOptions::default()
        },
    );
    let save = drain(&mut s.ws, &mut ticket).await;
    assert!(save.is_some(), "the run keeps the options it started with");
    assert_eq!(env_var(&s.ws, s.c, "token").as_deref(), Some(TOKEN));
}

#[tokio::test(flavor = "multi_thread")]
async fn keep_does_not_clobber_untouched_names() {
    let login = req("Login", "POST", "/login", "", LOGIN_CAPTURE);
    let slow = req("Slow", "GET", "/slow/200", "", "");
    // Sent from a request tab while the run is out: the user's own change.
    let side = "name = \"Side\"\nurl = \"{{baseUrl}}/echo\"\n\n[script]\n\
                pre = \"pm.environment.set('other','u'); pm.environment.set('token','user')\"\n";
    let mut s = setup(&[
        ("flow/_folder.toml", &order(&["a", "b"])),
        ("flow/a.toml", &login),
        ("flow/b.toml", &slow),
        ("side.toml", side),
    ])
    .await;
    let runner = s.ws.open_runner(s.c, p("flow"));
    let mut ticket = start(&mut s.ws, runner);
    next_step(&mut s.ws, &mut ticket).await;

    let tab = s.ws.open_request(s.c, &p("side.toml")).unwrap();
    let send = s.ws.start_run(tab, &Handle::current()).unwrap();
    let finished = send.join.await.unwrap();
    s.ws.finish_run(tab, send.run_id, send.env_at_send, finished);
    assert_eq!(env_var(&s.ws, s.c, "other").as_deref(), Some("u"));

    drain(&mut s.ws, &mut ticket).await;
    assert_eq!(env_var(&s.ws, s.c, "other").as_deref(), Some("u"));
    // The run changed `token`, so its value wins.
    assert_eq!(env_var(&s.ws, s.c, "token").as_deref(), Some(TOKEN));
}

#[tokio::test(flavor = "multi_thread")]
async fn env_deleted_mid_run_drops_env_changes() {
    let login = req(
        "Login",
        "POST",
        "/login",
        "pm.collectionVariables.set(\"cv\", \"1\")",
        LOGIN_CAPTURE,
    );
    let slow = req("Slow", "GET", "/slow/200", "", "");
    let mut s = setup(&[
        ("flow/_folder.toml", &order(&["a", "b"])),
        ("flow/a.toml", &login),
        ("flow/b.toml", &slow),
    ])
    .await;
    let t = s.ws.open_runner(s.c, p("flow"));
    let mut ticket = start(&mut s.ws, t);
    next_step(&mut s.ws, &mut ticket).await;
    s.ws.apply_env_edit(
        s.c,
        EnvEdit::DeleteEnvironment {
            name: "local".into(),
        },
    )
    .unwrap();

    let save = drain(&mut s.ws, &mut ticket).await;
    let (_, summary) = done(&s.ws, t);
    assert_eq!(summary.env_dropped.as_deref(), Some("local"));
    let runtime = &s.ws.collection(s.c).unwrap().runtime;
    assert_eq!(runtime.collection.get("cv").map(String::as_str), Some("1"));
    assert!(runtime.env_vars("local").is_none(), "{runtime:?}");
    assert!(save.is_some());
}

const MB: usize = 1024 * 1024;

fn big_step(index: usize, body: Bytes) -> RunStep {
    let mut result = RunResult {
        unresolved: vec![],
        sent: Some(PreparedRequest {
            method: "GET".into(),
            url: "http://x/".into(),
            headers: vec![],
            body: PreparedBody::None,
            timeout: None,
            follow_redirects: true,
            skip_tls_verify: false,
        }),
        response: Ok(HttpResponse {
            status: 200,
            reason: "OK".into(),
            headers: vec![],
            body,
            elapsed: Duration::from_millis(1),
            final_url: "http://x/".into(),
            redirects: vec![],
        }),
        asserts: vec![],
        captures: vec![],
        scripts: Default::default(),
        runtime_ops: vec![],
        secret_values: vec![],
        next_request: None,
    };
    result.scripts.tests.push(TestResult {
        phase: Phase::Post,
        origin: "request".into(),
        name: "ok".into(),
        outcome: TestOutcome::Passed,
    });
    result.scripts.console.push(ConsoleEntry {
        phase: Phase::Post,
        origin: "request".into(),
        level: ConsoleLevel::Log,
        text: format!("step {index}"),
    });
    RunStep {
        index,
        location: p("flow/a.toml"),
        name: format!("S{index}"),
        method: Method::Get,
        result: Arc::new(result),
        mask: Arc::new(SentMask::default()),
        passed: true,
        body_dropped: false,
        iteration: 0,
        ended_iteration: None,
    }
}

#[test]
fn budget_drops_oldest_bodies() {
    // One shared buffer: each step holds 120 MB without allocating it thrice.
    let body = Bytes::from(vec![b'x'; 120 * MB]);
    let mut steps = RunSteps::default();
    for i in 0..3 {
        steps.push(big_step(i, body.clone()));
    }
    let all = steps.steps();
    assert_eq!(all.len(), 3);
    for step in &all[..2] {
        assert!(step.body_dropped, "step {} kept its body", step.index);
        assert!(step.result.response.as_ref().unwrap().body.is_empty());
        assert!(step.result.scripts.console.is_empty());
        assert_eq!(step.result.response.as_ref().unwrap().status, 200);
    }
    assert!(!all[2].body_dropped);
    assert_eq!(
        all[2].result.response.as_ref().unwrap().body.len(),
        120 * MB
    );
    assert_eq!(all[2].result.scripts.console.len(), 1);
    assert_eq!(steps.tests(), 3);
    assert_eq!(steps.passed(), 3);
    assert_eq!(steps.failed(), 0);
}

#[test]
fn budget_counts_and_drops_sent_bodies() {
    let sent_step = |index: usize| {
        let mut step = big_step(index, Bytes::new());
        Arc::make_mut(&mut step.result).sent.as_mut().unwrap().body =
            PreparedBody::Bytes(vec![b'x'; 120 * MB]);
        step
    };
    let mut steps = RunSteps::default();
    for i in 0..3 {
        steps.push(sent_step(i));
    }
    let sent_len = |s: &RunStep| match &s.result.sent.as_ref().unwrap().body {
        PreparedBody::Bytes(b) => b.len(),
        other => panic!("{other:?}"),
    };
    let all = steps.steps();
    for step in &all[..2] {
        assert!(step.body_dropped, "step {} kept its sent body", step.index);
        assert_eq!(sent_len(step), 0);
        assert_eq!(step.result.sent.as_ref().unwrap().method, "GET");
    }
    assert!(!all[2].body_dropped);
    assert_eq!(sent_len(&all[2]), 120 * MB);
}

#[tokio::test(flavor = "multi_thread")]
async fn reload_mid_run_keeps_snapshot() {
    let mut s = setup(&[
        ("flow/_folder.toml", &order(&["a", "b"])),
        ("flow/a.toml", &req("A", "GET", "/echo", "", "")),
        ("flow/b.toml", &req("B", "GET", "/slow/200", "", "")),
    ])
    .await;
    let t = s.ws.open_runner(s.c, p("flow"));
    let mut ticket = start(&mut s.ws, t);
    next_step(&mut s.ws, &mut ticket).await;
    // A git pull rewrites one request and deletes the other.
    write(
        s.dir.path(),
        "flow/a.toml",
        &req("A2", "GET", "/echo", "", ""),
    );
    fs::remove_file(s.dir.path().join("flow/b.toml")).unwrap();
    s.ws.reload_collection(s.c).unwrap();

    drain(&mut s.ws, &mut ticket).await;
    let (steps, summary) = done(&s.ws, t);
    assert_eq!(summary.reason, RunEndReason::Finished);
    let names: Vec<&str> = steps.steps().iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["A", "B"]);

    let mut ticket = start(&mut s.ws, t);
    drain(&mut s.ws, &mut ticket).await;
    let names: Vec<String> = done(&s.ws, t)
        .0
        .steps()
        .iter()
        .map(|s| s.name.clone())
        .collect();
    assert_eq!(names, ["A2"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn close_collection_mid_run_cancels() {
    let login = req("Login", "POST", "/login", "", LOGIN_CAPTURE);
    let slow = req("Slow", "GET", "/slow/5000", "", "");
    let mut s = setup(&[
        ("flow/_folder.toml", &order(&["a", "b"])),
        ("flow/a.toml", &login),
        ("flow/b.toml", &slow),
    ])
    .await;
    let t = s.ws.open_runner(s.c, p("flow"));
    let mut ticket = start(&mut s.ws, t);
    let RunnerState::Running { cancel, .. } = &s.ws.runner(t).unwrap().state else {
        panic!("expected Running");
    };
    let cancel = cancel.clone();
    next_step(&mut s.ws, &mut ticket).await;

    s.ws.force_close_collection(s.c);
    assert!(cancel.is_cancelled());

    let end = loop {
        match ticket.events.recv().await {
            Some(RunnerEvent::Ended(end)) => break end,
            Some(RunnerEvent::Step(step)) => s.ws.apply_runner_step(t, ticket.run_id, step),
            None => panic!("no Ended"),
        }
    };
    assert_eq!(end.reason, RunEndReason::Cancelled);
    assert!(s.ws.finish_collection_run(t, ticket.run_id, end).is_none());
    assert!(!s.dir.path().join(".local/state.toml").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn stale_finish_is_ignored() {
    let login = req("Login", "POST", "/login", "", LOGIN_CAPTURE);
    let mut s = setup(&[("flow/a.toml", &login)]).await;
    let t = s.ws.open_runner(s.c, p("flow"));
    let mut ticket = start(&mut s.ws, t);
    let end = loop {
        if let Some(RunnerEvent::Ended(end)) = ticket.events.recv().await {
            break end;
        }
    };
    assert!(
        s.ws.finish_collection_run(t, ticket.run_id + 1, end)
            .is_none()
    );
    assert!(matches!(
        s.ws.runner(t).unwrap().state,
        RunnerState::Running { .. }
    ));
    assert_eq!(env_var(&s.ws, s.c, "token"), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn start_refused_while_running() {
    let mut s = setup(&[("flow/a.toml", &req("A", "GET", "/slow/200", "", ""))]).await;
    let t = s.ws.open_runner(s.c, p("flow"));
    let mut ticket = start(&mut s.ws, t);
    assert!(s.ws.start_collection_run(t, &Handle::current()).is_none());
    drain(&mut s.ws, &mut ticket).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn empty_plan_returns_none() {
    let mut s = setup(&[("flow/a.toml", &req("A", "GET", "/echo", "", ""))]).await;
    fs::create_dir_all(s.dir.path().join("empty")).unwrap();
    s.ws.reload_collection(s.c).unwrap();
    let t = s.ws.open_runner(s.c, p("empty"));
    assert!(s.ws.start_collection_run(t, &Handle::current()).is_none());
    assert!(matches!(s.ws.runner(t).unwrap().state, RunnerState::Idle));
}

#[tokio::test(flavor = "multi_thread")]
async fn abandon_ends_a_running_tab_as_cancelled_without_a_save() {
    let mut s = setup(&[
        ("flow/a.toml", &req("A", "GET", "/echo", "", "")),
        ("flow/b.toml", &req("B", "GET", "/slow/2000", "", "")),
        ("flow/folder.toml", &order(&["a", "b"])),
    ])
    .await;
    let t = s.ws.open_runner(s.c, p("flow"));
    let mut ticket = start(&mut s.ws, t);
    next_step(&mut s.ws, &mut ticket).await;
    // A run id that is not the current one changes nothing.
    assert!(!s.ws.abandon_collection_run(t, ticket.run_id + 1));
    assert!(matches!(
        s.ws.runner(t).unwrap().state,
        RunnerState::Running { .. }
    ));
    assert!(s.ws.abandon_collection_run(t, ticket.run_id));
    let (steps, end) = done(&s.ws, t);
    assert_eq!(steps.steps().len(), 1);
    assert_eq!(end.reason, RunEndReason::Cancelled);
    // The run is over for the tab: nothing more lands or is saved.
    assert!(!s.ws.abandon_collection_run(t, ticket.run_id));
    ticket.join.abort();
}

// ---- data-driven runs ----

fn data_path(s: &Setup, name: &str, text: &str) -> std::path::PathBuf {
    let path = s.dir.path().join(name);
    fs::write(&path, text).unwrap();
    path
}

#[tokio::test(flavor = "multi_thread")]
async fn data_file_changed_before_run() {
    let mut s = setup(&[("flow/a.toml", &req("A", "GET", "/echo", "", ""))]).await;
    let t = s.ws.open_runner(s.c, p("flow"));
    let path = data_path(&s, "d.csv", "u\n1\n2\n");
    s.ws.set_run_data(t, Some(path.clone()));
    assert!(
        s.ws.runner(t)
            .unwrap()
            .data
            .as_ref()
            .unwrap()
            .loaded
            .is_ok()
    );

    fs::write(&path, "a,b\n1,2,3\n").unwrap();
    assert!(s.ws.start_collection_run(t, &Handle::current()).is_none());
    let runner = s.ws.runner(t).unwrap();
    assert!(matches!(runner.state, RunnerState::Idle));
    assert_eq!(
        runner
            .data
            .as_ref()
            .unwrap()
            .loaded
            .as_ref()
            .err()
            .map(String::as_str),
        Some("row 1 has 3 values but the header has 2")
    );

    // Run stays refused until the file is chosen again.
    fs::write(&path, "u\n1\n").unwrap();
    assert!(s.ws.start_collection_run(t, &Handle::current()).is_none());
    s.ws.set_run_data(t, Some(path.clone()));
    let mut ticket = start(&mut s.ws, t);
    drain(&mut s.ws, &mut ticket).await;

    fs::remove_file(&path).unwrap();
    assert!(s.ws.start_collection_run(t, &Handle::current()).is_none());
    let err =
        s.ws.runner(t)
            .unwrap()
            .data
            .as_ref()
            .unwrap()
            .loaded
            .clone();
    assert!(
        err.as_ref().is_err_and(|e| e.contains("No such file")),
        "{err:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn three_iterations_record_history() {
    let a = req("A", "POST", "/echo", "", &json_body("{\"u\": \"{{u}}\"}"));
    let mut s = setup(&[("flow/a.toml", &a)]).await;
    let t = s.ws.open_runner(s.c, p("flow"));
    s.ws.set_run_data(t, Some(data_path(&s, "d.csv", "u\nalpha\nbeta\ngamma\n")));
    let mut ticket = start(&mut s.ws, t);
    drain(&mut s.ws, &mut ticket).await;

    let (steps, _) = done(&s.ws, t);
    let steps = steps.steps();
    assert_eq!(steps.len(), 3);
    for (i, (step, word)) in steps.iter().zip(["alpha", "beta", "gamma"]).enumerate() {
        assert_eq!(step.iteration, i);
        assert!(masked_body(step).contains(word), "{}", masked_body(step));
    }
    s.h.flush().recv().unwrap();
    assert_eq!(s.h.list(10).recv().unwrap().unwrap().len(), 3);
    let key = HistoryKey {
        collection: s.c,
        owner: Owner::Request("flow/a.toml".into()),
    };
    assert!(s.ws.session().sends(&key).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn secret_named_column_masked() {
    let a = req(
        "A",
        "POST",
        "/echo",
        "console.log(pm.iterationData.get(\"password\"))",
        &json_body("{\"p\": \"{{password}}\"}"),
    );
    let mut s = setup(&[("flow/a.toml", &a)]).await;
    let t = s.ws.open_runner(s.c, p("flow"));
    s.ws.set_run_data(t, Some(data_path(&s, "d.csv", "password\nhunter22\n")));
    let mut ticket = start(&mut s.ws, t);
    drain(&mut s.ws, &mut ticket).await;

    let (steps, _) = done(&s.ws, t);
    let step = &steps.steps()[0];
    assert!(masked_body(step).contains(zinne_workspace::sent_mask::MASK));
    assert!(!masked_body(step).contains("hunter22"));
    let printed = console(step);
    assert_eq!(printed.len(), 1, "{printed:?}");
    assert!(!printed[0].contains("hunter22"), "{printed:?}");

    s.h.flush().recv().unwrap();
    let rows = s.h.list(10).recv().unwrap().unwrap();
    assert_eq!(rows.len(), 1);
    let stored = s.h.load(rows[0].id).recv().unwrap().unwrap().unwrap();
    assert!(!stored.written.contains("hunter22"), "{}", stored.written);
    let body = &stored.result.response.as_ref().unwrap().body;
    assert!(!String::from_utf8_lossy(body).contains("hunter22"));
    for e in &stored.result.scripts.console {
        assert!(!e.text.contains("hunter22"), "stored console: {}", e.text);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn keep_values_ignores_data() {
    let a = req("A", "GET", "/echo", "", "");
    let mut s = setup(&[("flow/a.toml", &a)]).await;
    let t = s.ws.open_runner(s.c, p("flow"));
    s.ws.set_run_data(t, Some(data_path(&s, "d.csv", "x\n42\n")));
    let before = s.ws.collection(s.c).unwrap().runtime.clone();
    let mut ticket = start(&mut s.ws, t);
    let save = drain(&mut s.ws, &mut ticket).await;
    assert!(save.is_none());
    let runtime = &s.ws.collection(s.c).unwrap().runtime;
    assert_eq!(*runtime, before);
    assert_eq!(env_var(&s.ws, s.c, "x"), None);
    assert!(!runtime.collection.contains_key("x"));
}

#[tokio::test(flavor = "multi_thread")]
async fn options_snapshot_includes_iterations() {
    let mut s = setup(&[("flow/a.toml", &req("A", "GET", "/echo", "", ""))]).await;
    let t = s.ws.open_runner(s.c, p("flow"));
    s.ws.set_run_options(
        t,
        RunOptions {
            iterations: 2,
            ..RunOptions::default()
        },
    );
    let mut ticket = start(&mut s.ws, t);
    s.ws.set_run_options(
        t,
        RunOptions {
            iterations: 5,
            ..RunOptions::default()
        },
    );
    drain(&mut s.ws, &mut ticket).await;
    assert_eq!(done(&s.ws, t).0.steps().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn valid_rewrite_refreshes_loaded() {
    let mut s = setup(&[("flow/a.toml", &req("A", "GET", "/echo", "", ""))]).await;
    let t = s.ws.open_runner(s.c, p("flow"));
    let path = data_path(&s, "d.csv", "u\n1\n2\n");
    s.ws.set_run_data(t, Some(path.clone()));
    fs::write(&path, "u\n1\n2\n3\n").unwrap();
    let mut ticket = start(&mut s.ws, t);
    drain(&mut s.ws, &mut ticket).await;
    let r = s.ws.runner(t).unwrap();
    let loaded = r.data.as_ref().unwrap().loaded.as_ref().unwrap();
    assert_eq!(loaded.rows.len(), 3);
    // The user's count stands; only selection sets it.
    assert_eq!(r.options.iterations, 2);
    assert_eq!(done(&s.ws, t).0.steps().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn secret_column_only_in_script_masked() {
    let a = req(
        "A",
        "GET",
        "/echo",
        "console.log(pm.iterationData.get(\"password\"))",
        "",
    );
    let mut s = setup(&[("flow/a.toml", &a)]).await;
    let t = s.ws.open_runner(s.c, p("flow"));
    s.ws.set_run_data(t, Some(data_path(&s, "d.csv", "password\nhunter22\n")));
    let mut ticket = start(&mut s.ws, t);
    drain(&mut s.ws, &mut ticket).await;
    let (steps, _) = done(&s.ws, t);
    let printed = console(&steps.steps()[0]);
    assert_eq!(printed.len(), 1, "{printed:?}");
    assert!(!printed[0].contains("hunter22"), "{printed:?}");
    s.h.flush().recv().unwrap();
    let rows = s.h.list(10).recv().unwrap().unwrap();
    let stored = s.h.load(rows[0].id).recv().unwrap().unwrap().unwrap();
    assert_eq!(stored.result.scripts.console.len(), 1);
    for e in &stored.result.scripts.console {
        assert!(!e.text.contains("hunter22"), "stored console: {}", e.text);
    }
}
