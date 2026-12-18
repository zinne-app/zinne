use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::base::Root;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, px,
};
use tempfile::TempDir;
use zinne_app::actions::keymap;
use zinne_app::model::{ModelEvent, RunnerGlobal, WorkspaceModel};
use zinne_app::request::url_bar::{UrlBar, chip_color, highlight_color, source_label};
use zinne_app::shell::Shell;
use zinne_app::theme::load_themes;
use zinne_core::collection::RelPath;
use zinne_core::model::Method;
use zinne_core::vars::VarSource;
use zinne_http::HttpError;
use zinne_runner::RunError;
use zinne_testserver::TestServer;
use zinne_workspace::runs::Runner;
use zinne_workspace::settings::{ProxyPref, Settings};
use zinne_workspace::workspace::{CollectionId, RunState, TabId, Workspace, WorkspaceError};

fn p(s: &str) -> RelPath {
    RelPath::from(s)
}

struct Setup<'a> {
    dir: TempDir,
    c: CollectionId,
    model: Entity<WorkspaceModel>,
    url_bar: Entity<UrlBar>,
    vcx: &'a mut VisualTestContext,
    /// Keeps the test server, and the HTTP runtime it runs on, alive.
    _server: Option<(TestServer, Arc<Runner>)>,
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

/// A window showing the shell over a copy of the `sample-api` fixture with
/// `local` active. With `serve`, an HTTP runtime is installed and the
/// collection's `baseUrl`s point at a test server on it.
fn open(cx: &mut TestAppContext, serve: bool) -> Setup<'_> {
    cx.update(|cx| {
        gpui_kit::init(cx);
        load_themes(cx);
        cx.bind_keys(keymap());
    });
    let dir = TempDir::new().unwrap();
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../zinne-core/tests/fixtures/sample-api");
    copy_dir(&fixture, dir.path());
    let server = serve.then(|| {
        let runner = Arc::new(Runner::new().unwrap());
        let server = runner.handle().block_on(zinne_testserver::spawn());
        for (rel, url) in [
            ("collection.toml", "https://api.example.com"),
            ("environments/local.toml", "http://localhost:8080"),
        ] {
            rewrite(dir.path(), rel, url, &server.base_url);
        }
        rewrite(dir.path(), "auth/login.toml", "/auth/login", "/login");
        cx.executor().allow_parking();
        cx.update(|cx| cx.set_global(RunnerGlobal(Arc::clone(&runner))));
        (server, runner)
    });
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
    let url_bar = vcx.update(|_, cx| shell.read(cx).url_bar().clone());
    vcx.run_until_parked();
    Setup {
        dir,
        c,
        model,
        url_bar,
        vcx,
        _server: server,
    }
}

fn open_tab(s: &mut Setup, path: &str) -> TabId {
    let c = s.c;
    let t = s.model.update(s.vcx, |m, cx| {
        let t = m.ws.open_request(c, &p(path)).unwrap();
        cx.notify();
        t
    });
    s.vcx.run_until_parked();
    t
}

/// Focus the URL field (⌘L), select everything and type `text`.
fn type_url(s: &mut Setup, text: &str) {
    s.vcx.simulate_keystrokes("secondary-l secondary-a");
    s.vcx.simulate_input(text);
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

fn exists(s: &mut Setup, id: &'static str) -> bool {
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(id).is_some()
    })
}

/// Wait until `id` is on screen and stays put. A dialog slides in over real
/// time, so a click before then can land where the button isn't yet.
fn wait_still(s: &mut Setup, id: impl Into<gpui_kit::ElementId>) {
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
}

fn tab_label(s: &mut Setup, t: TabId) -> Option<String> {
    label(s, ("tab", t.0))
}

fn run_state(s: &mut Setup, t: TabId) -> RunState {
    s.model
        .read_with(s.vcx, |m, _| m.ws.tab(t).unwrap().run.clone())
}

