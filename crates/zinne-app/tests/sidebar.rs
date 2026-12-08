use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, Focusable as _, TestAppContext, VisualTestContext};
use tempfile::TempDir;
use zinne_app::actions::{self, keymap};
use zinne_app::model::{ModelEvent, WorkspaceModel};
use zinne_app::shell::Shell;
use zinne_app::sidebar::{self, RowKey, RowKind, Sidebar};
use zinne_app::theme::load_themes;
use zinne_core::collection::RelPath;
use zinne_workspace::settings::Settings;
use zinne_workspace::workspace::{CollectionId, FileOp, Workspace};

fn p(s: &str) -> RelPath {
    RelPath::from(s)
}

struct Setup<'a> {
    dir: TempDir,
    c: CollectionId,
    model: Entity<WorkspaceModel>,
    sidebar: Entity<Sidebar>,
    vcx: &'a mut VisualTestContext,
}

/// A window showing the shell over a copy of the `sample-api` fixture, with
/// the sidebar focused.
fn open(cx: &mut TestAppContext) -> Setup<'_> {
    cx.update(|cx| {
        gpui_kit::init(cx);
        load_themes(cx);
        cx.bind_keys(keymap());
        cx.bind_keys(sidebar::key_bindings());
    });
    let dir = TempDir::new().unwrap();
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../zinne-core/tests/fixtures/sample-api");
    copy_dir(&fixture, dir.path());
    let mut ws = Workspace::new(Settings::default());
    let c = ws.open_collection(dir.path()).unwrap();
    let model = cx.new(|_| WorkspaceModel::new(ws, None));
    let shell_model = model.clone();
    let (root, vcx) = cx.add_window_view(move |window, cx| {
        let shell = cx.new(|cx| Shell::new(shell_model, window, cx));
        Root::new(shell, window, cx)
    });
    let shell = vcx.update(|_, cx| root.read(cx).view().clone().downcast::<Shell>().unwrap());
    let sidebar = vcx.update(|_, cx| shell.read(cx).sidebar().clone());
    vcx.update(|window, cx| sidebar.focus_handle(cx).focus(window, cx));
    vcx.run_until_parked();
    Setup {
        dir,
        c,
        model,
        sidebar,
        vcx,
    }
}

fn node(c: CollectionId, path: &str) -> RowKey {
    RowKey::Node {
        collection: c,
        path: p(path),
    }
}

/// The visible rows as (depth, label).
fn rows(s: &mut Setup) -> Vec<(usize, String)> {
    s.vcx.update(|_, cx| {
        s.sidebar
            .read(cx)
            .rows()
            .iter()
            .map(|r| (r.depth, r.label.to_string()))
            .collect()
    })
}

fn select(s: &mut Setup, key: RowKey) {
    let sidebar = s.sidebar.clone();
    s.vcx
        .update(|_, cx| sidebar.update(cx, |sb, cx| sb.select(key, cx)));
}

fn exists(root: &Path, rel: &str) -> bool {
    p(rel).to_path(root).exists()
}

#[gpui_kit::test]
fn tree_shows_collection_in_order(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let c = s.c;
    let top = rows(&mut s);
    assert_eq!(top[0], (0, "Sample API".to_string()));
    assert!(top.contains(&(1, "auth".to_string())));
    assert!(top.contains(&(1, "users".to_string())));

    // Expand `auth` from the keyboard.
    select(&mut s, node(c, "auth"));
    s.vcx.simulate_keystrokes("right");
    s.vcx.run_until_parked();
    let all = rows(&mut s);
    let at = all.iter().position(|r| r.1 == "auth").unwrap();
    let children: Vec<&str> = all[at + 1..]
        .iter()
        .take_while(|r| r.0 == 2)
        .map(|r| r.1.as_str())
        .collect();
    assert_eq!(children, ["Login", "Refresh", "Me"]);

    // Request rows carry a method badge.
    let methods: Vec<String> = s.vcx.update(|_, cx| {
        s.sidebar
            .read(cx)
            .rows()
            .iter()
            .filter_map(|r| match &r.kind {
                RowKind::Request { method } => Some(method.to_string()),
                _ => None,
            })
            .collect()
    });
    assert_eq!(methods.len(), 3);
    assert!(methods.iter().all(|m| !m.is_empty()));

    // Drawn with the shared MethodBadge.
    let login = all.iter().position(|r| r.1 == "Login").unwrap();
    let badge = s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window
            .within(("sidebar-row", login))
            .find("method-badge")
            .label()
            .map(str::to_string)
    });
    assert_eq!(badge.as_deref(), Some("POST"));
}

