//! "Update from OpenAPI…": the source step, the off-thread preview, the sync
//! screen's sections, picks and detail, and Apply through the disk queue
//! (D1, R12–R14).

use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui_kit::base::Root;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Entity, KeyDownEvent, KeyUpEvent, Keystroke, TestAppContext, VisualTestContext,
};
use tempfile::TempDir;
use zinne_app::actions::{default_key, keymap};
use zinne_app::model::WorkspaceModel;
use zinne_app::openapi::SyncView;
use zinne_app::palette::{PaletteRow, Situation, applies};
use zinne_app::shell::Shell;
use zinne_app::theme::load_themes;
use zinne_core::collection::RelPath;
use zinne_openapi::{Field, ImportPlan, Pick, RemovedChoice};
use zinne_workspace::commands::{COMMANDS, CommandId};
use zinne_workspace::settings::Settings;
use zinne_workspace::workspace::{CollectionId, Workspace};

const SOURCE: &str = "shop";
const LIST: &str = "items/listitems.toml";
const GET: &str = "items/getitem.toml";
const DELETE: &str = "items/deleteitem.toml";
const CREATE: &str = "items/createitem.toml";

const V1: &str = r#"openapi: 3.0.3
info: {title: Shop, version: '1'}
servers:
  - {url: 'https://api.shop.test', description: Production}
paths:
  /items:
    get:
      operationId: listItems
      summary: List items
      tags: [items]
      parameters:
        - {name: limit, in: query, schema: {type: integer, default: 10}}
      responses: {'200': {description: ok}}
  /items/{id}:
    get:
      operationId: getItem
      summary: Get item
      tags: [items]
      parameters:
        - {name: id, in: path, required: true, schema: {type: string}}
      responses: {'200': {description: ok}}
    delete:
      operationId: deleteItem
      summary: Delete item
      tags: [items]
      parameters:
        - {name: id, in: path, required: true, schema: {type: string}}
      responses: {'204': {description: gone}}
"#;

/// `limit` defaults to 20 (the user made it 15: a conflict), `getItem` gains
/// a `verbose` param (a plain change), `deleteItem` is gone and `createItem`
/// is new.
const V2: &str = r#"openapi: 3.0.3
info: {title: Shop, version: '2'}
servers:
  - {url: 'https://api.shop.test', description: Production}
paths:
  /items:
    get:
      operationId: listItems
      summary: List items
      tags: [items]
      parameters:
        - {name: limit, in: query, schema: {type: integer, default: 20}}
      responses: {'200': {description: ok}}
    post:
      operationId: createItem
      summary: Create item
      tags: [items]
      responses: {'201': {description: created}}
  /items/{id}:
    get:
      operationId: getItem
      summary: Get item
      tags: [items]
      parameters:
        - {name: id, in: path, required: true, schema: {type: string}}
        - {name: verbose, in: query, schema: {type: boolean, default: true}}
      responses: {'200': {description: ok}}
"#;

struct Setup<'a> {
    tmp: TempDir,
    c: CollectionId,
    model: Entity<WorkspaceModel>,
    shell: Entity<Shell>,
    vcx: &'a mut VisualTestContext,
}

impl Setup<'_> {
    fn root(&self) -> PathBuf {
        self.tmp.path().join("c")
    }

    fn v1(&self) -> PathBuf {
        self.tmp.path().join("v1.yaml")
    }

    fn v2(&self) -> PathBuf {
        self.tmp.path().join("v2.yaml")
    }
}

/// `<tmp>/v1.yaml` imported into `<tmp>/c`, the user's edit of `limit` to
/// 15, then opened in the shell; `<tmp>/v2.yaml` next to it.
fn open(cx: &mut TestAppContext) -> Setup<'_> {
    open_with(cx, |_| {})
}

