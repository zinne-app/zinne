//! Opening and driving runner tabs from the sidebar, the palette and keys.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::base::Root;
use gpui_kit::{AppContext as _, Entity, Focusable as _, TestAppContext, VisualTestContext};
use tempfile::TempDir;
use zinne_app::actions::{Cancel, RunFolder, default_key, keymap};
use zinne_app::model::{RunnerGlobal, WorkspaceModel};
use zinne_app::palette::{PaletteRow, Situation, applies};
use zinne_app::shell::Shell;
use zinne_app::sidebar::RowKey;
use zinne_app::theme::load_themes;
use zinne_core::collection::RelPath;
use zinne_runner::RunEndReason;
use zinne_testserver::TestServer;
use zinne_workspace::commands::{COMMANDS, CommandId};
use zinne_workspace::runner::RunnerState;
use zinne_workspace::runs::Runner;
use zinne_workspace::settings::{ProxyPref, Settings};
use zinne_workspace::workspace::{CollectionId, RunState, TabId, Workspace};

fn p(s: &str) -> RelPath {
    RelPath::from(s)
}

struct Setup<'a> {
    _dir: TempDir,
    c: CollectionId,
    model: Entity<WorkspaceModel>,
    shell: Entity<Shell>,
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
    let file = p(rel).to_path(root);
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains(from), "{rel} has no `{from}`");
    fs::write(&file, text.replace(from, to)).unwrap();
}

fn init(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        load_themes(cx);
        cx.bind_keys(keymap());
    });
}

