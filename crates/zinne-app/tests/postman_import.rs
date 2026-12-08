//! "Import Postman Collection…": the file picker, the import dialog with its
//! Secrets section, Add environments…, the background write, opening the
//! new collection, and the shared import report. "Import Postman
//! Environment…": the multi-file picker, the environment import dialog and
//! the queued import into an open collection.

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::base::Root;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Entity, KeyDownEvent, KeyUpEvent, Keystroke, TestAppContext, VisualTestContext,
};
use tempfile::TempDir;
use zinne_app::actions::{default_key, keymap};
use zinne_app::model::{ModelEvent, WorkspaceModel};
use zinne_app::palette::{PaletteRow, Situation, applies};
use zinne_app::postman::{EnvImportDialog, PostmanImportDialog};
use zinne_app::report::ReportView;
use zinne_app::shell::Shell;
use zinne_app::theme::load_themes;
use zinne_core::collection::{Folder, Node, RelPath};
use zinne_core::format::meta::parse_environment;
use zinne_postman::{EnvImport, SecretCandidate, SecretScope};
use zinne_workspace::commands::{COMMANDS, CommandId};
use zinne_workspace::settings::Settings;
use zinne_workspace::workspace::{CollectionId, Workspace};

const CODEGEN: &str = "codegen-test-cases.v2.1.json";
const EDGE: &str = "edge-cases.v2.1.json";
const SECRETS_ENV: &str = "secrets.postman_environment.json";

struct Setup<'a> {
    /// The open collection's parent folder.
    dir: TempDir,
    /// Where the Postman files are staged, and imports go.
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
        cx.bind_keys(zinne_app::postman::key_bindings());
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

/// Copy the Postman fixture `name` to `<tmp>/postman/<name>`.
fn stage(s: &Setup, name: &str) -> PathBuf {
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../zinne-postman/tests/fixtures/postman")
        .join(name);
    let staged = s.tmp.path().join("postman");
    fs::create_dir_all(&staged).unwrap();
    let path = staged.join(name);
    fs::copy(fixture, &path).unwrap();
    path
}

fn press(s: &mut Setup, id: CommandId) {
    let info = COMMANDS.iter().find(|c| c.id == id).unwrap();
    s.vcx.simulate_keystrokes(default_key(info).unwrap());
    s.vcx.run_until_parked();
}

/// A real key press (down then up), which is what clicks a focused control.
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

fn import_dialog(s: &mut Setup) -> Entity<PostmanImportDialog> {
    let shell = s.shell.clone();
    s.vcx
        .update(|_, cx| shell.read(cx).postman_import_dialog())
        .expect("Postman import dialog open")
}

fn report_view(s: &mut Setup) -> Option<Entity<ReportView>> {
    let shell = s.shell.clone();
    s.vcx.update(|_, cx| shell.read(cx).report_view())
}