/// `open`, with `edit` run on the collection root before it is opened.
fn open_with(cx: &mut TestAppContext, edit: impl FnOnce(&Path)) -> Setup<'_> {
    cx.update(|cx| {
        gpui_kit::init(cx);
        load_themes(cx);
        cx.bind_keys(keymap());
        cx.bind_keys(zinne_app::openapi::sync_key_bindings());
    });
    let tmp = TempDir::new().unwrap();
    let v1 = tmp.path().join("v1.yaml");
    fs::write(&v1, V1).unwrap();
    fs::write(tmp.path().join("v2.yaml"), V2).unwrap();
    let root = tmp.path().join("c");
    ImportPlan::prepare(&v1).unwrap().write(&root).unwrap();
    let list = RelPath::from(LIST).to_path(&root);
    let edited = fs::read_to_string(&list).unwrap().replace("10", "15");
    fs::write(&list, edited).unwrap();
    edit(&root);
    let mut ws = Workspace::new(Settings::default());
    let c = ws.open_collection(&root).unwrap();
    let model = cx.new(|_| WorkspaceModel::new(ws, None));
    let shell_model = model.clone();
    let (window_root, vcx) = cx.add_window_view(move |window, cx| {
        let shell = cx.new(|cx| Shell::new(shell_model, window, cx));
        Root::new(shell, window, cx)
    });
    let shell = vcx.update(|_, cx| {
        window_root
            .read(cx)
            .view()
            .clone()
            .downcast::<Shell>()
            .unwrap()
    });
    vcx.run_until_parked();
    Setup {
        tmp,
        c,
        model,
        shell,
        vcx,
    }
}

fn read(root: &Path, rel: &str) -> String {
    fs::read_to_string(RelPath::from(rel).to_path(root)).unwrap()
}

/// Every file under `dir` with its bytes, hashed in path order.
fn tree_hash(dir: &Path) -> u64 {
    fn walk(dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                walk(&entry.path(), out);
            } else {
                out.push((entry.path(), fs::read(entry.path()).unwrap()));
            }
        }
    }
    let mut files = Vec::new();
    walk(dir, &mut files);
    files.sort();
    let mut h = DefaultHasher::new();
    files.hash(&mut h);
    h.finish()
}

