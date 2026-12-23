//! The dock's History tab: a request's sends in this session, opening an
//! older send across every dock tab, "Back to latest", Clear, and the
//! palette commands.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::base::Root;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, Focusable as _, TestAppContext, VisualTestContext};
use tempfile::TempDir;
use zinne_app::actions::{default_key, keymap};
use zinne_app::model::{RunnerGlobal, WorkspaceModel};
use zinne_app::palette::{PaletteRow, Situation, applies};
use zinne_app::response::history_tab::{self, format_time};
use zinne_app::response::{DockTab, ResponseDock};
use zinne_app::shell::Shell;
use zinne_app::theme::load_themes;
use zinne_core::collection::RelPath;
use zinne_core::model::{Body, KeyValue, Method, Request};
use zinne_history::HistoryHandle;
use zinne_http::HttpError;
use zinne_testserver::TestServer;
use zinne_workspace::body::status_line;
use zinne_workspace::commands::{COMMANDS, CommandId};
use zinne_workspace::history::SessionSend;
use zinne_workspace::runs::Runner;
use zinne_workspace::sent_mask::MASK;
use zinne_workspace::settings::{ProxyPref, Settings};
use zinne_workspace::workspace::{CollectionId, RunState, TabId, Workspace};

const TOKEN: &str = "tok-SECRET-123";

struct Setup<'a> {
    _dir: TempDir,
    _data: TempDir,
    c: CollectionId,
    model: Entity<WorkspaceModel>,
    shell: Entity<Shell>,
    dock: Entity<ResponseDock>,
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