#[gpui_kit::test]
fn sidebar_has_a_panel_header_and_shared_rows(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let c = s.c;
    let (header, new, more) = s.vcx.update(|window, cx| {
        window.render_frame(cx);
        let text = |id: &'static str| window.find(id).label().map(str::to_string);
        (
            text("sidebar-header"),
            text("sidebar-new"),
            text("sidebar-more"),
        )
    });
    assert_eq!(header.as_deref(), Some("Collections"));
    assert_eq!(new.as_deref(), Some("New Request"));
    assert_eq!(more.as_deref(), Some("More Actions"));

    // Rows are 26px, and the selected one carries the accent bar.
    select(&mut s, node(c, "users"));
    let at = rows(&mut s).iter().position(|r| r.1 == "users").unwrap();
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        let row = window.find(("sidebar-row", at)).bounds();
        assert_eq!(row.size.height, gpui_kit::px(26.));
        assert!(
            window
                .within(("sidebar-row", at))
                .try_find("row-accent")
                .is_some()
        );
        assert!(
            window
                .within(("sidebar-row", 0usize))
                .try_find("row-accent")
                .is_none()
        );
    });

    // ＋ adds a request, like New Request.
    s.vcx.update(|window, cx| window.click("sidebar-new", cx));
    s.vcx.run_until_parked();
    s.vcx.simulate_input("From Plus");
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert!(exists(s.dir.path(), "users/from-plus.toml"));
}

#[gpui_kit::test]
fn enter_opens_request_tab(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let c = s.c;
    select(&mut s, node(c, "auth/me.toml"));
    // Selecting a hidden row reveals it.
    assert!(rows(&mut s).contains(&(2, "Me".to_string())));
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    s.model.read_with(s.vcx, |m, _| {
        let tab = m.ws.tab(m.ws.active_tab().expect("a tab")).unwrap();
        assert_eq!(tab.location, Some(p("auth/me.toml")));
        assert_eq!(tab.collection, c);
    });
}

#[gpui_kit::test]
fn rename_via_action_renames_file(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let c = s.c;
    select(&mut s, node(c, "users/list.toml"));
    s.vcx.dispatch_action(actions::RenameItem);
    s.vcx.run_until_parked();
    // The inline input starts with the name selected, so typing replaces it.
    s.vcx.simulate_input("All Users");
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();

    let root = s.dir.path();
    assert!(!exists(root, "users/list.toml"));
    assert!(
        fs::read_to_string(p("users/all-users.toml").to_path(root))
            .unwrap()
            .contains("name = \"All Users\"")
    );
    assert!(rows(&mut s).contains(&(2, "All Users".to_string())));
    let selected = s.vcx.update(|_, cx| s.sidebar.read(cx).selected().cloned());
    assert_eq!(selected, Some(node(c, "users/all-users.toml")));
    // Focus is back on the tree, so its keys work again.
    let focused = s
        .vcx
        .update(|window, cx| s.sidebar.focus_handle(cx).is_focused(window));
    assert!(focused);
}