/// Start the import of `file` the way the picker does, and let it prepare.
fn import_from(s: &mut Setup, file: PathBuf) {
    let shell = s.shell.clone();
    s.vcx.update(|window, cx| {
        shell.update(cx, |shell, cx| shell.import_postman_from(file, window, cx))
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

fn add_files(s: &mut Setup, files: Vec<PathBuf>) {
    let dialog = import_dialog(s);
    s.vcx
        .update(|_, cx| dialog.update(cx, |d, cx| d.add_files(files, cx)));
    s.vcx.run_until_parked();
    settle(s);
}

fn secrets(s: &mut Setup) -> Vec<SecretCandidate> {
    let dialog = import_dialog(s);
    s.vcx.update(|_, cx| dialog.read(cx).secrets())
}

fn collection_at(s: &mut Setup, root: &Path) -> Option<CollectionId> {
    s.model.read_with(s.vcx, |m, _| {
        m.ws.collections()
            .iter()
            .find(|c| c.collection.root == root)
            .map(|c| c.id)
    })
}

fn count_requests(folder: &Folder) -> usize {
    folder
        .children
        .iter()
        .map(|n| match n {
            Node::Folder(f) => count_requests(f),
            Node::Request(_) => 1,
        })
        .sum()
}

/// The confirmed import ran: written, then opened.
fn confirm(s: &mut Setup) {
    click(s, "postman-import-confirm");
    s.vcx.run_until_parked();
    settle(s);
}

fn notification(s: &mut Setup) -> Option<String> {
    label(s, "notification-message")
}

#[gpui_kit::test]
fn palette_lists_import_postman(cx: &mut TestAppContext) {
    let mut s = open(cx, false);
    let file = stage(&s, CODEGEN);

    // Listed and enabled even with no collection open; no default key.
    press(&mut s, CommandId::CommandPalette);
    let listed = rows(&mut s);
    let row = listed
        .iter()
        .find(|r| r.id == CommandId::ImportPostmanCollection)
        .expect("listed");
    assert_eq!(row.title, "Import Postman Collection…");
    assert!(row.enabled);
    assert!(applies(
        CommandId::ImportPostmanCollection,
        &Situation::default()
    ));
    let info = COMMANDS
        .iter()
        .find(|c| c.id == CommandId::ImportPostmanCollection)
        .unwrap();
    assert_eq!(default_key(info), None);

    // Running it asks for a file, then prepares it and opens the dialog.
    s.vcx.simulate_input("Import Postman Collection");
    s.vcx.run_until_parked();
    assert_eq!(rows(&mut s)[0].id, CommandId::ImportPostmanCollection);
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert!(s.vcx.did_prompt_for_paths());
    let picked = file.clone();
    s.vcx.simulate_path_prompt_response(move |options| {
        assert!(options.files && !options.directories && !options.multiple);
        Some(vec![picked])
    });
    s.vcx.run_until_parked();
    settle(&mut s);

    assert!(dialog_open(&mut s));
    let dialog = import_dialog(&mut s);
    assert_eq!(
        label(&mut s, "postman-summary").as_deref(),
        Some("23 requests in 0 folders · 0 environments")
    );
    assert_eq!(
        label(&mut s, "postman-report-count").as_deref(),
        Some("1 items in the report")
    );
    let (destination, name) = s.vcx.update(|_, cx| {
        let d = dialog.read(cx);
        (d.destination().to_path_buf(), d.folder_name(cx))
    });
    // No collection open: the file's folder.
    assert_eq!(destination, file.parent().unwrap());
    assert_eq!(name, "code-gen-test-cases");
    assert_eq!(
        label(&mut s, "postman-destination").as_deref(),
        Some(file.parent().unwrap().display().to_string().as_str())
    );
    // No candidates, no Secrets section rows.
    assert!(secrets(&mut s).is_empty());
    assert!(label(&mut s, "secret-toggle-0").is_none());
}

#[gpui_kit::test]
fn postman_import_writes_and_opens(cx: &mut TestAppContext) {
    let mut s = open(cx, true);
    let file = stage(&s, CODEGEN);
    let shell = s.shell.clone();
    s.vcx.update(|window, cx| {
        shell.update(cx, |shell, cx| {
            shell.import_postman_from(file.clone(), window, cx)
        })
    });
    // Prepared off the UI thread; meanwhile a notification says so.
    assert_eq!(
        notification(&mut s).as_deref(),
        Some("Reading codegen-test-cases.v2.1.json…")
    );
    s.vcx.run_until_parked();
    settle(&mut s);

    assert!(dialog_open(&mut s));
    let dialog = import_dialog(&mut s);
    // A collection is open: its parent folder.
    let destination = s
        .vcx
        .update(|_, cx| dialog.read(cx).destination().to_path_buf());
    assert_eq!(destination, s.dir.path());

    let dest = s.tmp.path().join("imports");
    set_destination(&mut s, dest.clone());
    confirm(&mut s);

    let root = dest.join("code-gen-test-cases");
    assert!(root.join("collection.toml").is_file());
    let c = collection_at(&mut s, &root).expect("opened");
    let requests = s.model.read_with(s.vcx, |m, _| {
        count_requests(&m.ws.collection(c).unwrap().collection.tree)
    });
    assert_eq!(requests, 23);
    assert_eq!(s.model.read_with(s.vcx, |m, _| m.ws.collections().len()), 2);

    // Ruling P4: exactly one entry, the three saved examples dropped.
    let view = report_view(&mut s).expect("report shown");
    assert!(dialog_open(&mut s));
    let (entries, collection) = s.vcx.update(|_, cx| {
        let v = view.read(cx);
        (v.entries().to_vec(), v.collection())
    });
    assert_eq!(collection, c);
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0].kind, "Examples dropped");
    assert_eq!(
        label(&mut s, "report-kind-0").as_deref(),
        Some("Examples dropped")
    );
    assert_eq!(
        label(&mut s, "report-message-0").as_deref(),
        Some("3 saved response examples were dropped")
    );
}

#[gpui_kit::test]
fn empty_report_shows_notification(cx: &mut TestAppContext) {
    let mut s = open(cx, true);
    let staged = s.tmp.path().join("postman");
    fs::create_dir_all(&staged).unwrap();
    let file = staged.join("one.postman_collection.json");
    fs::write(
        &file,
        r#"{
  "info": {
    "name": "One",
    "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"
  },
  "item": [
    { "name": "Ping", "request": { "method": "GET", "url": "https://example.com/ping" } }
  ]
}"#,
    )
    .unwrap();
    import_from(&mut s, file);
    assert_eq!(
        label(&mut s, "postman-summary").as_deref(),
        Some("1 requests in 0 folders · 0 environments")
    );
    let dest = s.tmp.path().join("imports");
    set_destination(&mut s, dest.clone());
    s.vcx.update(|window, cx| window.clear_notifications(cx));
    confirm(&mut s);

    assert!(collection_at(&mut s, &dest.join("one")).is_some());
    assert!(!dialog_open(&mut s));
    assert!(report_view(&mut s).is_none());
    assert_eq!(notification(&mut s).as_deref(), Some("Imported 1 request"));
}

