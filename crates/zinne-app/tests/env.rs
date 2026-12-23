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
use zinne_app::cookies::CookiesView;
use zinne_app::env::editor::{APPLY_DELAY, EnvEditor, EnvRowView};
use zinne_app::env::env_target;
use zinne_app::env::list::{EnvListRow, NameField, delete_env_prompt};
use zinne_app::env::switcher::EnvSwitcher;
use zinne_app::model::{ModelEvent, RunnerGlobal, WorkspaceModel};
use zinne_app::palette::{PaletteRow, Situation, applies};
use zinne_app::shell::Shell;
use zinne_app::theme::load_themes;
use zinne_core::collection::RelPath;
use zinne_http::CookieInfo;
use zinne_testserver::TestServer;
use zinne_workspace::commands::{COMMANDS, CommandId};
use zinne_workspace::env_edit::{EnvEdit, VarScope};
use zinne_workspace::runs::Runner;
use zinne_workspace::settings::{ProxyPref, Settings};
use zinne_workspace::workspace::{CollectionId, RunState, TabId, Workspace, WorkspaceError};

const MASK: &str = "••••••";

struct Setup<'a> {
    dir: TempDir,
    c: CollectionId,
    model: Entity<WorkspaceModel>,
    shell: Entity<Shell>,
    vcx: &'a mut VisualTestContext,
    /// Keeps the test server, and the HTTP runtime it runs on, alive.
    server: Option<(TestServer, Arc<Runner>)>,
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

/// A window showing the shell over a copy of the `sample-api` fixture with
/// `local` active and `state` as `.local/state.toml`. With `serve`, an HTTP
/// runtime and a test server are running.
fn open<'a>(cx: &'a mut TestAppContext, state: &str, serve: bool) -> Setup<'a> {
    cx.update(|cx| {
        gpui_kit::init(cx);
        load_themes(cx);
        cx.bind_keys(keymap());
        cx.bind_keys(zinne_app::env::list::key_bindings());
    });
    let dir = TempDir::new().unwrap();
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../zinne-core/tests/fixtures/sample-api");
    copy_dir(&fixture, dir.path());
    fs::write(dir.path().join(".local/state.toml"), state).unwrap();
    let server = serve.then(|| {
        let runner = Arc::new(Runner::new().unwrap());
        let server = runner.handle().block_on(zinne_testserver::spawn());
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
    // Focus and blur events only reach an active window.
    vcx.update(|window, _| window.activate_window());
    vcx.run_until_parked();
    Setup {
        dir,
        c,
        model,
        shell,
        vcx,
        server,
    }
}

const OVERRIDES: &str = r#"[runtime.env.local]
email = "runtime@x"
password = "rt-secret"

[runtime.env.staging]
token = "T"
"#;

fn read(s: &Setup, rel: &str) -> String {
    fs::read_to_string(RelPath::from(rel).to_path(s.dir.path())).unwrap_or_default()
}

/// Press the command's default key on this OS, then draw, as the app would
/// (a dialog takes the focus when it is first drawn).
fn press(s: &mut Setup, id: CommandId) {
    let info = COMMANDS.iter().find(|c| c.id == id).unwrap();
    s.vcx.simulate_keystrokes(default_key(info).unwrap());
    s.vcx.run_until_parked();
    s.vcx.update(|window, cx| window.render_frame(cx));
    s.vcx.run_until_parked();
}

/// Open a tab and put the focus in its URL field.
fn focus_url(s: &mut Setup) -> TabId {
    let c = s.c;
    let t = s.model.update(s.vcx, |m, cx| {
        let t =
            m.ws.open_request(c, &RelPath::from("users/list.toml"))
                .unwrap();
        cx.notify();
        t
    });
    s.vcx.run_until_parked();
    press(s, CommandId::FocusUrl);
    t
}

/// Run `title` from the command palette.
fn palette(s: &mut Setup, title: &str) {
    press(s, CommandId::CommandPalette);
    s.vcx.simulate_input(title);
    s.vcx.run_until_parked();
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    s.vcx.update(|window, cx| window.render_frame(cx));
    s.vcx.run_until_parked();
}

fn dialog_open(s: &mut Setup) -> bool {
    s.vcx.update(|window, cx| window.has_active_dialog(cx))
}

/// The open dialog's width.
fn dialog_width(s: &mut Setup) -> gpui_kit::Pixels {
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window.within("dialog").find(0usize).bounds().size.width
    })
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

/// Click `id` once it stays put: a dialog slides in over real time.
fn click(s: &mut Setup, id: impl Into<gpui_kit::ElementId>) {
    let id = id.into();
    wait_until_still(s, &id);
    s.vcx.update(|window, cx| window.click(id, cx));
    s.vcx.run_until_parked();
}