#[gpui_kit::test]
fn delete_confirms_then_removes(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let c = s.c;
    let me = s.model.update(s.vcx, |m, _| {
        let t = m.ws.open_request(c, &p("auth/me.toml")).unwrap();
        m.ws.update_draft(t, |r| r.url = "{{baseUrl}}/edited".into());
        t
    });
    select(&mut s, node(c, "auth"));
    s.vcx.dispatch_action(actions::DeleteItem);
    s.vcx.run_until_parked();

    // Nothing is deleted before the user confirms, and the prompt warns
    // about the unsaved tab that deleting will close.
    let root = s.dir.path().to_path_buf();
    assert!(exists(&root, "auth"));
    let message = s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window
            .find("delete-message")
            .label()
            .map(str::to_string)
            .expect("a confirmation message")
    });
    assert!(message.contains("auth"), "{message}");
    assert!(
        message.contains("1 open tab has unsaved changes that will be lost"),
        "{message}"
    );

    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert!(!exists(&root, "auth"));
    assert!(!rows(&mut s).iter().any(|r| r.1 == "auth"));
    assert!(s.model.read_with(s.vcx, |m, _| m.ws.tab(me).is_none()));
}

#[gpui_kit::test]
fn delete_cancelled_keeps_everything(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let c = s.c;
    select(&mut s, node(c, "users/list.toml"));
    s.vcx.dispatch_action(actions::DeleteItem);
    s.vcx.run_until_parked();
    let message = s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find("delete-message").label().map(str::to_string)
    });
    assert!(!message.unwrap().contains("unsaved"));
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    assert!(exists(s.dir.path(), "users/list.toml"));
}

