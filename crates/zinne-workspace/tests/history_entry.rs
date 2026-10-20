mod common;

use std::fs;
use std::path::Path;
use std::sync::Arc;

use tempfile::TempDir;
use tokio::runtime::Handle;
use zinne_core::collection::RelPath;
use zinne_core::inherit::resolve_effective;
use zinne_core::model::{Auth, KeyValue};
use zinne_history::{HistoryHandle, StoredSend};
use zinne_testserver::TestServer;
use zinne_workspace::sent_mask::MASK;
use zinne_workspace::settings::{ProxyPref, Settings};
use zinne_workspace::workspace::{CollectionId, DraftFolder, FileOp, RunState, TabId, Workspace};

const TOKEN: &str = "tok SECRET&123";

fn p(s: &str) -> RelPath {
    RelPath::from(s)
}

fn rewrite(root: &Path, rel: &str, from: &str, to: &str) {
    let file = p(rel).to_path(root);
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains(from), "{rel} has no `{from}`");
    fs::write(&file, text.replace(from, to)).unwrap();
}

struct Setup {
    _server: TestServer,
    dir: TempDir,
    _hist: TempDir,
    ws: Workspace,
    c: CollectionId,
    h: HistoryHandle,
}

/// A copy of the sample collection pointed at the test server, `token`
/// secret, and a `users/_folder.toml` that sets bearer auth.
async fn setup() -> Setup {
    let server = zinne_testserver::spawn().await;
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
    fs::write(
        dir.path().join("users/_folder.toml"),
        "[auth]\ntype = \"bearer\"\ntoken = \"{{token}}\"\n",
    )
    .unwrap();
    let hist = TempDir::new().unwrap();
    let mut settings = Settings::default();
    settings.http.proxy = ProxyPref::Off;
    let mut ws = Workspace::new(settings);
    let h = HistoryHandle::new(hist.path().join("history.sqlite"));
    ws.set_history(h.clone());
    let c = ws.open_collection(dir.path()).unwrap();
    ws.set_active_env(c, Some("local".to_string()));
    Setup {
        _server: server,
        dir,
        _hist: hist,
        ws,
        c,
        h,
    }
}

/// Send `users/list.toml` (with a token header) and load the saved send back.
async fn sent_and_loaded(s: &mut Setup) -> Arc<StoredSend> {
    let t = s.ws.open_request(s.c, &p("users/list.toml")).unwrap();
    s.ws.update_draft(t, |r| {
        r.headers.push(KeyValue {
            name: "X-Token".into(),
            value: "Bearer {{token}}".into(),
            enabled: true,
        })
    });
    let ticket = s.ws.start_run(t, &Handle::current()).unwrap();
    let finished = ticket.join.await.unwrap();
    s.ws.finish_run(t, ticket.run_id, ticket.env_at_send, finished);
    assert!(matches!(s.ws.tab(t).unwrap().run, RunState::Done(_)));
    s.h.flush().recv().unwrap();
    let id = s.h.list(10).recv().unwrap().unwrap()[0].id;
    let stored = s.h.load(id).recv().unwrap().unwrap().unwrap();
    assert_eq!(stored.meta.location, "users/list.toml");
    Arc::new(stored)
}

fn root_id(s: &Setup) -> Option<CollectionId> {
    Some(s.c)
}