fn open(cx: &mut TestAppContext) -> Setup<'_> {
    cx.update(|cx| {
        gpui_kit::init(cx);
        load_themes(cx);
        cx.bind_keys(keymap());
        cx.bind_keys(history_tab::key_bindings());
    });
    let dir = TempDir::new().unwrap();
    let data = TempDir::new().unwrap();
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../zinne-core/tests/fixtures/sample-api");
    copy_dir(&fixture, dir.path());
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
    cx.executor().allow_parking();
    cx.update(|cx| cx.set_global(RunnerGlobal(Arc::clone(&runner))));
    let mut settings = Settings::default();
    settings.http.proxy = ProxyPref::Off;
    let mut ws = Workspace::new(settings);
    ws.set_history(HistoryHandle::new(data.path().join("history.sqlite")));
    let c = ws.open_collection(dir.path()).unwrap();
    ws.set_active_env(c, Some("local".to_string()));
    let model = cx.new(|_| WorkspaceModel::new(ws, None));
    let shell_model = model.clone();
    let (root, vcx) = cx.add_window_view(move |window, cx| {
        let shell = cx.new(|cx| Shell::new(shell_model, window, cx));
        Root::new(shell, window, cx)
    });
    let shell = vcx.update(|_, cx| root.read(cx).view().clone().downcast::<Shell>().unwrap());
    let dock = vcx.update(|_, cx| shell.read(cx).response_dock().clone());
    vcx.run_until_parked();
    Setup {
        _dir: dir,
        _data: data,
        c,
        model,
        shell,
        dock,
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

/// Point `t` at `path` on the test server with `body` as a POST body.
fn aim(s: &mut Setup, t: TabId, path: &str, body: &str) {
    let (path, body) = (path.to_string(), body.to_string());
    edit(s, t, |r| {
        r.url = format!("{{{{baseUrl}}}}{path}");
        r.params.clear();
        r.method = Method::Post;
        r.body = Body::Text(body);
    });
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
    let start = Instant::now();
    loop {
        s.vcx.run_until_parked();
        let now = done_ptr(s, t);
        if now.is_some() && now != before {
            s.vcx.run_until_parked();
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "run not done");
        std::thread::sleep(Duration::from_millis(5));
    }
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

fn dialog_open(s: &mut Setup) -> bool {
    s.vcx.update(|window, cx| window.has_active_dialog(cx))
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

fn select(s: &mut Setup, tab: DockTab) {
    s.dock.update(s.vcx, |d, cx| d.select(tab, cx));
    s.vcx.run_until_parked();
}

fn tab_labels(s: &mut Setup) -> Vec<String> {
    s.dock.read_with(s.vcx, |d, cx| d.tab_labels(cx))
}

fn viewing(s: &mut Setup) -> Option<u64> {
    s.dock.read_with(s.vcx, |d, _| d.viewing())
}

/// Whether a Headers row is `content-type: application/json`: the echo
/// response (send A) has one, the empty 404 (send B) doesn't.
fn has_json_header(s: &mut Setup) -> bool {
    (0..20usize).any(|ix| {
        label(s, ("header-row", ix)).is_some_and(|l| {
            l.to_lowercase()
                .starts_with("content-type: application/json")
        })
    })
}

fn body_text(s: &mut Setup) -> String {
    let view = s.dock.read_with(s.vcx, |d, _| d.body_view().clone());
    s.vcx.update(|window, cx| window.render_frame(cx));
    view.read_with(s.vcx, |v, _| v.text()).unwrap_or_default()
}

/// The active tab's session sends, newest first, as (id, at).
fn sends(s: &mut Setup, t: TabId) -> Vec<(u64, std::time::SystemTime)> {
    s.model.read_with(s.vcx, |m, _| {
        let key = m.ws.history_key(t).unwrap();
        m.ws.session()
            .sends(&key)
            .iter()
            .map(|x| (x.id, x.at))
            .collect()
    })
}

/// Two sends of `users/list.toml`: A (body `alpha-body`, 200) then B (body
/// `beta-body`, 404).
fn two_sends(s: &mut Setup) -> TabId {
    let t = open_tab(s, "users/list.toml");
    aim(s, t, "/echo", "alpha-body");
    send_and_wait(s, t);
    aim(s, t, "/status/404", "beta-body");
    send_and_wait(s, t);
    t
}

#[gpui_kit::test]
fn history_tab_lists_sends_newest_first(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = two_sends(&mut s);
    assert_eq!(
        tab_labels(&mut s),
        [
            "Body",
            "Headers",
            "Tests",
            "Timeline",
            "Console",
            "History, 2"
        ]
    );
    select(&mut s, DockTab::History);
    let at = sends(&mut s, t)[0].1;
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        let row = window.find(("history-row", 0usize)).bounds();
        assert_eq!(row.size.height, gpui_kit::px(26.), "the shared list row");
        // The badge holds the status alone; time and size follow it, muted.
        let badge = window.within(("history-row", 0usize)).find("status-badge");
        let text = badge.label().unwrap_or_default().to_string();
        assert!(!text.contains(" · "), "badge holds the whole line: {text}");
    });
    let row0 = label(&mut s, ("history-row", 0usize)).expect("row 0");
    assert!(row0.starts_with(&format_time(at)), "{row0}");
    assert!(row0.contains("404"), "{row0}");
    assert!(row0.ends_with("local"), "{row0}");
    let row1 = label(&mut s, ("history-row", 1usize)).expect("row 1");
    assert!(row1.contains("200"), "{row1}");
    assert!(label(&mut s, ("history-row", 2usize)).is_none());
}

#[gpui_kit::test]
fn history_tab_empty_state_is_reachable(cx: &mut TestAppContext) {
    let mut s = open(cx);
    open_tab(&mut s, "users/list.toml");
    run_from_palette(
        &mut s,
        "Show Request History",
        CommandId::ShowRequestHistory,
    );
    assert_eq!(
        s.dock.read_with(s.vcx, |d, cx| d.active(cx)),
        DockTab::History
    );
    assert_eq!(tab_labels(&mut s)[5], "History");
    assert_eq!(
        label(&mut s, "history-empty").as_deref(),
        Some("No history yet. Each send of this request is kept here for the session")
    );
}

#[gpui_kit::test]
fn opening_a_send_shows_it_in_every_tab(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = two_sends(&mut s);
    assert_eq!(label(&mut s, "history-viewing"), None);
    select(&mut s, DockTab::History);
    click(&mut s, ("history-row", 1usize));
    let (a_id, a_at) = sends(&mut s, t)[1];
    assert_eq!(viewing(&mut s), Some(a_id));
    let line = label(&mut s, "history-viewing").expect("viewing line");
    assert_eq!(
        line,
        format!("Viewing send from {} · Back to Latest", format_time(a_at))
    );

    select(&mut s, DockTab::Body);
    let body = body_text(&mut s);
    assert!(body.contains("alpha-body"), "{body}");
    assert!(!body.contains("beta-body"), "{body}");
    select(&mut s, DockTab::Headers);
    assert!(has_json_header(&mut s), "A's headers");
    select(&mut s, DockTab::Timeline);
    let status = label(&mut s, "final-status").expect("final status");
    assert!(status.starts_with("200"), "{status}");
    assert!(label(&mut s, "response-status").unwrap().starts_with("200"));

    click(&mut s, "history-back");
    assert_eq!(viewing(&mut s), None);
    assert_eq!(label(&mut s, "history-viewing"), None);
    assert!(label(&mut s, "final-status").unwrap().starts_with("404"));
    select(&mut s, DockTab::Headers);
    assert!(!has_json_header(&mut s), "B's headers");
    select(&mut s, DockTab::Body);
    assert!(!body_text(&mut s).contains("alpha-body"));
}

#[gpui_kit::test]
fn new_send_returns_to_latest(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = two_sends(&mut s);
    select(&mut s, DockTab::History);
    click(&mut s, ("history-row", 1usize));
    assert!(viewing(&mut s).is_some());
    aim(&mut s, t, "/echo", "gamma-body");
    send_and_wait(&mut s, t);
    assert_eq!(viewing(&mut s), None);
    select(&mut s, DockTab::Body);
    assert!(body_text(&mut s).contains("gamma-body"));
}

#[gpui_kit::test]
fn switching_tabs_clears_viewing(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = two_sends(&mut s);
    select(&mut s, DockTab::History);
    click(&mut s, ("history-row", 1usize));
    assert!(viewing(&mut s).is_some());
    let other = open_tab(&mut s, "auth/me.toml");
    assert_eq!(viewing(&mut s), None);
    s.model.update(s.vcx, |m, cx| {
        m.ws.activate_tab(t);
        cx.notify();
    });
    s.vcx.run_until_parked();
    assert_eq!(viewing(&mut s), None);
    let _ = other;
}

#[gpui_kit::test]
fn enter_on_row_opens_only(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = two_sends(&mut s);
    run_from_palette(
        &mut s,
        "Show Request History",
        CommandId::ShowRequestHistory,
    );
    let focused = {
        let dock = s.dock.clone();
        s.vcx
            .update(|window, cx| dock.focus_handle(cx).contains_focused(window, cx))
    };
    assert!(focused, "the list has focus");
    let before = (sends(&mut s, t), done_ptr(&mut s, t));
    s.vcx.simulate_keystrokes("down");
    s.vcx.run_until_parked();
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert_eq!(viewing(&mut s), Some(before.0[1].0));
    assert_eq!((sends(&mut s, t), done_ptr(&mut s, t)), before);
    assert!(!dialog_open(&mut s));
}

#[gpui_kit::test]
fn clear_wipes_this_request_only(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let first = two_sends(&mut s);
    let second = open_tab(&mut s, "auth/me.toml");
    aim(&mut s, second, "/echo", "me-body");
    send_and_wait(&mut s, second);
    s.model.update(s.vcx, |m, cx| {
        m.ws.activate_tab(first);
        cx.notify();
    });
    s.vcx.run_until_parked();
    select(&mut s, DockTab::History);
    click(&mut s, "history-clear");
    assert_eq!(tab_labels(&mut s)[5], "History");
    assert!(label(&mut s, ("history-row", 0usize)).is_none());
    assert_eq!(
        label(&mut s, "history-empty").as_deref(),
        Some("No history yet. Each send of this request is kept here for the session")
    );

    s.model.update(s.vcx, |m, cx| {
        m.ws.activate_tab(second);
        cx.notify();
    });
    s.vcx.run_until_parked();
    assert_eq!(tab_labels(&mut s)[5], "History, 1");
    assert!(label(&mut s, ("history-row", 0usize)).is_some());

    let handle = s
        .model
        .read_with(s.vcx, |m, _| m.ws.history().cloned().unwrap());
    handle.flush().recv().unwrap();
    let listed = handle.list(100).recv().unwrap().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].meta.location, "auth/me.toml");
}