/// Let GPUI and the tokio runtime work until the tab's run is done.
fn wait_done(s: &mut Setup, t: TabId, timeout: Duration) -> RunState {
    let start = Instant::now();
    loop {
        s.vcx.run_until_parked();
        let state = run_state(s, t);
        if matches!(state, RunState::Done(_)) {
            return state;
        }
        assert!(start.elapsed() < timeout, "run still {state:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn record_events(s: &mut Setup) -> (Rc<RefCell<Vec<String>>>, gpui_kit::Subscription) {
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    let subscription = s.vcx.update(|_, cx| {
        cx.subscribe(&s.model, move |_, event: &ModelEvent, _| match event {
            ModelEvent::SaveFinished { result, .. } => sink.borrow_mut().push(match result {
                Ok(()) => "saved".to_string(),
                Err(e) => format!("save failed: {e}"),
            }),
            ModelEvent::RunFailed { message, .. } => {
                sink.borrow_mut().push(format!("run failed: {message}"))
            }
            ModelEvent::RuntimeSaveFailed { error, .. } => {
                sink.borrow_mut().push(format!("runtime: {error}"))
            }
            _ => {}
        })
    });
    (events, subscription)
}

#[gpui_kit::test]
fn typing_url_updates_draft_and_dirty_marker(cx: &mut TestAppContext) {
    let mut s = open(cx, false);
    let t = open_tab(&mut s, "users/list.toml");
    assert_eq!(tab_label(&mut s, t).as_deref(), Some("List users"));
    let shown = s.vcx.update(|_, cx| s.url_bar.read(cx).url_text(cx));
    assert_eq!(shown, "{{baseUrl}}/users");

    type_url(&mut s, "{{baseUrl}}/people");
    let url = s
        .model
        .read_with(s.vcx, |m, _| m.ws.tab(t).unwrap().draft.url.clone());
    assert_eq!(url, "{{baseUrl}}/people");
    assert_eq!(tab_label(&mut s, t).as_deref(), Some("List users ●"));

    // A change on disk under the edit puts the conflict marker on the tab.
    let file = p("users/list.toml").to_path(s.dir.path());
    fs::write(
        &file,
        "name = \"List users\"\nurl = \"{{baseUrl}}/theirs\"\n",
    )
    .unwrap();
    s.model.update(s.vcx, |m, cx| {
        let c = m.ws.tab(t).unwrap().collection;
        m.ws.reload_collection(c).unwrap();
        cx.notify();
    });
    assert_eq!(tab_label(&mut s, t).as_deref(), Some("List users ● ⚠"));
}

#[gpui_kit::test]
fn switching_tabs_shows_each_tabs_url(cx: &mut TestAppContext) {
    let mut s = open(cx, false);
    let list = open_tab(&mut s, "users/list.toml");
    let me = open_tab(&mut s, "auth/me.toml");
    let url_text = |s: &mut Setup| s.vcx.update(|_, cx| s.url_bar.read(cx).url_text(cx));
    assert_eq!(url_text(&mut s), "{{baseUrl}}/auth/me");

    s.vcx.simulate_keystrokes("ctrl-tab");
    s.vcx.run_until_parked();
    assert_eq!(
        s.model.read_with(s.vcx, |m, _| m.ws.active_tab()),
        Some(list)
    );
    assert_eq!(url_text(&mut s), "{{baseUrl}}/users");

    s.vcx.simulate_keystrokes("ctrl-shift-tab");
    s.vcx.run_until_parked();
    assert_eq!(s.model.read_with(s.vcx, |m, _| m.ws.active_tab()), Some(me));

    // A draft changed elsewhere (a reload, "Take disk") shows up in the field.
    s.model.update(s.vcx, |m, cx| {
        m.ws.update_draft(me, |r| r.url = "{{baseUrl}}/elsewhere".into());
        cx.notify();
    });
    s.vcx.run_until_parked();
    assert_eq!(url_text(&mut s), "{{baseUrl}}/elsewhere");

    // Clicking a tab activates it.
    s.vcx.update(|window, cx| window.click(("tab", list.0), cx));
    s.vcx.run_until_parked();
    assert_eq!(
        s.model.read_with(s.vcx, |m, _| m.ws.active_tab()),
        Some(list)
    );
}

#[gpui_kit::test]
fn cmd_enter_sends_and_result_arrives(cx: &mut TestAppContext) {
    let mut s = open(cx, true);
    let t = open_tab(&mut s, "users/list.toml");
    assert!(exists(&mut s, "send"));
    type_url(&mut s, "{{baseUrl}}/slow/200");
    s.vcx.simulate_keystrokes("secondary-enter");
    assert!(matches!(run_state(&mut s, t), RunState::Running { .. }));
    // Send turns into Cancel while the request runs.
    assert!(exists(&mut s, "cancel"));
    assert!(!exists(&mut s, "send"));

    let RunState::Done(result) = wait_done(&mut s, t, Duration::from_secs(10)) else {
        unreachable!()
    };
    let response = result.response.as_ref().expect("a response");
    assert_eq!(response.status, 200);
    assert!(exists(&mut s, "send"));
}

#[gpui_kit::test]
fn escape_cancels_running_request(cx: &mut TestAppContext) {
    let mut s = open(cx, true);
    let t = open_tab(&mut s, "users/list.toml");
    type_url(&mut s, "{{baseUrl}}/slow/5000");
    s.vcx.simulate_keystrokes("secondary-enter");
    assert!(matches!(run_state(&mut s, t), RunState::Running { .. }));

    let sent = Instant::now();
    s.vcx.simulate_keystrokes("escape");
    let RunState::Done(result) = wait_done(&mut s, t, Duration::from_secs(3)) else {
        unreachable!()
    };
    assert!(sent.elapsed() < Duration::from_secs(3));
    assert_eq!(result.response, Err(RunError::Http(HttpError::Cancelled)));
}

#[gpui_kit::test]
fn captures_saved_off_thread_and_failures_reported(cx: &mut TestAppContext) {
    let mut s = open(cx, true);
    let (events, _sub) = record_events(&mut s);
    let state = s.dir.path().join(".local/state.toml");
    let t = open_tab(&mut s, "auth/login.toml");
    s.vcx.simulate_keystrokes("secondary-enter");
    wait_done(&mut s, t, Duration::from_secs(10));
    // The capture lands in memory at once and on disk off the UI thread.
    let start = Instant::now();
    while !fs::read_to_string(&state).is_ok_and(|t| t.contains("T1")) {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "state.toml not written"
        );
        s.vcx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(events.borrow().is_empty(), "{:?}", events.borrow());

    // A state file that can't be written over is reported.
    fs::write(&state, "not = [valid").unwrap();
    s.vcx.simulate_keystrokes("secondary-enter");
    wait_done(&mut s, t, Duration::from_secs(10));
    let start = Instant::now();
    while events.borrow().is_empty() {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "no failure reported"
        );
        s.vcx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
    let events = events.borrow();
    assert_eq!(events.len(), 1);
    assert!(events[0].starts_with("runtime: "), "{events:?}");
    assert!(events[0].contains("malformed"), "{events:?}");
}

#[gpui_kit::test]
fn close_dirty_tab_prompts(cx: &mut TestAppContext) {
    let mut s = open(cx, false);
    let t = open_tab(&mut s, "users/list.toml");
    type_url(&mut s, "{{baseUrl}}/people");
    s.vcx.simulate_keystrokes("secondary-w");
    s.vcx.run_until_parked();
    assert_eq!(
        label(&mut s, "close-tab-title").as_deref(),
        Some("Save Changes to “List users”?")
    );
    assert_eq!(
        label(&mut s, "close-tab-message").as_deref(),
        Some("Your changes will be lost if you don't save them.")
    );
    assert_eq!(
        label(&mut s, "close-discard-button").as_deref(),
        Some("Don't Save")
    );
    assert!(s.model.read_with(s.vcx, |m, _| m.ws.tab(t).is_some()));

    // Cancel keeps the tab and its edits.
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    assert!(label(&mut s, "close-tab-message").is_none());
    assert!(
        s.model
            .read_with(s.vcx, |m, _| m.ws.tab(t).is_some_and(|t| t.is_dirty()))
    );

    // Don't Save closes it and leaves the file alone.
    s.vcx.simulate_keystrokes("secondary-w");
    s.vcx.run_until_parked();
    wait_still(&mut s, "close-discard");
    s.vcx.update(|window, cx| window.click("close-discard", cx));
    s.vcx.run_until_parked();
    assert!(s.model.read_with(s.vcx, |m, _| m.ws.tab(t).is_none()));
    assert!(label(&mut s, "close-tab-message").is_none());
    let file = fs::read_to_string(p("users/list.toml").to_path(s.dir.path())).unwrap();
    assert!(!file.contains("/people"));

    // A clean tab closes without asking.
    let me = open_tab(&mut s, "auth/me.toml");
    s.vcx.simulate_keystrokes("secondary-w");
    s.vcx.run_until_parked();
    assert!(label(&mut s, "close-tab-message").is_none());
    assert!(s.model.read_with(s.vcx, |m, _| m.ws.tab(me).is_none()));
}

#[gpui_kit::test]
fn close_with_save_writes_off_thread_then_closes(cx: &mut TestAppContext) {
    let mut s = open(cx, false);
    let (events, _sub) = record_events(&mut s);
    let t = open_tab(&mut s, "users/list.toml");
    type_url(&mut s, "{{baseUrl}}/people");
    s.vcx.simulate_keystrokes("secondary-w");
    s.vcx.run_until_parked();
    // Enter picks Save.
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    let file = fs::read_to_string(p("users/list.toml").to_path(s.dir.path())).unwrap();
    assert!(file.contains("{{baseUrl}}/people"));
    assert!(s.model.read_with(s.vcx, |m, _| m.ws.tab(t).is_none()));
    assert_eq!(*events.borrow(), ["saved"]);
}

#[gpui_kit::test]
fn close_unsaved_draft_with_save_keeps_it_open(cx: &mut TestAppContext) {
    let mut s = open(cx, false);
    let (events, _sub) = record_events(&mut s);
    let c = s.c;
    let t = s.model.update(s.vcx, |m, cx| {
        let t = m.ws.new_draft(c);
        cx.notify();
        t
    });
    s.vcx.run_until_parked();
    type_url(&mut s, "https://example.com");
    s.vcx.simulate_keystrokes("secondary-w");
    s.vcx.run_until_parked();
    wait_still(&mut s, "close-save");
    s.vcx.update(|window, cx| window.click("close-save", cx));
    s.vcx.run_until_parked();
    assert!(
        s.model
            .read_with(s.vcx, |m, _| m.ws.tab(t).is_some_and(|t| t.is_dirty()))
    );
    let expected = format!("save failed: {}", WorkspaceError::NeedsLocation);
    assert_eq!(*events.borrow(), [expected]);
}

#[gpui_kit::test]
fn middle_click_closes_tab(cx: &mut TestAppContext) {
    let mut s = open(cx, false);
    let list = open_tab(&mut s, "users/list.toml");
    let me = open_tab(&mut s, "auth/me.toml");
    let center = s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find(("tab", list.0)).bounds().center()
    });
    s.vcx
        .simulate_mouse_down(center, MouseButton::Middle, Modifiers::none());
    s.vcx
        .simulate_mouse_up(center, MouseButton::Middle, Modifiers::none());
    s.vcx.run_until_parked();
    s.model.read_with(s.vcx, |m, _| {
        assert!(m.ws.tab(list).is_none());
        assert_eq!(m.ws.active_tab(), Some(me));
    });
}