#[gpui_kit::test]
fn postman_v1_shows_error_note(cx: &mut TestAppContext) {
    let mut s = open(cx, true);
    let file = stage(&s, "simplest.v1.json");
    import_from(&mut s, file);
    assert!(!dialog_open(&mut s));
    let shell = s.shell.clone();
    assert!(
        s.vcx
            .update(|_, cx| shell.read(cx).postman_import_dialog())
            .is_none()
    );
    assert_eq!(
        notification(&mut s).as_deref(),
        Some(
            "Couldn't import: Postman v1 collections aren't supported; \
             re-export it from Postman as v2.1"
        )
    );
}

#[gpui_kit::test]
fn secret_toggle_by_keyboard(cx: &mut TestAppContext) {
    let mut s = open(cx, true);
    let file = stage(&s, EDGE);
    let env = stage(&s, SECRETS_ENV);
    import_from(&mut s, file);
    add_files(&mut s, vec![env]);

    assert_eq!(
        label(&mut s, "secret-row-0").as_deref(),
        Some("Staging · apiToken · name looks secret")
    );
    assert_eq!(
        label(&mut s, "secret-row-1").as_deref(),
        Some("Staging · dbPassword · marked secret")
    );
    assert_eq!(
        label(&mut s, "secret-row-3").as_deref(),
        Some("Collection · token · name looks secret")
    );
    assert_eq!(label(&mut s, "secret-toggle-0").as_deref(), Some("Secret"));
    // The same control as the Environments editor's Secret: a checkbox.
    assert!(
        s.vcx
            .update(|window, _| window.try_find("secret-checkbox-0").is_some())
    );
    assert!(secrets(&mut s).iter().all(|c| c.secret), "on by default");

    // Focus the first toggle and press Enter: it toggles, nothing is written.
    let dialog = import_dialog(&mut s);
    s.vcx.update(|window, cx| {
        let section = dialog.read(cx).secrets_section().clone();
        section.update(cx, |sec, cx| sec.focus_toggle(0, window, cx));
    });
    s.vcx.run_until_parked();
    press_key(&mut s, "enter");
    settle(&mut s);
    let now = secrets(&mut s);
    assert!(!now[0].secret, "Enter pressed the focused toggle");
    assert!(now[1..].iter().all(|c| c.secret));
    assert!(dialog_open(&mut s), "Enter did not confirm the dialog");
    let dest = s.tmp.path().join("imports");
    assert!(!dest.exists());

    set_destination(&mut s, dest.clone());
    confirm(&mut s);
    let root = dest.join("edge-cases");
    assert!(collection_at(&mut s, &root).is_some());
    let text = fs::read_to_string(root.join("environments/staging.toml")).unwrap();
    let env = parse_environment("staging", &text).unwrap();
    assert_eq!(
        env.vars.get("apiToken").map(String::as_str),
        Some("tok-123")
    );
    assert_eq!(env.secret_names, ["dbPassword", "clientSecret", "token"]);
}

