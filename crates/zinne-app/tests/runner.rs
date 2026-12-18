//! Opening and driving runner tabs from the sidebar, the palette and keys.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::base::Root;
use gpui_kit::test::{ElementSnapshot, TestWindowExt as _};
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
    open_with(cx, |_| {})
}

/// As [`open`], with `prepare` changing the fixture copy before it opens.
fn open_with(cx: &mut TestAppContext, prepare: impl FnOnce(&Path)) -> Setup<'_> {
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
    prepare(dir.path());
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

#[gpui_kit::test]
fn request_only_commands_off_on_runner_tab(_cx: &mut TestAppContext) {
    let request_only = [
        CommandId::Save,
        CommandId::SaveAs,
        CommandId::CopyAsCurl,
        CommandId::FocusUrl,
        CommandId::ShowRequestHistory,
        CommandId::ClearRequestHistory,
    ];
    let base = Situation {
        has_collection: true,
        has_tab: true,
        ..Situation::default()
    };
    let saved = Situation {
        request_tab: true,
        ..base.clone()
    };
    // A draft: a tab, but not a saved request's.
    let draft = base.clone();
    let runner = Situation {
        runner_tab: true,
        ..base.clone()
    };
    for id in request_only {
        assert!(applies(id, &saved), "{id:?} on a saved request tab");
        assert!(applies(id, &draft), "{id:?} on a draft");
        assert!(!applies(id, &runner), "{id:?} on a runner tab");
    }
    // Send runs the runner tab's folder; Close Tab still closes it.
    assert!(applies(CommandId::Send, &runner));
    assert!(applies(CommandId::CloseTab, &runner));
    // A History panel row still clears its own request.
    let row = Situation {
        history_row: true,
        ..runner
    };
    assert!(applies(CommandId::ClearRequestHistory, &row));
}

#[gpui_kit::test]
fn palette_situation_marks_runner_tab(cx: &mut TestAppContext) {
    let mut s = open(cx);
    open_runner(&mut s, "users");
    press(&mut s, CommandId::CommandPalette);
    let rows = palette_rows(&mut s);
    let save = rows.iter().find(|r| r.id == CommandId::Save).unwrap();
    assert!(!save.enabled, "Save is listed disabled on a runner tab");
    let send = rows.iter().find(|r| r.id == CommandId::Send).unwrap();
    assert!(send.enabled);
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

// ---- The runner tab's view ----

fn label(s: &mut Setup, id: impl Into<gpui_kit::ElementId>) -> Option<String> {
    let id = id.into();
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window
            .try_find(id)
            .and_then(|e| e.label().map(str::to_string))
    })
}

fn find(s: &mut Setup, id: impl Into<gpui_kit::ElementId>) -> Option<ElementSnapshot> {
    let id = id.into();
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(id)
    })
}

fn click(s: &mut Setup, id: impl Into<gpui_kit::ElementId>) {
    let id = id.into();
    s.vcx.update(|window, cx| window.click(id, cx));
    s.vcx.run_until_parked();
}

/// The labels of the result rows, in order.
fn row_labels(s: &mut Setup) -> Vec<String> {
    (0..)
        .map_while(|ix: usize| label(s, ("runner-row", ix)))
        .collect()
}

fn open_runner(s: &mut Setup, folder: &str) -> TabId {
    let (c, folder) = (s.c, p(folder));
    let t = s.model.update(s.vcx, |m, cx| m.open_runner(c, folder, cx));
    s.vcx.run_until_parked();
    t
}

/// The steps the runner tab holds so far.
fn step_count(s: &mut Setup, t: TabId) -> usize {
    s.model
        .read_with(s.vcx, |m, _| match &m.ws.runner(t).unwrap().state {
            RunnerState::Idle => 0,
            RunnerState::Running { steps, .. } | RunnerState::Done { steps, .. } => {
                steps.steps().len()
            }
        })
}