#[gpui_kit::test]
fn alt_down_reorders_and_writes_order(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let c = s.c;
    select(&mut s, node(c, "auth/login.toml"));
    s.vcx.simulate_keystrokes("alt-down");
    s.vcx.run_until_parked();

    let folder = fs::read_to_string(p("auth/_folder.toml").to_path(s.dir.path())).unwrap();
    assert!(
        folder.contains(r#"order = ["refresh", "login", "me"]"#),
        "{folder}"
    );
    let all = rows(&mut s);
    let at = all.iter().position(|r| r.1 == "auth").unwrap();
    let children: Vec<&str> = all[at + 1..at + 4].iter().map(|r| r.1.as_str()).collect();
    assert_eq!(children, ["Refresh", "Login", "Me"]);
    let selected = s.vcx.update(|_, cx| s.sidebar.read(cx).selected().cloned());
    assert_eq!(selected, Some(node(c, "auth/login.toml")));

    s.vcx.simulate_keystrokes("alt-up");
    s.vcx.run_until_parked();
    let folder = fs::read_to_string(p("auth/_folder.toml").to_path(s.dir.path())).unwrap();
    assert!(
        folder.contains(r#"order = ["login", "refresh", "me"]"#),
        "{folder}"
    );
}

/// The visible rows as (label, has_problem).
fn marks(s: &mut Setup) -> Vec<(String, bool)> {
    s.vcx.update(|_, cx| {
        s.sidebar
            .read(cx)
            .rows()
            .iter()
            .map(|r| (r.label.to_string(), r.has_problem))
            .collect()
    })
}

fn mark(all: &[(String, bool)], label: &str) -> bool {
    all.iter()
        .find(|r| r.0 == label)
        .unwrap_or_else(|| panic!("no row {label} in {all:?}"))
        .1
}

#[gpui_kit::test]
fn bad_file_marks_its_folders(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let c = s.c;
    let all = marks(&mut s);
    // Load problems are not rows of the tree.
    assert!(
        !all.iter()
            .any(|r| r.0.starts_with("Problems") || r.0.starts_with("broken/bad.toml")),
        "{all:?}"
    );
    assert!(mark(&all, "Sample API"));
    assert!(mark(&all, "broken"));
    assert!(!mark(&all, "auth"));
    assert!(!mark(&all, "users"));

    // A bad file deeper down marks every folder on its way.
    fs::create_dir_all(s.dir.path().join("users/deep")).unwrap();
    fs::write(s.dir.path().join("users/deep/bad.toml"), "x = [\n").unwrap();
    s.model.update(s.vcx, |m, cx| m.reload_all(cx));
    s.vcx.run_until_parked();
    select(&mut s, node(c, "users/list.toml"));
    let all = marks(&mut s);
    assert!(mark(&all, "users"));
    assert!(mark(&all, "deep"));
    assert!(!mark(&all, "auth"));
}

#[gpui_kit::test]
fn new_request_in_selected_folder_opens_tab(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let c = s.c;
    select(&mut s, node(c, "users/list.toml"));
    s.vcx.dispatch_action(actions::NewRequest);
    s.vcx.run_until_parked();
    s.vcx.simulate_input("Create User");
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert!(exists(s.dir.path(), "users/create-user.toml"));
    s.model.read_with(s.vcx, |m, _| {
        let tab = m.ws.tab(m.ws.active_tab().unwrap()).unwrap();
        assert_eq!(tab.location, Some(p("users/create-user.toml")));
    });
}

#[gpui_kit::test]
fn close_collection_with_dirty_tab_confirms(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let c = s.c;
    s.model.update(s.vcx, |m, _| {
        let t = m.ws.open_request(c, &p("auth/me.toml")).unwrap();
        m.ws.update_draft(t, |r| r.url = "{{baseUrl}}/edited".into());
    });
    select(&mut s, node(c, "users"));
    s.vcx.dispatch_action(actions::CloseCollection);
    s.vcx.run_until_parked();
    assert_eq!(s.model.read_with(s.vcx, |m, _| m.ws.collections().len()), 1);
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    s.model.read_with(s.vcx, |m, _| {
        assert!(m.ws.collections().is_empty());
        assert!(m.ws.tabs().is_empty());
    });
    assert!(rows(&mut s).is_empty());
}

#[gpui_kit::test]
fn close_collection_without_selection_closes_the_current_one(cx: &mut TestAppContext) {
    let mut s = open(cx);
    assert!(
        s.vcx
            .update(|_, cx| s.sidebar.read(cx).selected().is_none())
    );
    s.vcx.dispatch_action(actions::CloseCollection);
    s.vcx.run_until_parked();
    assert!(
        s.model
            .read_with(s.vcx, |m, _| m.ws.collections().is_empty())
    );
    assert!(rows(&mut s).is_empty());
}

#[gpui_kit::test]
fn close_collection_without_selection_closes_the_active_tabs(cx: &mut TestAppContext) {
    let s = open(cx);
    let other = TempDir::new().unwrap();
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../zinne-core/tests/fixtures/sample-api");
    copy_dir(&fixture, other.path());
    let c2 = s.model.update(s.vcx, |m, cx| {
        let c2 = m.ws.open_collection(other.path()).unwrap();
        m.ws.open_request(c2, &p("auth/me.toml")).unwrap();
        cx.notify();
        c2
    });
    s.vcx.run_until_parked();
    s.vcx.dispatch_action(actions::CloseCollection);
    s.vcx.run_until_parked();
    let open: Vec<_> = s.model.read_with(s.vcx, |m, _| {
        m.ws.collections().iter().map(|c| c.id).collect()
    });
    assert_eq!(open, vec![s.c], "closed {c2:?}, kept the first");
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

/// Collects the error messages the model emits; reload failures are
/// prefixed with `reload: `.
fn record_errors(s: &mut Setup) -> (Rc<RefCell<Vec<String>>>, gpui_kit::Subscription) {
    let errors = Rc::new(RefCell::new(Vec::new()));
    let sink = errors.clone();
    let subscription = s.vcx.update(|_, cx| {
        cx.subscribe(&s.model, move |_, event: &ModelEvent, _| match event {
            ModelEvent::FileOpFinished { result: Err(e), .. } => {
                sink.borrow_mut().push(e.to_string())
            }
            ModelEvent::FileOpFinished { .. } => {}
            ModelEvent::ReloadFailed { error, .. } => {
                sink.borrow_mut().push(format!("reload: {error}"))
            }
            _ => {}
        })
    });
    (errors, subscription)
}

#[gpui_kit::test]
fn rename_onto_existing_name_fails_and_keeps_files(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let c = s.c;
    let (errors, _sub) = record_errors(&mut s);
    select(&mut s, node(c, "users/list.toml"));
    s.vcx.dispatch_action(actions::RenameItem);
    s.vcx.run_until_parked();
    s.vcx.simulate_input("Get by id");
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    let root = s.dir.path();
    assert!(exists(root, "users/list.toml"));
    assert!(exists(root, "users/get-by-id.toml"));
    assert_eq!(errors.borrow().len(), 1);
    assert!(
        errors.borrow()[0].contains("already exists"),
        "{:?}",
        errors.borrow()
    );
}

#[gpui_kit::test]
fn stale_file_op_is_refused_then_reloaded(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let c = s.c;
    let (errors, _sub) = record_errors(&mut s);
    s.model.update(s.vcx, |m, cx| {
        m.queue_file_op(
            c,
            FileOp::Rename {
                path: p("users/list.toml"),
                new_name: "All Users".into(),
            },
            cx,
        );
        // A save lands while the rename runs off-thread.
        let t = m.ws.open_request(c, &p("auth/login.toml")).unwrap();
        m.ws.update_draft(t, |r| r.url = "{{baseUrl}}/signin".into());
        m.ws.save_tab(t).unwrap();
    });
    s.vcx.run_until_parked();
    assert_eq!(errors.borrow().len(), 1);
    assert!(
        errors.borrow()[0].contains("reloading"),
        "{:?}",
        errors.borrow()
    );
    // The reload brought the workspace in line with the disk.
    s.model.read_with(s.vcx, |m, _| {
        let col = &m.ws.collection(c).unwrap().collection;
        assert!(col.request(&p("users/all-users.toml")).is_some());
        assert!(col.request(&p("users/list.toml")).is_none());
        assert!(
            col.request(&p("auth/login.toml"))
                .unwrap()
                .url
                .ends_with("/signin")
        );
    });
    // The sidebar shows the reloaded tree.
    select(&mut s, node(c, "users"));
    s.vcx.simulate_keystrokes("right");
    s.vcx.run_until_parked();
    assert!(rows(&mut s).contains(&(2, "All Users".to_string())));
}

#[gpui_kit::test]
fn escape_cancels_inline_rename(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let c = s.c;
    select(&mut s, node(c, "users/list.toml"));
    s.vcx.dispatch_action(actions::RenameItem);
    s.vcx.run_until_parked();
    s.vcx.simulate_input("Nope");
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    assert!(exists(s.dir.path(), "users/list.toml"));
    assert!(rows(&mut s).contains(&(2, "List users".to_string())));
    let focused = s
        .vcx
        .update(|window, cx| s.sidebar.focus_handle(cx).is_focused(window));
    assert!(focused);
    // Enter now acts on the tree again: it opens the request.
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert!(s.model.read_with(s.vcx, |m, _| m.ws.active_tab().is_some()));
}

#[gpui_kit::test]
fn stale_new_request_opens_after_reload(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let c = s.c;
    let (errors, _sub) = record_errors(&mut s);
    s.model.update(s.vcx, |m, cx| {
        m.queue_file_op(
            c,
            FileOp::NewRequest {
                folder: p("auth"),
                name: "Logout".into(),
            },
            cx,
        );
        let t = m.ws.open_request(c, &p("users/list.toml")).unwrap();
        m.ws.save_tab(t).unwrap();
    });
    s.vcx.run_until_parked();
    assert_eq!(errors.borrow().len(), 1, "{:?}", errors.borrow());
    s.model.read_with(s.vcx, |m, _| {
        let tab = m.ws.tab(m.ws.active_tab().unwrap()).unwrap();
        assert_eq!(tab.location, Some(p("auth/logout.toml")));
        assert!(!tab.is_dirty());
    });
}

#[gpui_kit::test]
fn reload_failure_after_stale_op_is_reported(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let c = s.c;
    let (errors, _sub) = record_errors(&mut s);
    let root = s.dir.path().to_path_buf();
    s.model.update(s.vcx, |m, cx| {
        m.queue_file_op(
            c,
            FileOp::Rename {
                path: p("users/list.toml"),
                new_name: "All Users".into(),
            },
            cx,
        );
        let t = m.ws.open_request(c, &p("auth/login.toml")).unwrap();
        m.ws.save_tab(t).unwrap();
    });
    fs::write(root.join("collection.toml"), "version = [broken\n").unwrap();
    s.vcx.run_until_parked();
    let errors = errors.borrow();
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(errors[0].contains("reloading"), "{errors:?}");
    assert!(errors[1].starts_with("reload: "), "{errors:?}");
}

#[gpui_kit::test]
fn repeated_moves_each_take_effect(cx: &mut TestAppContext) {
    let s = open(cx);
    let c = s.c;
    // Both are queued before the first one lands.
    s.model.update(s.vcx, |m, cx| {
        m.queue_move_step(c, p("auth/login.toml"), 1, cx);
        m.queue_move_step(c, p("auth/login.toml"), 1, cx);
        // At the end already: nothing to do.
        m.queue_move_step(c, p("auth/login.toml"), 1, cx);
    });
    s.vcx.run_until_parked();
    let folder = fs::read_to_string(p("auth/_folder.toml").to_path(s.dir.path())).unwrap();
    assert!(
        folder.contains(r#"order = ["refresh", "me", "login"]"#),
        "{folder}"
    );
}

#[gpui_kit::test]
fn ops_on_a_closed_collection_are_dropped_silently(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let c = s.c;
    let (errors, _sub) = record_errors(&mut s);
    s.model.update(s.vcx, |m, cx| {
        m.queue_file_op(
            c,
            FileOp::Duplicate {
                path: p("users/list.toml"),
            },
            cx,
        );
        m.queue_file_op(
            c,
            FileOp::Duplicate {
                path: p("users/list.toml"),
            },
            cx,
        );
        m.ws.force_close_collection(c);
    });
    s.vcx.run_until_parked();
    assert!(errors.borrow().is_empty(), "{:?}", errors.borrow());
}

#[gpui_kit::test]
fn new_request_without_a_target_propagates(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let c = s.c;
    let reached = Rc::new(RefCell::new(0));
    let counter = reached.clone();
    s.vcx.update(|_, cx| {
        cx.on_action(move |_: &actions::NewRequest, _| *counter.borrow_mut() += 1);
    });
    // With a row selected the sidebar handles it.
    select(&mut s, node(c, "users"));
    s.vcx.dispatch_action(actions::NewRequest);
    s.vcx.run_until_parked();
    assert_eq!(*reached.borrow(), 0);
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();

    s.model.update(s.vcx, |m, cx| {
        m.ws.force_close_collection(c);
        cx.notify();
    });
    s.vcx.run_until_parked();
    s.vcx.dispatch_action(actions::NewRequest);
    s.vcx.run_until_parked();
    assert_eq!(*reached.borrow(), 1);
}

#[gpui_kit::test]
fn plus_with_nothing_selected_still_adds_a_request(cx: &mut TestAppContext) {
    let s = open(cx);
    let before = s.model.read_with(s.vcx, |m, _| m.ws.tabs().len());
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window.click("sidebar-new", cx)
    });
    s.vcx.run_until_parked();
    let after = s.model.read_with(s.vcx, |m, _| m.ws.tabs().len());
    assert_eq!(after, before + 1, "＋ opens a draft, like New Request");

    // ＋ and ⋯ sit together on the right of the header.
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        let plus = window.find("sidebar-new").bounds();
        let new_menu = window.find("sidebar-new-menu").bounds();
        let more = window.find("sidebar-more").bounds();
        let header = window.find("sidebar-header").bounds();
        assert!(
            new_menu.left() >= plus.right() && new_menu.left() - plus.right() <= gpui_kit::px(8.),
            "{plus:?} {new_menu:?}"
        );
        assert!(
            more.left() >= new_menu.right() && more.left() - new_menu.right() <= gpui_kit::px(8.),
            "{new_menu:?} {more:?}"
        );
        assert!(header.right() - more.right() < gpui_kit::px(12.));
    });
}

