//! The read-only history tab: the request as sent, the response in the
//! dock, no Send or Save, and "Open as Draft".

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::base::Root;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use tempfile::TempDir;
use zinne_app::actions::{default_key, keymap};
use zinne_app::model::{ModelEvent, RunnerGlobal, WorkspaceModel};
use zinne_app::palette::{PaletteRow, Situation, applies};
use zinne_app::response::ResponseDock;
use zinne_app::shell::Shell;
use zinne_app::theme::load_themes;
use zinne_core::collection::RelPath;
use zinne_core::model::{Body, KeyValue, Method, Request};
use zinne_history::HistoryHandle;
use zinne_testserver::TestServer;
use zinne_workspace::commands::{COMMANDS, CommandId};
use zinne_workspace::runs::Runner;
use zinne_workspace::sent_mask::MASK;
use zinne_workspace::settings::{ProxyPref, Settings};
use zinne_workspace::workspace::{CollectionId, RunState, TabId, Workspace};

const TOKEN: &str = "tok-SECRET-123";
const GONE: &str = "The original folder is gone; the draft uses the collection root.";

struct Setup<'a> {
    dir: TempDir,
    _data: TempDir,
    c: CollectionId,
    hist: HistoryHandle,
    model: Entity<WorkspaceModel>,
    shell: Entity<Shell>,
    dock: Entity<ResponseDock>,
    notes: Rc<RefCell<Vec<(String, bool)>>>,
    vcx: &'a mut VisualTestContext,
    _server: (TestServer, Arc<Runner>),
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let dest = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &dest);
        } else {
            fs::copy(entry.path(), dest).unwrap();
        }
    }
}

fn rewrite(root: &Path, rel: &str, from: &str, to: &str) {
    let file = RelPath::from(rel).to_path(root);
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains(from), "{rel} has no `{from}`");
    fs::write(&file, text.replace(from, to)).unwrap();
}

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../zinne-core/tests/fixtures/sample-api")
}

fn open(cx: &mut TestAppContext) -> Setup<'_> {
    cx.update(|cx| {
        gpui_kit::init(cx);
        load_themes(cx);
        cx.bind_keys(keymap());
    });
    let dir = TempDir::new().unwrap();
    let data = TempDir::new().unwrap();
    copy_dir(&fixture(), dir.path());
    let runner = Arc::new(Runner::new().unwrap());
    let server = runner.handle().block_on(zinne_testserver::spawn());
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
    // Folder auth, so the draft's inheritance is visible (ruling S2).
    fs::write(
        dir.path().join("users/_folder.toml"),
        "[auth]\ntype = \"bearer\"\ntoken = \"{{token}}\"\n",
    )
    .unwrap();
    cx.executor().allow_parking();
    cx.update(|cx| cx.set_global(RunnerGlobal(Arc::clone(&runner))));
    let mut settings = Settings::default();
    settings.http.proxy = ProxyPref::Off;
    let mut ws = Workspace::new(settings);
    let hist = HistoryHandle::new(data.path().join("history.sqlite"));
    ws.set_history(hist.clone());
    let c = ws.open_collection(dir.path()).unwrap();
    ws.set_active_env(c, Some("local".to_string()));
    let model = cx.new(|_| WorkspaceModel::new(ws, None));
    let notes: Rc<RefCell<Vec<(String, bool)>>> = Rc::default();
    let sink = Rc::clone(&notes);
    model.update(cx, |_, cx| {
        cx.subscribe_self(move |_, event: &ModelEvent, _| {
            if let ModelEvent::HistoryNote { message, error } = event {
                sink.borrow_mut().push((message.clone(), *error));
            }
        })
        .detach();
    });
    let shell_model = model.clone();
    let (root, vcx) = cx.add_window_view(move |window, cx| {
        let shell = cx.new(|cx| Shell::new(shell_model, window, cx));
        Root::new(shell, window, cx)
    });
    let shell = vcx.update(|_, cx| root.read(cx).view().clone().downcast::<Shell>().unwrap());
    let dock = vcx.update(|_, cx| shell.read(cx).response_dock().clone());
    vcx.run_until_parked();
    Setup {
        dir,
        _data: data,
        c,
        hist,
        model,
        shell,
        dock,
        notes,
        vcx,
        _server: (server, runner),
    }
}

fn open_tab(s: &mut Setup, path: &str) -> TabId {
    let c = s.c;
    let t = s.model.update(s.vcx, |m, cx| {
        let t = m.ws.open_request(c, &RelPath::from(path)).unwrap();
        cx.notify();
        t
    });
    s.vcx.run_until_parked();
    t
}