/// Wait for `id` to be drawn in the same place twice running.
fn wait_until_still(s: &mut Setup, id: &gpui_kit::ElementId) {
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

fn active_env(s: &mut Setup) -> Option<String> {
    let c = s.c;
    s.model
        .read_with(s.vcx, |m, _| m.ws.collection(c).unwrap().active_env.clone())
}

fn editor(s: &mut Setup) -> Entity<EnvEditor> {
    let shell = s.shell.clone();
    s.vcx
        .update(|_, cx| shell.read(cx).env_editor().expect("editor open"))
}

fn rows(s: &mut Setup) -> Vec<EnvRowView> {
    let editor = editor(s);
    s.vcx.update(|_, cx| editor.read(cx).rows(cx))
}

fn row(s: &mut Setup, name: &str) -> (usize, EnvRowView) {
    rows(s)
        .into_iter()
        .enumerate()
        .find(|(_, r)| r.name == name)
        .unwrap_or_else(|| panic!("no row {name}"))
}

/// Focus the value field of row `ix`, select all and type `text`.
fn type_value(s: &mut Setup, ix: usize, text: &str) {
    let editor = editor(s);
    s.vcx
        .update(|window, cx| editor.update(cx, |e, cx| e.focus_value(ix, window, cx)));
    // Focus changes (and so blurs) are noticed when the window draws.
    s.vcx.update(|window, cx| window.render_frame(cx));
    s.vcx.run_until_parked();
    s.vcx.simulate_keystrokes("secondary-a");
    s.vcx.simulate_input(text);
    s.vcx.run_until_parked();
}

fn runtime_env(s: &mut Setup, env: &str) -> Option<Vec<String>> {
    let c = s.c;
    s.model.read_with(s.vcx, |m, _| {
        m.ws.collection(c)
            .unwrap()
            .runtime
            .env_vars(env)
            .map(|v| v.keys().cloned().collect())
    })
}

#[gpui_kit::test]
fn switcher_changes_active_env(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    let switcher = s
        .vcx
        .update(|_, cx| s.shell.read(cx).env_switcher().clone());
    let (items, selected) = s.vcx.update(|_, cx| {
        let sw = switcher.read(cx);
        (sw.items(cx), sw.selected(cx))
    });
    assert_eq!(items, ["No environment", "local", "staging"]);
    assert_eq!(selected.as_deref(), Some("local"));

    // ⌘E focuses and opens it: Down moves to `staging`, Enter picks it.
    press(&mut s, CommandId::SwitchEnvironment);
    s.vcx.simulate_keystrokes("down enter");
    s.vcx.run_until_parked();
    assert_eq!(active_env(&mut s).as_deref(), Some("staging"));

    press(&mut s, CommandId::SwitchEnvironment);
    s.vcx.simulate_keystrokes("up up enter");
    s.vcx.run_until_parked();
    assert_eq!(active_env(&mut s), None);
    let selected = s.vcx.update(|_, cx| switcher.read(cx).selected(cx));
    assert_eq!(selected.as_deref(), Some("No environment"));

    // A change elsewhere shows up in the switcher.
    let c = s.c;
    s.model.update(s.vcx, |m, cx| {
        m.ws.set_active_env(c, Some("local".into()));
        cx.notify();
    });
    s.vcx.run_until_parked();
    let selected = s.vcx.update(|_, cx| switcher.read(cx).selected(cx));
    assert_eq!(selected.as_deref(), Some("local"));
}

fn switcher(s: &mut Setup) -> Entity<EnvSwitcher> {
    s.vcx
        .update(|_, cx| s.shell.read(cx).env_switcher().clone())
}

#[gpui_kit::test]
fn switcher_persists_choice(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    press(&mut s, CommandId::SwitchEnvironment);
    s.vcx.simulate_keystrokes("down enter");
    s.vcx.run_until_parked();
    assert_eq!(active_env(&mut s).as_deref(), Some("staging"));
    let state = read(&s, ".local/state.toml");
    assert!(state.contains(r#"active_env = "staging""#), "{state}");
}

#[gpui_kit::test]
fn switcher_new_environment_action_keeps_value(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    // Below `local` and `staging`: New Environment…, then Manage.
    press(&mut s, CommandId::SwitchEnvironment);
    s.vcx.simulate_keystrokes("down down enter");
    s.vcx.run_until_parked();
    s.vcx.update(|window, cx| window.render_frame(cx));
    s.vcx.run_until_parked();
    assert!(dialog_open(&mut s));
    assert_eq!(name_field(&mut s), Some(NameField::Add));
    assert_eq!(active_env(&mut s).as_deref(), Some("local"));
    let switcher = switcher(&mut s);
    let selected = s.vcx.update(|_, cx| switcher.read(cx).selected(cx));
    assert_eq!(selected.as_deref(), Some("local"));
    assert_eq!(read(&s, ".local/state.toml"), "");
}

#[gpui_kit::test]
fn switcher_manage_environments_opens_dialog_on_active(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    press(&mut s, CommandId::SwitchEnvironment);
    s.vcx.simulate_keystrokes("down down down enter");
    s.vcx.run_until_parked();
    s.vcx.update(|window, cx| window.render_frame(cx));
    s.vcx.run_until_parked();
    assert!(dialog_open(&mut s));
    let editor = editor(&mut s);
    let scope = s.vcx.update(|_, cx| editor.read(cx).scope().clone());
    assert_eq!(scope, VarScope::Environment("local".into()));
    assert_eq!(active_env(&mut s).as_deref(), Some("local"));
    let switcher = switcher(&mut s);
    let selected = s.vcx.update(|_, cx| switcher.read(cx).selected(cx));
    assert_eq!(selected.as_deref(), Some("local"));
}

#[gpui_kit::test]
fn env_named_no_environment_is_selectable(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    fs::write(
        s.dir.path().join("environments/No environment.toml"),
        "[vars]\n",
    )
    .unwrap();
    let c = s.c;
    s.model
        .update(s.vcx, |m, cx| m.queue_reload(c, Vec::new(), cx));
    s.vcx.run_until_parked();
    let switcher = switcher(&mut s);
    let items = s.vcx.update(|_, cx| switcher.read(cx).items(cx));
    let target = 1 + items[1..]
        .iter()
        .position(|i| i == "No environment")
        .expect("listed");
    let from = items.iter().position(|i| i == "local").unwrap();
    press(&mut s, CommandId::SwitchEnvironment);
    let key = if target > from { "down" } else { "up" };
    for _ in 0..target.abs_diff(from) {
        s.vcx.simulate_keystrokes(key);
    }
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert_eq!(active_env(&mut s).as_deref(), Some("No environment"));
    let selected = s.vcx.update(|_, cx| switcher.read(cx).selected(cx));
    assert_eq!(selected.as_deref(), Some("No environment"));
    let state = read(&s, ".local/state.toml");
    assert!(
        state.contains(r#"active_env = "No environment""#),
        "{state}"
    );
}

#[gpui_kit::test]
fn editor_masks_secrets_by_default(cx: &mut TestAppContext) {
    let mut s = open(cx, OVERRIDES, false);
    press(&mut s, CommandId::EditEnvironment);
    assert!(dialog_open(&mut s));
    let editor = editor(&mut s);
    let (scopes, scope) = s.vcx.update(|_, cx| {
        let e = editor.read(cx);
        (e.scopes().to_vec(), e.scope().clone())
    });
    assert_eq!(
        scopes,
        [
            VarScope::Collection,
            VarScope::Environment("local".into()),
            VarScope::Environment("staging".into()),
        ]
    );
    assert_eq!(scope, VarScope::Environment("local".into()));

    let (ix, password) = row(&mut s, "password");
    assert!(password.secret && password.masked);
    let marker = format!("overridden at runtime: {MASK}");
    assert_eq!(password.marker.as_deref(), Some(marker.as_str()));
    assert_eq!(label(&mut s, ("env-runtime", ix)), Some(marker.clone()));
    let (_, email) = row(&mut s, "email");
    assert!(!email.secret && !email.masked);
    assert_eq!(
        email.marker.as_deref(),
        Some("overridden at runtime: runtime@x")
    );

    // The eye reveals the value and the runtime value, and hides them again.
    click(&mut s, ("env-eye", ix));
    let (_, password) = row(&mut s, "password");
    assert!(!password.masked);
    assert_eq!(
        password.marker.as_deref(),
        Some("overridden at runtime: rt-secret")
    );
    click(&mut s, ("env-eye", ix));
    assert!(row(&mut s, "password").1.masked);
    // Non-secret rows have no eye.
    let (email_ix, _) = row(&mut s, "email");
    assert!(label(&mut s, ("env-eye", email_ix)).is_none());
}

#[gpui_kit::test]
fn editing_var_clears_override_marker(cx: &mut TestAppContext) {
    let mut s = open(cx, OVERRIDES, false);
    press(&mut s, CommandId::EditEnvironment);
    let (ix, email) = row(&mut s, "email");
    assert_eq!(email.value, "dev@example.com");
    assert!(label(&mut s, ("env-runtime", ix)).is_some());

    // Typing applies nothing until it pauses; Enter applies at once.
    type_value(&mut s, ix, "new@x");
    assert!(read(&s, "environments/local.toml").contains("dev@example.com"));
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert!(read(&s, "environments/local.toml").contains("new@x"));
    let (ix, email) = row(&mut s, "email");
    assert_eq!((email.value.as_str(), email.marker), ("new@x", None));
    assert!(label(&mut s, ("env-runtime", ix)).is_none());
    assert!(!read(&s, ".local/state.toml").contains("runtime@x"));
    assert!(read(&s, ".local/state.toml").contains("rt-secret"));

    // Leaving the field applies too.
    let (base, _) = row(&mut s, "baseUrl");
    type_value(&mut s, base, "http://blurred");
    let (password, _) = row(&mut s, "password");
    type_value(&mut s, password, "p2");
    assert!(read(&s, "environments/local.toml").contains("http://blurred"));
    // The secret, applied on Enter, goes to the secrets file only.
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert!(read(&s, ".local/secrets/local.toml").contains("p2"));
    assert!(!read(&s, "environments/local.toml").contains("p2"));
    assert!(!read(&s, ".local/state.toml").contains("rt-secret"));

    // The add row creates a variable.
    let editor = editor(&mut s);
    s.vcx
        .update(|window, cx| editor.update(cx, |e, cx| e.focus_add_name(window, cx)));
    s.vcx.simulate_input("added");
    s.vcx.run_until_parked();
    // Moving to the value field doesn't add it yet.
    s.vcx
        .update(|window, cx| editor.update(cx, |e, cx| e.focus_add_value(window, cx)));
    s.vcx.update(|window, cx| window.render_frame(cx));
    s.vcx.run_until_parked();
    assert!(!read(&s, "environments/local.toml").contains("added"));
    s.vcx.simulate_input("v1");
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert!(read(&s, "environments/local.toml").contains("added = \"v1\""));
    assert_eq!(row(&mut s, "added").1.value, "v1");

    // Delete removes it.
    let (added, _) = row(&mut s, "added");
    click(&mut s, ("env-delete", added));
    assert!(!read(&s, "environments/local.toml").contains("added"));
    assert!(rows(&mut s).iter().all(|r| r.name != "added"));
}

#[gpui_kit::test]
fn value_applies_when_typing_pauses(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    press(&mut s, CommandId::EditEnvironment);
    let (ix, _) = row(&mut s, "email");
    type_value(&mut s, ix, "paused@x");
    s.vcx.executor().advance_clock(APPLY_DELAY / 2);
    s.vcx.run_until_parked();
    assert!(!read(&s, "environments/local.toml").contains("paused@x"));
    // More typing restarts the wait.
    s.vcx.simulate_input("y");
    s.vcx.executor().advance_clock(APPLY_DELAY / 2);
    s.vcx.run_until_parked();
    assert!(!read(&s, "environments/local.toml").contains("paused@x"));
    s.vcx.executor().advance_clock(APPLY_DELAY);
    s.vcx.run_until_parked();
    assert!(read(&s, "environments/local.toml").contains("paused@xy"));
    // The field keeps focus and its text.
    assert_eq!(row(&mut s, "email").1.value, "paused@xy");
}

#[gpui_kit::test]
fn marker_clear_drops_the_override(cx: &mut TestAppContext) {
    let mut s = open(cx, OVERRIDES, false);
    press(&mut s, CommandId::EditEnvironment);
    let (ix, _) = row(&mut s, "email");
    click(&mut s, ("env-runtime-clear", ix));
    assert_eq!(row(&mut s, "email").1.marker, None);
    assert_eq!(row(&mut s, "email").1.value, "dev@example.com");
    assert!(!read(&s, ".local/state.toml").contains("runtime@x"));
    assert!(read(&s, ".local/state.toml").contains("rt-secret"));
}

#[gpui_kit::test]
fn toggle_secret_moves_value(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    press(&mut s, CommandId::EditEnvironment);
    let (ix, email) = row(&mut s, "email");
    assert!(!email.secret);
    click(&mut s, ("env-secret", ix));
    let env_file = read(&s, "environments/local.toml");
    assert!(!env_file.contains("dev@example.com"), "{env_file}");
    assert!(read(&s, ".local/secrets/local.toml").contains("dev@example.com"));
    let (_, email) = row(&mut s, "email");
    assert!(email.secret && email.masked);
    assert_eq!(email.value, "dev@example.com");

    // And back.
    let (ix, _) = row(&mut s, "email");
    click(&mut s, ("env-secret", ix));
    assert!(read(&s, "environments/local.toml").contains("dev@example.com"));
    assert!(!read(&s, ".local/secrets/local.toml").contains("dev@example.com"));
    // The collection scope has no secrets.
    click(&mut s, ("env-row", 0usize));
    assert!(label(&mut s, ("env-secret", 0usize)).is_none());
}

#[gpui_kit::test]
fn clear_runtime_values_command(cx: &mut TestAppContext) {
    let mut s = open(cx, OVERRIDES, false);
    // From the palette, with the focus in the URL field.
    focus_url(&mut s);
    palette(&mut s, "Clear Runtime Values");
    assert!(!dialog_open(&mut s));
    assert_eq!(runtime_env(&mut s, "local"), None);
    assert_eq!(
        runtime_env(&mut s, "staging"),
        Some(vec!["token".to_string()])
    );
    let state = read(&s, ".local/state.toml");
    assert!(
        !state.contains("runtime@x") && state.contains("token"),
        "{state}"
    );

    // The editor's button clears the environment it shows.
    press(&mut s, CommandId::EditEnvironment);
    click(&mut s, ("env-row", 2usize));
    assert_eq!(
        label(&mut s, "clear-runtime").as_deref(),
        Some("Clear Runtime Values")
    );
    click(&mut s, "env-clear-runtime");
    assert_eq!(runtime_env(&mut s, "staging"), None);
    assert!(!read(&s, ".local/state.toml").contains("token"));
}

#[gpui_kit::test]
fn palette_dispatches_env_commands(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    focus_url(&mut s);
    palette(&mut s, "Switch Environment");
    let switcher = s
        .vcx
        .update(|_, cx| s.shell.read(cx).env_switcher().clone());
    let focused = s
        .vcx
        .update(|window, cx| switcher.read(cx).contains_focus(window, cx));
    assert!(focused);
    s.vcx.simulate_keystrokes("down enter");
    s.vcx.run_until_parked();
    assert_eq!(active_env(&mut s).as_deref(), Some("staging"));

    focus_url(&mut s);
    palette(&mut s, "Edit Environments…");
    assert!(dialog_open(&mut s));
    assert_eq!(label(&mut s, "env-title").as_deref(), Some("Environments"));
    assert_eq!(
        dialog_width(&mut s),
        gpui_kit::px(960.),
        "Environments is L"
    );
    // The scopes are a list on the left.
    assert_eq!(label(&mut s, "env-list").as_deref(), Some("Environments"));
    // Done closes it.
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window.click("dialog-done", cx)
    });
    s.vcx.run_until_parked();
    assert!(!dialog_open(&mut s));
    palette(&mut s, "Edit Environments…");
    assert!(dialog_open(&mut s));
    let scope = {
        let editor = editor(&mut s);
        s.vcx.update(|_, cx| editor.read(cx).scope().clone())
    };
    assert_eq!(scope, VarScope::Environment("staging".into()));
}

fn send_set_cookie(s: &mut Setup, t: TabId) {
    let base = s.server.as_ref().unwrap().0.base_url.clone();
    s.model.update(s.vcx, |m, cx| {
        m.ws.update_draft(t, |r| r.url = format!("{base}/set-cookie/sid/abc"));
        m.send(t, cx);
    });
    let start = Instant::now();
    loop {
        s.vcx.run_until_parked();
        let done = s.model.read_with(s.vcx, |m, _| {
            matches!(m.ws.tab(t).unwrap().run, RunState::Done(_))
        });
        if done {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "run not done");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn jar(s: &mut Setup) -> Vec<CookieInfo> {
    let c = s.c;
    s.model
        .read_with(s.vcx, |m, _| m.ws.collection(c).unwrap().engine.cookies())
}

fn cookies_view(s: &mut Setup) -> Entity<CookiesView> {
    let shell = s.shell.clone();
    s.vcx
        .update(|_, cx| shell.read(cx).cookies().expect("cookies open"))
}

#[gpui_kit::test]
fn cookies_dialog_lists_and_clears(cx: &mut TestAppContext) {
    let mut s = open(cx, "", true);
    let t = focus_url(&mut s);
    send_set_cookie(&mut s, t);
    assert_eq!(jar(&mut s).len(), 1);

    press(&mut s, CommandId::FocusUrl);
    palette(&mut s, "Cookies…");
    assert!(dialog_open(&mut s));
    assert_eq!(dialog_width(&mut s), gpui_kit::px(960.), "Cookies is L");
    let view = cookies_view(&mut s);
    let listed = s.vcx.update(|_, cx| view.read(cx).cookies(cx));
    assert_eq!(listed.len(), 1);
    let cookie = &listed[0];
    assert_eq!(
        (
            cookie.name.as_str(),
            cookie.value.as_str(),
            cookie.path.as_str()
        ),
        ("sid", "abc", "/")
    );
    assert_eq!(cookie.domain, "127.0.0.1");
    assert_eq!(
        label(&mut s, ("cookie", 0usize)).as_deref(),
        Some("sid = abc · 127.0.0.1 · / · Session")
    );

    click(&mut s, "cookies-clear");
    assert!(jar(&mut s).is_empty());
    let listed = s.vcx.update(|_, cx| view.read(cx).cookies(cx).len());
    assert_eq!(listed, 0);
    assert!(label(&mut s, ("cookie", 0usize)).is_none());
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    assert!(!dialog_open(&mut s));

    // The Clear Cookies command, from the palette with the focus in the URL.
    send_set_cookie(&mut s, t);
    assert_eq!(jar(&mut s).len(), 1);
    press(&mut s, CommandId::FocusUrl);
    palette(&mut s, "Clear Cookies");
    assert!(jar(&mut s).is_empty());
}

/// Type `text` over what the form's field holds.
fn fill(s: &mut Setup, field: &str, text: &str) {
    let view = cookies_view(s);
    let input = s.vcx.update(|_, cx| view.read(cx).field(field)).unwrap();
    s.vcx.update(|window, cx| {
        input.update(cx, |i, cx| {
            i.set_value("", window, cx);
            i.focus(window, cx);
        });
        window.render_frame(cx);
    });
    s.vcx.simulate_input(text);
    s.vcx.run_until_parked();
}

fn field(s: &mut Setup, field: &str) -> String {
    let view = cookies_view(s);
    s.vcx.update(|_, cx| {
        let input = view.read(cx).field(field).unwrap();
        input.read(cx).value().to_string()
    })
}

#[gpui_kit::test]
fn cookies_are_added_changed_and_deleted(cx: &mut TestAppContext) {
    let mut s = open(cx, "", true);
    let t = focus_url(&mut s);
    s.model.update(s.vcx, |m, _| {
        m.ws.update_draft(t, |r| r.url = "http://localhost:3000/x".into())
    });
    palette(&mut s, "Cookies…");
    assert_eq!(
        label(&mut s, "cookies-empty").as_deref(),
        Some("No cookies")
    );

    // For the request's host, unless someone says otherwise.
    click(&mut s, "cookies-add");
    assert_eq!(field(&mut s, "domain"), "localhost");
    assert_eq!(field(&mut s, "path"), "/");
    click(&mut s, "cookie-save");
    assert_eq!(
        label(&mut s, "cookie-error").as_deref(),
        Some("A cookie needs a name")
    );
    fill(&mut s, "name", "sid");
    assert_eq!(label(&mut s, "cookie-error"), None);
    fill(&mut s, "value", "abc");
    fill(&mut s, "domain", ".Example.com");
    fill(&mut s, "expires", "tomorrow");
    click(&mut s, "cookie-secure");
    // Enter saves, and leaves the dialog open.
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert!(
        label(&mut s, "cookie-error")
            .unwrap()
            .starts_with("The expiry must")
    );
    fill(&mut s, "expires", "2099-12-31 18:00");
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert!(dialog_open(&mut s));
    assert_eq!(label(&mut s, "cookie-error"), None);
    assert_eq!(
        label(&mut s, ("cookie", 0usize)).as_deref(),
        Some("sid = abc · .example.com · / · 2099-12-31 18:00 · Secure")
    );

    // A click opens it; escape leaves the form, then the dialog.
    click(&mut s, ("cookie", 0usize));
    assert_eq!(field(&mut s, "expires"), "2099-12-31 18:00");
    fill(&mut s, "value", "lost");
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    assert!(dialog_open(&mut s));
    assert_eq!(jar(&mut s)[0].value, "abc");

    // Opening another cookie, and Done, save what was changed.
    click(&mut s, ("cookie", 0usize));
    fill(&mut s, "value", "new");
    click(&mut s, "cookies-add");
    assert_eq!(jar(&mut s)[0].value, "new");
    fill(&mut s, "name", "sid");
    fill(&mut s, "domain", "example.com");
    click(&mut s, "dialog-done");
    assert!(dialog_open(&mut s));
    let error = label(&mut s, "cookie-error").unwrap();
    assert!(error.starts_with("There is already"), "{error}");
    fill(&mut s, "name", "other");
    click(&mut s, "dialog-done");
    assert!(!dialog_open(&mut s));
    assert_eq!(jar(&mut s).len(), 2);

    palette(&mut s, "Cookies…");
    let view = cookies_view(&mut s);
    click(&mut s, "cookies-filter");
    s.vcx.simulate_input("OTH");
    s.vcx.run_until_parked();
    let listed = s.vcx.update(|_, cx| view.read(cx).cookies(cx));
    assert_eq!(listed.len(), 1);
    // Deleting one doesn't open it.
    click(&mut s, ("cookie-delete", 0usize));
    assert_eq!(label(&mut s, "cookie-form"), None);
    assert_eq!(jar(&mut s).len(), 1);
    assert_eq!(jar(&mut s)[0].name, "sid");
    assert_eq!(
        label(&mut s, "cookies-empty").as_deref(),
        Some("No cookie matches the filter")
    );
}

#[test]
fn env_and_cookie_commands_need_a_collection() {
    let none = Situation::default();
    let collection = Situation {
        has_collection: true,
        ..none.clone()
    };
    for id in [
        CommandId::SwitchEnvironment,
        CommandId::EditEnvironment,
        CommandId::NewEnvironment,
        CommandId::ClearRuntimeValues,
        CommandId::ShowCookies,
        CommandId::ClearCookies,
    ] {
        assert!(!applies(id, &none), "{id:?}");
        assert!(applies(id, &collection), "{id:?}");
    }
}

#[gpui_kit::test]
fn stale_env_edit_reloads(cx: &mut TestAppContext) {
    let s = open(cx, OVERRIDES, false);
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&events);
    let _sub = s.vcx.update(|_, cx| {
        cx.subscribe(&s.model, move |_, event: &ModelEvent, _| {
            if let ModelEvent::EnvEditFinished { result, .. } = event {
                sink.borrow_mut()
                    .push(result.as_ref().map_err(|e| e.to_string()).err());
            }
        })
    });
    let c = s.c;
    s.model.update(s.vcx, |m, cx| {
        let edit = EnvEdit::SetVar {
            scope: VarScope::Environment("local".into()),
            name: "email".into(),
            value: "queued@x".into(),
        };
        m.queue_env_edit(c, edit, cx);
        // A write on the UI thread lands while the queued one runs.
        m.ws.set_var(c, &VarScope::Collection, "other", "1".into())
            .unwrap();
    });
    s.vcx.run_until_parked();
    assert_eq!(
        *events.borrow(),
        [Some(WorkspaceError::StaleEnvEdit.to_string())]
    );
    // The reload brings in both writes, and the override is gone.
    let (email, other) = s.model.read_with(s.vcx, |m, _| {
        let rows = m.ws.env_rows(c, &VarScope::Environment("local".into()));
        let email = rows.into_iter().find(|r| r.name == "email").unwrap();
        let col = m.ws.env_rows(c, &VarScope::Collection);
        (email, col.into_iter().any(|r| r.name == "other"))
    });
    assert_eq!(
        (email.value.as_str(), email.runtime_override),
        ("queued@x", None)
    );
    assert!(other);
    assert!(!read(&s, ".local/state.toml").contains("runtime@x"));
}

#[gpui_kit::test]
fn env_edit_over_an_external_edit_is_refused_and_reloads(cx: &mut TestAppContext) {
    let s = open(cx, OVERRIDES, false);
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&events);
    let _sub = s.vcx.update(|_, cx| {
        cx.subscribe(&s.model, move |_, event: &ModelEvent, _| {
            if let ModelEvent::EnvEditFinished { result, .. } = event {
                sink.borrow_mut()
                    .push(result.as_ref().map_err(|e| e.to_string()).err());
            }
        })
    });
    // Another editor changes the environment file; the watcher hasn't
    // polled yet.
    let env = s.dir.path().join("environments/local.toml");
    let external =
        read(&s, "environments/local.toml").replace("[vars]\n", "[vars]\nadded = \"elsewhere\"\n");
    fs::write(&env, &external).unwrap();
    let c = s.c;
    s.model.update(s.vcx, |m, cx| {
        let edit = EnvEdit::SetVar {
            scope: VarScope::Environment("local".into()),
            name: "email".into(),
            value: "mine@x".into(),
        };
        m.queue_env_edit(c, edit, cx);
    });
    s.vcx.run_until_parked();
    let message = "environments/local.toml changed on disk; reloaded — please redo the edit";
    assert_eq!(*events.borrow(), [Some(message.to_string())]);
    assert_eq!(read(&s, "environments/local.toml"), external);
    // Reloaded: the external change shows, and the edit can be redone.
    let added = s.model.read_with(s.vcx, |m, _| {
        m.ws.env_rows(c, &VarScope::Environment("local".into()))
            .into_iter()
            .any(|r| r.name == "added")
    });
    assert!(added);
    let mut s = s;
    assert_eq!(
        label(&mut s, "notification-message").as_deref(),
        Some(format!("Couldn't change variables: {message}").as_str())
    );
    s.model.update(s.vcx, |m, cx| {
        let edit = EnvEdit::SetVar {
            scope: VarScope::Environment("local".into()),
            name: "email".into(),
            value: "mine@x".into(),
        };
        m.queue_env_edit(c, edit, cx);
    });
    s.vcx.run_until_parked();
    let text = read(&s, "environments/local.toml");
    assert!(
        text.contains("mine@x") && text.contains("elsewhere"),
        "{text}"
    );
}

#[gpui_kit::test]
fn quit_waits_for_queued_disk_work(cx: &mut TestAppContext) {
    let s = open(cx, OVERRIDES, false);
    let c = s.c;
    let state = s.dir.path().join(".local/state.toml");
    let env = s.dir.path().join("environments/local.toml");
    // What the disk holds at the moment the app exits.
    let at_exit = Rc::new(RefCell::new(None));
    let sink = Rc::clone(&at_exit);
    let (state_file, env_file) = (state.clone(), env.clone());
    let _sub = s.vcx.update(|_, cx| {
        cx.observe(&s.model, move |model, cx| {
            if model.read(cx).exited() && sink.borrow().is_none() {
                *sink.borrow_mut() = Some((
                    fs::read_to_string(&env_file).unwrap(),
                    fs::read_to_string(&state_file).unwrap(),
                ));
            }
        })
    });
    let (model, shell) = (s.model.clone(), s.shell.clone());
    s.vcx.update(|window, cx| {
        // The edit writes the environment file, then drops the override
        // from state.toml; both run after Quit.
        model.update(cx, |m, cx| {
            let edit = EnvEdit::SetVar {
                scope: VarScope::Environment("local".into()),
                name: "email".into(),
                value: "last@x".into(),
            };
            m.queue_env_edit(c, edit, cx);
        });
        shell.update(cx, |shell, cx| shell.request_quit(window, cx));
    });
    assert!(s.model.read_with(s.vcx, |m, _| m.quitting() && !m.exited()));
    s.vcx.run_until_parked();
    let (env_text, state_text) = at_exit.borrow().clone().expect("the app exits");
    assert!(env_text.contains("last@x"), "{env_text}");
    assert!(!state_text.contains("runtime@x"), "{state_text}");
}

/// Type `name` and `value` into the add row, then press Enter.
fn add_var(s: &mut Setup, name: &str, value: &str) {
    let editor = editor(s);
    s.vcx
        .update(|window, cx| editor.update(cx, |e, cx| e.focus_add_name(window, cx)));
    s.vcx.update(|window, cx| window.render_frame(cx));
    s.vcx.simulate_input(name);
    s.vcx
        .update(|window, cx| editor.update(cx, |e, cx| e.focus_add_value(window, cx)));
    s.vcx.update(|window, cx| window.render_frame(cx));
    s.vcx.run_until_parked();
    s.vcx.simulate_input(value);
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
}

#[gpui_kit::test]
fn add_row_secret_goes_straight_to_the_secrets_file(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    press(&mut s, CommandId::EditEnvironment);
    click(&mut s, ("env-add-secret", 0usize));
    let editor = editor(&mut s);
    assert!(s.vcx.update(|_, cx| editor.read(cx).add_value_masked(cx)));
    add_var(&mut s, "apiKey", "s3cr3t-value");
    let env_file = read(&s, "environments/local.toml");
    assert!(!env_file.contains("s3cr3t-value"), "{env_file}");
    assert!(env_file.contains(r#""apiKey""#), "{env_file}");
    assert!(read(&s, ".local/secrets/local.toml").contains("s3cr3t-value"));
    let (_, key) = row(&mut s, "apiKey");
    assert!(key.secret && key.masked);
    assert_eq!(key.value, "s3cr3t-value");
    // The toggle resets for the next variable.
    assert!(!s.vcx.update(|_, cx| editor.read(cx).add_value_masked(cx)));
    // The collection scope has no secrets, so no toggle.
    click(&mut s, ("env-row", 0usize));
    assert!(label(&mut s, ("env-add-secret", 0usize)).is_none());
}

#[gpui_kit::test]
fn add_row_rejects_an_existing_name(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    press(&mut s, CommandId::EditEnvironment);
    let before = read(&s, "environments/local.toml");
    add_var(&mut s, "email", "other@x");
    assert_eq!(read(&s, "environments/local.toml"), before);
    assert_eq!(row(&mut s, "email").1.value, "dev@example.com");
    assert_eq!(
        label(&mut s, "notification-message").as_deref(),
        Some("email already exists")
    );
}

fn list_rows(s: &mut Setup) -> Vec<EnvListRow> {
    let editor = editor(s);
    s.vcx.update(|_, cx| editor.read(cx).list_rows(cx))
}

#[gpui_kit::test]
fn list_shows_collection_then_environments_in_order(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    press(&mut s, CommandId::EditEnvironment);
    let env = |name: &str| VarScope::Environment(name.into());
    assert_eq!(
        list_rows(&mut s),
        [
            EnvListRow {
                scope: VarScope::Collection,
                active: false,
                selected: false,
            },
            EnvListRow {
                scope: env("local"),
                active: true,
                selected: true,
            },
            EnvListRow {
                scope: env("staging"),
                active: false,
                selected: false,
            },
        ]
    );
    // The active row says so to accessibility; the others give their name.
    assert_eq!(
        label(&mut s, ("env-row", 1usize)).as_deref(),
        Some("local, active")
    );
    assert_eq!(
        label(&mut s, ("env-row", 2usize)).as_deref(),
        Some("staging")
    );
    assert!(label(&mut s, "env-add-env").is_some());
    // The ⋯ is on the selected environment only; `Collection` has none.
    assert!(label(&mut s, ("env-row-more", 1usize)).is_some());
    assert!(label(&mut s, ("env-row-more", 0usize)).is_none());
    assert!(label(&mut s, ("env-row-more", 2usize)).is_none());
}

#[gpui_kit::test]
fn selecting_a_row_shows_its_variables_without_changing_active(cx: &mut TestAppContext) {
    let mut s = open(cx, OVERRIDES, false);
    press(&mut s, CommandId::EditEnvironment);
    click(&mut s, ("env-row", 2usize));
    let selected: Vec<_> = list_rows(&mut s)
        .into_iter()
        .filter(|r| r.selected)
        .map(|r| r.scope)
        .collect();
    assert_eq!(selected, [VarScope::Environment("staging".into())]);
    let names: Vec<_> = rows(&mut s).into_iter().map(|r| r.name).collect();
    let c = s.c;
    let expected: Vec<_> = s.model.read_with(s.vcx, |m, _| {
        m.ws.env_rows(c, &VarScope::Environment("staging".into()))
            .into_iter()
            .map(|r| r.name)
            .collect()
    });
    assert!(!expected.is_empty());
    assert_eq!(names, expected);
    assert_eq!(active_env(&mut s).as_deref(), Some("local"));

    click(&mut s, ("env-row", 0usize));
    let editor = editor(&mut s);
    let scope = s.vcx.update(|_, cx| editor.read(cx).scope().clone());
    assert_eq!(scope, VarScope::Collection);
    assert_eq!(active_env(&mut s).as_deref(), Some("local"));
}

#[gpui_kit::test]
fn list_shows_empty_line_without_environments(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    for name in ["local", "staging"] {
        fs::remove_file(s.dir.path().join(format!("environments/{name}.toml"))).unwrap();
    }
    let c = s.c;
    s.model
        .update(s.vcx, |m, cx| m.queue_reload(c, Vec::new(), cx));
    s.vcx.run_until_parked();
    press(&mut s, CommandId::EditEnvironment);
    let scopes: Vec<_> = list_rows(&mut s).into_iter().map(|r| r.scope).collect();
    assert_eq!(scopes, [VarScope::Collection]);
    assert_eq!(
        label(&mut s, "env-list-empty").as_deref(),
        Some("No environments yet")
    );
    assert!(label(&mut s, "env-add-env").is_some());
}

#[gpui_kit::test]
fn selecting_a_row_applies_what_was_typed_to_the_scope_it_was_typed_in(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    press(&mut s, CommandId::EditEnvironment);
    let (ix, _) = row(&mut s, "email");
    type_value(&mut s, ix, "typed@x");
    click(&mut s, ("env-row", 2usize));
    assert!(read(&s, "environments/local.toml").contains("typed@x"));
    assert!(!read(&s, "environments/staging.toml").contains("typed@x"));

    let editor = editor(&mut s);
    s.vcx
        .update(|window, cx| editor.update(cx, |e, cx| e.focus_add_name(window, cx)));
    s.vcx.update(|window, cx| window.render_frame(cx));
    s.vcx.simulate_input("region");
    s.vcx.run_until_parked();
    click(&mut s, ("env-row", 0usize));
    assert!(read(&s, "environments/staging.toml").contains("region"));
    assert!(!read(&s, "collection.toml").contains("region"));
}

// The inline name field (Add, Rename, Duplicate).

/// Draw, so focus changes (and so blurs) are noticed, then settle.
fn draw(s: &mut Setup) {
    s.vcx.update(|window, cx| window.render_frame(cx));
    s.vcx.run_until_parked();
}

fn name_field(s: &mut Setup) -> Option<NameField> {
    let editor = editor(s);
    s.vcx.update(|_, cx| editor.read(cx).name_field())
}

fn name_error(s: &mut Setup) -> Option<String> {
    let editor = editor(s);
    s.vcx.update(|_, cx| editor.read(cx).name_error())
}

fn name_text(s: &mut Setup) -> Option<String> {
    let editor = editor(s);
    s.vcx.update(|_, cx| {
        let input = editor.read(cx).name_input()?;
        Some(input.read(cx).value().to_string())
    })
}

fn selected_scope(s: &mut Setup) -> VarScope {
    let editor = editor(s);
    s.vcx.update(|_, cx| editor.read(cx).scope().clone())
}

fn exists(s: &Setup, rel: &str) -> bool {
    RelPath::from(rel).to_path(s.dir.path()).exists()
}

/// Open the dialog, click ＋ New Environment and type `name`.
fn start_add(s: &mut Setup, name: &str) {
    press(s, CommandId::EditEnvironment);
    click(s, "env-add-env");
    draw(s);
    s.vcx.simulate_input(name);
    s.vcx.run_until_parked();
}

/// Run `f` on the open editor.
fn with_editor(
    s: &mut Setup,
    f: impl FnOnce(&mut EnvEditor, &mut gpui_kit::Window, &mut gpui_kit::Context<EnvEditor>),
) {
    let editor = editor(s);
    s.vcx
        .update(|window, cx| editor.update(cx, |e, cx| f(e, window, cx)));
    draw(s);
}

fn enter(s: &mut Setup) {
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    draw(s);
}

#[gpui_kit::test]
fn add_creates_and_selects_without_activating(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    start_add(&mut s, "qa");
    assert_eq!(name_field(&mut s), Some(NameField::Add));
    assert_eq!(
        label(&mut s, "env-name-input").as_deref(),
        Some("New environment name")
    );
    enter(&mut s);
    assert!(exists(&s, "environments/qa.toml"));
    assert_eq!(name_field(&mut s), None);
    assert_eq!(selected_scope(&mut s), VarScope::Environment("qa".into()));
    assert_eq!(active_env(&mut s).as_deref(), Some("local"));
    let editor = editor(&mut s);
    assert!(
        s.vcx
            .update(|window, cx| editor.read(cx).add_name_focused(window, cx))
    );
}

#[gpui_kit::test]
fn add_taken_shows_note_and_keeps_field(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    start_add(&mut s, "LOCAL");
    enter(&mut s);
    let message = "An environment named “LOCAL” already exists.";
    assert_eq!(name_error(&mut s).as_deref(), Some(message));
    assert_eq!(label(&mut s, "env-name-error").as_deref(), Some(message));
    assert_eq!(name_field(&mut s), Some(NameField::Add));
    assert_eq!(name_text(&mut s).as_deref(), Some("LOCAL"));
    let envs = fs::read_dir(s.dir.path().join("environments")).unwrap();
    assert_eq!(envs.count(), 2);
    // Typing clears nothing until the next try, which shows its own error.
    s.vcx.simulate_keystrokes("secondary-a");
    s.vcx.simulate_input("  ");
    enter(&mut s);
    assert_eq!(name_error(&mut s).as_deref(), Some("Enter a name."));
}

#[gpui_kit::test]
fn blur_commits_valid_and_keeps_invalid(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    start_add(&mut s, "qa");
    click(&mut s, ("env-value", 0usize));
    draw(&mut s);
    assert!(exists(&s, "environments/qa.toml"));
    assert_eq!(name_field(&mut s), None);

    click(&mut s, "env-add-env");
    draw(&mut s);
    s.vcx.simulate_input(".x");
    s.vcx.run_until_parked();
    click(&mut s, ("env-row", 0usize));
    draw(&mut s);
    assert_eq!(name_field(&mut s), Some(NameField::Add));
    assert_eq!(
        name_error(&mut s).as_deref(),
        Some("Names can't contain / or \\ or start with a dot.")
    );
    assert_eq!(name_text(&mut s).as_deref(), Some(".x"));
}

#[gpui_kit::test]
fn done_commits_valid_name_and_keeps_invalid(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    start_add(&mut s, "qa");
    click(&mut s, "dialog-done");
    draw(&mut s);
    assert!(exists(&s, "environments/qa.toml"));
    assert!(!dialog_open(&mut s));

    // A refused name keeps the field, and the dialog, open with its note.
    start_add(&mut s, "LOCAL");
    click(&mut s, "dialog-done");
    draw(&mut s);
    assert!(dialog_open(&mut s));
    assert_eq!(name_field(&mut s), Some(NameField::Add));
    assert_eq!(
        name_error(&mut s).as_deref(),
        Some("An environment named “LOCAL” already exists.")
    );
    assert_eq!(label(&mut s, "notification-message"), None);
    // Fixed, Done commits it and closes.
    s.vcx.simulate_keystrokes("secondary-a");
    s.vcx.simulate_input("prod");
    s.vcx.run_until_parked();
    click(&mut s, "dialog-done");
    draw(&mut s);
    assert!(exists(&s, "environments/prod.toml"));
    assert!(!dialog_open(&mut s));
}

#[gpui_kit::test]
fn done_closes_an_empty_add_and_an_unchanged_rename(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    start_add(&mut s, "");
    click(&mut s, "dialog-done");
    draw(&mut s);
    assert!(!dialog_open(&mut s));

    press(&mut s, CommandId::EditEnvironment);
    with_editor(&mut s, |e, window, cx| {
        e.start_rename("staging", window, cx)
    });
    click(&mut s, "dialog-done");
    draw(&mut s);
    assert!(!dialog_open(&mut s));
    let envs = fs::read_dir(s.dir.path().join("environments")).unwrap();
    assert_eq!(envs.count(), 2);
}

#[gpui_kit::test]
fn env_op_failure_without_the_dialog_is_toasted(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    let c = s.c;
    // Refused by name, with no field to show the note under.
    s.model.update(s.vcx, |m, cx| {
        let edit = EnvEdit::AddEnvironment {
            name: "local".into(),
        };
        m.queue_env_edit(c, edit, cx);
    });
    s.vcx.run_until_parked();
    assert_eq!(
        label(&mut s, "notification-message").as_deref(),
        Some("Couldn't change variables: An environment named “local” already exists.")
    );
}

#[gpui_kit::test]
fn delete_failing_after_the_dialog_closed_is_toasted(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    press(&mut s, CommandId::EditEnvironment);
    let external = format!(
        "{}# edited elsewhere\n",
        read(&s, "environments/local.toml")
    );
    fs::write(s.dir.path().join("environments/local.toml"), &external).unwrap();
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    draw(&mut s);
    assert!(!dialog_open(&mut s));
    let c = s.c;
    s.model.update(s.vcx, |m, cx| {
        let edit = EnvEdit::DeleteEnvironment {
            name: "local".into(),
        };
        m.queue_env_edit(c, edit, cx);
    });
    s.vcx.run_until_parked();
    let toast = label(&mut s, "notification-message").unwrap_or_default();
    assert!(toast.starts_with("Couldn't change variables: "), "{toast}");
    assert_eq!(read(&s, "environments/local.toml"), external);
}

#[gpui_kit::test]
fn blur_on_empty_add_cancels(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    start_add(&mut s, "");
    assert_eq!(name_field(&mut s), Some(NameField::Add));
    click(&mut s, ("env-row", 2usize));
    draw(&mut s);
    assert_eq!(name_field(&mut s), None);
    assert_eq!(name_error(&mut s), None);
    assert_eq!(
        selected_scope(&mut s),
        VarScope::Environment("staging".into())
    );
    let envs = fs::read_dir(s.dir.path().join("environments")).unwrap();
    assert_eq!(envs.count(), 2);
}

#[gpui_kit::test]
fn esc_cancels_rename(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    press(&mut s, CommandId::EditEnvironment);
    with_editor(&mut s, |e, window, cx| {
        e.start_rename("staging", window, cx)
    });
    assert_eq!(
        name_field(&mut s),
        Some(NameField::Rename("staging".into()))
    );
    assert_eq!(
        label(&mut s, "env-name-input").as_deref(),
        Some("Rename environment")
    );
    s.vcx.simulate_input("prod");
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    draw(&mut s);
    assert_eq!(name_field(&mut s), None);
    assert!(dialog_open(&mut s));
    assert!(exists(&s, "environments/staging.toml"));
    assert!(!exists(&s, "environments/prod.toml"));
}

#[gpui_kit::test]
fn remove_leftovers_link_clears_and_allows_add(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    // Left by an earlier `qa`, and loaded with the collection.
    fs::write(
        s.dir.path().join(".local/secrets/qa.toml"),
        "token = \"old\"\n",
    )
    .unwrap();
    let c = s.c;
    s.model
        .update(s.vcx, |m, cx| m.queue_reload(c, Vec::new(), cx));
    s.vcx.run_until_parked();
    start_add(&mut s, "qa");
    enter(&mut s);
    assert_eq!(
        name_error(&mut s).as_deref(),
        Some("Leftover files for “qa” exist from an earlier environment.")
    );
    assert!(label(&mut s, "env-remove-leftovers").is_some());
    click(&mut s, "env-remove-leftovers");
    draw(&mut s);
    assert!(!exists(&s, ".local/secrets/qa.toml"));
    assert_eq!(name_error(&mut s), None);
    assert_eq!(name_field(&mut s), Some(NameField::Add));
    enter(&mut s);
    assert!(exists(&s, "environments/qa.toml"));
    assert_eq!(name_field(&mut s), None);
    assert_eq!(selected_scope(&mut s), VarScope::Environment("qa".into()));
}

#[gpui_kit::test]
fn remove_leftovers_link_removes_them_by_their_name_on_disk(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    fs::write(
        s.dir.path().join(".local/secrets/qa.toml"),
        "token = \"old\"\n",
    )
    .unwrap();
    let c = s.c;
    s.model
        .update(s.vcx, |m, cx| m.queue_reload(c, Vec::new(), cx));
    s.vcx.run_until_parked();
    start_add(&mut s, "QA");
    enter(&mut s);
    assert_eq!(
        name_error(&mut s).as_deref(),
        Some("Leftover files for “qa” exist from an earlier environment.")
    );
    click(&mut s, "env-remove-leftovers");
    draw(&mut s);
    assert!(label(&mut s, "env-op-error").is_none());
    assert_eq!(name_error(&mut s), None);
    let secrets = fs::read_dir(s.dir.path().join(".local/secrets")).unwrap();
    assert_eq!(secrets.count(), 1);
    enter(&mut s);
    assert!(exists(&s, "environments/QA.toml"));
    assert_eq!(name_field(&mut s), None);
}

#[gpui_kit::test]
fn rename_via_field_keeps_selection_and_active(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    press(&mut s, CommandId::EditEnvironment);
    with_editor(&mut s, |e, window, cx| e.start_rename("local", window, cx));
    assert_eq!(name_text(&mut s).as_deref(), Some("local"));
    s.vcx.simulate_input("dev");
    enter(&mut s);
    assert!(exists(&s, "environments/dev.toml"));
    assert!(!exists(&s, "environments/local.toml"));
    assert_eq!(name_field(&mut s), None);
    assert_eq!(selected_scope(&mut s), VarScope::Environment("dev".into()));
    assert_eq!(active_env(&mut s).as_deref(), Some("dev"));
    assert!(rows(&mut s).iter().any(|r| r.name == "email"));

    // Unchanged: blur just closes the field.
    with_editor(&mut s, |e, window, cx| e.start_rename("dev", window, cx));
    click(&mut s, ("env-row", 0usize));
    draw(&mut s);
    assert_eq!(name_field(&mut s), None);
    assert_eq!(name_error(&mut s), None);
}

#[gpui_kit::test]
fn duplicate_prefills_copy_name(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    press(&mut s, CommandId::EditEnvironment);
    with_editor(&mut s, |e, window, cx| {
        e.start_duplicate("local", window, cx)
    });
    assert_eq!(
        name_field(&mut s),
        Some(NameField::Duplicate("local".into()))
    );
    assert_eq!(name_text(&mut s).as_deref(), Some("local copy"));
    let editor = editor(&mut s);
    let range = s.vcx.update(|_, cx| {
        let input = editor.read(cx).name_input().unwrap();
        input.read(cx).selected_range()
    });
    assert_eq!(range, 0.."local copy".len());
    enter(&mut s);
    assert!(exists(&s, "environments/local copy.toml"));
    let scopes: Vec<_> = list_rows(&mut s).into_iter().map(|r| r.scope).collect();
    let env = |name: &str| VarScope::Environment(name.into());
    assert_eq!(
        scopes,
        [
            VarScope::Collection,
            env("local"),
            env("local copy"),
            env("staging")
        ]
    );
    assert_eq!(selected_scope(&mut s), env("local copy"));
    assert_eq!(active_env(&mut s).as_deref(), Some("local"));
}

#[gpui_kit::test]
fn op_failure_shows_error_and_keeps_field(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    let col = s.dir.path().join("collection.toml");
    let external = format!("{}# edited elsewhere\n", read(&s, "collection.toml"));
    fs::write(&col, &external).unwrap();
    start_add(&mut s, "qa");
    enter(&mut s);
    assert!(label(&mut s, "env-op-error").is_some());
    assert_eq!(name_field(&mut s), Some(NameField::Add));
    assert_eq!(name_text(&mut s).as_deref(), Some("qa"));
    assert!(!exists(&s, "environments/qa.toml"));
    // The note is the only report: no toast as well.
    assert_eq!(label(&mut s, "notification-message"), None);
    // Esc closes the field and the error.
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    draw(&mut s);
    assert_eq!(name_field(&mut s), None);
    assert!(label(&mut s, "env-op-error").is_none());
}

#[gpui_kit::test]
fn new_environment_command_starts_add(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    palette(&mut s, "New Environment");
    assert!(dialog_open(&mut s));
    assert_eq!(name_field(&mut s), Some(NameField::Add));
    s.vcx.simulate_input("qa");
    enter(&mut s);
    assert!(exists(&s, "environments/qa.toml"));
}

// The row menu, Set Active and Delete.

/// Right-click list row `ix` once it stays put.
fn right_click(s: &mut Setup, ix: usize) {
    let id = gpui_kit::ElementId::from(("env-row", ix));
    wait_until_still(s, &id);
    s.vcx.update(|window, cx| window.right_click(id, cx));
    s.vcx.run_until_parked();
}

/// The open menu's item labels, top to bottom (separators skipped); `None`
/// when no menu is open.
fn menu_items(s: &mut Setup) -> Option<Vec<String>> {
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find("popup-menu")?;
        Some(
            (0..12usize)
                .filter_map(|ix| {
                    window
                        .within("popup-menu")
                        .try_find(ix)
                        .and_then(|e| e.label().map(str::to_string))
                })
                .collect(),
        )
    })
}

/// Click the open menu's item labelled `label`.
fn menu_click(s: &mut Setup, label: &str) {
    let ix = s.vcx.update(|window, cx| {
        window.render_frame(cx);
        (0..12usize)
            .find(|ix| {
                window
                    .within("popup-menu")
                    .try_find(*ix)
                    .and_then(|e| e.label().map(str::to_string))
                    .as_deref()
                    == Some(label)
            })
            .unwrap_or_else(|| panic!("no menu item {label}"))
    });
    s.vcx
        .update(|window, cx| window.within("popup-menu").click(ix, cx));
    s.vcx.run_until_parked();
    draw(s);
}

#[test]
fn delete_env_prompt_copy() {
    let first = "Delete the environment “local”? Its variables, local secrets and captured \
                 values will be removed. Local secrets can't be recovered.";
    let active = "Requests will be sent with no environment until you pick another.";
    assert_eq!(
        delete_env_prompt("local", true),
        format!("{first}\n\n{active}")
    );
    assert_eq!(
        delete_env_prompt("staging", false),
        "Delete the environment “staging”? Its variables, local secrets and captured \
         values will be removed. Local secrets can't be recovered."
    );
}

#[gpui_kit::test]
fn delete_flow_removes_and_selects_next(cx: &mut TestAppContext) {
    let mut s = open(cx, OVERRIDES, false);
    press(&mut s, CommandId::EditEnvironment);
    with_editor(&mut s, |e, window, cx| {
        e.confirm_delete("local", window, cx)
    });
    assert_eq!(
        label(&mut s, "env-delete-message"),
        Some(delete_env_prompt("local", true))
    );
    // Nothing goes before the user confirms.
    assert!(exists(&s, "environments/local.toml"));
    click(&mut s, "confirm");
    draw(&mut s);
    assert!(!exists(&s, "environments/local.toml"));
    assert!(!exists(&s, ".local/secrets/local.toml"));
    assert_eq!(runtime_env(&mut s, "local"), None);
    assert_eq!(active_env(&mut s), None);
    assert!(dialog_open(&mut s));
    let scopes: Vec<_> = list_rows(&mut s).into_iter().map(|r| r.scope).collect();
    let env = |name: &str| VarScope::Environment(name.into());
    assert_eq!(scopes, [VarScope::Collection, env("staging")]);
    assert_eq!(selected_scope(&mut s), env("staging"));

    // The last one goes: `Collection` is selected.
    with_editor(&mut s, |e, window, cx| {
        e.confirm_delete("staging", window, cx)
    });
    assert_eq!(
        label(&mut s, "env-delete-message"),
        Some(delete_env_prompt("staging", false))
    );
    click(&mut s, "confirm");
    draw(&mut s);
    assert!(!exists(&s, "environments/staging.toml"));
    assert_eq!(selected_scope(&mut s), VarScope::Collection);
}

#[gpui_kit::test]
fn delete_last_selects_previous(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    press(&mut s, CommandId::EditEnvironment);
    click(&mut s, ("env-row", 2usize));
    right_click(&mut s, 2);
    menu_click(&mut s, "Delete…");
    click(&mut s, "confirm");
    draw(&mut s);
    assert!(!exists(&s, "environments/staging.toml"));
    assert_eq!(active_env(&mut s).as_deref(), Some("local"));
    assert_eq!(
        selected_scope(&mut s),
        VarScope::Environment("local".into())
    );
}

#[gpui_kit::test]
fn delete_failure_shows_note_and_keeps_environment(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    press(&mut s, CommandId::EditEnvironment);
    let external = format!(
        "{}# edited elsewhere\n",
        read(&s, "environments/local.toml")
    );
    fs::write(s.dir.path().join("environments/local.toml"), &external).unwrap();
    with_editor(&mut s, |e, window, cx| {
        e.confirm_delete("local", window, cx)
    });
    click(&mut s, "confirm");
    draw(&mut s);
    assert!(label(&mut s, "env-op-error").is_some());
    assert_eq!(label(&mut s, "notification-message"), None);
    assert_eq!(read(&s, "environments/local.toml"), external);
    assert!(
        list_rows(&mut s)
            .iter()
            .any(|r| r.scope == VarScope::Environment("local".into()))
    );
}

#[gpui_kit::test]
fn set_active_from_menu(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    press(&mut s, CommandId::EditEnvironment);
    // Hidden on the active environment.
    right_click(&mut s, 1);
    assert_eq!(
        menu_items(&mut s).unwrap(),
        ["Rename…", "Duplicate…", "Move Up", "Move Down", "Delete…"]
    );
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();

    right_click(&mut s, 2);
    assert_eq!(
        menu_items(&mut s).unwrap(),
        [
            "Rename…",
            "Duplicate…",
            "Set Active",
            "Move Up",
            "Move Down",
            "Delete…"
        ]
    );
    menu_click(&mut s, "Set Active");
    assert_eq!(active_env(&mut s).as_deref(), Some("staging"));
    let state = read(&s, ".local/state.toml");
    assert!(state.contains(r#"active_env = "staging""#), "{state}");
    assert!(dialog_open(&mut s));
}

#[gpui_kit::test]
fn collection_row_has_no_menu(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    press(&mut s, CommandId::EditEnvironment);
    right_click(&mut s, 0);
    assert_eq!(menu_items(&mut s), None);
}

#[gpui_kit::test]
fn more_button_opens_the_menu(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    press(&mut s, CommandId::EditEnvironment);
    click(&mut s, ("env-row-more", 1usize));
    menu_click(&mut s, "Rename…");
    assert_eq!(name_field(&mut s), Some(NameField::Rename("local".into())));

    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    click(&mut s, ("env-row-more", 1usize));
    menu_click(&mut s, "Duplicate…");
    assert_eq!(
        name_field(&mut s),
        Some(NameField::Duplicate("local".into()))
    );
}

#[gpui_kit::test]
fn menu_moves_environment(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    press(&mut s, CommandId::EditEnvironment);
    let order = |s: &mut Setup| -> Vec<VarScope> {
        list_rows(s).into_iter().skip(1).map(|r| r.scope).collect()
    };
    let env = |name: &str| VarScope::Environment(name.into());
    // Move Up is disabled on the first, so clicking it does nothing.
    right_click(&mut s, 1);
    menu_click(&mut s, "Move Up");
    assert_eq!(order(&mut s), [env("local"), env("staging")]);
    assert!(!read(&s, "collection.toml").contains("environments"));
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();

    right_click(&mut s, 1);
    menu_click(&mut s, "Move Down");
    assert_eq!(order(&mut s), [env("staging"), env("local")]);
    assert_eq!(active_env(&mut s).as_deref(), Some("local"));

    right_click(&mut s, 2);
    menu_click(&mut s, "Move Up");
    assert_eq!(order(&mut s), [env("local"), env("staging")]);
}

#[gpui_kit::test]
fn move_failure_shows_note(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    press(&mut s, CommandId::EditEnvironment);
    let external = format!("{}# edited elsewhere\n", read(&s, "collection.toml"));
    fs::write(s.dir.path().join("collection.toml"), &external).unwrap();
    right_click(&mut s, 1);
    menu_click(&mut s, "Move Down");
    assert!(label(&mut s, "env-op-error").is_some());
    assert_eq!(label(&mut s, "notification-message"), None);
    assert_eq!(read(&s, "collection.toml"), external);
}

// Keyboard and drag in the list.

/// `mac` on macOS, `other` elsewhere.
fn os_key(mac: &'static str, other: &'static str) -> &'static str {
    if cfg!(target_os = "macos") {
        mac
    } else {
        other
    }
}

/// Press `keys` and draw.
fn keys(s: &mut Setup, keys: &str) {
    s.vcx.simulate_keystrokes(keys);
    s.vcx.run_until_parked();
    draw(s);
}

/// The environments as listed, top to bottom.
fn env_order(s: &mut Setup) -> Vec<String> {
    list_rows(s)
        .into_iter()
        .filter_map(|r| match r.scope {
            VarScope::Environment(e) => Some(e),
            VarScope::Collection => None,
        })
        .collect()
}

/// Open the dialog and focus the list by clicking environment row `ix`.
fn focus_list_on(s: &mut Setup, ix: usize) {
    press(s, CommandId::EditEnvironment);
    click(s, ("env-row", ix));
    draw(s);
}

#[gpui_kit::test]
fn keyboard_moves_selection(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    focus_list_on(&mut s, 1);
    keys(&mut s, "down");
    assert_eq!(
        selected_scope(&mut s),
        VarScope::Environment("staging".into())
    );
    // Past the end, nothing changes.
    keys(&mut s, "down");
    assert_eq!(
        selected_scope(&mut s),
        VarScope::Environment("staging".into())
    );
    keys(&mut s, "up up");
    assert_eq!(selected_scope(&mut s), VarScope::Collection);
    assert_eq!(active_env(&mut s).as_deref(), Some("local"));
}

#[gpui_kit::test]
fn enter_starts_rename(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    focus_list_on(&mut s, 1);
    keys(&mut s, "enter");
    assert_eq!(name_field(&mut s), Some(NameField::Rename("local".into())));
    assert!(dialog_open(&mut s));

    keys(&mut s, "escape");
    assert_eq!(name_field(&mut s), None);
    keys(&mut s, "down f2");
    assert_eq!(
        name_field(&mut s),
        Some(NameField::Rename("staging".into()))
    );
}

#[gpui_kit::test]
fn cmd_backspace_opens_delete_confirmation(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    focus_list_on(&mut s, 2);
    keys(&mut s, os_key("cmd-backspace", "ctrl-delete"));
    assert_eq!(
        label(&mut s, "env-delete-message"),
        Some(delete_env_prompt("staging", false))
    );
    assert!(exists(&s, "environments/staging.toml"));
}

#[gpui_kit::test]
fn alt_cmd_down_moves_environment(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    focus_list_on(&mut s, 1);
    keys(&mut s, os_key("alt-cmd-down", "ctrl-alt-down"));
    assert_eq!(env_order(&mut s), ["staging", "local"]);
    assert_eq!(active_env(&mut s).as_deref(), Some("local"));
    // The moved environment stays selected, so it can keep moving.
    assert_eq!(
        selected_scope(&mut s),
        VarScope::Environment("local".into())
    );
    keys(&mut s, os_key("alt-cmd-up", "ctrl-alt-up"));
    assert_eq!(env_order(&mut s), ["local", "staging"]);
}

#[gpui_kit::test]
fn move_up_disabled_on_first(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    focus_list_on(&mut s, 1);
    let c = s.c;
    let fingerprint = |s: &mut Setup| {
        s.model.read_with(s.vcx, |m, _| {
            let open = m.ws.collection(c).unwrap();
            open.collection
                .fingerprint(&RelPath::from("collection.toml"))
        })
    };
    let before = (fingerprint(&mut s), read(&s, "collection.toml"));
    s.vcx.update(|window, cx| {
        window.dispatch_action(Box::new(zinne_app::actions::EnvListMoveUp), cx)
    });
    s.vcx.run_until_parked();
    draw(&mut s);
    assert_eq!((fingerprint(&mut s), read(&s, "collection.toml")), before);
    assert_eq!(env_order(&mut s), ["local", "staging"]);
}

#[gpui_kit::test]
fn drag_reorders(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    press(&mut s, CommandId::EditEnvironment);
    wait_until_still(&mut s, &gpui_kit::ElementId::from(("env-row", 2usize)));
    // `staging` onto the top half of `local`: it lands above it.
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        let from = window.find(("env-row", 2usize)).bounds().center();
        let to = window.find(("env-row", 1usize)).bounds();
        let to = gpui_kit::point(to.center().x, to.top() + gpui_kit::px(2.));
        window.drag(from, to, cx);
    });
    s.vcx.run_until_parked();
    draw(&mut s);
    assert_eq!(env_order(&mut s), ["staging", "local"]);
    assert_eq!(active_env(&mut s).as_deref(), Some("local"));

    // Dropped on `Collection`, a row goes first, never above it.
    with_editor(&mut s, |e, _, cx| e.drop_env("local", 0, cx));
    assert_eq!(env_order(&mut s), ["local", "staging"]);
    with_editor(&mut s, |e, _, cx| e.drop_env("local", 2, cx));
    assert_eq!(env_order(&mut s), ["staging", "local"]);
}

#[gpui_kit::test]
fn drop_keeps_place_among_broken_environments(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    // `broken` fails to load, so the list doesn't show it; it sits between
    // `local` and `staging` in the order.
    fs::write(s.dir.path().join("environments/broken.toml"), "not = [toml").unwrap();
    let meta = read(&s, "collection.toml");
    fs::write(
        s.dir.path().join("collection.toml"),
        format!("environments = [\"local\", \"broken\", \"staging\"]\n{meta}"),
    )
    .unwrap();
    let c = s.c;
    s.model
        .update(s.vcx, |m, cx| m.queue_reload(c, Vec::new(), cx));
    s.vcx.run_until_parked();
    press(&mut s, CommandId::EditEnvironment);
    assert_eq!(env_order(&mut s), ["local", "staging"]);
    with_editor(&mut s, |e, _, cx| e.drop_env("staging", 0, cx));
    assert_eq!(env_order(&mut s), ["staging", "local"]);
    let order = s.model.read_with(s.vcx, |m, _| {
        m.ws.collection(c).unwrap().collection.environment_order()
    });
    assert_eq!(order, ["staging", "local", "broken"]);
}

#[gpui_kit::test]
fn list_keys_do_nothing_while_typing_a_name(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    focus_list_on(&mut s, 1);
    keys(&mut s, "enter");
    assert_eq!(name_field(&mut s), Some(NameField::Rename("local".into())));
    for key in [
        os_key("alt-cmd-down", "ctrl-alt-down"),
        os_key("cmd-backspace", "ctrl-delete"),
        "down",
        "up",
        "f2",
        "shift-f10",
    ] {
        keys(&mut s, key);
        assert_eq!(env_order(&mut s), ["local", "staging"], "{key}");
        assert_eq!(
            name_field(&mut s),
            Some(NameField::Rename("local".into())),
            "{key}"
        );
        assert_eq!(label(&mut s, "env-delete-message"), None, "{key}");
        assert_eq!(menu_items(&mut s), None, "{key}");
        assert_eq!(
            selected_scope(&mut s),
            VarScope::Environment("local".into()),
            "{key}"
        );
    }
}

#[gpui_kit::test]
fn menu_item_runs_its_operation_once(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    // Every move that runs, whether or not it changes the order: a second
    // run of the same item would show up here even where it is a no-op.
    let moves = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&moves);
    let _sub = s.vcx.update(|_, cx| {
        cx.subscribe(&s.model, move |_, event: &ModelEvent, _| {
            if let ModelEvent::EnvEditFinished {
                edit: edit @ EnvEdit::MoveEnvironment { .. },
                ..
            } = event
            {
                sink.borrow_mut().push(edit.clone());
            }
        })
    });
    press(&mut s, CommandId::EditEnvironment);
    right_click(&mut s, 1);
    menu_click(&mut s, "Move Down");
    assert_eq!(env_order(&mut s), ["staging", "local"]);
    assert_eq!(
        *moves.borrow(),
        [EnvEdit::MoveEnvironment {
            name: "local".into(),
            to_index: 1,
        }]
    );
}

