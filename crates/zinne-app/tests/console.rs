//! The Console dock tab: script output after a run, filtered, masked and
//! virtualised, and the "Show Console" command.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, Focusable as _, TestAppContext, VisualTestContext, px};
use tempfile::TempDir;
use zinne_app::actions::{default_key, keymap};
use zinne_app::model::{RunnerGlobal, WorkspaceModel};
use zinne_app::palette::{PaletteRow, Situation, applies};
use zinne_app::response::console::{ConsoleView, filter_rows};
use zinne_app::response::{DockTab, ResponseDock};
use zinne_app::shell::Shell;
use zinne_app::theme::load_themes;
use zinne_core::collection::RelPath;
use zinne_core::model::Request;
use zinne_testserver::TestServer;
use zinne_workspace::commands::{COMMANDS, CommandId};
use zinne_workspace::runs::Runner;
use zinne_workspace::sent_mask::MASK;
use zinne_workspace::settings::{ProxyPref, Settings};
use zinne_workspace::workspace::{CollectionId, RunState, TabId, Workspace};

const TOKEN: &str = "tok-SECRET-123";

struct Setup<'a> {
    _dir: TempDir,
    c: CollectionId,
    model: Entity<WorkspaceModel>,
    shell: Entity<Shell>,
    dock: Entity<ResponseDock>,
    vcx: &'a mut VisualTestContext,
    /// Keeps the test server, and the HTTP runtime it runs on, alive.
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

/// The shell over a copy of `sample-api` with `local` active (it declares
/// `password` and `token` secret), its `baseUrl`s pointing at a test server.
fn open(cx: &mut TestAppContext) -> Setup<'_> {
    cx.update(|cx| {
        gpui_kit::init(cx);
        load_themes(cx);
        cx.bind_keys(keymap());
    });
    let dir = TempDir::new().unwrap();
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