#[gpui_kit::test]
fn chips_show_masked_secret_and_unresolved(cx: &mut TestAppContext) {
    let mut s = open(cx, false);
    open_tab(&mut s, "users/list.toml");
    type_url(&mut s, "{{baseUrl}}/login?p={{password}}&x={{nope}}");

    let labels = |s: &mut Setup| -> Vec<Option<String>> {
        (0..3usize).map(|ix| label(s, ("chip", ix))).collect()
    };
    assert_eq!(
        labels(&mut s),
        [
            Some("baseUrl = http://localhost:8080".to_string()),
            Some("password = ••••••".to_string()),
            Some("nope (unresolved)".to_string()),
        ]
    );
    let views = s.vcx.update(|_, cx| s.url_bar.read(cx).chip_views(cx));
    let tooltips: Vec<&str> = views.iter().map(|v| v.tooltip.as_ref()).collect();
    assert_eq!(tooltips, ["environment", "secret", "unresolved"]);
    assert!(views[2].unresolved && !views[0].unresolved && !views[1].unresolved);
    s.vcx.update(|_, cx| {
        assert_eq!(chip_color(&views[2], cx), cx.theme().danger);
        assert_ne!(chip_color(&views[0], cx), cx.theme().danger);
    });

    // Only a secret has an eye toggle; it reveals the value, and hides it again.
    assert!(label(&mut s, ("chip-eye", 1usize)).is_some());
    assert!(label(&mut s, ("chip-eye", 0usize)).is_none());
    s.vcx
        .update(|window, cx| window.click(("chip-eye", 1usize), cx));
    s.vcx.run_until_parked();
    assert_eq!(
        label(&mut s, ("chip", 1usize)).as_deref(),
        Some("password = hunter2")
    );
    s.vcx
        .update(|window, cx| window.click(("chip-eye", 1usize), cx));
    s.vcx.run_until_parked();
    assert_eq!(
        label(&mut s, ("chip", 1usize)).as_deref(),
        Some("password = ••••••")
    );
}

