//! The Global History panel: listing saved sends, opening one, clearing, the
//! remembered visibility, and a failing history file.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::base::Root;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Entity, KeyDownEvent, KeyUpEvent, Keystroke, TestAppContext,
    VisualTestContext, px,
};
use tempfile::TempDir;
use zinne_app::actions::{default_key, keymap};
use zinne_app::history::display_path;
use zinne_app::history::panel::{self, CLEAR_ALL_MESSAGE, HistoryPanel};
use zinne_app::model::{RunnerGlobal, WorkspaceModel};
use zinne_app::palette::{PaletteRow, Situation, applies};
use zinne_app::shell::Shell;
use zinne_app::theme::load_themes;
use zinne_core::collection::RelPath;
use zinne_core::model::{Body, Method, Request};
use zinne_history::HistoryHandle;
use zinne_testserver::TestServer;
use zinne_workspace::commands::{COMMANDS, CommandId};
use zinne_workspace::runs::Runner;
use zinne_workspace::settings::{ProxyPref, Settings};
use zinne_workspace::workspace::{CollectionId, FileOp, RunState, TabId, Workspace};

const CLEAR_ALL_TITLE: &str = "Clear All History…";

struct Setup<'a> {
    _dir: TempDir,
    data: TempDir,
    settings_file: PathBuf,
    c: CollectionId,
    hist: HistoryHandle,
    model: Entity<WorkspaceModel>,
    shell: Entity<Shell>,
    panel: Entity<HistoryPanel>,
    vcx: &'a mut VisualTestContext,
    server_url: String,
    _server: (TestServer, Arc<Runner>),
}

/// Where the history file goes and what is in the way.
enum Data {
    /// A fresh temp directory.
    Fresh,
    /// Garbage bytes where the file should be.
    Corrupt,
    /// The file's parent is a regular file.
    Blocked,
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

/// A copy of the sample collection aimed at the test server.
fn collection_dir(name: &str, base_url: &str) -> TempDir {
    let dir = TempDir::new().unwrap();
    copy_dir(&fixture(), dir.path());
    for (rel, url) in [
        ("collection.toml", "https://api.example.com"),
        ("environments/local.toml", "http://localhost:8080"),
    ] {
        rewrite(dir.path(), rel, url, base_url);
    }
    rewrite(dir.path(), "collection.toml", "Sample API", name);
    dir
}

fn open(cx: &mut TestAppContext, data: Data, visible: bool) -> Setup<'_> {
    cx.update(|cx| {
        gpui_kit::init(cx);
        load_themes(cx);
        cx.bind_keys(keymap());
        cx.bind_keys(panel::key_bindings());
    });
    let runner = Arc::new(Runner::new().unwrap());
    let server = runner.handle().block_on(zinne_testserver::spawn());
    let dir = collection_dir("Sample API", &server.base_url);
    let data_dir = TempDir::new().unwrap();
    let file = match data {
        Data::Fresh => data_dir.path().join("history.sqlite"),
        Data::Corrupt => {
            let file = data_dir.path().join("history.sqlite");
            fs::write(&file, b"this is not a database, not even close").unwrap();
            file
        }
        Data::Blocked => {
            let blocker = data_dir.path().join("blocker");
            fs::write(&blocker, b"a file").unwrap();
            blocker.join("history.sqlite")
        }
    };
    cx.executor().allow_parking();
    cx.update(|cx| cx.set_global(RunnerGlobal(Arc::clone(&runner))));
    let mut settings = Settings::default();
    settings.http.proxy = ProxyPref::Off;
    settings.history_visible = visible;
    let mut ws = Workspace::new(settings);
    let hist = HistoryHandle::new(file);
    ws.set_history(hist.clone());
    let c = ws.open_collection(dir.path()).unwrap();
    ws.set_active_env(c, Some("local".to_string()));
    let settings_file = data_dir.path().join("settings.toml");
    let saved = settings_file.clone();
    let model = cx.new(|_| WorkspaceModel::new(ws, Some(saved)));
    let shell_model = model.clone();
    let (root, vcx) = cx.add_window_view(move |window, cx| {
        let shell = cx.new(|cx| Shell::new(shell_model, window, cx));
        Root::new(shell, window, cx)
    });
    let shell = vcx.update(|_, cx| root.read(cx).view().clone().downcast::<Shell>().unwrap());
    let panel = vcx.update(|_, cx| shell.read(cx).history_panel().clone());
    vcx.run_until_parked();
    Setup {
        _dir: dir,
        data: data_dir,
        settings_file,
        c,
        hist,
        model,
        shell,
        panel,
        vcx,
        server_url: server.base_url.clone(),
        _server: (server, runner),
    }
}