/// The open menu's item labels, top to bottom; `None` when no menu is open.
fn menu_items(s: &mut Setup) -> Option<Vec<String>> {
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find("popup-menu")?;
        Some(
            (0..16usize)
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

fn open_menu(s: &mut Setup, id: &'static str) -> Vec<String> {
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window.click(id, cx)
    });
    s.vcx.run_until_parked();
    menu_items(s).unwrap_or_else(|| panic!("{id} opened no menu"))
}

fn has(items: &[String], label: &str) -> bool {
    items.iter().any(|i| i.starts_with(label))
}

#[gpui_kit::test]
fn new_menu_offers_imports(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let items = open_menu(&mut s, "sidebar-new-menu");
    for label in [
        "New Request",
        "New Folder",
        "New Request From cURL…",
        "Import OpenAPI…",
        "Import Postman Collection…",
        "Import Postman Environment…",
    ] {
        assert!(has(&items, label), "{label} missing from {items:?}");
    }
}

#[gpui_kit::test]
fn more_menu_runs_collection(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let items = open_menu(&mut s, "sidebar-more");
    assert!(has(&items, "Run Collection…"), "{items:?}");
    assert!(has(&items, "Open Collection…"), "{items:?}");
    assert!(!has(&items, "New Folder"), "{items:?}");
}