#[gpui_kit::test]
fn captured_value_of_a_secret_name_shows_masked(cx: &mut TestAppContext) {
    let mut s = open(cx, true);
    rewrite(
        s.dir.path(),
        "environments/local.toml",
        r#"secrets = ["password"]"#,
        r#"secrets = ["password", "token"]"#,
    );
    let c = s.c;
    s.model
        .update(s.vcx, |m, _| m.ws.reload_collection(c).unwrap());
    let t = open_tab(&mut s, "auth/login.toml");
    s.vcx.simulate_keystrokes("secondary-enter");
    wait_done(&mut s, t, Duration::from_secs(10));
    open_tab(&mut s, "users/list.toml");
    type_url(&mut s, "{{baseUrl}}/t/{{token}}");
    assert_eq!(
        label(&mut s, ("chip", 1usize)).as_deref(),
        Some("token = ••••••")
    );
    let views = s.vcx.update(|_, cx| s.url_bar.read(cx).chip_views(cx));
    assert_eq!(views[1].tooltip.as_ref(), "runtime (local)");
}

#[test]
fn chip_source_labels() {
    assert_eq!(
        source_label(VarSource::RuntimeEnv, Some("local")),
        "runtime (local)"
    );
    assert_eq!(
        source_label(VarSource::RuntimeCollection, Some("local")),
        "runtime (collection)"
    );
    assert_eq!(source_label(VarSource::Secret, Some("local")), "secret");
    assert_eq!(
        source_label(VarSource::Environment, Some("local")),
        "environment"
    );
    assert_eq!(source_label(VarSource::Collection, None), "collection");
    assert_eq!(source_label(VarSource::Dynamic, None), "dynamic");
}

