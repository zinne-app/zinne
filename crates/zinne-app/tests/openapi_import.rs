//! "Import OpenAPI…": the file picker, the import dialog, the background
//! write, opening the new collection, and the import report.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui_kit::base::Root;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use tempfile::TempDir;
use zinne_app::actions::{default_key, keymap};
use zinne_app::model::WorkspaceModel;
use zinne_app::openapi::ImportDialog;
use zinne_app::palette::{PaletteRow, Situation, applies};
use zinne_app::report::ReportView;
use zinne_app::shell::Shell;
use zinne_app::theme::load_themes;
use zinne_core::collection::RelPath;
use zinne_workspace::commands::{COMMANDS, CommandId};
use zinne_workspace::settings::Settings;
use zinne_workspace::workspace::{CollectionId, Workspace};

struct Setup<'a> {
    /// The open collection's parent folder.
    dir: TempDir,
    /// Where the specs are staged, and imports go.
    tmp: TempDir,
    model: Entity<WorkspaceModel>,
    shell: Entity<Shell>,
    vcx: &'a mut VisualTestContext,
}

fn copy_dir(from: &Path, to: &Path) {
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            fs::create_dir_all(&target).unwrap();
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// A window showing the shell; with `with_collection`, over a copy of the
/// `sample-api` fixture at `<dir>/sample-api`.
fn open(cx: &mut TestAppContext, with_collection: bool) -> Setup<'_> {
    cx.update(|cx| {
        gpui_kit::init(cx);
        load_themes(cx);
        cx.bind_keys(keymap());
    });
    let dir = TempDir::new().unwrap();
    let mut ws = Workspace::new(Settings::default());
    if with_collection {
        let root = dir.path().join("sample-api");
        fs::create_dir_all(&root).unwrap();
        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../zinne-core/tests/fixtures/sample-api");
        copy_dir(&fixture, &root);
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
        tmp: TempDir::new().unwrap(),
        model,
        shell,
        vcx,
    }
}

/// Copy the OpenAPI fixture `name` to `<tmp>/specs/<name>`.
fn stage(s: &Setup, name: &str) -> PathBuf {
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../zinne-openapi/tests/fixtures/specs")
        .join(name);
    let specs = s.tmp.path().join("specs");
    fs::create_dir_all(&specs).unwrap();
    let path = specs.join(name);
    fs::copy(fixture, &path).unwrap();
    path
}