fn wait_for(s: &mut Setup, what: &str, mut done: impl FnMut(&mut Setup) -> bool) {
    let start = Instant::now();
    loop {
        s.vcx.run_until_parked();
        s.vcx.update(|window, cx| window.render_frame(cx));
        if done(s) {
            s.vcx.run_until_parked();
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn open_tab(s: &mut Setup, c: CollectionId, path: &str) -> TabId {
    let t = s.model.update(s.vcx, |m, cx| {
        let t = m.ws.open_request(c, &RelPath::from(path)).unwrap();
        cx.notify();
        t
    });
    s.vcx.run_until_parked();
    t
}

fn done_ptr(s: &mut Setup, t: TabId) -> Option<usize> {
    s.model
        .read_with(s.vcx, |m, _| match &m.ws.tab(t).unwrap().run {
            RunState::Done(r) => Some(Arc::as_ptr(r) as usize),
            _ => None,
        })
}

/// Send `t` and wait for a new result.
fn send_and_wait(s: &mut Setup, t: TabId) {
    let before = done_ptr(s, t);
    s.model.update(s.vcx, |m, cx| m.send(t, cx));
    wait_for(s, "run not done", |s| {
        let now = done_ptr(s, t);
        now.is_some() && now != before
    });
}

/// Aim `t` at `/status/{code}` (a POST with a small body).
fn aim(s: &mut Setup, t: TabId, path: &str) {
    s.model.update(s.vcx, |m, cx| {
        m.ws.update_draft(t, |r: &mut Request| {
            r.url = format!("{{{{baseUrl}}}}{path}");
            r.params.clear();
            r.method = Method::Post;
            r.body = Body::Text("body".into());
        });
        cx.notify();
    });
}

/// Send `file` of collection `c` to `/status/{code}`.
fn send_to(s: &mut Setup, c: CollectionId, file: &str, code: u16) -> TabId {
    let t = open_tab(s, c, file);
    aim(s, t, &format!("/status/{code}"));
    send_and_wait(s, t);
    // Land the insert, then let the panel (if it is shown) re-list.
    s.hist.flush().recv().unwrap();
    s.vcx.run_until_parked();
    t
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
    let rows = palette_rows(s);
    assert_eq!(rows[0].id, id);
    assert!(rows[0].enabled, "{id:?} is disabled");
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

/// Click `id` once it stops moving.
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

/// The dialog's Cancel button, once it stops moving. Two nested wrappers carry
/// the button id, so it is looked up within the footer's.
fn click_cancel(s: &mut Setup) {
    const SCOPE: &str = "gpui_component::dialog::footer::DialogClose";
    let start = Instant::now();
    let mut last = None;
    loop {
        let bounds = s.vcx.update(|window, cx| {
            window.render_frame(cx);
            window.within(SCOPE).try_find("close").map(|e| e.bounds())
        });
        if bounds.is_some() && bounds == last {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "Cancel keeps moving"
        );
        last = bounds;
        std::thread::sleep(Duration::from_millis(20));
    }
    s.vcx
        .update(|window, cx| window.within(SCOPE).click("close", cx));
    s.vcx.executor().advance_clock(Duration::from_secs(1));
    s.vcx.run_until_parked();
}

/// Key down then key up, as the platform delivers a key; `simulate_keystrokes`
/// sends no key up, which is what presses a focused button.
fn press_key(s: &mut Setup, key: &str) {
    let keystroke = Keystroke::parse(key).unwrap();
    s.vcx.simulate_event(KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    s.vcx.simulate_event(KeyUpEvent { keystroke });
    s.vcx.run_until_parked();
}

fn labels(s: &mut Setup) -> Vec<String> {
    s.panel.read_with(s.vcx, |p, _| p.labels())
}

fn wait_rows(s: &mut Setup, n: usize) {
    wait_for(s, "rows not listed", |s| labels(s).len() == n);
}

fn panel_focused(s: &mut Setup) -> bool {
    let panel = s.panel.clone();
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        panel.read(cx).is_focused(window, cx)
    })
}

fn show_panel(s: &mut Setup) {
    press(s, CommandId::ToggleHistory);
}

fn session_len(s: &mut Setup, t: TabId) -> usize {
    s.model.read_with(s.vcx, |m, _| {
        let key = m.ws.history_key(t).unwrap();
        m.ws.session().sends(&key).len()
    })
}

fn saved(s: &mut Setup) -> usize {
    s.hist.flush().recv().unwrap();
    s.hist.list(100).recv().unwrap().unwrap().len()
}

fn notifications(s: &mut Setup) -> usize {
    s.vcx.update(|window, cx| window.notifications(cx).len())
}

#[gpui_kit::test]
fn toggle_shows_panel_and_remembers(cx: &mut TestAppContext) {
    let mut s = open(cx, Data::Fresh, false);
    assert!(label(&mut s, "history-panel-empty").is_none());
    assert!(!s.hist.opened(), "the file is not opened at startup");
    press(&mut s, CommandId::ToggleHistory);
    let shown = s
        .model
        .read_with(s.vcx, |m, _| m.ws.settings().history_visible);
    assert!(shown);
    assert!(panel_focused(&mut s), "showing the panel focuses its list");
    wait_for(&mut s, "not saved", |s| {
        fs::read_to_string(&s.settings_file).is_ok_and(|t| t.contains("history_visible = true"))
    });
    assert!(Settings::load(&s.settings_file).unwrap().history_visible);

    press(&mut s, CommandId::ToggleHistory);
    let shown = s
        .model
        .read_with(s.vcx, |m, _| m.ws.settings().history_visible);
    assert!(!shown);
    assert!(!panel_focused(&mut s));
    wait_for(&mut s, "not saved", |s| {
        Settings::load(&s.settings_file).is_ok_and(|t| !t.history_visible)
    });
}

#[gpui_kit::test]
fn toggle_off_returns_focus_to_the_editor(cx: &mut TestAppContext) {
    let mut s = open(cx, Data::Fresh, false);
    let c = s.c;
    open_tab(&mut s, c, "users/list.toml");
    press(&mut s, CommandId::ToggleHistory);
    assert!(panel_focused(&mut s));
    press(&mut s, CommandId::ToggleHistory);
    assert!(!panel_focused(&mut s));
    let bar = s.shell.read_with(s.vcx, |sh, _| sh.url_bar().clone());
    let focused = s
        .vcx
        .update(|window, cx| bar.read(cx).url_focused(window, cx));
    assert!(focused, "the URL bar has focus again");
}

/// A panel remembered as shown does not read the file while the shell is
/// being built or drawn: its first listing is queued for after the first
/// frame the platform presents (which the test platform never presents).
#[gpui_kit::test]
fn saved_visible_panel_does_not_open_the_file_before_the_first_frame(cx: &mut TestAppContext) {
    let s = open(cx, Data::Fresh, true);
    s.vcx.update(|window, cx| window.render_frame(cx));
    s.vcx.run_until_parked();
    assert!(
        s.model
            .read_with(s.vcx, |m, _| m.ws.settings().history_visible)
    );
    assert!(!s.hist.opened(), "the history file is still unopened");
    let shown = s
        .vcx
        .update(|window, _| window.try_find("history-panel").is_some());
    assert!(shown, "the panel shows");
}

#[gpui_kit::test]
fn panel_lists_across_requests_newest_first(cx: &mut TestAppContext) {
    let mut s = open(cx, Data::Fresh, false);
    let other = collection_dir("Other API", &s.server_url);
    let c2 = s
        .model
        .update(s.vcx, |m, _| m.ws.open_collection(other.path()).unwrap());
    s.model
        .update(s.vcx, |m, _| m.ws.set_active_env(c2, Some("local".into())));
    let c = s.c;
    send_to(&mut s, c, "users/list.toml", 200);
    send_to(&mut s, c2, "users/list.toml", 404);
    show_panel(&mut s);
    wait_rows(&mut s, 2);
    let rows = labels(&mut s);
    assert!(
        rows[0].starts_with("POST ") && rows[0].contains("/status/404"),
        "{rows:?}"
    );
    assert!(rows[0].ends_with(" · just now · Other API"), "{rows:?}");
    assert!(rows[0].contains(" · 404 · "), "{rows:?}");
    assert!(
        rows[1].contains("/status/200") && rows[1].ends_with(" · just now · Sample API"),
        "{rows:?}"
    );
    assert_eq!(
        label(&mut s, ("global-history-row", 0usize)).unwrap(),
        rows[0]
    );

    // Each row: method, path (no host), status badge and time, in columns,
    // the time still inside the row at the panel's width.
    let cell = |s: &mut Setup, id: &'static str| {
        s.vcx.update(|window, cx| {
            window.render_frame(cx);
            let scope = &mut window.within(("global-history-row", 0usize));
            let found = scope.find(id);
            (found.label().map(str::to_string), found.bounds())
        })
    };
    assert_eq!(cell(&mut s, "method-badge").0.as_deref(), Some("POST"));
    let path = cell(&mut s, "row-path").0.unwrap();
    assert!(path.starts_with("/status/404"), "{path}");
    assert_eq!(cell(&mut s, "status-badge").0.as_deref(), Some("404"));
    let (time, time_at) = cell(&mut s, "row-time");
    assert_eq!(time.as_deref(), Some("just now"));
    let row = s
        .vcx
        .update(|window, _| window.find(("global-history-row", 0usize)).bounds());
    assert_eq!(row.size.height, px(26.));
    assert!(
        time_at.right() <= row.right(),
        "time clipped: {time_at:?} in {row:?}"
    );
    // The selected row is marked like the tree's.
    let marked = s.vcx.update(|window, _| {
        window
            .within(("global-history-row", 0usize))
            .try_find("row-accent")
            .is_some()
    });
    assert!(marked);

    // The panel header, with Clear All History… as an icon button.
    assert_eq!(
        label(&mut s, "history-panel-header").as_deref(),
        Some("Recent")
    );
    assert_eq!(
        label(&mut s, "history-panel-clear").as_deref(),
        Some("Clear All History…")
    );
    click(&mut s, "history-panel-clear");
    assert_eq!(
        label(&mut s, "clear-all-message").as_deref(),
        Some(CLEAR_ALL_MESSAGE)
    );
}

#[test]
fn display_path_drops_scheme_and_host() {
    assert_eq!(display_path("http://h/"), "/");
    assert_eq!(display_path("http://h:8080/users/42?x=1"), "/users/42?x=1");
    assert_eq!(display_path("https://1.2.3.4:9/a?b=1"), "/a?b=1");
    assert_eq!(display_path("http://h?q=1"), "/?q=1");
    assert_eq!(display_path("http://h"), "/");
    assert_eq!(display_path("not a url"), "not a url");
}

#[gpui_kit::test]
fn panel_refreshes_after_send(cx: &mut TestAppContext) {
    let mut s = open(cx, Data::Fresh, false);
    let c = s.c;
    show_panel(&mut s);
    wait_for(&mut s, "never listed", |s| s.hist.opened());
    assert!(labels(&mut s).is_empty());
    let t = send_to(&mut s, c, "users/list.toml", 200);
    wait_rows(&mut s, 1);
    aim(&mut s, t, "/status/500");
    send_and_wait(&mut s, t);
    wait_rows(&mut s, 2);
    let rows = labels(&mut s);
    assert!(rows[0].contains("/status/500"), "{rows:?}");
    assert!(rows[1].contains("/status/200"), "{rows:?}");
}

#[gpui_kit::test]
fn enter_opens_read_only_tab(cx: &mut TestAppContext) {
    let mut s = open(cx, Data::Fresh, false);
    let c = s.c;
    let t = send_to(&mut s, c, "users/list.toml", 200);
    aim(&mut s, t, "/status/404");
    send_and_wait(&mut s, t);
    s.hist.flush().recv().unwrap();
    show_panel(&mut s);
    wait_rows(&mut s, 2);
    let ids: Vec<i64> = s
        .hist
        .list(10)
        .recv()
        .unwrap()
        .unwrap()
        .iter()
        .map(|x| x.id)
        .collect();
    let tabs = s.model.read_with(s.vcx, |m, _| m.ws.tabs().len());

    s.vcx.simulate_keystrokes("down");
    s.vcx.simulate_keystrokes("enter");
    wait_for(&mut s, "entry tab not open", |s| {
        s.model
            .read_with(s.vcx, |m, _| m.ws.history_tab(ids[1]).is_some())
    });
    let (count, active_is_entry) = s.model.read_with(s.vcx, |m, _| {
        let entry = m.ws.history_tab(ids[1]).unwrap();
        (m.ws.tabs().len(), m.ws.active_tab() == Some(entry))
    });
    assert_eq!(count, tabs + 1);
    assert!(active_is_entry);
    // Enter did nothing else: no send, no new row.
    assert_eq!(saved(&mut s), 2);
    assert_eq!(session_len(&mut s, t), 2);
}

#[gpui_kit::test]
fn click_opens_row(cx: &mut TestAppContext) {
    let mut s = open(cx, Data::Fresh, false);
    let c = s.c;
    send_to(&mut s, c, "users/list.toml", 200);
    let id = s.hist.list(10).recv().unwrap().unwrap()[0].id;
    show_panel(&mut s);
    wait_rows(&mut s, 1);
    click(&mut s, ("global-history-row", 0usize));
    wait_for(&mut s, "entry tab not open", |s| {
        s.model
            .read_with(s.vcx, |m, _| m.ws.history_tab(id).is_some())
    });
}

#[gpui_kit::test]
fn deleted_request_rows_labelled(cx: &mut TestAppContext) {
    let mut s = open(cx, Data::Fresh, false);
    let c = s.c;
    send_to(&mut s, c, "users/list.toml", 200);
    show_panel(&mut s);
    wait_rows(&mut s, 1);
    assert!(!labels(&mut s)[0].contains("deleted request"));
    s.model.update(s.vcx, |m, cx| {
        m.queue_file_op(
            c,
            FileOp::Delete {
                path: RelPath::from("users/list.toml"),
            },
            cx,
        )
    });
    wait_for(&mut s, "row not detached", |s| {
        labels(s)
            .first()
            .is_some_and(|l| l.ends_with(" · deleted request"))
    });
}

#[gpui_kit::test]
fn clear_request_history_from_row(cx: &mut TestAppContext) {
    let mut s = open(cx, Data::Fresh, false);
    let c = s.c;
    let a = send_to(&mut s, c, "users/list.toml", 200);
    let b = send_to(&mut s, c, "users/get-by-id.toml", 404);
    show_panel(&mut s);
    wait_rows(&mut s, 2);
    assert_eq!((session_len(&mut s, a), session_len(&mut s, b)), (1, 1));
    // Row 0 is the newest send: `b`'s. The palette command acts on it.
    assert!(panel_focused(&mut s));
    run_from_palette(
        &mut s,
        "Clear Request History",
        CommandId::ClearRequestHistory,
    );
    wait_rows(&mut s, 1);
    assert!(labels(&mut s)[0].contains("/status/200"));
    assert_eq!((session_len(&mut s, a), session_len(&mut s, b)), (1, 0));
    assert_eq!(saved(&mut s), 1);
}

#[gpui_kit::test]
fn clear_all_asks_then_clears(cx: &mut TestAppContext) {
    let mut s = open(cx, Data::Fresh, false);
    let c = s.c;
    let a = send_to(&mut s, c, "users/list.toml", 200);
    let b = send_to(&mut s, c, "users/get-by-id.toml", 404);
    show_panel(&mut s);
    wait_rows(&mut s, 2);
    // The dock is viewing an older send of the active request.
    let older = s.model.read_with(s.vcx, |m, _| {
        let key = m.ws.history_key(b).unwrap();
        m.ws.session().sends(&key)[0].id
    });
    let dock = s.shell.read_with(s.vcx, |sh, _| sh.response_dock().clone());
    dock.update(s.vcx, |d, cx| d.view_send(older, cx));
    assert_eq!(dock.read_with(s.vcx, |d, _| d.viewing()), Some(older));

    run_from_palette(&mut s, CLEAR_ALL_TITLE, CommandId::ClearAllHistory);
    assert_eq!(
        label(&mut s, "clear-all-message").as_deref(),
        Some("Clear all history? This removes every saved send and every request's History tab.")
    );
    assert_eq!(
        CLEAR_ALL_MESSAGE,
        label(&mut s, "clear-all-message").unwrap()
    );
    // Cancel keeps everything: first by Escape, then by clicking Cancel.
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    assert!(!s.vcx.update(|window, cx| window.has_active_dialog(cx)));
    run_from_palette(&mut s, CLEAR_ALL_TITLE, CommandId::ClearAllHistory);
    click_cancel(&mut s);
    assert!(!s.vcx.update(|window, cx| window.has_active_dialog(cx)));
    assert_eq!(labels(&mut s).len(), 2);
    assert_eq!((session_len(&mut s, a), session_len(&mut s, b)), (1, 1));
    assert_eq!(saved(&mut s), 2);

    run_from_palette(&mut s, CLEAR_ALL_TITLE, CommandId::ClearAllHistory);
    click(&mut s, "confirm");
    wait_rows(&mut s, 0);
    assert_eq!(dock.read_with(s.vcx, |d, _| d.viewing()), None);
    assert_eq!((session_len(&mut s, a), session_len(&mut s, b)), (0, 0));
    assert_eq!(saved(&mut s), 0);
    assert!(label(&mut s, "history-panel-empty").is_some());
}

#[gpui_kit::test]
fn corrupt_file_shows_error_and_clear_all_recovers(cx: &mut TestAppContext) {
    let mut s = open(cx, Data::Corrupt, false);
    let file = s.data.path().join("history.sqlite");
    show_panel(&mut s);
    wait_for(&mut s, "no error shown", |s| {
        s.panel.read_with(s.vcx, |p, _| p.error().is_some())
    });
    let message = label(&mut s, "history-panel-error").unwrap();
    assert!(message.starts_with("Couldn't read history: "), "{message}");
    // Nothing deleted the file.
    assert_eq!(
        fs::read(&file).unwrap(),
        b"this is not a database, not even close"
    );

    assert_eq!(
        label(&mut s, "history-clear-all-button").as_deref(),
        Some("Clear All History…")
    );
    click(&mut s, "history-clear-all");
    assert_eq!(
        label(&mut s, "clear-all-message").as_deref(),
        Some(CLEAR_ALL_MESSAGE)
    );
    // Cancelling leaves the file alone too.
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    assert_eq!(
        fs::read(&file).unwrap(),
        b"this is not a database, not even close"
    );

    click(&mut s, "history-clear-all");
    click(&mut s, "confirm");
    wait_for(&mut s, "error not cleared", |s| {
        s.panel.read_with(s.vcx, |p, _| p.error().is_none())
    });
    assert!(label(&mut s, "history-panel-empty").is_some());
    assert!(s.hist.list(10).recv().unwrap().unwrap().is_empty());
}

#[gpui_kit::test]
fn history_write_failure_still_lands_send_and_notifies_once(cx: &mut TestAppContext) {
    let mut s = open(cx, Data::Blocked, false);
    let c = s.c;
    let before = notifications(&mut s);
    let t = open_tab(&mut s, c, "users/list.toml");
    aim(&mut s, t, "/status/200");
    send_and_wait(&mut s, t);
    wait_for(&mut s, "no notification", |s| notifications(s) > before);
    let note = label(&mut s, "notification-message").unwrap();
    assert!(note.starts_with("Couldn't save history: "), "{note}");
    // The send landed, and the session list kept it.
    assert!(done_ptr(&mut s, t).is_some());
    assert_eq!(session_len(&mut s, t), 1);

    aim(&mut s, t, "/status/404");
    send_and_wait(&mut s, t);
    s.hist.flush().recv().unwrap();
    s.vcx.executor().advance_clock(Duration::from_secs(1));
    s.vcx.run_until_parked();
    assert_eq!(notifications(&mut s), before + 1, "reported once");
    assert_eq!(session_len(&mut s, t), 2);
}

#[test]
fn history_commands_always_apply() {
    for id in [CommandId::ToggleHistory, CommandId::ClearAllHistory] {
        assert!(applies(id, &Situation::default()), "{id:?}");
    }
    // On a panel row, Clear Request History needs no tab.
    let row = Situation {
        history_row: true,
        ..Situation::default()
    };
    assert!(!applies(
        CommandId::ClearRequestHistory,
        &Situation::default()
    ));
    assert!(applies(CommandId::ClearRequestHistory, &row));
    let info = COMMANDS
        .iter()
        .find(|c| c.id == CommandId::ToggleHistory)
        .unwrap();
    assert_eq!(
        default_key(info),
        Some(if cfg!(target_os = "macos") {
            "cmd-shift-h"
        } else {
            "ctrl-shift-h"
        })
    );
    let info = COMMANDS
        .iter()
        .find(|c| c.id == CommandId::ClearAllHistory)
        .unwrap();
    assert_eq!(default_key(info), None);
}

#[gpui_kit::test]
fn palette_dispatches_history_commands(cx: &mut TestAppContext) {
    let mut s = open(cx, Data::Fresh, false);
    run_from_palette(&mut s, "Toggle Recent", CommandId::ToggleHistory);
    assert!(
        s.model
            .read_with(s.vcx, |m, _| m.ws.settings().history_visible)
    );
    run_from_palette(&mut s, CLEAR_ALL_TITLE, CommandId::ClearAllHistory);
    assert!(label(&mut s, "clear-all-message").is_some());
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    run_from_palette(&mut s, "Toggle Recent", CommandId::ToggleHistory);
    assert!(
        !s.model
            .read_with(s.vcx, |m, _| m.ws.settings().history_visible)
    );
}

#[gpui_kit::test]
fn error_state_keeps_the_keyboard_working(cx: &mut TestAppContext) {
    let mut s = open(cx, Data::Corrupt, false);
    show_panel(&mut s);
    wait_for(&mut s, "no error shown", |s| {
        s.panel.read_with(s.vcx, |p, _| p.error().is_some())
    });
    assert!(
        panel_focused(&mut s),
        "the panel holds focus in the error state"
    );
    let visible = |s: &mut Setup| {
        s.model
            .read_with(s.vcx, |m, _| m.ws.settings().history_visible)
    };

    // The palette opens, and Escape returns to the panel.
    press(&mut s, CommandId::CommandPalette);
    assert!(s.shell.read_with(s.vcx, |sh, _| sh.palette().is_some()));
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    assert!(panel_focused(&mut s));

    // Enter on the message asks to clear all; Cancel leaves the file alone.
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert_eq!(
        label(&mut s, "clear-all-message").as_deref(),
        Some(CLEAR_ALL_MESSAGE)
    );
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    assert!(s.panel.read_with(s.vcx, |p, _| p.error().is_some()));

    // Tab reaches the Clear all history button.
    s.vcx.simulate_keystrokes("tab");
    s.vcx.run_until_parked();
    let button_focused = s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window
            .try_find("history-clear-all-button")
            .and_then(|e| e.focused())
    });
    assert_eq!(button_focused, Some(true));

    // The toggle shortcut still hides the panel.
    assert!(visible(&mut s));
    press(&mut s, CommandId::ToggleHistory);
    assert!(!visible(&mut s));
}