#[gpui_kit::test]
fn problem_lines_groups_by_collection(cx: &mut TestAppContext) {
    let s = open(cx);
    let groups = s.model.read_with(s.vcx, |m, _| {
        zinne_app::sidebar_footer::problem_lines(&m.ws)
    });
    assert_eq!(groups.len(), 1);
    let (name, lines) = &groups[0];
    assert_eq!(name, "Sample API");
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].path, "broken/bad.toml");
    assert_eq!(lines[0].line, Some(2));
    assert!(!lines[0].message.is_empty());
    assert!(
        !lines[0].message.starts_with("line "),
        "{}",
        lines[0].message
    );
    assert_eq!(lines[0].abs, s.dir.path().join("broken/bad.toml"));
}

#[gpui_kit::test]
fn footer_chip_counts_problems(cx: &mut TestAppContext) {
    let s = open(cx);
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("problems-chip").label(), Some("1 problem"));
    });
    fs::remove_file(s.dir.path().join("broken/bad.toml")).unwrap();
    s.model.update(s.vcx, |m, cx| m.reload_all(cx));
    s.vcx.run_until_parked();
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("problems-chip").is_none());
        assert!(window.find("sidebar-footer").visible());
    });
}

#[gpui_kit::test]
fn chip_opens_popover(cx: &mut TestAppContext) {
    let s = open(cx);
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window.click("problems-chip", cx);
    });
    s.vcx.run_until_parked();
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        let row = window.find(("problem", 0usize));
        assert!(row.visible());
        let label = row.label().unwrap_or_default().to_string();
        assert!(label.starts_with("broken/bad.toml:2"), "{label}");
        assert!(window.find("problems-reload").visible());
    });
}