fn edit(s: &mut Setup, t: TabId, f: impl FnOnce(&mut Request)) {
    s.model.update(s.vcx, |m, cx| {
        m.ws.update_draft(t, f);
        cx.notify();
    });
}

fn done_ptr(s: &mut Setup, t: TabId) -> Option<usize> {
    s.model
        .read_with(s.vcx, |m, _| match &m.ws.tab(t).unwrap().run {
            RunState::Done(r) => Some(Arc::as_ptr(r) as usize),
            _ => None,
        })
}

/// Wait until `done` holds, running the executor and sleeping in between.
fn wait_for(s: &mut Setup, what: &str, mut done: impl FnMut(&mut Setup) -> bool) {
    let start = Instant::now();
    loop {
        s.vcx.run_until_parked();
        if done(s) {
            s.vcx.run_until_parked();
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn send_and_wait(s: &mut Setup, t: TabId) {
    let before = done_ptr(s, t);
    s.model.update(s.vcx, |m, cx| m.send(t, cx));
    wait_for(s, "run not done", |s| {
        let now = done_ptr(s, t);
        now.is_some() && now != before
    });
}

/// Send `users/list.toml` as a POST to `/echo` with the secret token in its
/// URL and a bearer header; the id of the saved send.
fn send_users(s: &mut Setup) -> i64 {
    let t = open_tab(s, "users/list.toml");
    edit(s, t, |r| {
        r.url = "{{baseUrl}}/echo?t={{token}}".into();
        r.params.clear();
        r.method = Method::Post;
        r.body = Body::Text("hello-body".into());
        r.headers.push(KeyValue {
            name: "X-Token".into(),
            value: "Bearer {{token}}".into(),
            enabled: true,
        });
    });
    send_and_wait(s, t);
    s.hist.flush().recv().unwrap();
    s.hist.list(10).recv().unwrap().unwrap()[0].id
}

fn active_tab(s: &mut Setup) -> TabId {
    s.model.read_with(s.vcx, |m, _| m.ws.active_tab().unwrap())
}

fn is_entry(s: &mut Setup, t: TabId) -> bool {
    s.model
        .read_with(s.vcx, |m, _| m.ws.tab(t).unwrap().history_entry.is_some())
}

/// Open saved send `id` through the model and wait for its tab.
fn open_entry(s: &mut Setup, id: i64) -> TabId {
    s.model.update(s.vcx, |m, cx| m.open_history_entry(id, cx));
    wait_for(s, "entry tab not open", |s| {
        s.model
            .read_with(s.vcx, |m, _| m.ws.history_tab(id).is_some())
    });
    let t = s
        .model
        .read_with(s.vcx, |m, _| m.ws.history_tab(id).unwrap());
    assert_eq!(active_tab(s), t);
    t
}

fn tab_count(s: &mut Setup) -> usize {
    s.model.read_with(s.vcx, |m, _| m.ws.tabs().len())
}

fn press(s: &mut Setup, id: CommandId) {
    let info = COMMANDS.iter().find(|c| c.id == id).unwrap();
    s.vcx.simulate_keystrokes(default_key(info).unwrap());
    s.vcx.run_until_parked();
}

fn palette_rows(s: &mut Setup) -> Vec<PaletteRow> {
    let shell = s.shell.clone();
    s.vcx.update(|_, cx| {
        let palette = shell.read(cx).palette().expect("palette open");
        palette.read(cx).rows(cx)
    })
}

fn run_from_palette(s: &mut Setup, title: &str, id: CommandId) {
    press(s, CommandId::CommandPalette);
    s.vcx.simulate_input(title);
    s.vcx.run_until_parked();
    assert_eq!(palette_rows(s)[0].id, id);
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
}

fn label(s: &mut Setup, id: impl Into<gpui_kit::ElementId>) -> Option<String> {
    let id = id.into();
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window
            .try_find(id)
            .and_then(|e| e.label().map(str::to_string))
    })
}

/// Click `id` once it stays put.
fn click(s: &mut Setup, id: impl Into<gpui_kit::ElementId>) {
    let id = id.into();
    let start = Instant::now();
    let mut last = None;
    loop {
        let bounds = s.vcx.update(|window, cx| {
            window.render_frame(cx);
            window.try_find(id.clone()).map(|e| e.bounds())
        });
        if bounds.is_some() && bounds == last {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{id:?} keeps moving"
        );
        last = bounds;
        std::thread::sleep(Duration::from_millis(20));
    }
    s.vcx.update(|window, cx| window.click(id, cx));
    s.vcx.executor().advance_clock(Duration::from_secs(1));
    s.vcx.run_until_parked();
}

fn body_text(s: &mut Setup) -> String {
    let view = s.dock.read_with(s.vcx, |d, _| d.body_view().clone());
    s.vcx.update(|window, cx| window.render_frame(cx));
    view.read_with(s.vcx, |v, _| v.text()).unwrap_or_default()
}

fn url_text(s: &mut Setup) -> String {
    let bar = s.shell.read_with(s.vcx, |sh, _| sh.url_bar().clone());
    s.vcx.update(|_, cx| bar.read(cx).url_text(cx))
}

fn files(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    fn walk(dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
        for e in fs::read_dir(dir).unwrap() {
            let e = e.unwrap();
            if e.file_type().unwrap().is_dir() {
                walk(&e.path(), out);
            } else {
                out.push((e.path(), fs::read(e.path()).unwrap()));
            }
        }
    }
    walk(root, &mut out);
    out.sort();
    out
}

#[gpui_kit::test]
fn entry_tab_shows_sent_request_and_response(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let id = send_users(&mut s);
    let t = open_entry(&mut s, id);
    assert!(is_entry(&mut s, t));
    let line = label(&mut s, "entry-method-url").expect("method and url");
    assert!(
        line.starts_with("POST ") && line.contains("/echo?t="),
        "{line}"
    );
    assert!(line.contains(MASK) && !line.contains(TOKEN), "{line}");
    let headers: Vec<String> = (0..12usize)
        .map_while(|ix| label(&mut s, ("entry-header", ix)))
        .collect();
    assert!(headers.contains(&format!("X-Token: {MASK}")), "{headers:?}");
    assert!(headers.iter().all(|h| !h.contains(TOKEN)), "{headers:?}");
    assert_eq!(label(&mut s, "entry-body").as_deref(), Some("hello-body"));
    assert!(label(&mut s, "entry-truncated").is_none());
    // The dock shows the stored response, with the secret masked.
    let body = body_text(&mut s);
    assert!(body.contains("hello-body"), "{body}");
    assert!(!body.contains(TOKEN), "{body}");
    // The editor's own widgets are not on a read-only tab.
    assert!(s.vcx.update(|w, _| w.try_find("send").is_none()));
    assert!(
        s.vcx
            .update(|w, _| w.try_find("entry-open-draft").is_some())
    );
}

#[gpui_kit::test]
fn send_and_save_do_nothing_on_entry_tab(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let id = send_users(&mut s);
    let t = open_entry(&mut s, id);
    let before_ptr = done_ptr(&mut s, t);
    assert!(before_ptr.is_some());
    let before_files = files(s.dir.path());
    press(&mut s, CommandId::Send);
    press(&mut s, CommandId::Save);
    press(&mut s, CommandId::SaveAs);
    s.vcx.executor().advance_clock(Duration::from_secs(1));
    s.vcx.run_until_parked();
    assert_eq!(done_ptr(&mut s, t), before_ptr, "same Arc, still Done");
    assert!(!s.vcx.update(|window, cx| window.has_active_dialog(cx)));
    assert_eq!(tab_count(&mut s), 2);
    assert_eq!(files(s.dir.path()), before_files);
}

#[gpui_kit::test]
fn open_as_draft_button_and_command(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let id = send_users(&mut s);
    let entry = open_entry(&mut s, id);
    let tabs = tab_count(&mut s);
    assert_eq!(
        label(&mut s, "entry-open-draft-button").as_deref(),
        Some("Open as Draft")
    );
    click(&mut s, "entry-open-draft");
    assert_eq!(tab_count(&mut s), tabs + 1);
    let draft = active_tab(&mut s);
    assert_ne!(draft, entry);
    assert!(!is_entry(&mut s, draft));
    assert_eq!(url_text(&mut s), "{{baseUrl}}/echo?t={{token}}");
    s.model.read_with(s.vcx, |m, _| {
        let t = m.ws.tab(draft).unwrap();
        assert!(t.location.is_none());
        assert_eq!(t.folder, Some(RelPath::from("users")));
    });
    assert!(s.notes.borrow().is_empty());

    // The command does the same from the entry tab.
    s.model.update(s.vcx, |m, cx| {
        m.ws.activate_tab(entry);
        cx.notify();
    });
    s.vcx.run_until_parked();
    run_from_palette(&mut s, "Open as Draft", CommandId::OpenAsDraft);
    assert_eq!(tab_count(&mut s), tabs + 2);
    let second = active_tab(&mut s);
    assert!(second != draft && second != entry);
    assert_eq!(url_text(&mut s), "{{baseUrl}}/echo?t={{token}}");
}

#[test]
fn read_only_applicability() {
    let tab = Situation {
        has_collection: true,
        has_tab: true,
        ..Situation::default()
    };
    let read_only = Situation {
        read_only: true,
        ..tab.clone()
    };
    for id in [
        CommandId::Send,
        CommandId::Save,
        CommandId::SaveAs,
        CommandId::CopyAsCurl,
        CommandId::ShowRequestHistory,
        CommandId::ClearRequestHistory,
        CommandId::FocusUrl,
    ] {
        assert!(applies(id, &tab), "{id:?}");
        assert!(!applies(id, &read_only), "{id:?}");
    }
    assert!(applies(CommandId::OpenAsDraft, &read_only));
    assert!(!applies(CommandId::OpenAsDraft, &tab));
    assert!(!applies(CommandId::OpenAsDraft, &Situation::default()));
    let gone = Situation {
        folder_gone: true,
        ..read_only.clone()
    };
    assert!(!applies(CommandId::OpenAsDraft, &gone));
    assert!(applies(CommandId::CloseTab, &read_only));
}

#[gpui_kit::test]
fn open_as_draft_opens_closed_collection(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let id = send_users(&mut s);
    let root = s.dir.path().canonicalize().unwrap();
    // A second collection keeps the workspace non-empty while the first closes.
    let other = TempDir::new().unwrap();
    copy_dir(&fixture(), other.path());
    s.model.update(s.vcx, |m, cx| {
        m.ws.open_collection(other.path()).unwrap();
        m.ws.force_close_collection(s.c);
        cx.notify();
    });
    s.vcx.run_until_parked();
    assert!(
        s.model
            .read_with(s.vcx, |m, _| m.ws.collection_at(&root).is_none())
    );
    let entry = open_entry(&mut s, id);
    assert!(
        s.model
            .read_with(s.vcx, |m, _| m.ws.collection_at(&root).is_none())
    );
    click(&mut s, "entry-open-draft");
    wait_for(&mut s, "collection not reopened", |s| {
        s.model
            .read_with(s.vcx, |m, _| m.ws.collection_at(&root).is_some())
    });
    wait_for(&mut s, "draft not opened", |s| {
        s.model.read_with(s.vcx, |m, _| {
            let Some(c) = m.ws.collection_at(&root) else {
                return false;
            };
            m.ws.tabs()
                .iter()
                .any(|t| t.collection == c && t.history_entry.is_none() && t.location.is_none())
        })
    });
    let draft = active_tab(&mut s);
    assert_ne!(draft, entry);
    s.model.read_with(s.vcx, |m, _| {
        let t = m.ws.tab(draft).unwrap();
        assert_eq!(m.ws.collection_at(&root), Some(t.collection));
        assert_eq!(t.folder, Some(RelPath::from("users")));
    });
    assert!(s.notes.borrow().is_empty(), "{:?}", s.notes.borrow());
}

#[gpui_kit::test]
fn entry_opens_its_collection_when_none_is_open(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let id = send_users(&mut s);
    let root = s.dir.path().canonicalize().unwrap();
    s.model.update(s.vcx, |m, cx| {
        m.ws.force_close_collection(s.c);
        cx.notify();
    });
    s.vcx.run_until_parked();
    assert!(
        s.model
            .read_with(s.vcx, |m, _| m.ws.collections().is_empty())
    );
    let t = open_entry(&mut s, id);
    s.model.read_with(s.vcx, |m, _| {
        assert_eq!(
            m.ws.collection_at(&root),
            Some(m.ws.tab(t).unwrap().collection)
        );
    });
}

#[gpui_kit::test]
fn entry_with_nothing_open_and_root_gone_opens_nothing(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let id = send_users(&mut s);
    let root = s.dir.path().canonicalize().unwrap();
    s.model.update(s.vcx, |m, cx| {
        m.ws.force_close_collection(s.c);
        cx.notify();
    });
    fs::remove_dir_all(&root).unwrap();
    s.model.update(s.vcx, |m, cx| m.open_history_entry(id, cx));
    wait_for(&mut s, "no note", |s| !s.notes.borrow().is_empty());
    let want = format!("The collection folder {} no longer exists.", root.display());
    assert_eq!(*s.notes.borrow(), [(want, true)]);
    assert_eq!(tab_count(&mut s), 0);
}

#[gpui_kit::test]
fn missing_collection_folder_disables(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let id = send_users(&mut s);
    let root = s.dir.path().canonicalize().unwrap();
    // The entry opens in the still-open collection; its folder then goes.
    let other = TempDir::new().unwrap();
    copy_dir(&fixture(), other.path());
    s.model.update(s.vcx, |m, cx| {
        m.ws.open_collection(other.path()).unwrap();
        m.ws.force_close_collection(s.c);
        cx.notify();
    });
    fs::remove_dir_all(&root).unwrap();
    let entry = open_entry(&mut s, id);
    let want = format!("The collection folder {} no longer exists.", root.display());
    wait_for(&mut s, "note not shown", |s| {
        label(s, "entry-draft-note").is_some()
    });
    assert_eq!(label(&mut s, "entry-draft-note"), Some(want));
    let tabs = tab_count(&mut s);
    click(&mut s, "entry-open-draft");
    assert_eq!(tab_count(&mut s), tabs, "a disabled button opens nothing");
    assert_eq!(active_tab(&mut s), entry);
    assert!(s.notes.borrow().is_empty(), "the button did not even try");
    // The palette lists Open as Draft disabled, from the same check.
    press(&mut s, CommandId::CommandPalette);
    s.vcx.simulate_input("Open as Draft");
    s.vcx.run_until_parked();
    let row = palette_rows(&mut s)[0].clone();
    assert_eq!(row.id, CommandId::OpenAsDraft);
    assert!(!row.enabled, "Open as Draft applies with the folder gone");
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    // The command still works only through the shell's own checks: it
    // reports the folder instead of opening anything.
    s.model.update(s.vcx, |m, cx| m.open_as_draft(entry, cx));
    wait_for(&mut s, "no error note", |s| !s.notes.borrow().is_empty());
    assert!(s.notes.borrow()[0].1);
    assert_eq!(tab_count(&mut s), tabs);
}

#[gpui_kit::test]
fn draft_falls_back_to_root_and_says_so(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let id = send_users(&mut s);
    let entry = open_entry(&mut s, id);
    // The folder disappears from the tree (a reload sees it gone).
    s.model.update(s.vcx, |m, cx| {
        let c = s.c;
        m.ws.force_close_collection(c);
        fs::remove_dir_all(s.dir.path().join("users")).unwrap();
        let c = m.ws.open_collection(s.dir.path()).unwrap();
        let _ = m.ws.open_history_entry(Some(c), id, {
            let send = m.ws.tab(entry);
            assert!(send.is_none(), "closed with its collection");
            let rx = s.hist.load(id);
            Arc::new(rx.recv().unwrap().unwrap().unwrap())
        });
        cx.notify();
    });
    s.vcx.run_until_parked();
    let entry = active_tab(&mut s);
    s.model.update(s.vcx, |m, cx| m.open_as_draft(entry, cx));
    s.vcx.run_until_parked();
    assert_eq!(*s.notes.borrow(), [(GONE.to_string(), false)]);
    let draft = active_tab(&mut s);
    s.model.read_with(s.vcx, |m, _| {
        assert_eq!(m.ws.tab(draft).unwrap().folder, None)
    });
}

#[gpui_kit::test]
fn save_as_starts_in_draft_folder(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let id = send_users(&mut s);
    open_entry(&mut s, id);
    click(&mut s, "entry-open-draft");
    press(&mut s, CommandId::SaveAs);
    let shell = s.shell.clone();
    let dialog = s
        .vcx
        .update(|_, cx| shell.read(cx).save_as_dialog().expect("save as open"));
    let folder = s.vcx.update(|_, cx| dialog.read(cx).selected_folder(cx));
    assert_eq!(folder, "users");
}

#[gpui_kit::test]
fn history_tab_is_clean_and_reused(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let id = send_users(&mut s);
    let a = open_entry(&mut s, id);
    let tabs = tab_count(&mut s);
    let b = open_entry(&mut s, id);
    assert_eq!(a, b);
    assert_eq!(tab_count(&mut s), tabs);
    s.model.read_with(s.vcx, |m, _| {
        assert!(!m.ws.tab(a).unwrap().is_dirty());
    });
}

#[gpui_kit::test]
fn copy_as_curl_key_does_nothing_on_entry_tab(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let id = send_users(&mut s);
    open_entry(&mut s, id);
    s.vcx.update(|_, cx| {
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("before".into()))
    });
    s.vcx.dispatch_action(zinne_app::actions::CopyAsCurl);
    s.vcx.executor().advance_clock(Duration::from_secs(1));
    s.vcx.run_until_parked();
    assert_eq!(
        s.vcx
            .read_from_clipboard()
            .and_then(|c| c.text())
            .as_deref(),
        Some("before")
    );
    assert!(!s.vcx.update(|window, cx| window.has_active_dialog(cx)));
}