#[gpui_kit::test]
fn method_select_custom(cx: &mut TestAppContext) {
    let mut s = open(cx, false);
    let t = open_tab(&mut s, "users/list.toml");
    let method = |s: &mut Setup| {
        s.model
            .read_with(s.vcx, |m, _| m.ws.tab(t).unwrap().draft.method.clone())
    };
    let pick = |s: &mut Setup, text: &str| {
        s.vcx.update(|window, cx| {
            window.render_frame(cx);
            window.within("method-select").click("input", cx);
        });
        s.vcx.run_until_parked();
        s.vcx.simulate_input(text);
        s.vcx.run_until_parked();
        s.vcx.simulate_keystrokes("enter");
        s.vcx.run_until_parked();
    };

    pick(&mut s, "PURGE");
    assert_eq!(method(&mut s), Method::Custom("PURGE".into()));
    let shown = s.vcx.update(|_, cx| s.url_bar.read(cx).method_text(cx));
    assert_eq!(shown.as_deref(), Some("PURGE"));

    // A known name picks its own variant, whatever its case.
    pick(&mut s, "post");
    assert_eq!(method(&mut s), Method::Post);

    // Any other method keeps the spelling it was typed with (in another tab,
    // whose list does not hold PURGE yet).
    let me = open_tab(&mut s, "auth/me.toml");
    pick(&mut s, "purge");
    let me_method = s
        .model
        .read_with(s.vcx, |m, _| m.ws.tab(me).unwrap().draft.method.clone());
    assert_eq!(me_method, Method::Custom("purge".into()));
    assert_eq!(method(&mut s), Method::Post);
}