#[gpui_kit::test]
fn settings_menu_lists_app_commands(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let items = open_menu(&mut s, "footer-settings");
    for label in [
        "Environments…",
        "Cookies…",
        "Theme",
        "Toggle Recent",
        "All Commands…",
    ] {
        assert!(has(&items, label), "{label} missing from {items:?}");
    }
}

#[gpui_kit::test]
fn theme_submenu_sets_theme(cx: &mut TestAppContext) {
    let mut s = open(cx);
    open_menu(&mut s, "footer-settings");
    let theme = s.vcx.update(|window, cx| {
        window.render_frame(cx);
        (0..16usize)
            .find(|ix| {
                window
                    .within("popup-menu")
                    .try_find(*ix)
                    .and_then(|e| e.label().map(str::to_string))
                    .as_deref()
                    == Some("Theme")
            })
            .expect("Theme item")
    });
    s.vcx
        .update(|window, cx| window.within("popup-menu").click(theme, cx));
    s.vcx.run_until_parked();
    let latte = s.vcx.update(|window, cx| {
        window.render_frame(cx);
        (0..8usize)
            .find(|ix| {
                window
                    .within("submenu")
                    .try_find(*ix)
                    .and_then(|e| e.label().map(str::to_string))
                    .as_deref()
                    == Some("Latte")
            })
            .expect("Latte in the Theme submenu")
    });
    s.vcx
        .update(|window, cx| window.within("submenu").click(latte, cx));
    s.vcx.run_until_parked();
    let theme = s.model.read_with(s.vcx, |m, _| m.ws.settings().theme);
    assert_eq!(theme, zinne_workspace::settings::ThemeChoice::Latte);
}

