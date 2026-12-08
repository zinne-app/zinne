//! "New Collection…": the dialog, writing an empty collection, and opening it.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui_kit::base::Root;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use tempfile::TempDir;
use zinne_app::actions::{self, keymap};
use zinne_app::model::WorkspaceModel;
use zinne_app::new_collection::NewCollectionDialog;
use zinne_app::shell::Shell;
use zinne_app::theme::load_themes;
use zinne_core::collection::Collection;
use zinne_workspace::settings::Settings;
use zinne_workspace::workspace::Workspace;

struct Setup<'a> {
    /// Parent of the open collection, when there is one.
    dir: TempDir,
    model: Entity<WorkspaceModel>,
    shell: Entity<Shell>,
    vcx: &'a mut VisualTestContext,
}

/// A window showing the shell; with `with_collection`, over an empty
/// collection at `<dir>/existing`.
fn open(cx: &mut TestAppContext, with_collection: bool) -> Setup<'_> {
    cx.update(|cx| {
        gpui_kit::init(cx);
        load_themes(cx);
        cx.bind_keys(keymap());
    });
    let dir = TempDir::new().unwrap();
    let mut ws = Workspace::new(Settings::default());
    if with_collection {
        let root =
            zinne_core::collection::create_collection(&dir.path().join("existing"), "E").unwrap();
        ws.open_collection(&root).unwrap();
    }
    let model = cx.new(|_| WorkspaceModel::new(ws, None));
    let shell_model = model.clone();
    let (root, vcx) = cx.add_window_view(move |window, cx| {
        let shell = cx.new(|cx| Shell::new(shell_model, window, cx));
        Root::new(shell, window, cx)
    });
    let shell = vcx.update(|_, cx| root.read(cx).view().clone().downcast::<Shell>().unwrap());
    vcx.run_until_parked();
    Setup {
        dir,
        model,
        shell,
        vcx,
    }
}

fn settle(s: &mut Setup) {
    s.vcx.executor().advance_clock(Duration::from_secs(1));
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

/// Click `id` once it stays put: a dialog slides in over real time.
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
    settle(s);
}

fn new_dialog(s: &mut Setup) -> Entity<NewCollectionDialog> {
    s.vcx.dispatch_action(actions::NewCollection);
    s.vcx.run_until_parked();
    settle(s);
    assert!(dialog_open(s));
    let shell = s.shell.clone();
    s.vcx
        .update(|_, cx| shell.read(cx).new_collection_dialog())
        .expect("new collection dialog open")
}

fn set_name(s: &mut Setup, d: &Entity<NewCollectionDialog>, name: &str) {
    let name = name.to_string();
    s.vcx
        .update(|window, cx| d.update(cx, |d, cx| d.set_name(&name, window, cx)));
}

fn set_destination(s: &mut Setup, d: &Entity<NewCollectionDialog>, parent: &Path) {
    let parent = parent.to_path_buf();
    s.vcx
        .update(|_, cx| d.update(cx, |d, cx| d.set_destination(parent, cx)));
}

fn opened_roots(s: &mut Setup) -> Vec<PathBuf> {
    s.model.read_with(s.vcx, |m, _| {
        m.ws.collections()
            .iter()
            .map(|c| c.collection.root.clone())
            .collect()
    })
}

#[gpui_kit::test]
fn creates_and_opens_an_empty_collection(cx: &mut TestAppContext) {
    let mut s = open(cx, false);
    let d = new_dialog(&mut s);
    let name = s.vcx.update(|_, cx| d.read(cx).name(cx));
    assert_eq!(name, "New Collection");

    let parent = TempDir::new().unwrap();
    set_destination(&mut s, &d, parent.path());
    set_name(&mut s, &d, "My API");
    click(&mut s, "new-collection-confirm");
    s.vcx.run_until_parked();
    settle(&mut s);

    let root = std::path::absolute(parent.path().join("My API")).unwrap();
    assert_eq!(Collection::load(&root).unwrap().meta.name, "My API");
    assert_eq!(opened_roots(&mut s), vec![root]);
    assert!(!dialog_open(&mut s));
}

#[gpui_kit::test]
fn defaults_next_to_the_current_collection(cx: &mut TestAppContext) {
    let mut s = open(cx, true);
    let d = new_dialog(&mut s);
    let dest = s.vcx.update(|_, cx| d.read(cx).destination().to_path_buf());
    let expected = s.model.read_with(s.vcx, |m, _| {
        m.ws.collections()[0]
            .collection
            .root
            .parent()
            .unwrap()
            .to_path_buf()
    });
    assert_eq!(dest, expected);
    assert_eq!(dest, s.dir.path());
}

#[gpui_kit::test]
fn refuses_an_existing_folder_and_a_bad_name(cx: &mut TestAppContext) {
    let mut s = open(cx, false);
    let d = new_dialog(&mut s);
    let parent = TempDir::new().unwrap();
    fs::create_dir(parent.path().join("taken")).unwrap();
    set_destination(&mut s, &d, parent.path());

    set_name(&mut s, &d, "a/b");
    click(&mut s, "new-collection-confirm");
    assert!(dialog_open(&mut s));
    assert_eq!(
        label(&mut s, "new-collection-error").as_deref(),
        Some("Enter a folder name, without slashes")
    );

    set_name(&mut s, &d, "taken");
    click(&mut s, "new-collection-confirm");
    s.vcx.run_until_parked();
    settle(&mut s);
    assert!(dialog_open(&mut s));
    let error = label(&mut s, "new-collection-error").unwrap();
    assert!(
        error.starts_with("Couldn't create the collection:"),
        "{error}"
    );
    assert!(
        fs::read_dir(parent.path().join("taken"))
            .unwrap()
            .next()
            .is_none()
    );
    assert!(opened_roots(&mut s).is_empty());
}