/// Poll until `cond` holds (5 s cap).
fn wait_until(s: &mut Setup, what: &str, mut cond: impl FnMut(&mut Setup) -> bool) {
    let start = Instant::now();
    loop {
        s.vcx.run_until_parked();
        if cond(s) {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn is_running(s: &mut Setup, t: TabId) -> bool {
    s.model.read_with(s.vcx, |m, _| {
        matches!(m.ws.runner(t).unwrap().state, RunnerState::Running { .. })
    })
}

/// Whether Run and Cancel are enabled, as the runner view renders them.
fn buttons(s: &mut Setup) -> (bool, bool) {
    let view = s.vcx.update(|_, cx| s.shell.read(cx).runner_view().clone());
    view.read_with(s.vcx, |v, cx| v.buttons_enabled(cx))
        .expect("a runner tab is active")
}

fn focus_runner(s: &mut Setup) {
    let view = s.vcx.update(|_, cx| s.shell.read(cx).runner_view().clone());
    s.vcx
        .update(|window, cx| view.focus_handle(cx).focus(window, cx));
    s.vcx.run_until_parked();
}

#[gpui_kit::test]
fn runner_header_and_empty_state(cx: &mut TestAppContext) {
    let mut s = open_with(cx, |root| fs::create_dir_all(root.join("empty")).unwrap());
    open_runner(&mut s, "empty");
    assert_eq!(
        label(&mut s, "runner-header").as_deref(),
        Some("empty · 0 requests · env: local")
    );
    assert_eq!(
        label(&mut s, "runner-empty").as_deref(),
        Some("No requests in this folder")
    );
    assert_eq!(buttons(&mut s), (false, false), "Run and Cancel disabled");
}

#[gpui_kit::test]
fn runner_header_without_environment(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let c = s.c;
    s.model.update(s.vcx, |m, cx| {
        m.ws.set_active_env(c, None);
        cx.notify();
    });
    open_runner(&mut s, "users");
    assert_eq!(
        label(&mut s, "runner-header").as_deref(),
        Some("users · 2 requests · env: No environment")
    );
}

#[gpui_kit::test]
fn runner_shows_rows_and_summary(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_runner(&mut s, "users");
    assert_eq!(buttons(&mut s), (true, false), "Run enabled, Cancel not");
    click(&mut s, "runner-run");
    wait_done(&mut s, t);
    let rows = row_labels(&mut s);
    assert_eq!(rows.len(), 2, "{rows:?}");
    // In sidebar order.
    assert!(rows[0].contains("Get user"), "{rows:?}");
    assert!(rows[1].contains("List users"), "{rows:?}");
    let summary = label(&mut s, "runner-summary").unwrap();
    assert!(
        summary.starts_with("0 failed · 2 passed · 0 tests · "),
        "{summary}"
    );
    assert!(summary.ends_with(" ms"), "{summary}");
}

#[gpui_kit::test]
fn runner_buttons_follow_the_run(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_runner(&mut s, "slow");
    click(&mut s, "runner-run");
    wait_until(&mut s, "run never started", |s| is_running(s, t));
    assert_eq!(buttons(&mut s), (false, true), "Cancel enabled, Run not");
    // A click on the disabled Run starts nothing new.
    let run_id = |s: &mut Setup| {
        s.model
            .read_with(s.vcx, |m, _| match &m.ws.runner(t).unwrap().state {
                RunnerState::Running { run_id, .. } => Some(*run_id),
                _ => None,
            })
    };
    let before = run_id(&mut s);
    click(&mut s, "runner-run");
    assert_eq!(run_id(&mut s), before);
    assert_eq!(
        label(&mut s, "runner-summary").as_deref(),
        Some("Running 1 of 1…")
    );
    click(&mut s, "runner-cancel");
    let (steps, reason) = wait_done(&mut s, t);
    assert_eq!(reason, RunEndReason::Cancelled);
    let summary = label(&mut s, "runner-summary").unwrap();
    assert!(
        summary.ends_with(&format!("\nCancelled after {steps} requests")),
        "{summary}"
    );
}

#[gpui_kit::test]
fn failed_row_expands_message(cx: &mut TestAppContext) {
    let mut s = open_with(cx, |root| {
        fs::create_dir_all(root.join("checks")).unwrap();
        fs::write(
            root.join("checks/fail.toml"),
            "name = \"Fail\"\nurl = \"{{baseUrl}}/status/500\"\n\n\
             [[assert]]\nexpr = \"res.status\"\nop = \"eq\"\nvalue = 200\n",
        )
        .unwrap();
    });
    let t = open_runner(&mut s, "checks");
    click(&mut s, "runner-run");
    wait_done(&mut s, t);
    let message = s.model.read_with(s.vcx, |m, _| {
        let RunnerState::Done { steps, .. } = &m.ws.runner(t).unwrap().state else {
            unreachable!()
        };
        steps.steps()[0].result.asserts[0].message.clone()
    });
    assert!(!message.is_empty());
    let row = label(&mut s, ("runner-row", 0usize)).unwrap();
    assert!(row.starts_with("Failed"), "{row}");
    assert!(row.contains("500"), "{row}");
    assert!(row.contains("0/1 tests"), "{row}");
    let detail = label(&mut s, "runner-detail-0-0").unwrap();
    assert!(detail.contains(&message), "{detail}");
    // The row's chevron folds it away and back.
    click(&mut s, ("runner-row-toggle", 0usize));
    assert!(label(&mut s, "runner-detail-0-0").is_none());
    click(&mut s, ("runner-row-toggle", 0usize));
    assert!(label(&mut s, "runner-detail-0-0").is_some());
    let summary = label(&mut s, "runner-summary").unwrap();
    assert!(
        summary.starts_with("1 failed · 0 passed · 1 tests"),
        "{summary}"
    );
}

#[gpui_kit::test]
fn detail_follows_newest_then_pins(cx: &mut TestAppContext) {
    let mut s = open_with(cx, |root| {
        fs::create_dir_all(root.join("three")).unwrap();
        for (file, name, path) in [
            ("a.toml", "A", "/status/201"),
            ("b.toml", "B", "/status/202"),
            ("c.toml", "C", "/slow/1500"),
        ] {
            fs::write(
                root.join("three").join(file),
                format!("name = \"{name}\"\nurl = \"{{{{baseUrl}}}}{path}\"\n"),
            )
            .unwrap();
        }
    });
    let t = open_runner(&mut s, "three");
    assert!(label(&mut s, "response-empty").is_some());
    click(&mut s, "runner-run");
    wait_until(&mut s, "two steps never landed", |s| step_count(s, t) >= 2);
    assert_eq!(step_count(&mut s, t), 2, "the slow step finished too soon");
    let status = label(&mut s, "response-status").unwrap();
    assert!(status.starts_with("202"), "follows the newest: {status}");
    click(&mut s, ("runner-row", 0usize));
    let status = label(&mut s, "response-status").unwrap();
    assert!(status.starts_with("201"), "{status}");
    wait_done(&mut s, t);
    assert_eq!(step_count(&mut s, t), 3);
    let status = label(&mut s, "response-status").unwrap();
    assert!(status.starts_with("201"), "stays pinned: {status}");
    // A new run follows the newest again.
    click(&mut s, "runner-run");
    wait_done(&mut s, t);
    let status = label(&mut s, "response-status").unwrap();
    assert!(status.starts_with("200"), "{status}");
}

#[gpui_kit::test]
fn problems_line_lists_skipped(cx: &mut TestAppContext) {
    let mut s = open_with(cx, |root| fs::remove_dir_all(root.join("slow")).unwrap());
    let t = open_runner(&mut s, "");
    assert_eq!(
        label(&mut s, "runner-problems").as_deref(),
        Some("Skipped 1 files with errors")
    );
    assert!(label(&mut s, ("runner-problem", 0usize)).is_none());
    click(&mut s, "runner-problems");
    let problem = label(&mut s, ("runner-problem", 0usize)).unwrap();
    assert!(problem.starts_with("broken/bad.toml"), "{problem}");
    click(&mut s, "runner-run");
    wait_done(&mut s, t);
    assert_eq!(
        label(&mut s, "runner-problems").as_deref(),
        Some("Skipped 1 files with errors")
    );
}

#[gpui_kit::test]
fn no_problems_line_without_problems(cx: &mut TestAppContext) {
    let mut s = open(cx);
    open_runner(&mut s, "users");
    assert!(label(&mut s, "runner-problems").is_none());
}

#[gpui_kit::test]
fn keep_toggle_persists_in_tab(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_runner(&mut s, "users");
    assert_eq!(find(&mut s, "runner-keep").unwrap().checked(), Some(true));
    assert_eq!(
        find(&mut s, "runner-stop-on-failure").unwrap().checked(),
        Some(false)
    );
    click(&mut s, "runner-keep");
    click(&mut s, "runner-stop-on-failure");
    assert_eq!(find(&mut s, "runner-keep").unwrap().checked(), Some(false));
    open_list_tab(&mut s);
    assert!(find(&mut s, "runner-keep").is_none());
    s.model.update(s.vcx, |m, cx| {
        m.ws.activate_tab(t);
        cx.notify();
    });
    s.vcx.run_until_parked();
    assert_eq!(find(&mut s, "runner-keep").unwrap().checked(), Some(false));
    assert_eq!(
        find(&mut s, "runner-stop-on-failure").unwrap().checked(),
        Some(true)
    );
    let options = s
        .model
        .read_with(s.vcx, |m, _| m.ws.runner(t).unwrap().options);
    assert!(!options.keep_values && options.stop_on_failure);
}

#[gpui_kit::test]
fn tab_bar_shows_runner_title(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_runner(&mut s, "users");
    assert_eq!(label(&mut s, ("tab", t.0)).as_deref(), Some("Run: users"));
    let (badge, glyph) = s.vcx.update(|window, cx| {
        window.render_frame(cx);
        let tab = window.within(("tab", t.0));
        (
            tab.try_find("method-badge").is_some(),
            tab.try_find("runner-glyph")
                .and_then(|e| e.label().map(str::to_string)),
        )
    });
    assert!(!badge, "a runner tab has no method badge");
    assert_eq!(glyph.as_deref(), Some("▶"));
}

#[gpui_kit::test]
fn row_shows_subfolder_and_unresolved(cx: &mut TestAppContext) {
    let mut s = open_with(cx, |root| {
        fs::remove_dir_all(root.join("slow")).unwrap();
        fs::write(
            root.join("nope.toml"),
            "name = \"Nope\"\nurl = \"{{baseUrl}}/status/200?x={{nope}}\"\n",
        )
        .unwrap();
    });
    let t = open_runner(&mut s, "");
    click(&mut s, "runner-run");
    wait_done(&mut s, t);
    let rows = row_labels(&mut s);
    let list = rows.iter().find(|r| r.contains("List users")).unwrap();
    assert!(list.contains("users/"), "{list}");
    let nope = rows.iter().find(|r| r.contains("Nope")).unwrap();
    assert!(nope.contains("Unresolved: nope"), "{nope}");
    assert!(!nope.contains('/'), "a request in the run folder: {nope}");
}

#[gpui_kit::test]
fn runner_keys_work_when_focused(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_runner(&mut s, "slow");
    focus_runner(&mut s);
    let run = if cfg!(target_os = "macos") {
        "cmd-enter"
    } else {
        "ctrl-enter"
    };
    s.vcx.simulate_keystrokes(run);
    wait_until(&mut s, "run never started", |s| is_running(s, t));
    s.vcx.simulate_keystrokes("escape");
    let (_, reason) = wait_done(&mut s, t);
    assert_eq!(reason, RunEndReason::Cancelled);
}

// ---- Data file, iterations and delay ----

/// Write `name` with `text` into the setup's folder; returns its path.
fn data_file(s: &Setup, name: &str, text: &str) -> PathBuf {
    let path = s._dir.path().join(name);
    fs::write(&path, text).unwrap();
    path
}

fn set_data(s: &mut Setup, t: TabId, path: Option<PathBuf>) {
    s.model.update(s.vcx, |m, cx| m.set_run_data(t, path, cx));
    s.vcx.run_until_parked();
}

fn options(s: &mut Setup, t: TabId) -> zinne_workspace::runner::RunOptions {
    s.model
        .read_with(s.vcx, |m, _| m.ws.runner(t).unwrap().options)
}

/// Click into the field `id`, select all and type `text` (empty: delete).
fn type_into(s: &mut Setup, id: &'static str, text: &str) {
    click(s, id);
    s.vcx.simulate_keystrokes("secondary-a");
    if text.is_empty() {
        s.vcx.simulate_keystrokes("backspace");
    } else {
        s.vcx.simulate_input(text);
    }
    s.vcx.run_until_parked();
}

#[gpui_kit::test]
fn data_info_shows_format_and_rows(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_runner(&mut s, "users");
    assert!(label(&mut s, "runner-data-info").is_none());
    assert_eq!(
        find(&mut s, "runner-iterations").unwrap().value(),
        Some("1")
    );
    let path = data_file(&s, "users.csv", "id,name\n1,Ann\n2,Bob\n3,Cy\n");
    set_data(&mut s, t, Some(path));
    let info = label(&mut s, "runner-data-info").unwrap();
    assert!(info.contains("users.csv"), "{info}");
    assert!(info.contains("CSV · 3 rows"), "{info}");
    assert_eq!(
        find(&mut s, "runner-iterations").unwrap().value(),
        Some("3")
    );
    assert!(label(&mut s, "runner-data-error").is_none());
    assert_eq!(buttons(&mut s), (true, false));
}

#[gpui_kit::test]
fn json_info(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_runner(&mut s, "users");
    let path = data_file(&s, "users.json", r#"[{"id": 1}, {"id": 2}]"#);
    set_data(&mut s, t, Some(path));
    let info = label(&mut s, "runner-data-info").unwrap();
    assert!(info.contains("JSON · 2 rows"), "{info}");
    assert_eq!(options(&mut s, t).iterations, 2);
}

#[gpui_kit::test]
fn invalid_file_disables_run(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_runner(&mut s, "users");
    let path = data_file(&s, "bad.csv", "id,name\n1,Ann,extra\n");
    set_data(&mut s, t, Some(path));
    assert_eq!(
        label(&mut s, "runner-data-error").as_deref(),
        Some("Can't use this file: row 1 has 3 values but the header has 2")
    );
    assert!(!buttons(&mut s).0, "Run disabled");
    // The file name still shows, so it can be cleared.
    let info = label(&mut s, "runner-data-info").unwrap();
    assert!(info.contains("bad.csv"), "{info}");
    assert!(label(&mut s, "runner-data-preview-toggle").is_none());
}

#[gpui_kit::test]
fn empty_file_message(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_runner(&mut s, "users");
    let path = data_file(&s, "empty.csv", "id,name\n");
    set_data(&mut s, t, Some(path));
    assert_eq!(
        label(&mut s, "runner-data-error").as_deref(),
        Some("No rows in this file")
    );
    assert!(!buttons(&mut s).0, "Run disabled");
}

#[gpui_kit::test]
fn clear_restores_run(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_runner(&mut s, "users");
    let path = data_file(&s, "bad.csv", "id,name\n1,Ann,extra\n");
    set_data(&mut s, t, Some(path));
    assert!(!buttons(&mut s).0);
    click(&mut s, "runner-data-clear");
    assert!(label(&mut s, "runner-data-error").is_none());
    assert!(label(&mut s, "runner-data-info").is_none());
    assert!(
        s.model
            .read_with(s.vcx, |m, _| m.ws.runner(t).unwrap().data.is_none())
    );
    assert_eq!(buttons(&mut s), (true, false), "Run enabled");
}

#[gpui_kit::test]
fn error_after_change_at_run_shows(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_runner(&mut s, "users");
    let path = data_file(&s, "users.csv", "id\n1\n");
    set_data(&mut s, t, Some(path.clone()));
    fs::write(&path, "id\n").unwrap();
    click(&mut s, "runner-run");
    assert!(!is_running(&mut s, t));
    assert_eq!(
        label(&mut s, "runner-data-error").as_deref(),
        Some("No rows in this file")
    );
    assert!(!buttons(&mut s).0, "Run disabled");
}

#[gpui_kit::test]
fn preview_first_ten_rows(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_runner(&mut s, "users");
    let text: String = std::iter::once("id,name\n".to_string())
        .chain((1..=15).map(|i| format!("{i},user {i}\n")))
        .collect();
    let path = data_file(&s, "many.csv", &text);
    set_data(&mut s, t, Some(path));
    assert!(
        label(&mut s, "runner-data-preview").is_none(),
        "closed at first"
    );
    assert_eq!(
        find(&mut s, "runner-data-preview-toggle")
            .unwrap()
            .expanded(),
        Some(false)
    );
    click(&mut s, "runner-data-preview-toggle");
    assert!(find(&mut s, "runner-data-preview").is_some());
    assert_eq!(
        label(&mut s, "runner-data-preview-header").as_deref(),
        Some("id · name")
    );
    let rows: Vec<String> = (0..)
        .map_while(|ix: usize| label(&mut s, ("runner-data-preview-row", ix)))
        .collect();
    assert_eq!(rows.len(), 10, "{rows:?}");
    assert_eq!(rows[0], "1 · user 1");
    assert_eq!(rows[9], "10 · user 10");
    click(&mut s, "runner-data-preview-toggle");
    assert!(find(&mut s, "runner-data-preview").is_none());
}

#[gpui_kit::test]
fn preview_masks_secret_columns(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_runner(&mut s, "users");
    let path = data_file(
        &s,
        "creds.csv",
        "name,password\nada,hunter22\nbob,swordfish\n",
    );
    set_data(&mut s, t, Some(path));
    click(&mut s, "runner-data-preview-toggle");
    let masked = zinne_workspace::sent_mask::MASK;
    assert_eq!(
        label(&mut s, ("runner-data-preview-row", 0usize)),
        Some(format!("ada · {masked}"))
    );
    assert_eq!(
        label(&mut s, ("runner-data-preview-row", 1usize)),
        Some(format!("bob · {masked}"))
    );
    assert_eq!(
        label(&mut s, "runner-data-preview-header").as_deref(),
        Some("name · password")
    );
    let all = format!("{:?}", find(&mut s, "runner-data-preview"));
    assert!(!all.contains("hunter22"), "{all}");
}

#[gpui_kit::test]
fn preview_scrolls_sideways(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, ScrollDelta, ScrollWheelEvent, TouchPhase, point, px};
    let mut s = open(cx);
    let t = open_runner(&mut s, "users");
    let columns: Vec<String> = (1..=12).map(|i| format!("column_{i}")).collect();
    let line = columns.join(",");
    let path = data_file(&s, "wide.csv", &format!("{line}\n{line}\n"));
    set_data(&mut s, t, Some(path));
    click(&mut s, "runner-data-preview-toggle");
    let table = find(&mut s, "runner-data-preview").unwrap().bounds();
    let before = find(&mut s, "runner-data-preview-header").unwrap().bounds();
    assert!(
        before.size.width > table.size.width,
        "the header row is as wide as its columns: {before:?} in {table:?}"
    );
    s.vcx.simulate_event(ScrollWheelEvent {
        position: table.center(),
        delta: ScrollDelta::Pixels(point(px(-200.), px(0.))),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
    });
    let after = find(&mut s, "runner-data-preview-header").unwrap().bounds();
    assert!(
        after.origin.x < before.origin.x,
        "scrolled left: {before:?} -> {after:?}"
    );
}

#[gpui_kit::test]
fn iterations_clamp(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_runner(&mut s, "users");
    type_into(&mut s, "runner-iterations", "4");
    assert_eq!(options(&mut s, t).iterations, 4);
    for text in ["0", "", "abc"] {
        type_into(&mut s, "runner-iterations", text);
        assert_eq!(options(&mut s, t).iterations, 1, "after {text:?}");
    }
    assert_eq!(buttons(&mut s), (true, false), "Run enabled");
    click(&mut s, "runner-run");
    let (steps, reason) = wait_done(&mut s, t);
    assert_eq!((steps, reason), (2, RunEndReason::Finished));
}

#[gpui_kit::test]
fn blur_shows_the_stored_number_in_that_field_only(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_runner(&mut s, "users");
    // Blur events only come from an active window.
    s.vcx.update(|window, _| window.activate_window());
    type_into(&mut s, "runner-delay", "25");
    type_into(&mut s, "runner-iterations", "abc");
    assert_eq!(options(&mut s, t).iterations, 1);
    // Focus moves to Delay: Iterations shows the stored 1, Delay is as typed.
    click(&mut s, "runner-delay");
    s.vcx.run_until_parked();
    assert_eq!(
        find(&mut s, "runner-iterations").unwrap().value(),
        Some("1")
    );
    assert_eq!(find(&mut s, "runner-delay").unwrap().value(), Some("25"));
    // And back: Delay stays 25 through Iterations' typing and blur.
    type_into(&mut s, "runner-iterations", "3");
    click(&mut s, "runner-delay");
    s.vcx.run_until_parked();
    assert_eq!(
        find(&mut s, "runner-iterations").unwrap().value(),
        Some("3")
    );
    assert_eq!(find(&mut s, "runner-delay").unwrap().value(), Some("25"));
    assert_eq!(options(&mut s, t).delay_ms, 25);
}

#[gpui_kit::test]
fn delay_field_stored(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_runner(&mut s, "users");
    assert_eq!(find(&mut s, "runner-delay").unwrap().value(), Some("0"));
    type_into(&mut s, "runner-delay", "250");
    assert_eq!(options(&mut s, t).delay_ms, 250);
    type_into(&mut s, "runner-delay", "x");
    assert_eq!(options(&mut s, t).delay_ms, 0);
}

#[gpui_kit::test]
fn options_fields_follow_the_tab(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let a = open_runner(&mut s, "users");
    type_into(&mut s, "runner-iterations", "5");
    type_into(&mut s, "runner-delay", "30");
    let b = open_runner(&mut s, "");
    assert_ne!(a, b);
    assert_eq!(
        find(&mut s, "runner-iterations").unwrap().value(),
        Some("1")
    );
    assert_eq!(find(&mut s, "runner-delay").unwrap().value(), Some("0"));
    s.model.update(s.vcx, |m, cx| {
        m.ws.activate_tab(a);
        cx.notify();
    });
    s.vcx.run_until_parked();
    assert_eq!(
        find(&mut s, "runner-iterations").unwrap().value(),
        Some("5")
    );
    assert_eq!(find(&mut s, "runner-delay").unwrap().value(), Some("30"));
    let (o, ob) = (options(&mut s, a), options(&mut s, b));
    assert_eq!((o.iterations, o.delay_ms), (5, 30));
    assert_eq!((ob.iterations, ob.delay_ms), (1, 0));
}

// ---- Iterations in the header, summary and result list ----

/// Set the tab's iterations and delay.
fn set_iterations(s: &mut Setup, t: TabId, iterations: usize, delay_ms: u64) {
    s.model.update(s.vcx, |m, cx| {
        let mut o = m.ws.runner(t).unwrap().options;
        o.iterations = iterations;
        o.delay_ms = delay_ms;
        m.ws.set_run_options(t, o);
        cx.notify();
    });
    s.vcx.run_until_parked();
}

/// A folder `name` with requests A then B; `post` is A's post-response script.
fn two_requests(root: &Path, name: &str, post: &str) {
    fs::create_dir_all(root.join(name)).unwrap();
    fs::write(
        root.join(name).join("a.toml"),
        format!(
            "name = \"A\"\nurl = \"{{{{baseUrl}}}}/status/201\"\n\n[script]\npost = '''{post}'''\n"
        ),
    )
    .unwrap();
    fs::write(
        root.join(name).join("b.toml"),
        "name = \"B\"\nurl = \"{{baseUrl}}/status/202\"\n",
    )
    .unwrap();
}

/// The top edge of element `id`.
fn top(s: &mut Setup, id: impl Into<gpui_kit::ElementId>) -> f32 {
    let e = find(s, id).expect("element shown");
    f32::from(e.bounds().origin.y)
}

#[gpui_kit::test]
fn header_and_summary_show_iterations(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_runner(&mut s, "users");
    set_iterations(&mut s, t, 3, 0);
    assert_eq!(
        label(&mut s, "runner-header").as_deref(),
        Some("users · 2 requests · env: local · 3 iterations")
    );
    click(&mut s, "runner-run");
    let (steps, _) = wait_done(&mut s, t);
    assert_eq!(steps, 6);
    // The header follows the live options once the run is over; the
    // summary keeps the run's own count.
    set_iterations(&mut s, t, 1, 0);
    assert_eq!(
        label(&mut s, "runner-header").as_deref(),
        Some("users · 2 requests · env: local")
    );
    let summary = label(&mut s, "runner-summary").unwrap();
    assert!(
        summary.starts_with("0 failed · 6 passed · 0 tests · "),
        "{summary}"
    );
    assert!(summary.ends_with(" ms · 3 iterations"), "{summary}");
}

#[gpui_kit::test]
fn grouped_rows_with_headers(cx: &mut TestAppContext) {
    let mut s = open_with(cx, |root| two_requests(root, "two", ""));
    let t = open_runner(&mut s, "two");
    set_iterations(&mut s, t, 2, 0);
    click(&mut s, "runner-run");
    wait_done(&mut s, t);
    assert_eq!(
        label(&mut s, ("runner-iteration", 0usize)).as_deref(),
        Some("Iteration 1")
    );
    assert_eq!(
        label(&mut s, ("runner-iteration", 1usize)).as_deref(),
        Some("Iteration 2")
    );
    assert!(find(&mut s, ("runner-iteration", 2usize)).is_none());
    let order = [
        top(&mut s, ("runner-iteration", 0usize)),
        top(&mut s, ("runner-row", 0usize)),
        top(&mut s, ("runner-row", 1usize)),
        top(&mut s, ("runner-iteration", 1usize)),
        top(&mut s, ("runner-row", 2usize)),
        top(&mut s, ("runner-row", 3usize)),
    ];
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?}");
    // Every row is one height.
    assert_eq!(order[1] - order[0], order[2] - order[1]);
    let rows = row_labels(&mut s);
    assert_eq!(rows.len(), 4, "{rows:?}");
    assert!(
        rows[0].contains(" A ") && rows[3].contains(" B "),
        "{rows:?}"
    );
    // Pin step 0; a click on a header changes nothing.
    click(&mut s, ("runner-row", 0usize));
    assert!(label(&mut s, "response-status").unwrap().starts_with("201"));
    click(&mut s, ("runner-iteration", 1usize));
    assert!(label(&mut s, "response-status").unwrap().starts_with("201"));
    assert!(find(&mut s, ("runner-row", 0usize)).is_some_and(|_| {
        s.vcx.update(|window, cx| {
            window.render_frame(cx);
            window
                .within(("runner-row", 0usize))
                .try_find("row-accent")
                .is_some()
        })
    }));
}

#[gpui_kit::test]
fn no_headers_for_one_iteration(cx: &mut TestAppContext) {
    let mut s = open_with(cx, |root| two_requests(root, "two", ""));
    let t = open_runner(&mut s, "two");
    click(&mut s, "runner-run");
    wait_done(&mut s, t);
    assert_eq!(row_labels(&mut s).len(), 2);
    assert!(find(&mut s, ("runner-iteration", 0usize)).is_none());
    assert_eq!(
        label(&mut s, "runner-header").as_deref(),
        Some("two · 2 requests · env: local")
    );
    let summary = label(&mut s, "runner-summary").unwrap();
    assert!(!summary.contains("iterations"), "{summary}");
}

#[gpui_kit::test]
fn header_notes_script_stop(cx: &mut TestAppContext) {
    let mut s = open_with(cx, |root| {
        two_requests(
            root,
            "stop",
            "if (pm.info.iteration === 0) pm.setNextRequest(null);",
        );
        two_requests(
            root,
            "unknown",
            "if (pm.info.iteration === 0) pm.setNextRequest(\"Nope\");",
        );
    });
    for (folder, note) in [
        ("stop", "Iteration 1 · stopped by pm.setNextRequest(null)"),
        (
            "unknown",
            "Iteration 1 · setNextRequest: no request named \"Nope\" in this run",
        ),
    ] {
        let t = open_runner(&mut s, folder);
        set_iterations(&mut s, t, 2, 0);
        click(&mut s, "runner-run");
        let (steps, reason) = wait_done(&mut s, t);
        assert_eq!((steps, reason), (3, RunEndReason::Finished), "{folder}");
        assert_eq!(
            label(&mut s, ("runner-iteration", 0usize)).as_deref(),
            Some(note)
        );
        assert_eq!(
            label(&mut s, ("runner-iteration", 1usize)).as_deref(),
            Some("Iteration 2")
        );
    }
}

#[gpui_kit::test]
fn detail_follows_newest_across_iterations(cx: &mut TestAppContext) {
    let mut s = open_with(cx, |root| {
        fs::create_dir_all(root.join("coded")).unwrap();
        fs::write(
            root.join("coded/a.toml"),
            "name = \"A\"\nurl = \"{{baseUrl}}/status/{{code}}\"\n",
        )
        .unwrap();
    });
    let t = open_runner(&mut s, "coded");
    let data = data_file(&s, "codes.csv", "code\n201\n203\n204\n");
    set_data(&mut s, t, Some(data));
    set_iterations(&mut s, t, 3, 1000);
    click(&mut s, "runner-run");
    wait_until(&mut s, "two steps never landed", |s| step_count(s, t) >= 2);
    assert_eq!(step_count(&mut s, t), 2, "the delay ended too soon");
    assert_eq!(
        label(&mut s, "runner-summary")
            .as_deref()
            .map(|l| l.lines().next().unwrap().to_string()),
        Some("Iteration 3 of 3 · Running 1 of 1…".to_string())
    );
    let status = label(&mut s, "response-status").unwrap();
    assert!(status.starts_with("203"), "follows the newest: {status}");
    assert_eq!(
        label(&mut s, ("runner-iteration", 1usize)).as_deref(),
        // With the data row it ran with.
        Some("Iteration 2 · code = 203")
    );
    click(&mut s, ("runner-row", 0usize));
    let status = label(&mut s, "response-status").unwrap();
    assert!(status.starts_with("201"), "{status}");
    wait_done(&mut s, t);
    assert_eq!(step_count(&mut s, t), 3);
    let status = label(&mut s, "response-status").unwrap();
    assert!(status.starts_with("201"), "stays pinned: {status}");
}

#[gpui_kit::test]
fn fresh_runner_shows_setup(cx: &mut TestAppContext) {
    let mut s = open(cx);
    open_runner(&mut s, "users");
    assert!(find(&mut s, "runner-iterations").is_some());
    assert!(find(&mut s, "runner-setup-line").is_none());
}

#[gpui_kit::test]
fn setup_folds_after_run(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_runner(&mut s, "users");
    let header = label(&mut s, "runner-header").unwrap();
    click(&mut s, "runner-run");
    wait_done(&mut s, t);
    assert!(
        find(&mut s, "runner-iterations").is_none(),
        "the form folds away"
    );
    assert_eq!(label(&mut s, "runner-setup-line"), Some(header));
    // Run and Cancel stay in the folded line.
    assert_eq!(buttons(&mut s), (true, false));
}

#[gpui_kit::test]
fn edit_run_unfolds(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_runner(&mut s, "users");
    click(&mut s, "runner-run");
    wait_done(&mut s, t);
    click(&mut s, "runner-edit");
    assert!(find(&mut s, "runner-iterations").is_some());
    // Opened by hand, it stays open through the next run.
    click(&mut s, "runner-run");
    wait_done(&mut s, t);
    assert!(find(&mut s, "runner-iterations").is_some());
    click(&mut s, "runner-edit");
    assert!(find(&mut s, "runner-iterations").is_none());
}

fn failing_checks(root: &Path) {
    fs::create_dir_all(root.join("checks")).unwrap();
    fs::write(
        root.join("checks/fail.toml"),
        "name = \"Fail\"\nurl = \"{{baseUrl}}/status/500\"\n\n\
         [[assert]]\nexpr = \"res.status\"\nop = \"eq\"\nvalue = 200\n",
    )
    .unwrap();
    fs::copy(root.join("users/list.toml"), root.join("checks/list.toml")).unwrap();
}

#[gpui_kit::test]
fn failed_filter_hides_passing(cx: &mut TestAppContext) {
    let mut s = open_with(cx, failing_checks);
    let t = open_runner(&mut s, "checks");
    click(&mut s, "runner-run");
    wait_done(&mut s, t);
    assert_eq!(row_labels(&mut s).len(), 2);
    assert_eq!(
        label(&mut s, "runner-filter-failed").as_deref(),
        Some("Failed 1")
    );
    click(&mut s, "runner-filter-failed");
    let rows = row_labels(&mut s);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(rows[0].starts_with("Failed"), "{rows:?}");
    click(&mut s, "runner-filter-all");
    assert_eq!(row_labels(&mut s).len(), 2);
}

#[gpui_kit::test]
fn filter_with_no_failures_shows_note(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_runner(&mut s, "users");
    click(&mut s, "runner-run");
    wait_done(&mut s, t);
    click(&mut s, "runner-filter-failed");
    assert!(row_labels(&mut s).is_empty());
    assert_eq!(
        label(&mut s, "runner-no-failures").as_deref(),
        Some("No failed requests")
    );
}

#[gpui_kit::test]
fn iteration_label_shows_data_row(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_runner(&mut s, "users");
    let path = data_file(&s, "users.csv", "id,name\n1,Ann\n2,Bob\n3,Cy\n");
    set_data(&mut s, t, Some(path));
    click(&mut s, "runner-run");
    wait_done(&mut s, t);
    let second = label(&mut s, ("runner-iteration", 1usize)).unwrap();
    assert_eq!(second, "Iteration 2 · id = 2, name = Bob");
}

#[gpui_kit::test]
fn summary_marks_failures(cx: &mut TestAppContext) {
    let mut s = open_with(cx, failing_checks);
    let t = open_runner(&mut s, "checks");
    click(&mut s, "runner-run");
    wait_done(&mut s, t);
    assert_eq!(
        label(&mut s, "runner-bar").as_deref(),
        Some("1 failed, 1 passed")
    );
}

fn sidebar_visible(s: &mut Setup) -> bool {
    s.model
        .read_with(s.vcx, |m, _| m.ws.settings().sidebar_visible)
}

#[gpui_kit::test]
fn hide_setup_with_field_focused_keeps_keys(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_runner(&mut s, "users");
    click(&mut s, "runner-run");
    wait_done(&mut s, t);
    click(&mut s, "runner-edit");
    type_into(&mut s, "runner-iterations", "2");
    click(&mut s, "runner-edit");
    assert!(find(&mut s, "runner-iterations").is_none());
    assert!(sidebar_visible(&mut s));
    press(&mut s, CommandId::ToggleSidebar);
    assert!(!sidebar_visible(&mut s), "the shell still hears its keys");
}

#[gpui_kit::test]
fn auto_fold_with_field_focused_keeps_escape(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_runner(&mut s, "slow");
    type_into(&mut s, "runner-iterations", "3");
    press(&mut s, CommandId::Send);
    wait_until(&mut s, "no step landed", |s| step_count(s, t) >= 1);
    assert!(is_running(&mut s, t));
    // The form folded away under the focused field.
    assert!(find(&mut s, "runner-iterations").is_none());
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    let (_, reason) = wait_done(&mut s, t);
    assert_eq!(reason, RunEndReason::Cancelled);
}

#[gpui_kit::test]
fn failed_filter_shows_a_failed_step_in_the_dock(cx: &mut TestAppContext) {
    let mut s = open_with(cx, failing_checks);
    let t = open_runner(&mut s, "checks");
    click(&mut s, "runner-run");
    wait_done(&mut s, t);
    // The newest step passed: the dock shows it.
    let status = label(&mut s, "response-status").unwrap();
    assert!(!status.starts_with("500"), "{status}");
    click(&mut s, "runner-filter-failed");
    let status = label(&mut s, "response-status").unwrap();
    assert!(
        status.starts_with("500"),
        "the dock follows the list: {status}"
    );
}

#[gpui_kit::test]
fn iteration_labels_keep_the_runs_data(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let c = s.c;
    let t = open_runner(&mut s, "users");
    let path = data_file(&s, "users.csv", "name,password\nada,pw1\nbob,pw2\n");
    set_data(&mut s, t, Some(path));
    click(&mut s, "runner-run");
    wait_done(&mut s, t);
    let want = Some("Iteration 2 · name = bob, password = ••••••".to_string());
    assert_eq!(label(&mut s, ("runner-iteration", 1usize)), want);
    // Choosing another file, or another environment, doesn't rewrite the
    // results of the run that already happened.
    let other = data_file(&s, "other.csv", "name,password\nyan,pw8\nzed,pw9\n");
    set_data(&mut s, t, Some(other));
    assert_eq!(label(&mut s, ("runner-iteration", 1usize)), want);
    s.model.update(s.vcx, |m, cx| {
        m.ws.set_active_env(c, None);
        cx.notify();
    });
    s.vcx.run_until_parked();
    assert_eq!(label(&mut s, ("runner-iteration", 1usize)), want);
}