#[gpui_kit::test]
fn shift_f10_opens_the_row_menu(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    focus_list_on(&mut s, 2);
    keys(&mut s, "shift-f10");
    assert_eq!(
        menu_items(&mut s).unwrap(),
        [
            "Rename…",
            "Duplicate…",
            "Set Active",
            "Move Up",
            "Move Down",
            "Delete…"
        ]
    );
    menu_click(&mut s, "Move Up");
    assert_eq!(env_order(&mut s), ["staging", "local"]);
    assert_eq!(menu_items(&mut s), None);

    // `Collection` has no menu.
    keys(&mut s, "up up");
    assert_eq!(selected_scope(&mut s), VarScope::Collection);
    keys(&mut s, "shift-f10");
    assert_eq!(menu_items(&mut s), None);
}

// Palette commands that show their target.

/// The open palette's rows.
fn palette_rows(s: &mut Setup) -> Vec<PaletteRow> {
    let shell = s.shell.clone();
    s.vcx.update(|_, cx| {
        let palette = shell.read(cx).palette().expect("palette open");
        palette.read(cx).rows(cx)
    })
}

/// The detail shown on the palette's rows for Rename, Duplicate and Delete
/// Environment, and whether they are enabled.
fn env_command_rows(s: &mut Setup) -> Vec<(Option<String>, bool)> {
    let rows = palette_rows(s);
    [
        CommandId::RenameEnvironment,
        CommandId::DuplicateEnvironment,
        CommandId::DeleteEnvironment,
    ]
    .into_iter()
    .map(|id| {
        let row = rows.iter().find(|r| r.id == id).unwrap();
        (row.detail.as_ref().map(|d| d.to_string()), row.enabled)
    })
    .collect()
}