#[gpui_kit::test]
fn stale_save_reloads_and_leaves_the_tab_clean(cx: &mut TestAppContext) {
    let mut s = open(cx, false);
    let (events, _sub) = record_events(&mut s);
    let list = open_tab(&mut s, "users/list.toml");
    let login = open_tab(&mut s, "auth/login.toml");
    s.model.update(s.vcx, |m, cx| {
        m.ws.update_draft(list, |r| r.url = "{{baseUrl}}/people".into());
        m.queue_save(list, cx);
        // Another write lands before the queued save's job finishes.
        m.ws.update_draft(login, |r| r.url = "{{baseUrl}}/signin".into());
        m.ws.save_tab(login).unwrap();
    });
    s.vcx.run_until_parked();
    let expected = format!("save failed: {}", WorkspaceError::StaleSave);
    assert_eq!(*events.borrow(), [expected]);
    // The write landed, and the reload brought the collection up to date
    // without raising a conflict.
    s.model.read_with(s.vcx, |m, _| {
        let tab = m.ws.tab(list).unwrap();
        assert!(!tab.is_dirty() && tab.conflict.is_none());
        let col = &m.ws.collection(tab.collection).unwrap().collection;
        assert_eq!(
            col.request(&p("users/list.toml")).unwrap().url,
            "{{baseUrl}}/people"
        );
        assert!(
            col.request(&p("auth/login.toml"))
                .unwrap()
                .url
                .ends_with("/signin")
        );
    });
}

// Several scheduler seeds: with an unserialized reload, some orders load
// the disk before the save writes and revert the tab.
#[gpui_kit::test(iterations = 50)]
fn queued_reload_waits_for_a_queued_save(cx: &mut TestAppContext) {
    let mut s = open(cx, false);
    let (events, _sub) = record_events(&mut s);
    let reload_errors = Rc::new(RefCell::new(0));
    let sink = reload_errors.clone();
    let _reloads = s.vcx.update(|_, cx| {
        cx.subscribe(&s.model, move |_, event: &ModelEvent, _| {
            if let ModelEvent::ReloadFailed { .. } = event {
                *sink.borrow_mut() += 1;
            }
        })
    });
    let c = s.c;
    let t = open_tab(&mut s, "users/list.toml");
    s.model.update(s.vcx, |m, cx| {
        m.ws.update_draft(t, |r| r.url = "{{baseUrl}}/people".into());
        m.queue_save(t, cx);
        m.queue_reload(c, Vec::new(), cx);
    });
    s.vcx.run_until_parked();
    assert_eq!(*events.borrow(), ["saved"]);
    assert_eq!(*reload_errors.borrow(), 0);
    s.model.read_with(s.vcx, |m, _| {
        let tab = m.ws.tab(t).unwrap();
        assert!(!tab.is_dirty() && tab.conflict.is_none());
        assert_eq!(tab.draft.url, "{{baseUrl}}/people");
    });

    // The fingerprint matches the disk, so the next save goes through.
    s.model.update(s.vcx, |m, cx| {
        m.ws.update_draft(t, |r| r.url = "{{baseUrl}}/folks".into());
        m.queue_save(t, cx);
    });
    s.vcx.run_until_parked();
    assert_eq!(*events.borrow(), ["saved", "saved"]);
}