#[gpui_kit::test]
fn add_envs_reprepares_and_keeps_choices(cx: &mut TestAppContext) {
    let mut s = open(cx, true);
    let file = stage(&s, EDGE);
    let env = stage(&s, SECRETS_ENV);
    let codegen = stage(&s, CODEGEN);
    import_from(&mut s, file);

    // The collection's own `token` only; its secret needs a `default` env.
    assert_eq!(
        secrets(&mut s)
            .iter()
            .map(|c| (c.scope.clone(), c.name.clone(), c.secret))
            .collect::<Vec<_>>(),
        [(SecretScope::Collection, "token".to_string(), true)]
    );
    assert_eq!(
        label(&mut s, "postman-summary").as_deref(),
        Some("9 requests in 1 folders · 1 environments")
    );
    click(&mut s, "secret-toggle-0");
    assert!(!secrets(&mut s)[0].secret);
    assert_eq!(
        label(&mut s, "postman-summary").as_deref(),
        Some("9 requests in 1 folders · 0 environments")
    );

    // Add environments… picks several files, then prepares again.
    assert_eq!(
        label(&mut s, "postman-add-envs-button").as_deref(),
        Some("Add Environments…")
    );
    click(&mut s, "postman-add-envs");
    assert!(s.vcx.did_prompt_for_paths());
    let picked = env.clone();
    s.vcx.simulate_path_prompt_response(move |options| {
        assert!(options.files && !options.directories && options.multiple);
        Some(vec![picked])
    });
    s.vcx.run_until_parked();
    settle(&mut s);

    let now = secrets(&mut s);
    let staging = || SecretScope::Environment("Staging".to_string());
    assert_eq!(
        now.iter()
            .map(|c| (c.scope.clone(), c.name.as_str(), c.secret))
            .collect::<Vec<_>>(),
        [
            (staging(), "apiToken", true),
            (staging(), "dbPassword", true),
            (staging(), "clientSecret", true),
            // Still exists: the user's choice is kept.
            (SecretScope::Collection, "token", false),
        ]
    );
    assert_eq!(
        label(&mut s, "postman-summary").as_deref(),
        Some("9 requests in 1 folders · 1 environments")
    );
    assert_eq!(
        label(&mut s, "secret-row-3").as_deref(),
        Some("Collection · token · name looks secret")
    );

    // A collection is not an environment: an inline error, nothing changes.
    add_files(&mut s, vec![codegen.clone()]);
    assert_eq!(
        label(&mut s, "postman-import-error"),
        Some(format!(
            "Couldn't import: {} is a Postman collection, not an environment or globals file",
            codegen.display()
        ))
    );
    assert_eq!(secrets(&mut s), now);
    assert!(dialog_open(&mut s));

    // The kept choice is what gets written.
    let dest = s.tmp.path().join("imports");
    set_destination(&mut s, dest.clone());
    confirm(&mut s);
    let root = dest.join("edge-cases");
    assert!(collection_at(&mut s, &root).is_some());
    let collection = fs::read_to_string(root.join("collection.toml")).unwrap();
    assert!(collection.contains("coll-tok-9f3e"), "{collection}");
    let text = fs::read_to_string(root.join("environments/staging.toml")).unwrap();
    let env = parse_environment("staging", &text).unwrap();
    assert_eq!(env.secret_names, ["apiToken", "dbPassword", "clientSecret"]);
}

#[gpui_kit::test]
fn existing_folder_shows_error(cx: &mut TestAppContext) {
    let mut s = open(cx, true);
    let file = stage(&s, EDGE);
    let dest = s.tmp.path().join("imports");
    let existing = dest.join("edge-cases");
    fs::create_dir_all(&existing).unwrap();
    fs::write(existing.join("mine.txt"), "keep").unwrap();

    import_from(&mut s, file);
    set_destination(&mut s, dest.clone());
    confirm(&mut s);

    // The dialog stays open with the error; nothing is written.
    assert!(dialog_open(&mut s));
    assert_eq!(
        label(&mut s, "postman-import-error"),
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
    assert_eq!(names, ["edge-cases"]);
    let inside: Vec<_> = fs::read_dir(&existing).unwrap().collect();
    assert_eq!(inside.len(), 1);
    assert_eq!(s.model.read_with(s.vcx, |m, _| m.ws.collections().len()), 1);
    assert!(report_view(&mut s).is_none());
}

/// Which secret toggle has the keyboard focus, if any.
fn focused_toggle(s: &mut Setup) -> Option<usize> {
    let dialog = import_dialog(s);
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        let section = dialog.read(cx).secrets_section().clone();
        section.read(cx).focused_toggle(window)
    })
}