/// Send `users/list.toml` against `/echo` with `post` as its post script,
/// and wait for the result.
fn run_post_script(s: &mut Setup, post: &str) -> TabId {
    let t = open_tab(s, "users/list.toml");
    let post = post.to_string();
    edit(s, t, |r| {
        r.url = "{{baseUrl}}/echo".to_string();
        r.params.clear();
        r.scripts.post = post;
    });
    s.model.update(s.vcx, |m, cx| m.send(t, cx));
    let start = Instant::now();
    loop {
        s.vcx.run_until_parked();
        let done = s.model.read_with(s.vcx, |m, _| {
            matches!(m.ws.tab(t).unwrap().run, RunState::Done(_))
        });
        if done {
            s.vcx.run_until_parked();
            return t;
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

/// Run `title` from the palette (typed, then Enter on the top row).
fn run_from_palette(s: &mut Setup, title: &str, id: CommandId) {
    press(s, CommandId::CommandPalette);
    s.vcx.simulate_input(title);
    s.vcx.run_until_parked();
    assert_eq!(palette_rows(s)[0].id, id);
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
}

fn console(s: &mut Setup) -> Entity<ConsoleView> {
    s.dock.read_with(s.vcx, |d, _| d.console().clone())
}

fn console_rows(s: &mut Setup) -> Vec<String> {
    s.vcx.update(|window, cx| window.render_frame(cx));
    let view = console(s);
    view.read_with(s.vcx, |v, _| v.rows())
}

fn tab_labels(s: &mut Setup) -> Vec<String> {
    s.dock.read_with(s.vcx, |d, cx| d.tab_labels(cx))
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

const HELLO_CAREFUL: &str = "console.log('hello'); console.warn('careful');";

#[gpui_kit::test]
fn console_shows_script_output(cx: &mut TestAppContext) {
    let mut s = open(cx);
    run_post_script(&mut s, HELLO_CAREFUL);
    run_from_palette(&mut s, "Show Console", CommandId::ShowConsole);
    assert_eq!(console_rows(&mut s), ["hello", "careful"]);
    assert_eq!(
        tab_labels(&mut s),
        [
            "Body",
            "Headers",
            "Tests",
            "Timeline",
            "Console, 2",
            "History, 1"
        ]
    );
    assert_eq!(
        label(&mut s, ("console-row", 0usize)).as_deref(),
        Some("hello")
    );
    assert_eq!(
        label(&mut s, ("console-row", 1usize)).as_deref(),
        Some("careful")
    );
}

#[gpui_kit::test]
fn console_filter_narrows(cx: &mut TestAppContext) {
    let mut s = open(cx);
    run_post_script(&mut s, HELLO_CAREFUL);
    // Show Console focuses the filter, so typing filters.
    run_from_palette(&mut s, "Show Console", CommandId::ShowConsole);
    s.vcx.simulate_input("care");
    s.vcx.run_until_parked();
    assert_eq!(console_rows(&mut s), ["careful"]);
    // Case-insensitive.
    s.vcx.simulate_input("FUL");
    s.vcx.run_until_parked();
    assert_eq!(console_rows(&mut s), ["careful"]);
    s.vcx.simulate_input("zzz");
    s.vcx.run_until_parked();
    assert!(console_rows(&mut s).is_empty());
    assert!(label(&mut s, "console-no-match").is_some());
}

#[gpui_kit::test]
fn console_masks_secret(cx: &mut TestAppContext) {
    let mut s = open(cx);
    run_post_script(&mut s, "console.log(pm.environment.get('token'));");
    s.dock.update(s.vcx, |d, cx| d.select(DockTab::Console, cx));
    assert_eq!(console_rows(&mut s), [MASK]);
    assert_eq!(
        label(&mut s, ("console-row", 0usize)).as_deref(),
        Some(MASK)
    );
}

#[gpui_kit::test]
fn console_virtualised(cx: &mut TestAppContext) {
    let mut s = open(cx);
    run_post_script(
        &mut s,
        "for (let i = 0; i < 5000; i++) console.log('line ' + i);",
    );
    s.dock.update(s.vcx, |d, cx| d.select(DockTab::Console, cx));
    let rows = console_rows(&mut s);
    assert!(rows.len() >= 4999, "{}", rows.len());
    let view = console(&mut s);
    let built = view.read_with(s.vcx, |v, _| v.rows_built());
    assert!(built > 0 && built < 100, "built {built} rows");
    assert!(label(&mut s, ("console-row", 0usize)).is_some());
    assert!(label(&mut s, ("console-row", 4000usize)).is_none());
}

#[gpui_kit::test]
fn console_empty_and_kept_per_tab(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let first = run_post_script(&mut s, HELLO_CAREFUL);
    let second = open_tab(&mut s, "auth/me.toml");
    edit(&mut s, second, |r| {
        r.url = "{{baseUrl}}/echo".to_string();
        r.scripts = Default::default();
    });
    s.model.update(s.vcx, |m, cx| m.send(second, cx));
    let start = Instant::now();
    while !s.model.read_with(s.vcx, |m, _| {
        matches!(m.ws.tab(second).unwrap().run, RunState::Done(_))
    }) {
        s.vcx.run_until_parked();
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
    s.vcx.run_until_parked();
    s.dock.update(s.vcx, |d, cx| d.select(DockTab::Console, cx));
    assert!(console_rows(&mut s).is_empty());
    assert_eq!(
        label(&mut s, "console-empty").as_deref(),
        Some("No console output. Lines from console.log in your scripts show here")
    );
    assert_eq!(tab_labels(&mut s)[4], "Console");

    s.model.update(s.vcx, |m, cx| {
        m.ws.activate_tab(first);
        cx.notify();
    });
    s.vcx.run_until_parked();
    assert_eq!(console_rows(&mut s), ["hello", "careful"]);
}

#[gpui_kit::test]
fn palette_dispatches_show_console(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let enabled = |rows: &[PaletteRow], id: CommandId| {
        rows.iter().find(|r| r.id == id).expect("listed").enabled
    };
    press(&mut s, CommandId::CommandPalette);
    let listed = palette_rows(&mut s);
    let row = listed
        .iter()
        .find(|r| r.id == CommandId::ShowConsole)
        .unwrap();
    assert_eq!(row.title, "Show Console");
    assert!(!enabled(&listed, CommandId::ShowConsole));
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();

    open_tab(&mut s, "users/list.toml");
    press(&mut s, CommandId::CommandPalette);
    assert!(enabled(&palette_rows(&mut s), CommandId::ShowConsole));
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();

    let info = COMMANDS
        .iter()
        .find(|c| c.id == CommandId::ShowConsole)
        .unwrap();
    assert_eq!(default_key(info), None);
    let none = Situation::default();
    let tab = Situation {
        has_collection: true,
        has_tab: true,
        ..none.clone()
    };
    assert!(!applies(CommandId::ShowConsole, &none));
    assert!(applies(CommandId::ShowConsole, &tab));

    // Dispatch selects the Console tab.
    run_post_script(&mut s, HELLO_CAREFUL);
    run_from_palette(&mut s, "Show Console", CommandId::ShowConsole);
    assert_eq!(
        s.dock.read_with(s.vcx, |d, cx| d.active(cx)),
        DockTab::Console
    );
}

/// R25: the filter runs on the UI thread at each keystroke, so over R8's
/// 1 MiB of console text it must stay under 2 ms (release). A debug build
/// gets a looser bound; the number is printed either way.
#[test]
fn console_filter_under_2ms_at_1mib() {
    // 5 000 entries of ~210 bytes: just over 1 MiB, R8's cap.
    let lowered: Vec<String> = (0..5_000)
        .map(|i| format!("{i:05} {}", "abcdefghij".repeat(21)).to_lowercase())
        .collect();
    let total: usize = lowered.iter().map(String::len).sum();
    assert!(total >= 1024 * 1024, "{total}");
    let mut best = Duration::MAX;
    for _ in 0..20 {
        let start = Instant::now();
        let hits = filter_rows(&lowered, "XyZ");
        best = best.min(start.elapsed());
        assert!(hits.is_empty());
    }
    assert_eq!(filter_rows(&lowered, "04999").len(), 1);
    assert_eq!(filter_rows(&lowered, "").len(), 5_000);
    let bound = if cfg!(debug_assertions) {
        Duration::from_millis(50)
    } else {
        Duration::from_millis(2)
    };
    println!("console filter over {total} bytes: {best:?}");
    assert!(best < bound, "{best:?}");
}

fn filter_state(s: &mut Setup) -> (bool, bool, String) {
    let view = console(s);
    let dock = s.dock.clone();
    s.vcx.update(|window, cx| {
        let v = view.read(cx);
        (
            v.filter_focused(window, cx),
            dock.focus_handle(cx).contains_focused(window, cx),
            v.filter_text(cx),
        )
    })
}

#[gpui_kit::test]
fn console_escape_leaves_filter(cx: &mut TestAppContext) {
    let mut s = open(cx);
    run_post_script(&mut s, HELLO_CAREFUL);
    run_from_palette(&mut s, "Show Console", CommandId::ShowConsole);
    s.vcx.simulate_input("care");
    s.vcx.run_until_parked();
    assert_eq!(filter_state(&mut s), (true, true, "care".to_string()));
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    // Focus moves to the dock; the filter keeps its text and matches.
    assert_eq!(filter_state(&mut s), (false, true, "care".to_string()));
    assert_eq!(console_rows(&mut s), ["careful"]);
    assert_eq!(
        s.dock.read_with(s.vcx, |d, cx| d.active(cx)),
        DockTab::Console
    );
}

#[gpui_kit::test]
fn show_console_before_any_send_shows_empty_console(cx: &mut TestAppContext) {
    let mut s = open(cx);
    open_tab(&mut s, "users/list.toml");
    run_from_palette(&mut s, "Show Console", CommandId::ShowConsole);
    assert_eq!(
        label(&mut s, "console-empty").as_deref(),
        Some("No console output. Lines from console.log in your scripts show here")
    );
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        let outer = window.find("console-empty").bounds();
        let title = window.within("console-empty").find("empty-title").bounds();
        assert!((outer.center().x - title.center().x).abs() < px(2.));
    });
    s.vcx.simulate_input("x");
    s.vcx.run_until_parked();
    assert_eq!(filter_state(&mut s), (true, true, "x".to_string()));
}