#[gpui_kit::test]
fn queued_reload_opens_requests_it_finds(cx: &mut TestAppContext) {
    let s = open(cx, false);
    let c = s.c;
    fs::write(
        p("users/new.toml").to_path(s.dir.path()),
        "name = \"New\"\nurl = \"{{baseUrl}}/new\"\n",
    )
    .unwrap();
    s.model.update(s.vcx, |m, cx| {
        m.queue_reload(c, vec![p("users/new.toml"), p("users/missing.toml")], cx)
    });
    s.vcx.run_until_parked();
    s.model.read_with(s.vcx, |m, _| {
        let tabs: Vec<_> = m.ws.tabs().iter().map(|t| t.location.clone()).collect();
        assert_eq!(tabs, [Some(p("users/new.toml"))]);
    });
}

#[gpui_kit::test]
fn send_without_a_runtime_is_reported(cx: &mut TestAppContext) {
    let mut s = open(cx, false);
    let (events, _sub) = record_events(&mut s);
    let t = open_tab(&mut s, "users/list.toml");
    s.vcx.simulate_keystrokes("secondary-enter");
    s.vcx.run_until_parked();
    assert_eq!(
        *events.borrow(),
        ["run failed: the HTTP runtime is not running"]
    );
    assert!(matches!(run_state(&mut s, t), RunState::Idle));
}

#[gpui_kit::test]
fn path_chips_show_raw_values(cx: &mut TestAppContext) {
    let mut s = open(cx, false);
    let t = open_tab(&mut s, "users/list.toml");
    type_url(&mut s, "/u/:id/:k");
    // Typing goes through `set_draft_url`, which keeps the list in step.
    let names: Vec<String> = s.model.read_with(s.vcx, |m, _| {
        let d = &m.ws.tab(t).unwrap().draft;
        d.path_params.iter().map(|kv| kv.name.clone()).collect()
    });
    assert_eq!(names, ["id", "k"]);
    // `password` is a secret of `local`; its chip must not show its value.
    s.model.update(s.vcx, |m, cx| {
        m.ws.update_draft(t, |r| {
            r.path_params = vec![zinne_core::model::KeyValue {
                name: "id".into(),
                value: "{{password}}".into(),
                enabled: true,
            }]
        });
        cx.notify();
    });
    s.vcx.run_until_parked();

    let views = s.vcx.update(|_, cx| s.url_bar.read(cx).path_chip_views(cx));
    let labels: Vec<&str> = views.iter().map(|v| v.label.as_ref()).collect();
    assert_eq!(labels, [":id = {{password}}", ":k (empty)"]);
    assert!(!views[0].unresolved && views[1].unresolved);
    assert!(views.iter().all(|v| v.tooltip.as_ref() == "path param"));
    s.vcx.update(|_, cx| {
        assert_eq!(chip_color(&views[1], cx), cx.theme().danger);
    });
    // Drawn after the variable chips, and never interpolated.
    assert_eq!(
        label(&mut s, ("path-chip", 0usize)).as_deref(),
        Some(":id = {{password}}")
    );
    assert_eq!(
        label(&mut s, ("path-chip", 1usize)).as_deref(),
        Some(":k (empty)")
    );
}

