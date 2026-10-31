mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use tempfile::TempDir;
use tokio::runtime::Handle;
use zinne_core::collection::RelPath;
use zinne_core::model::{Auth, Body, KeyValue, Method};
use zinne_history::{HistoryHandle, Owner, SendSummary};
use zinne_http::{HttpResponse, PreparedBody, PreparedRequest};
use zinne_runner::RunResult;
use zinne_testserver::TestServer;
use zinne_workspace::history::{
    HistoryKey, SESSION_BODY_BUDGET, SESSION_PER_REQUEST, SessionHistory, SessionSend, ago,
};
use zinne_workspace::sent_mask::{MASK, SentMask};
use zinne_workspace::settings::{ProxyPref, Settings};
use zinne_workspace::workspace::{CollectionId, FileOp, RunState, TabId, Workspace};

const TOKEN: &str = "tok SECRET&123";
const TOKEN_FORM: &str = "tok+SECRET%26123";
const TOKEN_PATH_FORM: &str = "tok%20SECRET%26123";

fn p(s: &str) -> RelPath {
    RelPath::from(s)
}

fn rewrite(root: &Path, rel: &str, from: &str, to: &str) {
    let file = p(rel).to_path(root);
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains(from), "{rel} has no `{from}`");
    fs::write(&file, text.replace(from, to)).unwrap();
}

/// A temp copy of the sample collection pointed at the test server, with
/// `token` a declared secret in `local`.
fn collection_copy(server: &TestServer) -> TempDir {
    let dir = TempDir::new().unwrap();
    common::copy_fixture(dir.path());
    for (rel, url) in [
        ("collection.toml", "https://api.example.com"),
        ("environments/local.toml", "http://localhost:8080"),
    ] {
        rewrite(dir.path(), rel, url, &server.base_url);
    }
    rewrite(
        dir.path(),
        "environments/local.toml",
        r#"secrets = ["password"]"#,
        r#"secrets = ["password", "token"]"#,
    );
    rewrite(
        dir.path(),
        ".local/secrets/local.toml",
        r#"password = "hunter2""#,
        &format!("password = \"hunter2\"\ntoken = \"{TOKEN}\""),
    );
    dir
}

struct Setup {
    _server: TestServer,
    _dir: TempDir,
    hist_dir: TempDir,
    ws: Workspace,
    c: CollectionId,
    h: HistoryHandle,
}

async fn setup() -> Setup {
    let server = zinne_testserver::spawn().await;
    let dir = collection_copy(&server);
    let hist_dir = TempDir::new().unwrap();
    let mut settings = Settings::default();
    settings.http.proxy = ProxyPref::Off;
    let mut ws = Workspace::new(settings);
    let h = HistoryHandle::new(hist_dir.path().join("history.sqlite"));
    ws.set_history(h.clone());
    let c = ws.open_collection(dir.path()).unwrap();
    ws.set_active_env(c, Some("local".to_string()));
    Setup {
        _server: server,
        _dir: dir,
        hist_dir,
        ws,
        c,
        h,
    }
}

/// Start, await and land a run of the tab.
async fn send(ws: &mut Workspace, t: TabId) {
    let ticket = ws.start_run(t, &Handle::current()).unwrap();
    let finished = ticket.join.await.unwrap();
    ws.finish_run(t, ticket.run_id, ticket.env_at_send, finished);
}

fn set_url(ws: &mut Workspace, t: TabId, url: &str) {
    let url = url.to_string();
    ws.update_draft(t, move |r| r.url = url);
}

fn list(h: &HistoryHandle) -> Vec<SendSummary> {
    h.flush().recv().unwrap();
    h.list(100).recv().unwrap().unwrap()
}