#[gpui_kit::test]
fn secret_masked_in_viewed_send(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_tab(&mut s, "users/list.toml");
    edit(&mut s, t, |r| {
        r.url = "{{baseUrl}}/echo".to_string();
        r.params.clear();
        r.headers.push(KeyValue {
            name: "X-Probe".to_string(),
            value: "{{token}}".to_string(),
            enabled: true,
        });
    });
    send_and_wait(&mut s, t);
    aim(&mut s, t, "/status/200", "x");
    edit(&mut s, t, |r| r.headers.clear());
    send_and_wait(&mut s, t);
    select(&mut s, DockTab::History);
    click(&mut s, ("history-row", 1usize));
    select(&mut s, DockTab::Timeline);
    let mut found = false;
    for ix in 0..20usize {
        if let Some(line) = label(&mut s, ("sent-header", ix)) {
            assert!(!line.contains(TOKEN), "{line}");
            found |= line.contains(MASK);
        }
    }
    assert!(found, "a sent header shows the mask");
}

#[gpui_kit::test]
fn palette_dispatches_history_commands(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let none = Situation::default();
    let tab = Situation {
        has_collection: true,
        has_tab: true,
        ..none.clone()
    };
    let viewing_send = Situation {
        viewing_send: true,
        ..tab.clone()
    };
    for (id, title) in [
        (CommandId::ShowRequestHistory, "Show Request History"),
        (CommandId::ClearRequestHistory, "Clear Request History"),
        (CommandId::BackToLatest, "Back to Latest"),
    ] {
        let info = COMMANDS.iter().find(|c| c.id == id).unwrap();
        assert_eq!(info.title, title);
        assert_eq!(default_key(info), None);
        assert!(!applies(id, &none));
    }
    assert!(applies(CommandId::ShowRequestHistory, &tab));
    assert!(applies(CommandId::ClearRequestHistory, &tab));
    assert!(!applies(CommandId::BackToLatest, &tab));
    assert!(applies(CommandId::BackToLatest, &viewing_send));

    let t = two_sends(&mut s);
    // Show.
    run_from_palette(
        &mut s,
        "Show Request History",
        CommandId::ShowRequestHistory,
    );
    assert_eq!(
        s.dock.read_with(s.vcx, |d, cx| d.active(cx)),
        DockTab::History
    );
    // Back to Latest is disabled until a send is open.
    press(&mut s, CommandId::CommandPalette);
    s.vcx.simulate_input("Back to Latest");
    s.vcx.run_until_parked();
    assert!(!palette_rows(&mut s)[0].enabled);
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    click(&mut s, ("history-row", 1usize));
    assert!(viewing(&mut s).is_some());
    run_from_palette(&mut s, "Back to Latest", CommandId::BackToLatest);
    assert_eq!(viewing(&mut s), None);
    // Clear.
    run_from_palette(
        &mut s,
        "Clear Request History",
        CommandId::ClearRequestHistory,
    );
    assert!(sends(&mut s, t).is_empty());
    assert_eq!(tab_labels(&mut s)[5], "History");
}