fn press(s: &mut Setup, id: CommandId) {
    let info = COMMANDS.iter().find(|c| c.id == id).unwrap();
    s.vcx.simulate_keystrokes(default_key(info).unwrap());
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

/// Let dialog and notification animations finish.
fn settle(s: &mut Setup) {
    s.vcx.executor().advance_clock(Duration::from_secs(1));
    s.vcx.run_until_parked();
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

fn rows(s: &mut Setup) -> Vec<PaletteRow> {
    let shell = s.shell.clone();
    s.vcx.update(|_, cx| {
        let palette = shell.read(cx).palette().expect("palette open");
        palette.read(cx).rows(cx)
    })
}

fn import_dialog(s: &mut Setup) -> Entity<ImportDialog> {
    let shell = s.shell.clone();
    s.vcx
        .update(|_, cx| shell.read(cx).import_dialog())
        .expect("import dialog open")
}

fn report_view(s: &mut Setup) -> Option<Entity<ReportView>> {
    let shell = s.shell.clone();
    s.vcx.update(|_, cx| shell.read(cx).report_view())
}

/// Start the import of `spec` the way the picker does, and let it prepare.
fn import_from(s: &mut Setup, spec: PathBuf) {
    let shell = s.shell.clone();
    s.vcx.update(|window, cx| {
        shell.update(cx, |shell, cx| shell.import_openapi_from(spec, window, cx))
    });
    s.vcx.run_until_parked();
    settle(s);
}

fn set_destination(s: &mut Setup, parent: PathBuf) {
    let dialog = import_dialog(s);
    s.vcx
        .update(|_, cx| dialog.update(cx, |d, cx| d.set_destination(parent, cx)));
    s.vcx.run_until_parked();
}

fn collection_at(s: &mut Setup, root: &Path) -> Option<CollectionId> {
    s.model.read_with(s.vcx, |m, _| {
        m.ws.collections()
            .iter()
            .find(|c| c.collection.root == root)
            .map(|c| c.id)
    })
}

/// The confirmed import ran: written, then opened.
fn confirm(s: &mut Setup) {
    click(s, "import-confirm");
    s.vcx.run_until_parked();
    settle(s);
}

#[gpui_kit::test]
fn palette_lists_import_openapi(cx: &mut TestAppContext) {
    let mut s = open(cx, false);
    let spec = stage(&s, "petstore-3.0.json");

    // Listed and enabled even with no collection open; no default key.
    press(&mut s, CommandId::CommandPalette);
    let listed = rows(&mut s);
    let row = listed
        .iter()
        .find(|r| r.id == CommandId::ImportOpenApi)
        .expect("listed");
    assert_eq!(row.title, "Import OpenAPI…");
    assert!(row.enabled);
    assert!(applies(CommandId::ImportOpenApi, &Situation::default()));
    let info = COMMANDS
        .iter()
        .find(|c| c.id == CommandId::ImportOpenApi)
        .unwrap();
    assert_eq!(default_key(info), None);

    // Running it asks for a file, then prepares the spec and opens the dialog.
    s.vcx.simulate_input("Import OpenAPI");
    s.vcx.run_until_parked();
    assert_eq!(rows(&mut s)[0].id, CommandId::ImportOpenApi);
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert!(s.vcx.did_prompt_for_paths());
    let picked = spec.clone();
    s.vcx.simulate_path_prompt_response(move |options| {
        assert!(options.files && !options.directories && !options.multiple);
        Some(vec![picked])
    });
    s.vcx.run_until_parked();
    settle(&mut s);

    assert!(dialog_open(&mut s));
    assert_eq!(dialog_width(&mut s), gpui_kit::px(640.), "imports are M");
    let dialog = import_dialog(&mut s);
    assert_eq!(
        label(&mut s, "import-summary").as_deref(),
        Some("4 requests in 1 folders · 1 environments")
    );
    assert_eq!(
        label(&mut s, "import-report-count").as_deref(),
        Some("0 items in the report")
    );
    let (destination, name) = s.vcx.update(|_, cx| {
        let d = dialog.read(cx);
        (d.destination().to_path_buf(), d.folder_name(cx))
    });
    // No collection open: the spec's folder (R20).
    assert_eq!(destination, spec.parent().unwrap());
    assert_eq!(name, "swagger-petstore");
    assert_eq!(
        label(&mut s, "import-destination").as_deref(),
        Some(spec.parent().unwrap().display().to_string().as_str())
    );

    // Choose… asks for a folder.
    click(&mut s, "import-choose");
    assert!(s.vcx.did_prompt_for_paths());
    let chosen = s.tmp.path().join("elsewhere");
    fs::create_dir_all(&chosen).unwrap();
    let picked = chosen.clone();
    s.vcx.simulate_path_prompt_response(move |options| {
        assert!(options.directories && !options.files && !options.multiple);
        Some(vec![picked])
    });
    s.vcx.run_until_parked();
    let destination = s
        .vcx
        .update(|_, cx| dialog.read(cx).destination().to_path_buf());
    assert_eq!(destination, chosen);
}

#[gpui_kit::test]
fn import_flow_writes_and_opens_collection(cx: &mut TestAppContext) {
    let mut s = open(cx, true);
    let spec = stage(&s, "unsupported-3.1.yaml");
    let shell = s.shell.clone();
    s.vcx.update(|window, cx| {
        shell.update(cx, |shell, cx| {
            shell.import_openapi_from(spec.clone(), window, cx)
        })
    });
    // Prepared off the UI thread; meanwhile a notification says so.
    assert_eq!(
        label(&mut s, "notification-message").as_deref(),
        Some("Reading unsupported-3.1.yaml…")
    );
    s.vcx.run_until_parked();
    settle(&mut s);

    assert!(dialog_open(&mut s));
    let dialog = import_dialog(&mut s);
    // A collection is open: its parent folder (R20).
    let destination = s
        .vcx
        .update(|_, cx| dialog.read(cx).destination().to_path_buf());
    assert_eq!(destination, s.dir.path());
    assert_eq!(
        label(&mut s, "import-summary").as_deref(),
        Some("2 requests in 0 folders · 1 environments")
    );
    assert_eq!(
        label(&mut s, "import-report-count").as_deref(),
        Some("8 items in the report")
    );

    let dest = s.tmp.path().join("imports");
    set_destination(&mut s, dest.clone());
    confirm(&mut s);

    let root = dest.join("unsupported-bits");
    assert!(root.join("collection.toml").is_file());
    assert!(root.join("subscribe.toml").is_file());
    let c = collection_at(&mut s, &root).expect("opened");
    assert_eq!(s.model.read_with(s.vcx, |m, _| m.ws.collections().len()), 2);
    // Opening it saved it first among the recents, as Open Collection does.
    let recent = s.model.read_with(s.vcx, |m, _| {
        m.ws.settings().recent_collections.first().cloned()
    });
    assert_eq!(recent.as_deref(), Some(root.as_path()));
    // The sidebar lists it.
    let sidebar = s.shell.read_with(s.vcx, |shell, _| shell.sidebar().clone());
    let listed = s.vcx.update(|_, cx| {
        sidebar
            .read(cx)
            .rows()
            .iter()
            .any(|r| matches!(&r.key, zinne_app::sidebar::RowKey::Node { collection: id, path } if *id == c && path.is_root()))
    });
    assert!(listed);

    // The report lists every entry.
    let view = report_view(&mut s).expect("report shown");
    assert_eq!(
        dialog_width(&mut s),
        gpui_kit::px(960.),
        "Import Report is L"
    );
    assert!(
        s.vcx
            .update(|window, _| window.try_find("dialog-done").is_some())
    );
    assert_eq!(
        label(&mut s, "import-report-title").as_deref(),
        Some("Import Report")
    );
    assert!(dialog_open(&mut s));
    let entries = s.vcx.update(|_, cx| view.read(cx).entries().len());
    assert_eq!(entries, 8);
    assert_eq!(
        label(&mut s, "report-message-0").as_deref(),
        Some("remote $ref https://example.com/schemas/pet.json isn't followed")
    );
    assert_eq!(
        label(&mut s, "report-kind-0").as_deref(),
        Some("Remote $ref")
    );
    assert_eq!(
        label(&mut s, "report-operation-3").as_deref(),
        Some("subscribe")
    );
    assert!(label(&mut s, "report-open-0").is_none());
    assert!(label(&mut s, "report-open-3").is_some());
}

#[gpui_kit::test]
fn empty_report_shows_notification(cx: &mut TestAppContext) {
    let mut s = open(cx, true);
    let spec = stage(&s, "petstore-3.0.yaml");
    import_from(&mut s, spec);
    let dest = s.tmp.path().join("imports");
    set_destination(&mut s, dest.clone());
    s.vcx.update(|window, cx| window.clear_notifications(cx));
    confirm(&mut s);

    assert!(collection_at(&mut s, &dest.join("swagger-petstore")).is_some());
    assert!(!dialog_open(&mut s));
    assert!(report_view(&mut s).is_none());
    assert_eq!(
        label(&mut s, "notification-message").as_deref(),
        Some("Imported 4 requests")
    );
}

#[gpui_kit::test]
fn report_open_button_opens_request(cx: &mut TestAppContext) {
    let mut s = open(cx, true);
    let spec = stage(&s, "unsupported-3.1.yaml");
    import_from(&mut s, spec);
    let dest = s.tmp.path().join("imports");
    set_destination(&mut s, dest.clone());
    confirm(&mut s);
    let c = collection_at(&mut s, &dest.join("unsupported-bits")).unwrap();

    click(&mut s, "report-open-3");
    assert!(!dialog_open(&mut s));
    let (collection, location) = s.model.read_with(s.vcx, |m, _| {
        let tab = m.ws.tab(m.ws.active_tab().unwrap()).unwrap();
        (tab.collection, tab.location.clone())
    });
    assert_eq!(collection, c);
    assert_eq!(location, Some(RelPath::from("subscribe.toml")));
}

#[gpui_kit::test]
fn import_into_existing_folder_shows_error(cx: &mut TestAppContext) {
    let mut s = open(cx, true);
    let spec = stage(&s, "petstore-3.0.yaml");
    let dest = s.tmp.path().join("imports");
    let existing = dest.join("swagger-petstore");
    fs::create_dir_all(&existing).unwrap();
    fs::write(existing.join("mine.txt"), "keep").unwrap();

    import_from(&mut s, spec);
    set_destination(&mut s, dest.clone());
    confirm(&mut s);

    // The dialog stays open with the error; nothing is written.
    assert!(dialog_open(&mut s));
    assert_eq!(
        label(&mut s, "import-error"),
        Some(format!(
            "Couldn't import: {} already exists",
            existing.display()
        ))
    );
    let mut names: Vec<String> = fs::read_dir(&dest)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["swagger-petstore"]);
    let inside: Vec<_> = fs::read_dir(&existing).unwrap().collect();
    assert_eq!(inside.len(), 1);
    assert_eq!(s.model.read_with(s.vcx, |m, _| m.ws.collections().len()), 1);
    assert!(report_view(&mut s).is_none());
}

#[gpui_kit::test]
fn write_error_after_cancel_becomes_notification(cx: &mut TestAppContext) {
    let mut s = open(cx, true);
    let spec = stage(&s, "petstore-3.0.yaml");
    let dest = s.tmp.path().join("imports");
    let existing = dest.join("swagger-petstore");
    fs::create_dir_all(&existing).unwrap();

    import_from(&mut s, spec);
    set_destination(&mut s, dest);
    // Wait for the dialog to settle, then Import and cancel at once: the
    // write fails after the dialog is gone.
    click(&mut s, "import-destination");
    s.vcx.update(|window, cx| {
        window.click("import-confirm", cx);
        window.close_dialog(cx);
    });
    s.vcx.run_until_parked();
    settle(&mut s);

    assert!(!dialog_open(&mut s));
    assert_eq!(
        label(&mut s, "notification-message"),
        Some(format!(
            "Couldn't import: {} already exists",
            existing.display()
        ))
    );
}

#[gpui_kit::test]
fn swagger2_shows_error_note(cx: &mut TestAppContext) {
    let mut s = open(cx, true);
    let spec = stage(&s, "swagger2.json");
    import_from(&mut s, spec);
    assert!(!dialog_open(&mut s));
    assert_eq!(
        label(&mut s, "notification-message").as_deref(),
        Some("Couldn't import: Swagger 2.0 isn't supported; convert it to OpenAPI 3 first")
    );
}