/// Open the panel after sending to `file` of `c`, focus its first row and run
/// Clear Request History from the palette.
fn clear_row_via_palette(s: &mut Setup) {
    wait_rows(s, 1);
    assert!(panel_focused(s));
    run_from_palette(s, "Clear Request History", CommandId::ClearRequestHistory);
    wait_rows(s, 0);
    assert_eq!(saved(s), 0);
}

#[gpui_kit::test]
fn clear_request_history_from_a_deleted_row(cx: &mut TestAppContext) {
    let mut s = open(cx, Data::Fresh, false);
    let c = s.c;
    send_to(&mut s, c, "users/list.toml", 200);
    show_panel(&mut s);
    wait_rows(&mut s, 1);
    s.model.update(s.vcx, |m, cx| {
        m.queue_file_op(
            c,
            FileOp::Delete {
                path: RelPath::from("users/list.toml"),
            },
            cx,
        )
    });
    wait_for(&mut s, "row not detached", |s| {
        labels(s)
            .first()
            .is_some_and(|l| l.ends_with(" · deleted request"))
    });
    clear_row_via_palette(&mut s);
}

#[gpui_kit::test]
fn clear_request_history_from_a_closed_collection_row(cx: &mut TestAppContext) {
    let mut s = open(cx, Data::Fresh, false);
    let other = collection_dir("Other API", &s.server_url);
    let c2 = s
        .model
        .update(s.vcx, |m, _| m.ws.open_collection(other.path()).unwrap());
    s.model
        .update(s.vcx, |m, _| m.ws.set_active_env(c2, Some("local".into())));
    send_to(&mut s, c2, "users/list.toml", 200);
    // The collection closes; its saved send stays, and the panel lists it.
    s.model.update(s.vcx, |m, cx| {
        m.ws.force_close_collection(c2);
        cx.notify();
    });
    show_panel(&mut s);
    wait_rows(&mut s, 1);
    assert!(labels(&mut s)[0].ends_with("Other API"));
    clear_row_via_palette(&mut s);
}