#[gpui_kit::test]
fn reveal_selects_and_shows_sidebar(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let c = s.c;
    s.model.update(s.vcx, |m, cx| {
        m.ws.open_request(c, &p("users/list.toml")).unwrap();
        cx.notify();
    });
    // Collapse `users`, then hide the sidebar.
    select(&mut s, node(c, "users"));
    s.vcx.simulate_keystrokes("left");
    s.vcx.dispatch_action(actions::ToggleSidebar);
    s.vcx.run_until_parked();
    assert!(
        !s.model
            .read_with(s.vcx, |m, _| m.ws.settings().sidebar_visible)
    );

    s.vcx.dispatch_action(actions::RevealInSidebar);
    s.vcx.run_until_parked();
    assert!(
        s.model
            .read_with(s.vcx, |m, _| m.ws.settings().sidebar_visible)
    );
    let selected = s.vcx.update(|_, cx| s.sidebar.read(cx).selected().cloned());
    assert_eq!(selected, Some(node(c, "users/list.toml")));
    let focused = s
        .vcx
        .update(|window, cx| s.sidebar.focus_handle(cx).contains_focused(window, cx));
    assert!(focused, "the sidebar has the focus");
}

/// Pick `label` from the ⚙ menu's Theme submenu.
fn pick_theme(s: &mut Setup, label: &str) {
    open_menu(s, "footer-settings");
    let ix = |s: &mut Setup, scope: &'static str, label: &str| {
        s.vcx.update(|window, cx| {
            window.render_frame(cx);
            (0..16usize)
                .find(|ix| {
                    window
                        .within(scope)
                        .try_find(*ix)
                        .and_then(|e| e.label().map(str::to_string))
                        .as_deref()
                        == Some(label)
                })
                .unwrap_or_else(|| panic!("no {label} in {scope}"))
        })
    };
    let theme = ix(s, "popup-menu", "Theme");
    s.vcx
        .update(|window, cx| window.within("popup-menu").click(theme, cx));
    s.vcx.run_until_parked();
    let item = ix(s, "submenu", label);
    s.vcx
        .update(|window, cx| window.within("submenu").click(item, cx));
    s.vcx.run_until_parked();
}

#[gpui_kit::test]
fn keys_still_work_after_footer_menu_and_hiding_sidebar(cx: &mut TestAppContext) {
    let mut s = open(cx);
    pick_theme(&mut s, "Latte");
    let visible = |s: &mut Setup| {
        s.model
            .read_with(s.vcx, |m, _| m.ws.settings().sidebar_visible)
    };
    s.vcx.dispatch_action(actions::ToggleSidebar);
    s.vcx.run_until_parked();
    assert!(!visible(&mut s));
    // The shell must still hear its keys: a second toggle brings it back.
    s.vcx.dispatch_action(actions::ToggleSidebar);
    s.vcx.run_until_parked();
    assert!(
        visible(&mut s),
        "the second ToggleSidebar never reached the shell"
    );
}

#[gpui_kit::test]
fn popover_names_collection_when_several_are_open(cx: &mut TestAppContext) {
    let s = open(cx);
    // A second, clean collection.
    let other = TempDir::new().unwrap();
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../zinne-core/tests/fixtures/sample-api");
    copy_dir(&fixture, other.path());
    fs::remove_dir_all(other.path().join("broken")).unwrap();
    s.model.update(s.vcx, |m, cx| {
        m.ws.open_collection(other.path()).unwrap();
        cx.notify();
    });
    s.vcx.run_until_parked();
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window.click("problems-chip", cx);
    });
    s.vcx.run_until_parked();
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find(("problem-group", 0usize)).label(),
            Some("Sample API")
        );
    });
}
