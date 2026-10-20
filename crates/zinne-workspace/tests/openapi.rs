//! Workspace-level OpenAPI sync: the read-only preview job and the Apply job
//! in begin / run / finish form (R12–R14, D1).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tempfile::TempDir;
use zinne_core::collection::{ChangedOnDisk, RelPath};
use zinne_openapi::{ApplyError, Choices, ImportPlan, RemovedChoice, SyncPlan};
use zinne_workspace::settings::Settings;
use zinne_workspace::workspace::{CollectionId, Conflict, FileOp, Workspace, WorkspaceError};

const SOURCE: &str = "shop";
const LIST: &str = "items/listitems.toml";
const GET: &str = "items/getitem.toml";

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
"#;

/// `limit` defaults to 20 and `getItem` is gone.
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
"#;

fn p(s: &str) -> RelPath {
    RelPath::from(s)
}

/// `<tmp>/v1.yaml` imported into `<tmp>/c` and opened; `<tmp>/v2.yaml` next to it.
fn setup() -> (TempDir, Workspace, CollectionId, PathBuf) {
    let tmp = TempDir::new().unwrap();
    let v1 = tmp.path().join("v1.yaml");
    let v2 = tmp.path().join("v2.yaml");
    fs::write(&v1, V1).unwrap();
    fs::write(&v2, V2).unwrap();
    let root = tmp.path().join("c");
    ImportPlan::prepare(&v1).unwrap().write(&root).unwrap();
    let mut ws = Workspace::new(Settings::default());
    let c = ws.open_collection(&root).unwrap();
    (tmp, ws, c, v2)
}

fn root(tmp: &TempDir) -> PathBuf {
    tmp.path().join("c")
}

fn read(root: &Path, rel: &str) -> String {
    fs::read_to_string(p(rel).to_path(root)).unwrap()
}

fn limit(req: &zinne_core::model::Request) -> Option<&str> {
    req.params
        .iter()
        .find(|kv| kv.name == "limit")
        .map(|kv| kv.value.as_str())
}

/// Plan the sync off-thread, as the app does.
fn preview(ws: &Workspace, c: CollectionId, spec: &Path) -> SyncPlan {
    let job = ws
        .begin_openapi_preview(c, SOURCE, spec.to_path_buf())
        .unwrap();
    std::thread::spawn(move || job.run())
        .join()
        .unwrap()
        .unwrap()
}

fn delete_get() -> Choices {
    let mut choices = Choices::default();
    choices.removed.insert(p(GET), RemovedChoice::Delete);
    choices
}

#[test]
fn preview_then_apply_updates_disk_and_tabs() {
    let (tmp, mut ws, c, v2) = setup();
    let t = ws.open_request(c, &p(LIST)).unwrap();
    assert_eq!(limit(&ws.tab(t).unwrap().draft), Some("10"));
    let generation = ws.write_generation(c);

    let plan = Arc::new(preview(&ws, c, &v2));
    // The preview is read-only: no write recorded.
    assert_eq!(ws.write_generation(c), generation);
    assert_eq!(plan.changed.len(), 1);

    // The job shares the previewed plan; nothing is copied on this thread.
    let job = ws
        .begin_openapi_apply(c, Arc::clone(&plan), Choices::default())
        .unwrap();
    assert_eq!(Arc::strong_count(&plan), 2);
    drop(plan);
    let done = std::thread::spawn(move || job.run()).join().unwrap();
    assert_eq!(done.collection_id(), c);
    let summary = ws.finish_openapi_apply(done).unwrap();
    assert!(summary.written.contains(&p(LIST)));
    // Bumped at begin and at finish (R13b).
    assert_eq!(ws.write_generation(c), generation + 2);

    assert!(read(&root(&tmp), LIST).contains("20"));
    let tab = ws.tab(t).unwrap();
    assert_eq!(limit(&tab.draft), Some("20"));
    assert!(!tab.is_dirty());
    assert!(tab.conflict.is_none());
    let col = &ws.collection(c).unwrap().collection;
    assert_eq!(limit(col.request(&p(LIST)).unwrap()), Some("20"));
}