/// Ruling T17a: Enter on a focused button presses that button.
#[gpui_kit::test]
fn enter_on_the_focused_clear_all_button_asks_to_clear(cx: &mut TestAppContext) {
    let mut s = open(cx, Data::Corrupt, false);
    show_panel(&mut s);
    wait_for(&mut s, "no error shown", |s| {
        s.panel.read_with(s.vcx, |p, _| p.error().is_some())
    });
    s.vcx.simulate_keystrokes("tab");
    s.vcx.run_until_parked();
    let focused = s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window
            .try_find("history-clear-all-button")
            .and_then(|e| e.focused())
    });
    assert_eq!(focused, Some(true));
    press_key(&mut s, "enter");
    assert_eq!(
        label(&mut s, "clear-all-message").as_deref(),
        Some(CLEAR_ALL_MESSAGE)
    );
    // One dialog, and nothing was cleared yet.
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    assert!(!s.vcx.update(|window, cx| window.has_active_dialog(cx)));
    assert!(s.panel.read_with(s.vcx, |p, _| p.error().is_some()));
}

/// Which of the left column's views is drawn: (collection tree, Recent).
fn left_views(s: &mut Setup) -> (bool, bool) {
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        (
            window.try_find("sidebar").is_some(),
            window.try_find("history-panel").is_some(),
        )
    })
}