fn dir_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[gpui_kit::test]
fn enter_on_add_envs_and_choose_presses_them(cx: &mut TestAppContext) {
    let mut s = open(cx, true);
    let file = stage(&s, EDGE);
    import_from(&mut s, file);
    // The destination is the open collection's parent folder.
    let before = dir_names(s.dir.path());

    // The folder name has the focus; Tab reaches Add environments….
    s.vcx.simulate_keystrokes("tab");
    s.vcx.run_until_parked();
    press_key(&mut s, "enter");
    settle(&mut s);
    assert!(
        s.vcx.did_prompt_for_paths(),
        "Enter pressed Add environments…"
    );
    s.vcx.simulate_path_prompt_response(|options| {
        assert!(options.files && options.multiple);
        None
    });
    s.vcx.run_until_parked();
    assert!(dialog_open(&mut s), "Enter did not confirm the dialog");
    assert_eq!(dir_names(s.dir.path()), before, "nothing written");

    // Shift-Tab twice: back past the folder name to Choose….
    s.vcx.simulate_keystrokes("shift-tab shift-tab");
    s.vcx.run_until_parked();
    press_key(&mut s, "enter");
    settle(&mut s);
    assert!(s.vcx.did_prompt_for_paths(), "Enter pressed Choose…");
    s.vcx.simulate_path_prompt_response(|options| {
        assert!(options.directories && !options.files);
        None
    });
    s.vcx.run_until_parked();
    assert!(dialog_open(&mut s), "Enter did not confirm the dialog");
    assert_eq!(dir_names(s.dir.path()), before, "nothing written");
}

#[gpui_kit::test]
fn tab_from_folder_name_reaches_secret_toggle(cx: &mut TestAppContext) {
    let mut s = open(cx, true);
    let file = stage(&s, EDGE);
    import_from(&mut s, file);
    assert_eq!(focused_toggle(&mut s), None);

    // Folder name → Add environments… → the first toggle.
    s.vcx.simulate_keystrokes("tab tab");
    s.vcx.run_until_parked();
    assert_eq!(focused_toggle(&mut s), Some(0));
    press_key(&mut s, "space");
    assert!(!secrets(&mut s)[0].secret);
}

#[gpui_kit::test]
fn shrinking_candidates_keeps_focus_in_section(cx: &mut TestAppContext) {
    let mut s = open(cx, true);
    let file = stage(&s, EDGE);
    let env = stage(&s, SECRETS_ENV);
    import_from(&mut s, file);
    add_files(&mut s, vec![env]);
    let all = secrets(&mut s);
    assert_eq!(all.len(), 4);

    let dialog = import_dialog(&mut s);
    let section = s
        .vcx
        .update(|_, cx| dialog.read(cx).secrets_section().clone());
    s.vcx
        .update(|window, cx| section.update(cx, |sec, cx| sec.focus_toggle(3, window, cx)));
    assert_eq!(focused_toggle(&mut s), Some(3));

    // The focused toggle goes: the last remaining one takes the focus.
    let two = all[..2].to_vec();
    s.vcx
        .update(|_, cx| section.update(cx, |sec, cx| sec.set_candidates(two, cx)));
    s.vcx.run_until_parked();
    assert_eq!(focused_toggle(&mut s), Some(1));
    assert!(label(&mut s, "secret-toggle-3").is_none());

    // None left: the section itself keeps the focus inside the dialog.
    s.vcx
        .update(|_, cx| section.update(cx, |sec, cx| sec.set_candidates(Vec::new(), cx)));
    s.vcx.run_until_parked();
    assert_eq!(focused_toggle(&mut s), None);
    let held = s.vcx.update(|window, cx| {
        window.render_frame(cx);
        section.read(cx).contains_focus(window, cx)
    });
    assert!(held);
    assert!(dialog_open(&mut s));
}

// ---- "Import Postman Environment…" (Task 18) ----

const GLOBALS: &str = "globals-env-data-files.postman_globals.json";

fn env_dialog(s: &mut Setup) -> Entity<EnvImportDialog> {
    let shell = s.shell.clone();
    s.vcx
        .update(|_, cx| shell.read(cx).postman_env_dialog())
        .expect("environment import dialog open")
}

/// Start importing `paths` the way the picker does, and let them prepare.
fn env_import_from(s: &mut Setup, paths: Vec<PathBuf>) {
    let shell = s.shell.clone();
    s.vcx.update(|window, cx| {
        shell.update(cx, |shell, cx| {
            shell.import_postman_env_from(paths, window, cx)
        })
    });
    s.vcx.run_until_parked();
    settle(s);
}