#[gpui_kit::test]
fn palette_env_commands_show_target(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    press(&mut s, CommandId::CommandPalette);
    let local = (Some("local".to_string()), true);
    assert_eq!(
        env_command_rows(&mut s),
        [local.clone(), local.clone(), local]
    );
    let rows = palette_rows(&mut s);
    let new = rows
        .iter()
        .find(|r| r.id == CommandId::NewEnvironment)
        .unwrap();
    assert_eq!(new.detail, None);
    assert!(new.enabled);
    // The name is drawn on the row.
    s.vcx.simulate_input("Delete Environment");
    s.vcx.run_until_parked();
    assert_eq!(palette_rows(&mut s)[0].id, CommandId::DeleteEnvironment);
    assert_eq!(
        label(&mut s, ("palette-detail", 0usize)).as_deref(),
        Some("local")
    );
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();

    // With the dialog open, its selection is the target, even when it isn't
    // the active environment. (Global keys don't reach the shell from inside
    // a dialog, so this is checked on the rule itself.)
    press(&mut s, CommandId::EditEnvironment);
    let target = |s: &mut Setup| {
        let (editor, model) = (editor(s), s.model.clone());
        s.vcx
            .update(|_, cx| env_target(&model.read(cx).ws, Some(editor.read(cx))))
    };
    assert_eq!(target(&mut s).as_deref(), Some("local"));
    with_editor(&mut s, |e, window, cx| {
        e.select(&VarScope::Environment("staging".into()), window, cx);
    });
    assert_eq!(target(&mut s).as_deref(), Some("staging"));
    // The collection's own scope is no environment.
    with_editor(&mut s, |e, window, cx| {
        e.select(&VarScope::Collection, window, cx);
    });
    assert_eq!(target(&mut s), None);

    // Once the dialog is closed, the active environment is the target again.
    click(&mut s, "dialog-done");
    assert!(!dialog_open(&mut s));
    press(&mut s, CommandId::CommandPalette);
    let local = (Some("local".to_string()), true);
    assert_eq!(
        env_command_rows(&mut s),
        [local.clone(), local.clone(), local]
    );
}