fn req_key(c: CollectionId, path: &str) -> HistoryKey {
    HistoryKey {
        collection: c,
        owner: Owner::Request(path.to_string()),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn send_recorded_in_session_and_disk() {
    let mut s = setup().await;
    let t = s.ws.open_request(s.c, &p("users/list.toml")).unwrap();
    send(&mut s.ws, t).await;
    send(&mut s.ws, t).await;
    let key = s.ws.history_key(t).unwrap();
    assert_eq!(key, req_key(s.c, "users/list.toml"));
    let sends = s.ws.session().sends(&key);
    assert_eq!(sends.len(), 2);
    assert!(sends[0].id > sends[1].id, "newest first");
    assert_eq!(sends[0].env.as_deref(), Some("local"));
    let rows = list(&s.h);
    assert_eq!(rows.len(), 2);
    for r in &rows {
        assert_eq!(r.meta.owner, Owner::Request("users/list.toml".into()));
        assert!(r.meta.status.is_some());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn prepare_failure_not_recorded() {
    let mut s = setup().await;
    let t = s.ws.new_draft(s.c);
    s.ws.update_draft(t, |r| {
        r.url = "{{baseUrl}}/echo".into();
        r.method = Method::Post;
        r.body = Body::File("../{{email}}".into());
    });
    send(&mut s.ws, t).await;
    let RunState::Done(result) = &s.ws.tab(t).unwrap().run else {
        panic!("run did not finish")
    };
    assert!(result.sent.is_none(), "{result:?}");
    let key = s.ws.history_key(t).unwrap();
    assert!(s.ws.session().sends(&key).is_empty());
    assert!(list(&s.h).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn pre_send_cancel_not_recorded_inflight_cancel_recorded() {
    let mut s = setup().await;
    let t = s.ws.open_request(s.c, &p("users/list.toml")).unwrap();
    s.ws.update_draft(t, |r| r.scripts.pre = "while(true){}".into());
    let ticket = s.ws.start_run(t, &Handle::current()).unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;
    s.ws.cancel_run(t);
    let finished = ticket.join.await.unwrap();
    s.ws.finish_run(t, ticket.run_id, ticket.env_at_send, finished);
    let key = s.ws.history_key(t).unwrap();
    assert!(s.ws.session().sends(&key).is_empty());
    assert!(list(&s.h).is_empty());

    s.ws.update_draft(t, |r| {
        r.scripts.pre = String::new();
        r.url = "{{baseUrl}}/slow/2000".into();
    });
    let ticket = s.ws.start_run(t, &Handle::current()).unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;
    s.ws.cancel_run(t);
    let finished = ticket.join.await.unwrap();
    s.ws.finish_run(t, ticket.run_id, ticket.env_at_send, finished);
    assert_eq!(s.ws.session().sends(&key).len(), 1);
    let rows = list(&s.h);
    assert_eq!(rows.len(), 1);
    assert!(
        rows[0]
            .meta
            .error
            .as_deref()
            .is_some_and(|e| e.contains("request cancelled")),
        "{:?}",
        rows[0].meta.error
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn closed_tab_run_is_still_recorded() {
    let mut s = setup().await;
    let t = s.ws.open_request(s.c, &p("users/list.toml")).unwrap();
    set_url(&mut s.ws, t, "{{baseUrl}}/slow/1000");
    let ticket = s.ws.start_run(t, &Handle::current()).unwrap();
    let key = ticket.key.clone().expect("a saved request has a key");
    s.ws.force_close_tab(t);
    let finished = ticket.join.await.unwrap();
    s.ws.apply_run_result(t, ticket.run_id, ticket.env_at_send, ticket.key, finished);
    assert_eq!(key, req_key(s.c, "users/list.toml"));
    assert_eq!(s.ws.session().sends(&key).len(), 1);
    let rows = list(&s.h);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].meta.owner, Owner::Request("users/list.toml".into()));
}

#[tokio::test(flavor = "multi_thread")]
async fn superseded_run_is_recorded() {
    let mut s = setup().await;
    let t = s.ws.open_request(s.c, &p("users/list.toml")).unwrap();
    set_url(&mut s.ws, t, "{{baseUrl}}/slow/1000");
    let first = s.ws.start_run(t, &Handle::current()).unwrap();
    let second = s.ws.start_run(t, &Handle::current()).unwrap();
    for ticket in [first, second] {
        let finished = ticket.join.await.unwrap();
        s.ws.apply_run_result(t, ticket.run_id, ticket.env_at_send, ticket.key, finished);
    }
    let key = s.ws.history_key(t).unwrap();
    assert_eq!(s.ws.session().sends(&key).len(), 2);
    assert_eq!(list(&s.h).len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn rename_and_move_keep_history() {
    let mut s = setup().await;
    let t = s.ws.open_request(s.c, &p("users/list.toml")).unwrap();
    send(&mut s.ws, t).await;
    s.ws.file_op(
        s.c,
        FileOp::Rename {
            path: p("users"),
            new_name: "people".into(),
        },
    )
    .unwrap();
    let key = s.ws.history_key(t).unwrap();
    assert_eq!(key, req_key(s.c, "people/list.toml"));
    assert_eq!(s.ws.session().sends(&key).len(), 1);
    assert_eq!(
        list(&s.h)[0].meta.owner,
        Owner::Request("people/list.toml".into())
    );
    s.ws.file_op(
        s.c,
        FileOp::Move {
            path: p("people"),
            dest: p("auth"),
        },
    )
    .unwrap();
    let key = s.ws.history_key(t).unwrap();
    assert_eq!(key, req_key(s.c, "auth/people/list.toml"));
    assert_eq!(s.ws.session().sends(&key).len(), 1);
    assert_eq!(
        list(&s.h)[0].meta.owner,
        Owner::Request("auth/people/list.toml".into())
    );
    assert!(
        s.ws.session()
            .sends(&req_key(s.c, "users/list.toml"))
            .is_empty()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn delete_drops_session_detaches_disk() {
    let mut s = setup().await;
    let t = s.ws.open_request(s.c, &p("users/list.toml")).unwrap();
    send(&mut s.ws, t).await;
    let key = s.ws.history_key(t).unwrap();
    s.ws.file_op(
        s.c,
        FileOp::Delete {
            path: p("users/list.toml"),
        },
    )
    .unwrap();
    assert!(s.ws.session().sends(&key).is_empty());
    let rows = list(&s.h);
    assert_eq!(rows.len(), 1);
    assert!(
        rows[0].meta.owner.to_key().starts_with("deleted:"),
        "{:?}",
        rows[0].meta.owner
    );
    s.ws.file_op(
        s.c,
        FileOp::NewRequest {
            folder: p("users"),
            name: "list".into(),
        },
    )
    .unwrap();
    assert!(s.ws.session().sends(&key).is_empty());
    assert!(
        list(&s.h)
            .iter()
            .all(|r| !r.meta.owner.to_key().starts_with("req:"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn draft_history_carries_over_on_save() {
    let mut s = setup().await;
    let t = s.ws.new_draft(s.c);
    set_url(&mut s.ws, t, "{{baseUrl}}/status/200");
    send(&mut s.ws, t).await;
    let draft_key = s.ws.history_key(t).unwrap();
    assert!(matches!(draft_key.owner, Owner::Draft(_)));
    assert_eq!(s.ws.session().sends(&draft_key).len(), 1);
    s.ws.save_tab_as(t, p("saved-draft.toml")).unwrap();
    let key = s.ws.history_key(t).unwrap();
    assert_eq!(key, req_key(s.c, "saved-draft.toml"));
    assert_eq!(s.ws.session().sends(&key).len(), 1);
    assert!(s.ws.session().sends(&draft_key).is_empty());
    let rows = list(&s.h);
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].meta.owner,
        Owner::Request("saved-draft.toml".into())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn draft_saved_while_send_in_flight_lands_on_the_request() {
    let mut s = setup().await;
    let t = s.ws.new_draft(s.c);
    set_url(&mut s.ws, t, "{{baseUrl}}/slow/500");
    let ticket = s.ws.start_run(t, &Handle::current()).unwrap();
    s.ws.save_tab_as(t, p("late.toml")).unwrap();
    let finished = ticket.join.await.unwrap();
    s.ws.apply_run_result(t, ticket.run_id, ticket.env_at_send, ticket.key, finished);
    let key = req_key(s.c, "late.toml");
    assert_eq!(s.ws.session().sends(&key).len(), 1);
    let rows = list(&s.h);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].meta.owner, Owner::Request("late.toml".into()));
}

#[tokio::test(flavor = "multi_thread")]
async fn closed_draft_drops_session_keeps_disk() {
    let mut s = setup().await;
    let t = s.ws.new_draft(s.c);
    set_url(&mut s.ws, t, "{{baseUrl}}/status/200");
    send(&mut s.ws, t).await;
    let key = s.ws.history_key(t).unwrap();
    s.ws.force_close_tab(t);
    assert!(s.ws.session().sends(&key).is_empty());
    let rows = list(&s.h);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].meta.owner, key.owner);
}

#[tokio::test(flavor = "multi_thread")]
async fn reopened_request_shows_its_history() {
    let mut s = setup().await;
    let t = s.ws.open_request(s.c, &p("users/list.toml")).unwrap();
    send(&mut s.ws, t).await;
    s.ws.force_close_tab(t);
    let t = s.ws.open_request(s.c, &p("users/list.toml")).unwrap();
    let key = s.ws.history_key(t).unwrap();
    assert_eq!(s.ws.session().sends(&key).len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn same_path_in_two_collections_kept_apart() {
    let mut s = setup().await;
    let dir2 = collection_copy(&s._server);
    let c2 = s.ws.open_collection(dir2.path()).unwrap();
    s.ws.set_active_env(c2, Some("local".to_string()));
    assert_ne!(s.c, c2);
    let t1 = s.ws.open_request(s.c, &p("users/list.toml")).unwrap();
    let t2 = s.ws.open_request(c2, &p("users/list.toml")).unwrap();
    send(&mut s.ws, t1).await;
    send(&mut s.ws, t2).await;
    let (k1, k2) = (s.ws.history_key(t1).unwrap(), s.ws.history_key(t2).unwrap());
    assert_ne!(k1, k2);
    assert_eq!(list(&s.h).len(), 2);
    s.ws.clear_request_history(&k1);
    assert!(s.ws.session().sends(&k1).is_empty());
    assert_eq!(s.ws.session().sends(&k2).len(), 1);
    let rows = list(&s.h);
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].meta.collection_root,
        s.ws.collection(c2).unwrap().canonical_root()
    );
    // A rename in one collection leaves the other alone.
    send(&mut s.ws, t1).await;
    s.ws.file_op(
        c2,
        FileOp::Rename {
            path: p("users"),
            new_name: "people".into(),
        },
    )
    .unwrap();
    assert_eq!(s.ws.session().sends(&k1).len(), 1);
    assert!(
        list(&s.h)
            .iter()
            .any(|r| r.meta.owner == Owner::Request("users/list.toml".into())
                && r.meta.collection_root == s.ws.collection(s.c).unwrap().canonical_root())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_a_collection_drops_its_session() {
    let mut s = setup().await;
    let t = s.ws.open_request(s.c, &p("users/list.toml")).unwrap();
    send(&mut s.ws, t).await;
    let key = s.ws.history_key(t).unwrap();
    s.ws.force_close_collection(s.c);
    assert!(s.ws.session().sends(&key).is_empty());
    assert_eq!(list(&s.h).len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn per_request_cap() {
    let mut s = setup().await;
    let t = s.ws.open_request(s.c, &p("users/list.toml")).unwrap();
    set_url(&mut s.ws, t, "{{baseUrl}}/status/200");
    for _ in 0..SESSION_PER_REQUEST + 5 {
        send(&mut s.ws, t).await;
    }
    let key = s.ws.history_key(t).unwrap();
    let sends = s.ws.session().sends(&key);
    assert_eq!(sends.len(), SESSION_PER_REQUEST);
    assert_eq!(sends.last().unwrap().id, 6, "the oldest 5 are gone");
    assert_eq!(sends[0].id, 55);
}

fn fake_result(body_len: usize) -> RunResult {
    RunResult {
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
            body: Bytes::from(vec![0u8; body_len]),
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
    }
}

fn fake_send(id: u64, body_len: usize) -> SessionSend {
    SessionSend {
        id,
        at: std::time::SystemTime::now(),
        env: None,
        result: fake_result(body_len).into(),
        mask: SentMask::default().into(),
        body_dropped: false,
        body_size: 0,
    }
}

#[test]
fn body_budget_drops_oldest_bodies_first() {
    const MIB: usize = 1024 * 1024;
    assert_eq!(SESSION_BODY_BUDGET, 200 * MIB);
    let mut s = SessionHistory::new();
    let keys: Vec<HistoryKey> = ["a", "b", "c"]
        .iter()
        .map(|n| req_key(CollectionId(1), n))
        .collect();
    for k in &keys {
        let id = s.next_id();
        s.push(k.clone(), fake_send(id, 90 * MIB));
    }
    let first = &s.sends(&keys[0])[0];
    assert!(first.body_dropped);
    assert_eq!(first.body_size, 90 * MIB);
    assert!(first.result.response.as_ref().unwrap().body.is_empty());
    // The rest of the result is kept.
    assert_eq!(first.result.response.as_ref().unwrap().status, 200);
    for k in &keys[1..] {
        let kept = &s.sends(k)[0];
        assert!(!kept.body_dropped);
        assert_eq!(kept.body_size, 90 * MIB);
        assert_eq!(kept.result.response.as_ref().unwrap().body.len(), 90 * MIB);
    }
}

#[test]
fn newest_body_is_never_dropped() {
    let mut s = SessionHistory::new();
    let key = req_key(CollectionId(1), "a");
    let id = s.next_id();
    s.push(key.clone(), fake_send(id, SESSION_BODY_BUDGET + 1));
    assert!(!s.sends(&key)[0].body_dropped);
}

#[tokio::test(flavor = "multi_thread")]
async fn history_write_failure_does_not_fail_send() {
    let mut s = setup().await;
    // The history file's directory is a regular file.
    let blocker = s.hist_dir.path().join("blocker");
    fs::write(&blocker, "x").unwrap();
    let h = HistoryHandle::new(blocker.join("history.sqlite"));
    s.ws.set_history(h.clone());
    let t = s.ws.open_request(s.c, &p("users/list.toml")).unwrap();
    send(&mut s.ws, t).await;
    assert!(matches!(s.ws.tab(t).unwrap().run, RunState::Done(_)));
    let key = s.ws.history_key(t).unwrap();
    assert_eq!(s.ws.session().sends(&key).len(), 1);
    h.flush().recv().unwrap();
    assert!(h.take_error().is_some());
    send(&mut s.ws, t).await;
    h.flush().recv().unwrap();
    assert!(h.take_error().is_none(), "reported once");
    assert_eq!(s.ws.session().sends(&key).len(), 2);
}

fn raw_files(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    fs::read_dir(dir)
        .unwrap()
        .map(|e| {
            let path = e.unwrap().path();
            let bytes = fs::read(&path).unwrap();
            (path, bytes)
        })
        .collect()
}

fn contains(hay: &[u8], needle: &str) -> bool {
    hay.windows(needle.len()).any(|w| w == needle.as_bytes())
}

#[tokio::test(flavor = "multi_thread")]
async fn secrets_never_in_history_file() {
    let mut s = setup().await;
    let t = s.ws.new_draft(s.c);
    s.ws.update_draft(t, |r| {
        r.method = Method::Post;
        r.url = "{{baseUrl}}/echo?t={{token}}".into();
        r.headers = vec![KeyValue {
            name: "X-Token".into(),
            value: "{{token}}".into(),
            enabled: true,
        }];
        r.auth = Auth::None;
        r.body = Body::Json(r#"{"t":"{{token}}"}"#.into());
    });
    send(&mut s.ws, t).await;
    s.h.flush().recv().unwrap();
    let forms = [TOKEN, TOKEN_FORM, TOKEN_PATH_FORM];

    // The echo really reflected the secret; the session keeps the raw result.
    let key = s.ws.history_key(t).unwrap();
    let live = s.ws.session().sends(&key)[0].result.clone();
    let echoed = String::from_utf8_lossy(&live.response.as_ref().unwrap().body).into_owned();
    assert!(echoed.contains(TOKEN), "echo: {echoed}");

    // Raw bytes: the main file and any -wal/-shm beside it.
    let files = raw_files(s.hist_dir.path());
    assert!(!files.is_empty());
    for (path, bytes) in &files {
        for f in forms {
            assert!(!contains(bytes, f), "{} holds `{f}`", path.display());
        }
    }
    // Decoded: bodies are base64 in the JSON, so check what they decode to.
    let rows = s.h.list(10).recv().unwrap().unwrap();
    assert_eq!(rows.len(), 1);
    let stored = s.h.load(rows[0].id).recv().unwrap().unwrap().unwrap();
    let response = stored.result.response.as_ref().unwrap();
    let body = String::from_utf8_lossy(&response.body).into_owned();
    assert!(body.contains(MASK), "{body}");
    let mut decoded = vec![response.body.to_vec()];
    let sent = stored.result.sent.as_ref().unwrap();
    if let PreparedBody::Bytes(b) = &sent.body {
        decoded.push(b.clone());
    }
    assert!(matches!(sent.body, PreparedBody::Bytes(_)));
    decoded.push(sent.url.clone().into_bytes());
    decoded.push(stored.meta.url.clone().into_bytes());
    for (n, v) in &sent.headers {
        decoded.push(format!("{n}: {v}").into_bytes());
    }
    for d in decoded {
        for f in forms {
            assert!(!contains(&d, f), "decoded value holds `{f}`");
        }
    }
    assert!(stored.written.contains("{{token}}"), "{}", stored.written);
    assert!(!stored.written.contains(TOKEN));
}

#[tokio::test(flavor = "multi_thread")]
async fn delete_during_flight_records_as_deleted() {
    let mut s = setup().await;
    let t = s.ws.open_request(s.c, &p("users/list.toml")).unwrap();
    set_url(&mut s.ws, t, "{{baseUrl}}/slow/1000");
    let ticket = s.ws.start_run(t, &Handle::current()).unwrap();
    let key = ticket.key.clone().unwrap();
    s.ws.file_op(
        s.c,
        FileOp::Delete {
            path: p("users/list.toml"),
        },
    )
    .unwrap();
    let finished = ticket.join.await.unwrap();
    s.ws.apply_run_result(t, ticket.run_id, ticket.env_at_send, ticket.key, finished);
    assert!(s.ws.session().sends(&key).is_empty());
    let rows = list(&s.h);
    assert_eq!(rows.len(), 1);
    assert!(
        rows[0].meta.owner.to_key().starts_with("deleted:"),
        "{:?}",
        rows[0].meta.owner
    );
    s.ws.file_op(
        s.c,
        FileOp::NewRequest {
            folder: p("users"),
            name: "list".into(),
        },
    )
    .unwrap();
    assert!(s.ws.session().sends(&key).is_empty());
    assert!(
        list(&s.h)
            .iter()
            .all(|r| !r.meta.owner.to_key().starts_with("req:"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn rename_during_flight_lands_under_new_key() {
    let mut s = setup().await;
    let t = s.ws.open_request(s.c, &p("users/list.toml")).unwrap();
    set_url(&mut s.ws, t, "{{baseUrl}}/slow/1000");
    let ticket = s.ws.start_run(t, &Handle::current()).unwrap();
    s.ws.file_op(
        s.c,
        FileOp::Rename {
            path: p("users"),
            new_name: "people".into(),
        },
    )
    .unwrap();
    let finished = ticket.join.await.unwrap();
    s.ws.apply_run_result(t, ticket.run_id, ticket.env_at_send, ticket.key, finished);
    let new_key = req_key(s.c, "people/list.toml");
    assert_eq!(s.ws.session().sends(&new_key).len(), 1);
    assert!(
        s.ws.session()
            .sends(&req_key(s.c, "users/list.toml"))
            .is_empty()
    );
    let rows = list(&s.h);
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].meta.owner,
        Owner::Request("people/list.toml".into())
    );
    assert_eq!(rows[0].meta.location, "people/list.toml");
}

#[tokio::test(flavor = "multi_thread")]
async fn draft_saved_then_closed_in_flight_lands_on_the_request() {
    let mut s = setup().await;
    let t = s.ws.new_draft(s.c);
    set_url(&mut s.ws, t, "{{baseUrl}}/slow/500");
    let ticket = s.ws.start_run(t, &Handle::current()).unwrap();
    s.ws.save_tab_as(t, p("late2.toml")).unwrap();
    s.ws.force_close_tab(t);
    let finished = ticket.join.await.unwrap();
    s.ws.apply_run_result(t, ticket.run_id, ticket.env_at_send, ticket.key, finished);
    assert_eq!(s.ws.session().sends(&req_key(s.c, "late2.toml")).len(), 1);
    let rows = list(&s.h);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].meta.owner, Owner::Request("late2.toml".into()));
}

#[test]
fn ago_buckets() {
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(10_000_000);
    let back = |secs: u64| ago(now, now - Duration::from_secs(secs));
    assert_eq!(back(30), "just now");
    assert_eq!(back(5 * 60), "5 min ago");
    assert_eq!(back(3 * 3600), "3 h ago");
    assert_eq!(back(2 * 86400), "2 d ago");
    // A clock that went backwards is not in the future.
    assert_eq!(ago(now, now + Duration::from_secs(60)), "just now");
}

/// The only row in the history file, after checking that none of `forms`
/// is in the raw bytes of any file in the history directory, nor in the
/// decoded sent and response bodies, URLs, headers and as-written copy.
fn only_row_clean(s: &Setup, forms: &[&str]) -> zinne_history::StoredSend {
    s.h.flush().recv().unwrap();
    let files = raw_files(s.hist_dir.path());
    assert!(!files.is_empty());
    for (path, bytes) in &files {
        for f in forms {
            assert!(!contains(bytes, f), "{} holds `{f}`", path.display());
        }
    }
    let rows = s.h.list(10).recv().unwrap().unwrap();
    assert_eq!(rows.len(), 1);
    let stored = s.h.load(rows[0].id).recv().unwrap().unwrap().unwrap();
    let response = stored.result.response.as_ref().unwrap();
    let sent = stored.result.sent.as_ref().unwrap();
    let mut decoded = vec![
        response.body.to_vec(),
        sent.url.clone().into_bytes(),
        stored.meta.url.clone().into_bytes(),
        stored.written.clone().into_bytes(),
    ];
    if let PreparedBody::Bytes(b) = &sent.body {
        decoded.push(b.clone());
    }
    for (n, v) in sent.headers.iter().chain(&response.headers) {
        decoded.push(format!("{n}: {v}").into_bytes());
    }
    for d in decoded {
        for f in forms {
            assert!(
                !contains(&d, f),
                "decoded value holds `{f}`: {}",
                String::from_utf8_lossy(&d)
            );
        }
    }
    stored
}

/// Sends a draft that carries `literal` typed in a header, the URL and the
/// JSON body, referencing no variable but `baseUrl`, with no scripts.
async fn send_literal(s: &mut Setup, literal: &str) -> TabId {
    let t = s.ws.new_draft(s.c);
    let lit = literal.to_string();
    s.ws.update_draft(t, move |r| {
        r.method = Method::Post;
        r.url = format!("{{{{baseUrl}}}}/echo?k={lit}");
        r.headers = vec![KeyValue {
            name: "X-Key".into(),
            value: lit.clone(),
            enabled: true,
        }];
        r.auth = Auth::None;
        r.body = Body::Json(format!(r#"{{"p":"{lit}"}}"#));
    });
    send(&mut s.ws, t).await;
    t
}

#[tokio::test(flavor = "multi_thread")]
async fn unreferenced_literal_secret_never_in_history_file() {
    let mut s = setup().await;
    // `password` (hunter2) is declared secret in `local`; the draft types
    // it literally, so the run's own mask knows nothing of it.
    let t = send_literal(&mut s, "hunter2").await;
    let key = s.ws.history_key(t).unwrap();
    let live = s.ws.session().sends(&key)[0].result.clone();
    let echoed = String::from_utf8_lossy(&live.response.as_ref().unwrap().body).into_owned();
    assert!(echoed.contains("hunter2"), "echo: {echoed}");
    let stored = only_row_clean(&s, &["hunter2"]);
    let body = String::from_utf8_lossy(&stored.result.response.as_ref().unwrap().body).into_owned();
    assert!(body.contains(MASK), "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn secret_of_another_environment_never_in_history_file() {
    let server = zinne_testserver::spawn().await;
    let dir = collection_copy(&server);
    fs::write(
        dir.path().join(".local/secrets/staging.toml"),
        "[vars]\nstagingKey = \"stg-KEY-777\"\n",
    )
    .unwrap();
    let hist_dir = TempDir::new().unwrap();
    let mut settings = Settings::default();
    settings.http.proxy = ProxyPref::Off;
    let mut ws = Workspace::new(settings);
    let h = HistoryHandle::new(hist_dir.path().join("history.sqlite"));
    ws.set_history(h.clone());
    let c = ws.open_collection(dir.path()).unwrap();
    ws.set_active_env(c, Some("local".to_string()));
    let mut s = Setup {
        _server: server,
        _dir: dir,
        hist_dir,
        ws,
        c,
        h,
    };
    send_literal(&mut s, "stg-KEY-777").await;
    only_row_clean(&s, &["stg-KEY-777"]);
}