fn planned(s: &mut Setup) -> Vec<String> {
    let dialog = env_dialog(s);
    s.vcx
        .update(|_, cx| dialog.read(cx).planned_names().to_vec())
}

/// Click Import once it stays put, then let the queued import run without
/// moving the clock, so the disk watcher can't reload on its own.
fn confirm_env(s: &mut Setup) {
    let id: gpui_kit::ElementId = "env-import-confirm".into();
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
    s.vcx.run_until_parked();
}

fn sample_api(s: &mut Setup) -> CollectionId {
    let root = s.dir.path().join("sample-api");
    collection_at(s, &root).expect("sample-api open")
}

#[gpui_kit::test]
fn palette_lists_import_postman_env_disabled_without_collection(cx: &mut TestAppContext) {
    let mut s = open(cx, false);
    press(&mut s, CommandId::CommandPalette);
    let row = rows(&mut s)
        .into_iter()
        .find(|r| r.id == CommandId::ImportPostmanEnvironment)
        .expect("listed");
    assert_eq!(row.title, "Import Postman Environment…");
    assert!(!row.enabled);
    assert!(!applies(
        CommandId::ImportPostmanEnvironment,
        &Situation::default()
    ));
    assert!(applies(
        CommandId::ImportPostmanEnvironment,
        &Situation {
            has_collection: true,
            ..Situation::default()
        }
    ));
    let info = COMMANDS
        .iter()
        .find(|c| c.id == CommandId::ImportPostmanEnvironment)
        .unwrap();
    assert_eq!(default_key(info), None);
    assert_eq!(CommandId::ALL.len(), 55);
}

#[gpui_kit::test]
fn palette_import_postman_env_asks_for_files(cx: &mut TestAppContext) {
    let mut s = open(cx, true);
    let env = stage(&s, SECRETS_ENV);
    let globals = stage(&s, GLOBALS);
    press(&mut s, CommandId::CommandPalette);
    s.vcx.simulate_input("Import Postman Environment");
    s.vcx.run_until_parked();
    let first = rows(&mut s)[0].clone();
    assert_eq!(first.id, CommandId::ImportPostmanEnvironment);
    assert!(first.enabled);
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert!(s.vcx.did_prompt_for_paths());
    let picked = vec![env, globals];
    s.vcx.simulate_path_prompt_response(move |options| {
        assert!(options.files && !options.directories && options.multiple);
        Some(picked)
    });
    s.vcx.run_until_parked();
    settle(&mut s);

    assert!(dialog_open(&mut s));
    let c = sample_api(&mut s);
    let dialog = env_dialog(&mut s);
    assert_eq!(s.vcx.update(|_, cx| dialog.read(cx).collection()), c);
    assert_eq!(planned(&mut s), ["staging-2"]);
}

#[gpui_kit::test]
fn env_import_into_open_collection(cx: &mut TestAppContext) {
    let mut s = open(cx, true);
    let env = stage(&s, SECRETS_ENV);
    let c = sample_api(&mut s);
    let shell = s.shell.clone();
    s.vcx.update(|window, cx| {
        shell.update(cx, |shell, cx| {
            shell.import_postman_env_from(vec![env.clone()], window, cx)
        })
    });
    // Prepared off the UI thread; meanwhile a notification says so.
    assert_eq!(
        notification(&mut s).as_deref(),
        Some("Reading secrets.postman_environment.json…")
    );
    s.vcx.run_until_parked();
    settle(&mut s);

    assert!(dialog_open(&mut s));
    let dialog = env_dialog(&mut s);
    // The current collection by default; `staging` is taken there (P2).
    assert_eq!(s.vcx.update(|_, cx| dialog.read(cx).collection()), c);
    assert_eq!(planned(&mut s), ["staging-2"]);
    assert_eq!(
        label(&mut s, "env-import-name-0").as_deref(),
        Some("staging-2")
    );
    // The shared Secrets section, every candidate on by default.
    assert_eq!(
        label(&mut s, "secret-row-1").as_deref(),
        Some("Staging · dbPassword · marked secret")
    );
    let candidates = s.vcx.update(|_, cx| dialog.read(cx).secrets());
    assert_eq!(candidates.len(), 3);
    assert!(candidates.iter().all(|c| c.secret));

    s.vcx.update(|window, cx| window.clear_notifications(cx));
    confirm_env(&mut s);
    settle(&mut s);

    let root = s.dir.path().join("sample-api");
    assert!(root.join("environments/staging-2.toml").is_file());
    assert!(root.join(".local/secrets/staging-2.toml").is_file());
    let shell = s.shell.clone();
    let items = s
        .vcx
        .update(|_, cx| shell.read(cx).env_switcher().read(cx).items(cx));
    assert!(items.iter().any(|i| i == "staging-2"), "{items:?}");
    assert_eq!(
        notification(&mut s).as_deref(),
        Some("Imported environment staging-2 into Sample API")
    );
    // The import dialog closed; the report lists the rename and the secrets.
    assert!(!rendered(&mut s, "env-import-dialog"));
    let view = report_view(&mut s).expect("report shown");
    let (entries, collection) = s.vcx.update(|_, cx| {
        let v = view.read(cx);
        (v.entries().to_vec(), v.collection())
    });
    assert_eq!(collection, c);
    assert!(
        entries.iter().any(|e| e.kind == "Renamed environment"),
        "{entries:?}"
    );
}