fn first_send(s: &mut Setup, t: TabId) -> SessionSend {
    s.model.read_with(s.vcx, |m, _| {
        let key = m.ws.history_key(t).unwrap();
        (*m.ws.session().sends(&key)[1]).clone()
    })
}

#[gpui_kit::test]
fn dropped_body_row_keeps_its_size_and_note(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = two_sends(&mut s);
    let mut send = first_send(&mut s, t);
    let mut result = (*send.result).clone();
    let resp = result.response.as_mut().unwrap();
    resp.body = Default::default();
    let (reason, elapsed) = (resp.reason.clone(), resp.elapsed);
    send.result = Arc::new(result);
    send.body_dropped = true;
    send.body_size = 2048;
    let label = history_tab::row_label(&send);
    assert!(
        label.contains(&status_line(200, &reason, elapsed, 2048)),
        "{label}"
    );
    assert!(label.ends_with(" · body no longer kept"), "{label}");
}

#[gpui_kit::test]
fn error_row_label(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = two_sends(&mut s);
    let mut send = first_send(&mut s, t);
    let mut result = (*send.result).clone();
    result.response = Err(HttpError::Connect("boom".to_string()).into());
    send.result = Arc::new(result);
    let label = history_tab::row_label(&send);
    let time = format_time(send.at);
    assert!(label.starts_with(&format!("{time} · Error: ")), "{label}");
    assert!(label.contains("boom"), "{label}");
    assert!(label.ends_with(" · local"), "{label}");
}

#[gpui_kit::test]
fn clear_while_viewing_returns_to_latest(cx: &mut TestAppContext) {
    let mut s = open(cx);
    two_sends(&mut s);
    select(&mut s, DockTab::History);
    click(&mut s, ("history-row", 1usize));
    assert!(viewing(&mut s).is_some());
    click(&mut s, "history-clear");
    assert_eq!(viewing(&mut s), None);
    assert_eq!(label(&mut s, "history-viewing"), None);
    select(&mut s, DockTab::Body);
    assert!(!body_text(&mut s).contains("alpha-body"));
    select(&mut s, DockTab::Timeline);
    assert!(label(&mut s, "final-status").unwrap().starts_with("404"));
}