#[test]
fn apply_conflict_writes_nothing_and_reloads() {
    let (tmp, mut ws, c, v2) = setup();
    let root = root(&tmp);
    let plan = preview(&ws, c, &v2);
    // A git pull or an editor changes a target between preview and Apply.
    let edited = read(&root, LIST).replace("10", "15");
    fs::write(p(LIST).to_path(&root), &edited).unwrap();
    let meta_before = read(&root, "collection.toml");
    let get_before = read(&root, GET);

    let err = ws
        .apply_openapi_sync(c, plan, Choices::default())
        .unwrap_err();
    match &err {
        WorkspaceError::ApplyConflict(paths) => assert_eq!(paths, &vec![p(LIST)]),
        other => panic!("expected ApplyConflict, got {other:?}"),
    }
    assert_eq!(
        err.to_string(),
        format!("1 file(s) changed on disk since the preview; nothing was written: {LIST}")
    );
    assert_eq!(read(&root, LIST), edited);
    assert_eq!(read(&root, "collection.toml"), meta_before);
    assert_eq!(read(&root, GET), get_before);

    // The caller reloads; the collection then follows the disk.
    ws.reload_collection(c).unwrap();
    let col = &ws.collection(c).unwrap().collection;
    assert_eq!(limit(col.request(&p(LIST)).unwrap()), Some("15"));
}

#[test]
fn dirty_tab_gets_conflict_after_apply() {
    let (_tmp, mut ws, c, v2) = setup();
    let t = ws.open_request(c, &p(LIST)).unwrap();
    ws.update_draft(t, |r| r.url = "{{baseUrl}}/mine".into());
    let plan = preview(&ws, c, &v2);
    // R13: the preview can list it.
    assert_eq!(ws.dirty_paths(c, &plan.target_paths()), vec![p(LIST)]);

    ws.apply_openapi_sync(c, plan, Choices::default()).unwrap();
    let tab = ws.tab(t).unwrap();
    assert_eq!(tab.draft.url, "{{baseUrl}}/mine");
    match &tab.conflict {
        Some(Conflict::Changed { disk }) => assert_eq!(limit(disk), Some("20")),
        other => panic!("expected a Changed conflict, got {other:?}"),
    }
}

#[test]
fn removed_and_deleted_tabs_follow_the_deleted_rules() {
    let (tmp, mut ws, c, v2) = setup();
    let clean = ws.open_request(c, &p(GET)).unwrap();
    let plan = preview(&ws, c, &v2);
    assert_eq!(plan.removed.len(), 1);

    // A clean tab on the deleted file becomes an unsaved draft.
    let summary = ws.apply_openapi_sync(c, plan, delete_get()).unwrap();
    assert_eq!(summary.deleted, vec![p(GET)]);
    assert!(!p(GET).to_path(&root(&tmp)).exists());
    let tab = ws.tab(clean).unwrap();
    assert_eq!(tab.location, None);
    assert!(tab.conflict.is_none());
}

#[test]
fn removed_and_deleted_dirty_tab_gets_deleted_conflict() {
    let (_tmp, mut ws, c, v2) = setup();
    let dirty = ws.open_request(c, &p(GET)).unwrap();
    ws.update_draft(dirty, |r| r.url = "{{baseUrl}}/mine".into());
    let plan = preview(&ws, c, &v2);
    ws.apply_openapi_sync(c, plan, delete_get()).unwrap();
    let tab = ws.tab(dirty).unwrap();
    assert_eq!(tab.location, Some(p(GET)));
    assert!(matches!(tab.conflict, Some(Conflict::Deleted)));
}

#[test]
fn stale_apply_reports_stale() {
    let (tmp, mut ws, c, v2) = setup();
    let root = root(&tmp);
    let t = ws.open_request(c, &p(LIST)).unwrap();
    let plan = preview(&ws, c, &v2);
    let job = ws.begin_openapi_apply(c, plan, Choices::default()).unwrap();
    let done = std::thread::spawn(move || job.run()).join().unwrap();
    // Another write lands while the job is in flight.
    ws.file_op(
        c,
        FileOp::CreateFolder {
            parent: RelPath::root(),
            name: "extra".into(),
        },
    )
    .unwrap();
    let generation = ws.write_generation(c);

    // The summary still reaches the app (T15a).
    match ws.finish_openapi_apply(done) {
        Err(WorkspaceError::StaleApply(summary)) => {
            assert!(summary.written.contains(&p(LIST)));
            assert_eq!(summary.deleted, Vec::<RelPath>::new());
        }
        other => panic!("expected StaleApply, got {other:?}"),
    }
    assert_eq!(ws.write_generation(c), generation + 1);
    // R14: the writes landed.
    assert!(read(&root, LIST).contains("20"));
    // The job's collection predates the racing write, so it is not installed.
    let col = &ws.collection(c).unwrap().collection;
    assert_eq!(limit(col.request(&p(LIST)).unwrap()), Some("10"));

    // The app reloads; the tab then follows the disk.
    ws.reload_collection(c).unwrap();
    assert_eq!(limit(&ws.tab(t).unwrap().draft), Some("20"));
}