#[test]
fn env_commands_disabled_without_target() {
    let collection = Situation {
        has_collection: true,
        ..Situation::default()
    };
    let target = Situation {
        env_target: Some("local".into()),
        ..collection.clone()
    };
    for id in [
        CommandId::RenameEnvironment,
        CommandId::DuplicateEnvironment,
        CommandId::DeleteEnvironment,
    ] {
        assert!(!applies(id, &collection), "{id:?}");
        assert!(applies(id, &target), "{id:?}");
    }
}

#[gpui_kit::test]
fn palette_env_commands_disabled_with_no_environment(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    let c = s.c;
    s.model.update(s.vcx, |m, cx| m.set_active_env(c, None, cx));
    s.vcx.run_until_parked();
    press(&mut s, CommandId::CommandPalette);
    assert_eq!(env_command_rows(&mut s), vec![(None, false); 3]);
}

#[gpui_kit::test]
fn palette_rename_environment_opens_rename_field(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    palette(&mut s, "Rename Environment");
    assert!(dialog_open(&mut s));
    assert_eq!(
        selected_scope(&mut s),
        VarScope::Environment("local".into())
    );
    assert_eq!(name_field(&mut s), Some(NameField::Rename("local".into())));
    s.vcx.simulate_input("dev");
    enter(&mut s);
    assert!(exists(&s, "environments/dev.toml"));
}