fn visibility(s: &mut Setup) -> (bool, bool) {
    s.model.read_with(s.vcx, |m, _| {
        let st = m.ws.settings();
        (st.sidebar_visible, st.history_visible)
    })
}

#[gpui_kit::test]
fn toggle_switches_left_view(cx: &mut TestAppContext) {
    let mut s = open(cx, Data::Fresh, false);
    assert_eq!(left_views(&mut s), (true, false));
    assert!(label(&mut s, "left-view-collections").is_some());
    press(&mut s, CommandId::ToggleHistory);
    assert_eq!(
        left_views(&mut s),
        (false, true),
        "Recent replaces the tree"
    );
    press(&mut s, CommandId::ToggleHistory);
    assert_eq!(left_views(&mut s), (true, false));
}

#[gpui_kit::test]
fn toggle_with_sidebar_hidden_shows_recent(cx: &mut TestAppContext) {
    let mut s = open(cx, Data::Fresh, false);
    press(&mut s, CommandId::ToggleSidebar);
    assert_eq!(visibility(&mut s), (false, false));
    press(&mut s, CommandId::ToggleHistory);
    assert_eq!(visibility(&mut s), (true, true));
    assert_eq!(left_views(&mut s), (false, true));
    assert!(panel_focused(&mut s));
}