#[test]
fn finish_on_a_closed_collection_is_not_found() {
    let (_tmp, mut ws, c, v2) = setup();
    let plan = preview(&ws, c, &v2);
    let job = ws.begin_openapi_apply(c, plan, Choices::default()).unwrap();
    let done = job.run();
    ws.force_close_collection(c);
    assert!(matches!(
        ws.finish_openapi_apply(done),
        Err(WorkspaceError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound
    ));
    assert!(matches!(
        ws.begin_openapi_preview(c, SOURCE, v2),
        Err(WorkspaceError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound
    ));
}

#[test]
fn preview_of_unknown_source_is_an_openapi_error() {
    let (_tmp, ws, c, v2) = setup();
    let job = ws.begin_openapi_preview(c, "nope", v2).unwrap();
    assert!(matches!(job.run(), Err(WorkspaceError::OpenApi(_))));
}

#[test]
fn openapi_source_path_resolves_relative() {
    let (tmp, ws, c, _v2) = setup();
    let sources = ws.openapi_sources(c);
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].name, SOURCE);
    let path = ws.openapi_source_path(c, SOURCE).unwrap();
    assert_eq!(path, root(&tmp).join(&sources[0].source));
    assert_eq!(
        fs::canonicalize(&path).unwrap(),
        fs::canonicalize(tmp.path().join("v1.yaml")).unwrap()
    );
    assert_eq!(ws.openapi_source_path(c, "nope"), None);
}

#[test]
fn openapi_source_path_keeps_absolute() {
    let (tmp, mut ws, c, _v2) = setup();
    let root = root(&tmp);
    let abs = tmp.path().join("v1.yaml");
    let meta = read(&root, "collection.toml");
    let source = ws.openapi_sources(c)[0].source.clone();
    let rewritten = meta.replace(
        &format!("\"{source}\""),
        &format!("{:?}", abs.to_str().unwrap()),
    );
    assert_ne!(rewritten, meta);
    fs::write(root.join("collection.toml"), rewritten).unwrap();
    ws.reload_collection(c).unwrap();
    assert_eq!(ws.openapi_source_path(c, SOURCE), Some(abs));
}

#[test]
fn dirty_paths_lists_unsaved() {
    let (_tmp, mut ws, c, _v2) = setup();
    let list = ws.open_request(c, &p(LIST)).unwrap();
    ws.open_request(c, &p(GET)).unwrap();
    ws.update_draft(list, |r| r.url = "{{baseUrl}}/mine".into());
    assert_eq!(
        ws.dirty_paths(c, &[p(GET), p(LIST), p("items/other.toml")]),
        vec![p(LIST)]
    );
}

#[test]
fn apply_errors_map_to_workspace_errors() {
    let unreadable = WorkspaceError::from(ApplyError::Unreadable(vec![
        p("collection.toml"),
        p("environments/production.toml"),
    ]));
    assert!(matches!(unreadable, WorkspaceError::ApplyUnreadable(ref v) if v.len() == 2));
    assert_eq!(
        unreadable.to_string(),
        "2 file(s) couldn't be read safely; fix them, then preview again; nothing was written: \
         collection.toml, environments/production.toml"
    );
    let conflict = WorkspaceError::from(ApplyError::Conflict(vec![p(LIST)]));
    assert!(matches!(conflict, WorkspaceError::ApplyConflict(_)));
    let io = WorkspaceError::from(ApplyError::Io(std::io::Error::other("boom")));
    assert!(matches!(io, WorkspaceError::Io(_)));
    let changed = WorkspaceError::from(ApplyError::Io(std::io::Error::other(ChangedOnDisk(p(
        LIST,
    )))));
    assert!(matches!(changed, WorkspaceError::ChangedOnDisk(ref path) if *path == p(LIST)));
}