#[gpui_kit::test]
fn env_import_conflict_reloads_and_reports(cx: &mut TestAppContext) {
    let mut s = open(cx, true);
    let globals = stage(&s, GLOBALS);
    let c = sample_api(&mut s);
    env_import_from(&mut s, vec![globals]);
    assert!(dialog_open(&mut s));
    assert!(planned(&mut s).is_empty());

    // Someone edits collection.toml between the dialog and the write.
    let file = s.dir.path().join("sample-api/collection.toml");
    let edited = fs::read_to_string(&file)
        .unwrap()
        .replace("name = \"Sample API\"", "name = \"Edited API\"");
    fs::write(&file, &edited).unwrap();
    s.vcx.update(|window, cx| window.clear_notifications(cx));
    confirm_env(&mut s);

    // Nothing written; the collection was reloaded (the clock never moved,
    // so not by the watcher), and the user is told.
    assert_eq!(fs::read_to_string(&file).unwrap(), edited);
    let name = s.model.read_with(s.vcx, |m, _| {
        m.ws.collection(c).unwrap().collection.meta.name.clone()
    });
    assert_eq!(name, "Edited API");
    assert_eq!(
        notification(&mut s).as_deref(),
        Some(
            "Couldn't import environments: collection.toml changed on disk; \
             reloaded — try the import again"
        )
    );
}

#[gpui_kit::test]
fn env_import_collection_select(cx: &mut TestAppContext) {
    let mut s = open(cx, true);
    let env = stage(&s, SECRETS_ENV);
    let first = sample_api(&mut s);
    let other = s.dir.path().join("other");
    fs::create_dir_all(&other).unwrap();
    fs::write(
        other.join("collection.toml"),
        "version = 1\nname = \"Other API\"\n",
    )
    .unwrap();
    let second = s
        .model
        .update(s.vcx, |m, cx| {
            let id = m.ws.open_collection(&other);
            cx.notify();
            id
        })
        .unwrap();
    s.vcx.run_until_parked();

    env_import_from(&mut s, vec![env]);
    let dialog = env_dialog(&mut s);
    assert_eq!(s.vcx.update(|_, cx| dialog.read(cx).collection()), first);
    assert_eq!(planned(&mut s), ["staging-2"]);

    // The second collection has no `staging`: the name stays.
    s.vcx
        .update(|window, cx| dialog.update(cx, |d, cx| d.select_collection(second, window, cx)));
    s.vcx.run_until_parked();
    assert_eq!(s.vcx.update(|_, cx| dialog.read(cx).collection()), second);
    assert_eq!(planned(&mut s), ["staging"]);
    assert_eq!(
        label(&mut s, "env-import-name-0").as_deref(),
        Some("staging")
    );

    confirm_env(&mut s);
    settle(&mut s);
    assert!(other.join("environments/staging.toml").is_file());
    assert!(
        !s.dir
            .path()
            .join("sample-api/environments/staging-2.toml")
            .exists()
    );
}