fn press(s: &mut Setup, id: CommandId) {
    let info = COMMANDS.iter().find(|c| c.id == id).unwrap();
    s.vcx.simulate_keystrokes(default_key(info).unwrap());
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

fn sync_view(s: &mut Setup) -> Entity<SyncView> {
    let shell = s.shell.clone();
    s.vcx
        .update(|_, cx| shell.read(cx).sync_view())
        .expect("sync screen open")
}

/// Preview `spec` the way the source step does, and let it plan.
fn preview(s: &mut Setup, spec: PathBuf) {
    let (shell, c) = (s.shell.clone(), s.c);
    s.vcx.update(|window, cx| {
        shell.update(cx, |shell, cx| {
            shell.preview_openapi(c, SOURCE, spec, window, cx)
        })
    });
    s.vcx.run_until_parked();
    settle(s);
}

/// The index in `plan.changed` of the op at `path`.
fn changed_ix(s: &mut Setup, path: &str) -> usize {
    let view = sync_view(s);
    s.vcx.update(|_, cx| {
        let plan = view.read(cx).plan().expect("previewed");
        plan.changed
            .iter()
            .position(|c| c.path.as_str() == path)
            .expect("changed op")
    })
}

fn removed_ix(s: &mut Setup, path: &str) -> usize {
    let view = sync_view(s);
    s.vcx.update(|_, cx| {
        let plan = view.read(cx).plan().expect("previewed");
        plan.removed
            .iter()
            .position(|r| r.path.as_str() == path)
            .expect("removed op")
    })
}

/// The `limit` conflict: (op ix, diff ix).
fn limit_conflict(s: &mut Setup) -> (usize, usize) {
    let op = changed_ix(s, LIST);
    let view = sync_view(s);
    let d = s.vcx.update(|_, cx| {
        let plan = view.read(cx).plan().unwrap();
        plan.changed[op]
            .diffs
            .iter()
            .position(|d| d.field == Field::Param("limit".into(), 0))
            .expect("limit diff")
    });
    (op, d)
}

/// Press and release Space, which clicks the focused button.
fn press_space(s: &mut Setup) {
    press_key(s, "space");
}

/// A real key press (down then up), which is what clicks a focused button.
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

fn notification(s: &mut Setup) -> Option<String> {
    label(s, "notification-message")
}

#[gpui_kit::test]
fn palette_update_from_openapi_enabled_only_with_source(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let info = COMMANDS
        .iter()
        .find(|c| c.id == CommandId::UpdateFromOpenApi)
        .unwrap();
    assert_eq!(info.title, "Update from OpenAPI…");
    assert_eq!(default_key(info), None);
    assert!(!applies(
        CommandId::UpdateFromOpenApi,
        &Situation::default()
    ));
    let with_source = Situation {
        has_collection: true,
        has_openapi: true,
        ..Situation::default()
    };
    assert!(applies(CommandId::UpdateFromOpenApi, &with_source));
    let without = Situation {
        has_collection: true,
        ..Situation::default()
    };
    assert!(!applies(CommandId::UpdateFromOpenApi, &without));

    // The open collection has an `[[openapi]]` source: enabled, and running
    // it from the palette opens the source step with the recorded spec.
    press(&mut s, CommandId::CommandPalette);
    s.vcx.simulate_input("Update from OpenAPI");
    s.vcx.run_until_parked();
    let top = rows(&mut s)[0].clone();
    assert_eq!(top.id, CommandId::UpdateFromOpenApi);
    assert!(top.enabled);
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    settle(&mut s);
    assert!(dialog_open(&mut s));
    // The recorded `source`, resolved against the collection root.
    let recorded = s.root().join("../v1.yaml");
    assert_eq!(
        label(&mut s, "sync-spec").as_deref(),
        Some(recorded.display().to_string().as_str())
    );
    // A single source: no select.
    assert!(label(&mut s, "sync-source").is_none());
    assert!(label(&mut s, "sync-section-added").is_none());

    // Choose… asks for a spec file; Preview plans against it.
    click(&mut s, "sync-choose");
    assert!(s.vcx.did_prompt_for_paths());
    let v2 = s.v2();
    let picked = v2.clone();
    s.vcx.simulate_path_prompt_response(move |options| {
        assert!(options.files && !options.directories && !options.multiple);
        Some(vec![picked])
    });
    s.vcx.run_until_parked();
    assert_eq!(
        label(&mut s, "sync-spec").as_deref(),
        Some(v2.display().to_string().as_str())
    );
    click(&mut s, "sync-preview");
    s.vcx.run_until_parked();
    settle(&mut s);
    assert_eq!(
        label(&mut s, "sync-section-added").as_deref(),
        Some("Added, 1")
    );

    // A collection without a source: listed disabled.
    s.vcx.update(|window, cx| window.close_dialog(cx));
    settle(&mut s);
    let c = s.c;
    s.model.update(s.vcx, |m, cx| {
        m.ws.force_close_collection(c);
        cx.notify();
    });
    s.vcx.run_until_parked();
    press(&mut s, CommandId::CommandPalette);
    s.vcx.simulate_input("Update from OpenAPI");
    s.vcx.run_until_parked();
    let top = rows(&mut s)[0].clone();
    assert_eq!(top.id, CommandId::UpdateFromOpenApi);
    assert!(!top.enabled);
}

#[gpui_kit::test]
fn sync_screen_lists_sections(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let v2 = s.v2();
    preview(&mut s, v2);
    assert!(dialog_open(&mut s));
    assert_eq!(
        label(&mut s, "sync-section-added").as_deref(),
        Some("Added, 1")
    );
    assert_eq!(
        label(&mut s, "sync-section-changed").as_deref(),
        Some("Changed, 1")
    );
    assert_eq!(
        label(&mut s, "sync-section-removed").as_deref(),
        Some("Removed, 1")
    );
    assert_eq!(
        label(&mut s, "sync-section-conflicts").as_deref(),
        Some("Conflicts, 1")
    );

    // Rows: the path and the request name; a conflicting op is listed once,
    // under Conflicts.
    let get = changed_ix(&mut s, GET);
    let list = changed_ix(&mut s, LIST);
    assert_eq!(
        label(&mut s, format!("sync-op-changed-{get}")).as_deref(),
        Some("items/getitem.toml · Get item")
    );
    assert_eq!(
        label(&mut s, format!("sync-op-conflict-{list}")).as_deref(),
        Some("items/listitems.toml · List items")
    );
    assert!(label(&mut s, format!("sync-op-changed-{list}")).is_none());
    assert!(label(&mut s, format!("sync-op-conflict-{get}")).is_none());
    assert_eq!(
        label(&mut s, "sync-op-added-0").as_deref(),
        Some("items/createitem.toml · Create item")
    );
    assert_eq!(
        label(&mut s, "sync-op-removed-0").as_deref(),
        Some("items/deleteitem.toml · Delete item")
    );

    // The conflict's detail: one row per field diff with base / mine / spec.
    click(&mut s, format!("sync-op-conflict-{list}"));
    let (op, d) = limit_conflict(&mut s);
    assert_eq!(
        label(&mut s, format!("diff-{op}-{d}-field")).as_deref(),
        Some("Query param `limit`")
    );
    assert_eq!(
        label(&mut s, format!("diff-{op}-{d}-base")).as_deref(),
        Some("10 (disabled)")
    );
    assert_eq!(
        label(&mut s, format!("diff-{op}-{d}-mine")).as_deref(),
        Some("15 (disabled)")
    );
    assert_eq!(
        label(&mut s, format!("diff-{op}-{d}-spec")).as_deref(),
        Some("20 (disabled)")
    );
    assert_eq!(
        label(&mut s, format!("diff-{op}-{d}-outcome")).as_deref(),
        Some("Conflict")
    );
    assert_eq!(
        label(&mut s, format!("pick-{op}-{d}-mine")).as_deref(),
        Some("Keep Mine")
    );
    assert!(s.vcx.update(|window, _| {
        window
            .try_find(gpui_kit::SharedString::from(format!("pick-{op}-{d}-group")))
            .is_some()
    }));
    assert_eq!(
        label(&mut s, format!("pick-{op}-{d}-spec")).as_deref(),
        Some("Take Spec")
    );
    assert!(label(&mut s, format!("pick-{op}-{d}-spec")).is_some());

    // An added op shows its method and URL.
    click(&mut s, "sync-op-added-0");
    assert_eq!(label(&mut s, "sync-added-method").as_deref(), Some("POST"));
    assert_eq!(
        label(&mut s, "sync-added-url").as_deref(),
        Some("{{baseUrl}}/items")
    );

    // A removed op offers Keep / Delete.
    click(&mut s, "sync-op-removed-0");
    assert!(label(&mut s, "removed-0-keep").is_some());
    assert!(label(&mut s, "removed-0-delete").is_some());

    // The report is collapsed to its count.
    assert_eq!(
        label(&mut s, "sync-report-toggle").as_deref(),
        Some("Report (0)")
    );
}

#[gpui_kit::test]
fn nothing_written_before_apply(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let root = s.root();
    let before = tree_hash(&root);
    let v2 = s.v2();
    preview(&mut s, v2);
    let list = changed_ix(&mut s, LIST);
    click(&mut s, format!("sync-op-conflict-{list}"));
    let (op, d) = limit_conflict(&mut s);
    click(&mut s, format!("pick-{op}-{d}-spec"));
    click(&mut s, "sync-op-removed-0");
    click(&mut s, "removed-0-delete");
    assert_eq!(tree_hash(&root), before);

    // Cancel discards the plan.
    s.vcx.update(|window, cx| window.close_dialog(cx));
    settle(&mut s);
    assert!(!dialog_open(&mut s));
    assert_eq!(tree_hash(&root), before);
}

#[gpui_kit::test]
fn take_spec_toggle_then_apply_writes_spec_value(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let v2 = s.v2();
    preview(&mut s, v2);
    let list = changed_ix(&mut s, LIST);
    click(&mut s, format!("sync-op-conflict-{list}"));
    let (op, d) = limit_conflict(&mut s);
    let view = sync_view(&mut s);
    let pick = |s: &mut Setup| {
        s.vcx.update(|_, cx| {
            let key = (RelPath::from(LIST), Field::Param("limit".into(), 0));
            view.read(cx).choices().conflicts.get(&key).copied()
        })
    };
    // Keep mine is the default.
    assert_eq!(pick(&mut s).unwrap_or_default(), zinne_openapi::Pick::Mine);
    click(&mut s, format!("pick-{op}-{d}-spec"));
    assert_eq!(pick(&mut s), Some(zinne_openapi::Pick::Spec));

    click(&mut s, "sync-apply");
    s.vcx.run_until_parked();
    settle(&mut s);
    assert!(!dialog_open(&mut s));
    assert_eq!(
        notification(&mut s).as_deref(),
        Some("Updated from OpenAPI: 6 written, 0 deleted")
    );
    let root = s.root();
    let list = read(&root, LIST);
    assert!(list.contains("20") && !list.contains("15"), "{list}");
    assert!(RelPath::from(CREATE).to_path(&root).is_file());
    // Removed defaults to Keep: the file stays.
    assert!(RelPath::from(DELETE).to_path(&root).is_file());
    // The model's collection follows.
    let c = s.c;
    let limit = s.model.read_with(s.vcx, |m, _| {
        let col = &m.ws.collection(c).unwrap().collection;
        let req = col.request(&RelPath::from(LIST)).unwrap();
        req.params
            .iter()
            .find(|kv| kv.name == "limit")
            .map(|kv| kv.value.clone())
    });
    assert_eq!(limit.as_deref(), Some("20"));
}

#[gpui_kit::test]
fn removed_delete_then_apply_deletes_file(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let v2 = s.v2();
    preview(&mut s, v2);
    let ix = removed_ix(&mut s, DELETE);
    click(&mut s, format!("sync-op-removed-{ix}"));
    click(&mut s, format!("removed-{ix}-delete"));
    click(&mut s, "sync-apply");
    s.vcx.run_until_parked();
    settle(&mut s);
    assert!(!dialog_open(&mut s));
    let root = s.root();
    assert!(!RelPath::from(DELETE).to_path(&root).exists());
    // Keep mine: the user's 15 stays.
    assert!(read(&root, LIST).contains("15"));
    assert_eq!(
        notification(&mut s).as_deref(),
        Some("Updated from OpenAPI: 5 written, 1 deleted")
    );
}

#[gpui_kit::test]
fn apply_conflict_keeps_screen_and_lists_files(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let v2 = s.v2();
    preview(&mut s, v2);
    // An editor or a git pull changes a target between Preview and Apply.
    let root = s.root();
    let get = RelPath::from(GET).to_path(&root);
    let edited = format!("{}\n# edited\n", fs::read_to_string(&get).unwrap());
    fs::write(&get, &edited).unwrap();
    let before = tree_hash(&root);

    click(&mut s, "sync-apply");
    s.vcx.run_until_parked();
    settle(&mut s);
    assert!(dialog_open(&mut s));
    assert_eq!(
        label(&mut s, "sync-apply-conflict").as_deref(),
        Some("These files changed on disk since the preview. Nothing was written:")
    );
    assert_eq!(label(&mut s, "sync-conflict-path-0").as_deref(), Some(GET));
    assert_eq!(
        label(&mut s, "sync-preview-again").as_deref(),
        Some("Preview Again")
    );
    // Nothing was written.
    assert_eq!(tree_hash(&root), before);

    // Preview again plans against the disk as it is now.
    click(&mut s, "sync-preview-again");
    s.vcx.run_until_parked();
    settle(&mut s);
    assert!(label(&mut s, "sync-apply-conflict").is_none());
    assert_eq!(
        label(&mut s, "sync-section-conflicts").as_deref(),
        Some("Conflicts, 1")
    );
    click(&mut s, "sync-apply");
    s.vcx.run_until_parked();
    settle(&mut s);
    assert!(!dialog_open(&mut s));
    assert!(read(&root, GET).contains("verbose"));
}

#[gpui_kit::test]
fn up_to_date_message(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let v1 = s.v1();
    let before = tree_hash(&s.root());
    preview(&mut s, v1);
    assert!(dialog_open(&mut s));
    assert_eq!(
        label(&mut s, "sync-up-to-date").as_deref(),
        Some("Already up to date")
    );
    assert!(label(&mut s, "sync-section-added").is_none());
    assert_eq!(tree_hash(&s.root()), before);
}

#[gpui_kit::test]
fn preview_of_closed_collection_is_dropped(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let (shell, c, v2) = (s.shell.clone(), s.c, s.v2());
    s.vcx.update(|window, cx| {
        shell.update(cx, |shell, cx| {
            shell.preview_openapi(c, SOURCE, v2, window, cx)
        });
        // Closed before the preview lands.
        s.model.update(cx, |m, cx| {
            m.ws.force_close_collection(c);
            cx.notify();
        });
    });
    s.vcx.run_until_parked();
    settle(&mut s);
    assert!(label(&mut s, "sync-section-added").is_none());
    let view = sync_view(&mut s);
    assert!(s.vcx.update(|_, cx| view.read(cx).plan().is_none()));
}

#[gpui_kit::test]
fn global_auth_change_shows_note(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let v2 = s.v2();
    preview(&mut s, v2.clone());
    assert!(label(&mut s, "sync-auth-note").is_none());

    let bearer = V2.replace(
        "paths:\n",
        "components:\n  securitySchemes:\n    b: {type: http, scheme: bearer}\nsecurity:\n  - b: []\npaths:\n",
    );
    fs::write(&v2, bearer).unwrap();
    preview(&mut s, v2);
    assert_eq!(
        label(&mut s, "sync-auth-note").as_deref(),
        Some("The spec now uses bearer token auth; set the collection's auth.")
    );
}

#[gpui_kit::test]
fn auth_only_change_notes_on_up_to_date(cx: &mut TestAppContext) {
    // The base (snapshot) used bearer auth and the spec dropped it: no
    // request, environment or secret changes, only the global auth.
    let mut s = open(cx);
    let snapshots = s.root().join(".openapi");
    let snapshot = fs::read_dir(&snapshots)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let bearer = V1.replace(
        "paths:\n",
        "components:\n  securitySchemes:\n    b: {type: http, scheme: bearer}\nsecurity:\n  - b: []\npaths:\n",
    );
    fs::write(&snapshot, bearer).unwrap();
    let before = tree_hash(&s.root());
    let v1 = s.v1();
    preview(&mut s, v1);
    assert_eq!(
        label(&mut s, "sync-up-to-date").as_deref(),
        Some("Already up to date")
    );
    let note = label(&mut s, "sync-auth-note").expect("auth note on the up-to-date screen");
    assert!(note.ends_with("set the collection's auth."), "{note}");
    assert_eq!(tree_hash(&s.root()), before);
}

#[gpui_kit::test]
fn enter_on_a_pick_presses_it_and_does_not_apply(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let v2 = s.v2();
    preview(&mut s, v2);
    let view = sync_view(&mut s);
    let (op, d) = limit_conflict(&mut s);
    let before = tree_hash(&s.root());

    // Tab to the conflict's "Take spec" and press Enter on it.
    s.vcx.simulate_keystrokes("tab tab");
    press_key(&mut s, "enter");
    let pick = s.vcx.update(|_, cx| {
        view.read(cx)
            .choices()
            .conflicts
            .get(&(RelPath::from(LIST), Field::Param("limit".into(), 0)))
            .copied()
    });
    assert_eq!(pick, Some(Pick::Spec));
    assert!(label(&mut s, format!("pick-{op}-{d}-spec")).is_some());
    assert!(dialog_open(&mut s));
    assert!(label(&mut s, "sync-applying").is_none());
    assert_eq!(tree_hash(&s.root()), before);

    // Outside the detail pane Enter is still the dialog's Apply, with the pick.
    s.vcx.simulate_keystrokes("shift-tab shift-tab");
    s.vcx.run_until_parked();
    assert!(s.vcx.update(|window, cx| view.read(cx).ops_focused(window)));
    press_key(&mut s, "enter");
    settle(&mut s);
    assert!(!dialog_open(&mut s));
    let list = read(&s.root(), LIST);
    assert!(list.contains("20") && !list.contains("15"), "{list}");
}

#[gpui_kit::test]
fn enter_on_source_select_does_not_preview(cx: &mut TestAppContext) {
    // A second source, so the source step shows its select.
    let mut s = open_with(cx, |root| {
        let meta = root.join("collection.toml");
        let text = fs::read_to_string(&meta).unwrap();
        let shop = text.find("[[openapi]]").expect("the shop source");
        let other = text[shop..].replacen("\"shop\"", "\"other\"", 1).replacen(
            "../v1.yaml",
            "../v2.yaml",
            1,
        );
        fs::write(&meta, format!("{text}\n{other}")).unwrap();
    });
    press(&mut s, CommandId::CommandPalette);
    s.vcx.simulate_input("Update from OpenAPI");
    s.vcx.run_until_parked();
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    settle(&mut s);
    assert!(dialog_open(&mut s));
    assert_eq!(label(&mut s, "sync-source").as_deref(), Some(SOURCE));

    // Tab reaches the source select; Enter opens its menu, it doesn't
    // preview.
    s.vcx.simulate_keystrokes("tab");
    press_key(&mut s, "enter");
    settle(&mut s);
    let view = sync_view(&mut s);
    let previewed = |s: &mut Setup| {
        s.vcx.update(|_, cx| view.read(cx).plan().is_some())
            || label(s, "sync-up-to-date").is_some()
    };
    assert!(!previewed(&mut s), "Enter on the select previewed");

    // Down and Enter pick the other source in the open menu; still no
    // preview.
    press_key(&mut s, "down");
    press_key(&mut s, "enter");
    settle(&mut s);
    assert!(!previewed(&mut s), "Enter in the menu previewed");
    assert_eq!(label(&mut s, "sync-source").as_deref(), Some("other"));

    // Outside the select Enter is still the dialog's Preview.
    click(&mut s, "sync-preview");
    settle(&mut s);
    assert!(previewed(&mut s));
}

#[gpui_kit::test]
fn op_list_and_picks_work_from_the_keyboard(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let v2 = s.v2();
    preview(&mut s, v2);
    let view = sync_view(&mut s);
    let (op, d) = limit_conflict(&mut s);
    let list = RelPath::from(LIST);
    let limit = Field::Param("limit".into(), 0);
    let removed = RelPath::from(DELETE);
    // The list has focus once the preview lands; the conflict is selected.
    assert!(label(&mut s, format!("pick-{op}-{d}-spec")).is_some());
    assert!(s.vcx.update(|window, cx| view.read(cx).ops_focused(window)));

    // Tab to the conflict's "Take spec" and press it.
    s.vcx.simulate_keystrokes("tab tab");
    press_space(&mut s);
    let pick = s.vcx.update(|_, cx| {
        view.read(cx)
            .choices()
            .conflicts
            .get(&(list.clone(), limit.clone()))
            .copied()
    });
    assert_eq!(pick, Some(Pick::Spec));

    // Back to the list, Up to the removed op, Tab to Delete and press it.
    s.vcx.simulate_keystrokes("shift-tab shift-tab up");
    s.vcx.run_until_parked();
    assert!(label(&mut s, "removed-0-delete").is_some());
    assert!(label(&mut s, format!("pick-{op}-{d}-spec")).is_none());
    s.vcx.simulate_keystrokes("tab tab");
    press_space(&mut s);
    let choice = s
        .vcx
        .update(|_, cx| view.read(cx).choices().removed.get(&removed).copied());
    assert_eq!(choice, Some(RemovedChoice::Delete));

    // Down returns to the conflict; nothing was applied meanwhile.
    s.vcx.simulate_keystrokes("shift-tab shift-tab down");
    s.vcx.run_until_parked();
    assert!(label(&mut s, format!("pick-{op}-{d}-spec")).is_some());
    assert!(dialog_open(&mut s));
    assert!(read(&s.root(), DELETE).contains("deleteItem"));
}