#[tokio::test(flavor = "multi_thread")]
async fn open_as_draft_keeps_folder() {
    let mut s = setup().await;
    let stored = sent_and_loaded(&mut s).await;
    let e = s.ws.open_history_entry(root_id(&s), 1, stored).unwrap();
    let (d, how) = s.ws.open_as_draft(e).unwrap();
    assert_eq!(how, DraftFolder::Original);
    let t = s.ws.tab(d).unwrap();
    assert_eq!(t.folder, Some(p("users")));
    assert!(t.location.is_none() && t.draft_id.is_some());
    assert_ne!(d, e);
    let col = &s.ws.collection(s.c).unwrap().collection;
    let eff = resolve_effective(col, &t.effective_location(), &t.draft);
    assert!(
        matches!(&eff.request.auth, Auth::Bearer { token } if token == "{{token}}"),
        "{:?}",
        eff.request.auth
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn open_as_draft_restores_references() {
    let mut s = setup().await;
    let stored = sent_and_loaded(&mut s).await;
    let e = s.ws.open_history_entry(root_id(&s), 1, stored).unwrap();
    let (d, _) = s.ws.open_as_draft(e).unwrap();
    let t = s.ws.tab(d).unwrap();
    let h = t
        .draft
        .headers
        .iter()
        .find(|h| h.name == "X-Token")
        .unwrap();
    assert_eq!(h.value, "Bearer {{token}}");
    assert!(!h.value.contains(MASK));
    assert!(t.is_dirty(), "a draft is unsaved");
}

#[tokio::test(flavor = "multi_thread")]
async fn open_as_draft_falls_back_to_root() {
    let mut s = setup().await;
    let stored = sent_and_loaded(&mut s).await;
    // The folder goes away, then the collection is opened afresh.
    s.ws.force_close_collection(s.c);
    fs::remove_dir_all(s.dir.path().join("users")).unwrap();
    let c = s.ws.open_collection(s.dir.path()).unwrap();
    let e = s.ws.open_history_entry(Some(c), 1, stored).unwrap();
    let (d, how) = s.ws.open_as_draft(e).unwrap();
    assert_eq!(how, DraftFolder::Root);
    assert_eq!(s.ws.tab(d).unwrap().folder, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn open_as_draft_errors_without_the_collection() {
    let mut s = setup().await;
    let stored = sent_and_loaded(&mut s).await;
    let other = TempDir::new().unwrap();
    common::copy_fixture(other.path());
    let c2 = s.ws.open_collection(other.path()).unwrap();
    // The entry's collection is not open, so it lands in the first open one.
    s.ws.force_close_collection(s.c);
    let e = s.ws.open_history_entry(Some(c2), 1, stored).unwrap();
    assert!(s.ws.open_as_draft(e).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn history_tab_is_clean_and_reused() {
    let mut s = setup().await;
    let stored = sent_and_loaded(&mut s).await;
    let a =
        s.ws.open_history_entry(root_id(&s), 7, stored.clone())
            .unwrap();
    let t = s.ws.tab(a).unwrap();
    assert!(!t.is_dirty());
    assert!(t.history_owner().is_none());
    assert!(matches!(&t.run, RunState::Done(_)));
    assert_eq!(t.draft.name, format!("History: {}", "List users"));
    let b =
        s.ws.open_history_entry(root_id(&s), 7, stored.clone())
            .unwrap();
    assert_eq!(a, b);
    let c: TabId = s.ws.open_history_entry(root_id(&s), 8, stored).unwrap();
    assert_ne!(a, c);
    assert_eq!(s.ws.active_tab(), Some(c));
}

#[tokio::test(flavor = "multi_thread")]
async fn open_history_entry_is_none_without_a_collection() {
    let mut s = setup().await;
    let stored = sent_and_loaded(&mut s).await;
    s.ws.force_close_collection(s.c);
    assert!(s.ws.collections().is_empty());
    assert_eq!(s.ws.open_history_entry(None, 1, stored.clone()), None);
    assert_eq!(s.ws.open_history_entry(Some(s.c), 1, stored), None);
    assert!(s.ws.tabs().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn unreadable_written_copy_is_titled_from_the_send() {
    let mut s = setup().await;
    let stored = sent_and_loaded(&mut s).await;
    let mut broken = (*stored).clone();
    broken.written = "this is = not [valid".into();
    let want = format!("History: {} {}", broken.meta.method, broken.meta.url);
    let e =
        s.ws.open_history_entry(root_id(&s), 1, Arc::new(broken))
            .unwrap();
    assert_eq!(s.ws.tab(e).unwrap().draft.name, want);
}

#[tokio::test(flavor = "multi_thread")]
async fn draft_folder_follows_rename_and_clears_on_delete() {
    let mut s = setup().await;
    let stored = sent_and_loaded(&mut s).await;
    let e = s.ws.open_history_entry(root_id(&s), 1, stored).unwrap();
    let (d, _) = s.ws.open_as_draft(e).unwrap();
    s.ws.file_op(
        s.c,
        FileOp::Rename {
            path: p("users"),
            new_name: "people".into(),
        },
    )
    .unwrap();
    assert_eq!(s.ws.tab(d).unwrap().folder, Some(p("people")));
    s.ws.file_op(s.c, FileOp::Delete { path: p("people") })
        .unwrap();
    assert_eq!(s.ws.tab(d).unwrap().folder, None, "the draft survives");
}