#[gpui_kit::test]
fn sidebar_toggle_keeps_view(cx: &mut TestAppContext) {
    let mut s = open(cx, Data::Fresh, false);
    press(&mut s, CommandId::ToggleHistory);
    press(&mut s, CommandId::ToggleSidebar);
    assert_eq!(left_views(&mut s), (false, false), "the column is hidden");
    press(&mut s, CommandId::ToggleSidebar);
    assert_eq!(left_views(&mut s), (false, true), "back on Recent");
}

#[gpui_kit::test]
fn segments_switch_left_view(cx: &mut TestAppContext) {
    let mut s = open(cx, Data::Fresh, false);
    click(&mut s, "left-view-recent");
    assert_eq!(visibility(&mut s), (true, true));
    assert_eq!(left_views(&mut s), (false, true));
    click(&mut s, "left-view-collections");
    assert_eq!(visibility(&mut s), (true, false));
    assert_eq!(left_views(&mut s), (true, false));
}

#[gpui_kit::test]
fn palette_disables_tree_commands_on_recent(cx: &mut TestAppContext) {
    let mut s = open(cx, Data::Fresh, false);
    let c = s.c;
    let sidebar = s.vcx.update(|_, cx| s.shell.read(cx).sidebar().clone());
    sidebar.update(s.vcx, |sb, cx| {
        sb.select(
            zinne_app::sidebar::RowKey::Node {
                collection: c,
                path: zinne_core::collection::RelPath::from("users/list.toml"),
            },
            cx,
        )
    });
    press(&mut s, CommandId::ToggleHistory);
    assert_eq!(left_views(&mut s), (false, true));
    press(&mut s, CommandId::CommandPalette);
    let rename = palette_rows(&mut s)
        .into_iter()
        .find(|r| r.id == CommandId::RenameItem)
        .expect("listed");
    assert!(
        !rename.enabled,
        "the tree isn't showing, so its row can't be renamed"
    );
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    // The shell still hears its keys.
    press(&mut s, CommandId::ToggleSidebar);
    assert_eq!(visibility(&mut s), (false, true));
}