#[gpui_kit::test]
fn url_colours_vars_and_path_params(cx: &mut TestAppContext) {
    let mut s = open(cx, false);
    let t = open_tab(&mut s, "users/list.toml");
    let url = "http://h:8080/u/:id/:k/{{baseUrl}}/{{nope}}?q=:x";
    type_url(&mut s, url);
    s.model.update(s.vcx, |m, cx| {
        m.ws.update_draft(t, |r| r.path_params[0].value = "7".into());
        cx.notify();
    });
    s.vcx.run_until_parked();

    // Left to right; the port and the query's `:x` are not params.
    let spans = s.vcx.update(|_, cx| s.url_bar.read(cx).url_highlights(cx));
    let spans: Vec<(&str, bool)> = spans
        .iter()
        .map(|(r, bad)| (&url[r.clone()], *bad))
        .collect();
    assert_eq!(
        spans,
        [
            (":id", false),
            (":k", true),
            ("{{baseUrl}}", false),
            ("{{nope}}", true)
        ]
    );
    s.vcx.update(|_, cx| {
        assert_eq!(highlight_color(true, cx), cx.theme().danger);
        assert_eq!(highlight_color(false, cx), cx.theme().primary);
    });
}

/// What `within` finds inside tab `t`, if anything.
fn in_tab(s: &mut Setup, t: TabId, id: &'static str) -> Option<String> {
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        let found = window.within(("tab", t.0)).try_find(id)?;
        Some(found.label().unwrap_or_default().to_string())
    })
}

#[gpui_kit::test]
fn tab_shows_method_badge_and_accent(cx: &mut TestAppContext) {
    let mut s = open(cx, false);
    let list = open_tab(&mut s, "users/list.toml");
    let login = open_tab(&mut s, "auth/login.toml");
    assert_eq!(in_tab(&mut s, list, "method-badge").as_deref(), Some("GET"));
    assert_eq!(
        in_tab(&mut s, login, "method-badge").as_deref(),
        Some("POST")
    );
    // Only the active tab carries the accent line.
    assert!(in_tab(&mut s, login, "tab-accent").is_some());
    assert!(in_tab(&mut s, list, "tab-accent").is_none());
}

#[gpui_kit::test]
fn tab_close_button_closes_or_asks(cx: &mut TestAppContext) {
    let mut s = open(cx, false);
    let me = open_tab(&mut s, "auth/me.toml");
    let list = open_tab(&mut s, "users/list.toml");

    // A clean tab's ✕ closes it.
    assert_eq!(
        label(&mut s, ("tab-close", me.0)).as_deref(),
        Some("Close Tab")
    );
    s.vcx
        .update(|window, cx| window.click(("tab-close", me.0), cx));
    s.vcx.run_until_parked();
    assert!(s.model.read_with(s.vcx, |m, _| m.ws.tab(me).is_none()));

    // A dirty tab's slot says so, and its ✕ asks first.
    type_url(&mut s, "{{baseUrl}}/people");
    assert_eq!(
        label(&mut s, ("tab-close", list.0)).as_deref(),
        Some("Unsaved changes. Close Tab")
    );
    s.vcx
        .update(|window, cx| window.click(("tab-close", list.0), cx));
    s.vcx.run_until_parked();
    assert!(label(&mut s, "close-tab-title").is_some());
    assert!(s.model.read_with(s.vcx, |m, _| m.ws.tab(list).is_some()));
}

#[gpui_kit::test]
fn url_bar_method_is_a_badge_and_send_shows_its_key(cx: &mut TestAppContext) {
    let mut s = open(cx, false);
    open_tab(&mut s, "auth/login.toml");
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        let select = window.find("method-select");
        assert_eq!(select.bounds().size.width, px(96.));
        let badge = window.within("method-select").find("method-badge");
        assert_eq!(badge.label(), Some("POST"));
        let key = if cfg!(target_os = "macos") {
            "⌘⏎"
        } else {
            "Ctrl+Enter"
        };
        assert_eq!(window.within("send").find("send-key").label(), Some(key));
    });
    // The key hint doesn't change the button's name.
    assert_eq!(label(&mut s, "send-button").as_deref(), Some("Send"));
}