#[gpui_kit::test]
fn env_import_into_closed_collection_does_nothing(cx: &mut TestAppContext) {
    let mut s = open(cx, true);
    let env = stage(&s, SECRETS_ENV);
    let c = sample_api(&mut s);
    env_import_from(&mut s, vec![env]);
    let envs = s.dir.path().join("sample-api/environments");
    let before = dir_names(&envs);

    // Closed while the dialog is open.
    s.model.update(s.vcx, |m, cx| {
        m.ws.force_close_collection(c);
        cx.notify();
    });
    s.vcx.run_until_parked();
    confirm_env(&mut s);
    settle(&mut s);

    assert!(dialog_open(&mut s));
    assert!(env_dialog_open(&mut s));
    assert!(rendered(&mut s, "env-import-dialog"));
    assert_eq!(
        label(&mut s, "env-import-error").as_deref(),
        Some("That collection is no longer open")
    );
    assert_eq!(dir_names(&envs), before);
    let secrets = s.dir.path().join("sample-api/.local/secrets");
    assert!(!secrets.join("staging-2.toml").exists());
}

/// Whether the element `id` is on screen.
fn rendered(s: &mut Setup, id: &'static str) -> bool {
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(id).is_some()
    })
}

fn env_dialog_open(s: &mut Setup) -> bool {
    let shell = s.shell.clone();
    s.vcx
        .update(|_, cx| shell.read(cx).postman_env_dialog())
        .is_some()
}

#[gpui_kit::test]
fn env_import_waits_for_a_save_queued_before_it(cx: &mut TestAppContext) {
    let mut s = open(cx, true);
    let env = stage(&s, SECRETS_ENV);
    let c = sample_api(&mut s);
    let plan = Arc::new(EnvImport::prepare(&[env]).unwrap());

    let events: Rc<RefCell<Vec<&'static str>>> = Rc::default();
    let seen = events.clone();
    let _subscription = s.vcx.update(|_, cx| {
        cx.subscribe(&s.model, move |_, event: &ModelEvent, _| match event {
            ModelEvent::SaveFinished { result, .. } => {
                assert!(result.is_ok(), "save failed");
                seen.borrow_mut().push("save");
            }
            ModelEvent::PostmanEnvImported { result, .. } => {
                assert!(result.is_ok(), "import failed: {:?}", result.as_ref().err());
                seen.borrow_mut().push("env-import");
            }
            _ => {}
        })
    });

    s.model.update(s.vcx, |m, cx| {
        let tab =
            m.ws.open_request(c, &RelPath::from("users/list.toml"))
                .unwrap();
        m.ws.update_draft(tab, |r| r.name = "Listed".to_string());
        m.queue_save(tab, cx);
        m.queue_postman_env_import(c, plan, cx);
    });
    s.vcx.run_until_parked();

    assert_eq!(*events.borrow(), ["save", "env-import"]);
    let root = s.dir.path().join("sample-api");
    assert!(root.join("environments/staging-2.toml").is_file());
    assert!(
        fs::read_to_string(root.join("users/list.toml"))
            .unwrap()
            .contains("Listed")
    );
}

#[gpui_kit::test]
fn enter_on_collection_select_does_not_import(cx: &mut TestAppContext) {
    let mut s = open(cx, true);
    let env = stage(&s, SECRETS_ENV);
    env_import_from(&mut s, vec![env]);
    let envs = s.dir.path().join("sample-api/environments");
    let before = dir_names(&envs);

    // The collection select has the focus when the dialog opens: Enter
    // opens its menu, it doesn't confirm the dialog.
    press_key(&mut s, "enter");
    settle(&mut s);
    assert!(env_dialog_open(&mut s));
    assert!(rendered(&mut s, "env-import-dialog"));
    assert_eq!(dir_names(&envs), before, "nothing written");

    // Enter again picks the highlighted collection in the open menu; still
    // no import.
    press_key(&mut s, "enter");
    settle(&mut s);
    assert!(rendered(&mut s, "env-import-dialog"));
    assert_eq!(dir_names(&envs), before, "nothing written");

    // Tab reaches the first secret toggle; Enter presses it.
    let dialog = env_dialog(&mut s);
    s.vcx.simulate_keystrokes("tab");
    s.vcx.run_until_parked();
    let focused = s.vcx.update(|window, cx| {
        window.render_frame(cx);
        let section = dialog.read(cx).secrets_section().clone();
        section.read(cx).focused_toggle(window)
    });
    assert_eq!(focused, Some(0));
    press_key(&mut s, "enter");
    settle(&mut s);
    assert!(!s.vcx.update(|_, cx| dialog.read(cx).secrets())[0].secret);
    assert!(rendered(&mut s, "env-import-dialog"));
    assert_eq!(dir_names(&envs), before, "nothing written");
}