#[gpui_kit::test]
fn palette_duplicate_environment_opens_copy_field(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    palette(&mut s, "Duplicate Environment");
    assert!(dialog_open(&mut s));
    assert_eq!(
        name_field(&mut s),
        Some(NameField::Duplicate("local".into()))
    );
    assert_eq!(name_text(&mut s).as_deref(), Some("local copy"));
    enter(&mut s);
    assert!(exists(&s, "environments/local copy.toml"));
}

#[gpui_kit::test]
fn palette_delete_environment_asks_first(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    palette(&mut s, "Delete Environment");
    assert_eq!(
        label(&mut s, "env-delete-message"),
        Some(delete_env_prompt("local", true))
    );
    click(&mut s, "confirm");
    draw(&mut s);
    assert!(!exists(&s, "environments/local.toml"));
    // The Environments dialog stays open under the confirmation.
    assert!(dialog_open(&mut s));
    assert_eq!(
        selected_scope(&mut s),
        VarScope::Environment("staging".into())
    );
}

fn preview(s: &mut Setup) -> zinne_app::env::preview::EnvPreview {
    let c = s.c;
    s.model.read_with(s.vcx, |m, _| {
        zinne_app::env::preview::env_preview(m.ws.collection(c).unwrap())
    })
}

fn var<'p>(
    p: &'p zinne_app::env::preview::EnvPreview,
    name: &str,
) -> &'p zinne_app::env::preview::PreviewVar {
    p.vars
        .iter()
        .find(|v| v.name == name)
        .unwrap_or_else(|| panic!("no {name} in {:?}", p.vars))
}