/// The shell over a copy of `sample-api` with `local` active, its
/// `baseUrl`s pointing at a test server on an installed HTTP runtime.
fn open(cx: &mut TestAppContext) -> Setup<'_> {
    init(cx);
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
    // A folder with one request that takes two seconds.
    fs::create_dir_all(dir.path().join("slow")).unwrap();
    fs::write(
        dir.path().join("slow/wait.toml"),
        "name = \"Wait\"\nurl = \"{{baseUrl}}/slow/2000\"\n",
    )
    .unwrap();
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
    vcx.run_until_parked();
    Setup {
        _dir: dir,
        c,
        model,
        shell,
        vcx,
        _server: (server, runner),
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

fn select(s: &mut Setup, path: &str) {
    let (c, path) = (s.c, p(path));
    let sidebar = s.vcx.update(|_, cx| s.shell.read(cx).sidebar().clone());
    s.vcx.update(|_, cx| {
        sidebar.update(cx, |sb, cx| {
            sb.select(
                RowKey::Node {
                    collection: c,
                    path,
                },
                cx,
            )
        })
    });
    s.vcx.run_until_parked();
}

fn active(s: &mut Setup) -> TabId {
    s.model
        .read_with(s.vcx, |m, _| m.ws.active_tab().expect("an active tab"))
}

fn runner_folder(s: &mut Setup, t: TabId) -> Option<RelPath> {
    s.model
        .read_with(s.vcx, |m, _| m.ws.runner(t).map(|r| r.folder.clone()))
}

fn title(s: &mut Setup, t: TabId) -> String {
    s.model
        .read_with(s.vcx, |m, _| m.ws.tab(t).unwrap().title())
}

/// Poll until the runner tab is Done (5 s cap); returns its steps and reason.
fn wait_done(s: &mut Setup, t: TabId) -> (usize, RunEndReason) {
    let start = Instant::now();
    loop {
        s.vcx.run_until_parked();
        let done = s
            .model
            .read_with(s.vcx, |m, _| match &m.ws.runner(t).unwrap().state {
                RunnerState::Done { steps, end, .. } => {
                    Some((steps.steps().len(), end.reason.clone()))
                }
                _ => None,
            });
        if let Some(done) = done {
            return done;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "runner still not done"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[gpui_kit::test]
fn sidebar_run_opens_runner_tab(cx: &mut TestAppContext) {
    let mut s = open(cx);
    select(&mut s, "users");
    let shell = s.shell.clone();
    s.vcx.update(|window, cx| {
        let sidebar = shell.read(cx).sidebar().focus_handle(cx);
        sidebar.dispatch_action(&RunFolder, window, cx);
    });
    s.vcx.run_until_parked();
    let t = active(&mut s);
    assert_eq!(runner_folder(&mut s, t), Some(p("users")));
    assert_eq!(title(&mut s, t), "Run: users");
}

#[gpui_kit::test]
fn run_folder_from_request_tab(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let c = s.c;
    s.model.update(s.vcx, |m, cx| {
        m.ws.open_request(c, &p("users/list.toml")).unwrap();
        cx.notify();
    });
    s.vcx.run_until_parked();
    run_from_palette(&mut s, "Run Folder", CommandId::RunFolder);
    let t = active(&mut s);
    assert_eq!(runner_folder(&mut s, t), Some(p("users")));
}

#[gpui_kit::test]
fn send_in_runner_tab_runs(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let c = s.c;
    let t = s
        .model
        .update(s.vcx, |m, cx| m.open_runner(c, p("users"), cx));
    s.vcx.run_until_parked();
    press(&mut s, CommandId::Send);
    let (steps, reason) = wait_done(&mut s, t);
    assert_eq!(steps, 2);
    assert_eq!(reason, RunEndReason::Finished);
    // The runner tab was never sent as a request.
    let idle = s.model.read_with(s.vcx, |m, _| {
        matches!(m.ws.tab(t).unwrap().run, RunState::Idle)
    });
    assert!(idle);
}

#[gpui_kit::test]
fn escape_cancels_runner(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let c = s.c;
    let t = s
        .model
        .update(s.vcx, |m, cx| m.open_runner(c, p("slow"), cx));
    s.vcx.run_until_parked();
    press(&mut s, CommandId::Send);
    // Wait until the run is in flight.
    let start = Instant::now();
    while !s.model.read_with(s.vcx, |m, _| {
        matches!(m.ws.runner(t).unwrap().state, RunnerState::Running { .. })
    }) {
        assert!(start.elapsed() < Duration::from_secs(5));
        s.vcx.run_until_parked();
    }
    s.vcx
        .update(|window, cx| window.dispatch_action(Box::new(Cancel), cx));
    let (_, reason) = wait_done(&mut s, t);
    assert_eq!(reason, RunEndReason::Cancelled);
}

#[gpui_kit::test]
fn run_collection_disabled_without_collection(_cx: &mut TestAppContext) {
    assert!(!applies(CommandId::RunCollection, &Situation::default()));
    let with = Situation {
        has_collection: true,
        ..Situation::default()
    };
    assert!(applies(CommandId::RunCollection, &with));
    assert!(!applies(CommandId::RunFolder, &with));
    let tab = Situation {
        request_tab: true,
        ..with
    };
    assert!(applies(CommandId::RunFolder, &tab));
}

fn open_list_tab(s: &mut Setup) {
    let c = s.c;
    s.model.update(s.vcx, |m, cx| {
        m.ws.open_request(c, &p("users/list.toml")).unwrap();
        cx.notify();
    });
    s.vcx.run_until_parked();
}

#[gpui_kit::test]
fn hidden_sidebar_selection_is_ignored_by_run_folder(cx: &mut TestAppContext) {
    let mut s = open(cx);
    select(&mut s, "slow");
    open_list_tab(&mut s);
    s.model.update(s.vcx, |m, cx| {
        m.ws.settings_mut().sidebar_visible = false;
        cx.notify();
    });
    run_from_palette(&mut s, "Run Folder", CommandId::RunFolder);
    let t = active(&mut s);
    assert_eq!(runner_folder(&mut s, t), Some(p("users")));
}

#[gpui_kit::test]
fn collection_root_selection_runs_the_active_tabs_folder(cx: &mut TestAppContext) {
    let mut s = open(cx);
    open_list_tab(&mut s);
    select(&mut s, "");
    run_from_palette(&mut s, "Run Folder", CommandId::RunFolder);
    let t = active(&mut s);
    assert_eq!(runner_folder(&mut s, t), Some(p("users")));
}