#[gpui_kit::test]
fn preview_lists_env_vars(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    let p = preview(&mut s);
    assert!(p.title.starts_with("local · "), "{}", p.title);
    assert_eq!(var(&p, "baseUrl").shown, "http://localhost:8080");
    assert!(!var(&p, "baseUrl").runtime);
    assert!(!p.has_runtime);
}

#[gpui_kit::test]
fn preview_masks_secrets(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    let p = preview(&mut s);
    assert_eq!(var(&p, "password").shown, "••••••");
    assert!(p.vars.iter().all(|v| !v.shown.contains("hunter2")));
}

#[gpui_kit::test]
fn preview_marks_runtime(cx: &mut TestAppContext) {
    let mut s = open(cx, OVERRIDES, false);
    let p = preview(&mut s);
    assert!(p.has_runtime);
    assert_eq!(var(&p, "email").shown, "runtime@x");
    assert!(var(&p, "email").runtime);
    // A runtime value of a secret is still a secret.
    assert_eq!(var(&p, "password").shown, "••••••");
    assert!(p.vars.iter().all(|v| !v.shown.contains("rt-secret")));
}

#[gpui_kit::test]
fn preview_caps_rows_and_values(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    let mut text = String::from("[vars]\n");
    for i in 0..15 {
        text.push_str(&format!("v{i:02} = \"{}\"\n", "x".repeat(60)));
    }
    fs::write(s.dir.path().join("environments/local.toml"), text).unwrap();
    s.model.update(s.vcx, |m, cx| m.reload_all(cx));
    s.vcx.run_until_parked();
    let p = preview(&mut s);
    assert_eq!(p.vars.len(), 12);
    assert_eq!(p.more, 3);
    let shown = &var(&p, "v00").shown;
    assert_eq!(shown.chars().count(), 40);
    assert!(shown.ends_with('…'), "{shown}");
}

#[gpui_kit::test]
fn preview_no_env(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    let c = s.c;
    s.model.update(s.vcx, |m, _| m.ws.set_active_env(c, None));
    let p = preview(&mut s);
    assert_eq!(p.title, "No environment");
    assert!(p.vars.is_empty());
}

/// Every label in the open menu, top to bottom.
fn all_menu_labels(s: &mut Setup) -> Vec<String> {
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        (0..32usize)
            .filter_map(|ix| {
                window
                    .within("popup-menu")
                    .try_find(ix)
                    .and_then(|e| e.label().map(str::to_string))
            })
            .collect()
    })
}

#[gpui_kit::test]
fn env_more_shows_values_and_edit(cx: &mut TestAppContext) {
    let mut s = open(cx, "", false);
    click(&mut s, "env-more");
    let items = all_menu_labels(&mut s);
    assert!(
        items.iter().any(|i| i == "baseUrl  http://localhost:8080"),
        "{items:?}"
    );
    assert!(items.iter().any(|i| i == "password  ••••••"), "{items:?}");
    assert!(items.iter().any(|i| i.starts_with("local · ")), "{items:?}");
    assert!(items.iter().any(|i| i == "Edit Environments…"), "{items:?}");
    menu_click(&mut s, "Edit Environments…");
    let open = s
        .vcx
        .update(|_, cx| s.shell.read(cx).env_editor().is_some());
    assert!(open, "the Environments dialog opened");
}

#[gpui_kit::test]
fn env_more_marks_runtime_values(cx: &mut TestAppContext) {
    let mut s = open(cx, OVERRIDES, false);
    click(&mut s, "env-more");
    let items = all_menu_labels(&mut s);
    assert!(
        items.iter().any(|i| i == "email  runtime@x  · runtime"),
        "{items:?}"
    );
}

#[gpui_kit::test]
fn env_more_clears_runtime_values(cx: &mut TestAppContext) {
    let mut s = open(cx, OVERRIDES, false);
    assert!(preview(&mut s).has_runtime);
    click(&mut s, "env-more");
    menu_click(&mut s, "Clear Runtime Values");
    s.vcx
        .executor()
        .advance_clock(std::time::Duration::from_secs(1));
    s.vcx.run_until_parked();
    let p = preview(&mut s);
    assert_eq!(var(&p, "email").shown, "dev@example.com");
    assert!(!var(&p, "email").runtime);
}
