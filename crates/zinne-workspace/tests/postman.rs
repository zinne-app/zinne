//! Workspace-level Postman environment import in begin / run / finish form.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use tempfile::TempDir;
use zinne_core::collection::RelPath;
use zinne_postman::EnvImport;
use zinne_workspace::env_edit::VarScope;
use zinne_workspace::settings::Settings;
use zinne_workspace::workspace::{CollectionId, FileOp, Workspace, WorkspaceError};

mod common;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../zinne-postman/tests/fixtures/postman")
        .join(name)
}

fn open() -> (TempDir, PathBuf, Workspace, CollectionId) {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("api");
    common::copy_fixture(&root);
    let mut ws = Workspace::new(Settings::default());
    let c = ws.open_collection(&root).unwrap();
    (dir, root, ws, c)
}

fn plan(names: &[&str]) -> Arc<EnvImport> {
    let paths: Vec<PathBuf> = names.iter().map(|n| fixture(n)).collect();
    Arc::new(EnvImport::prepare(&paths).unwrap())
}

#[test]
fn env_import_adds_environments_to_open_collection() {
    let (_d, root, mut ws, c) = open();
    let summary = ws
        .import_postman_environments(c, plan(&["secrets.postman_environment.json"]))
        .unwrap();
    assert_eq!(summary.environments.len(), 1);
    let name = &summary.environments[0];
    let rows = ws.env_rows(c, &VarScope::Environment(name.clone()));
    let find = |n: &str| rows.iter().find(|r| r.name == n).unwrap();
    assert_eq!(find("baseUrl").value, "https://staging.example.com");
    assert!(!find("baseUrl").secret);
    assert!(find("dbPassword").secret);
    assert!(root.join("environments").read_dir().unwrap().count() >= 3);
}

#[test]
fn env_import_conflict_reloads() {
    let (_d, root, mut ws, c) = open();
    let path = root.join("collection.toml");
    let changed = format!(
        "{}\n# edited elsewhere\n",
        fs::read_to_string(&path).unwrap()
    );
    fs::write(&path, &changed).unwrap();
    let err = ws
        .import_postman_environments(c, plan(&["globals-env-data-files.postman_globals.json"]))
        .unwrap_err();
    assert!(
        matches!(err, WorkspaceError::ChangedOnDisk(ref p) if p.as_str() == "collection.toml"),
        "{err:?}"
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), changed);
}

#[test]
fn stale_env_import_reports_summary() {
    let (_d, root, mut ws, c) = open();
    let job = ws
        .begin_postman_env_import(c, plan(&["secrets.postman_environment.json"]))
        .unwrap();
    ws.file_op(
        c,
        FileOp::CreateFolder {
            parent: RelPath::root(),
            name: "extra".into(),
        },
    )
    .unwrap();
    let done = job.run();
    assert_eq!(done.collection_id(), c);
    let err = ws.finish_postman_env_import(done).unwrap_err();
    let WorkspaceError::StaleEnvImport(summary) = err else {
        panic!("{err:?}");
    };
    assert_eq!(summary.environments.len(), 1);
    let file = format!("{}.toml", summary.environments[0]);
    assert!(root.join("environments").join(file).exists());
}

#[test]
fn finish_on_closed_collection_is_not_found() {
    let (_d, _root, mut ws, c) = open();
    let done = ws
        .begin_postman_env_import(c, plan(&["secrets.postman_environment.json"]))
        .unwrap()
        .run();
    ws.close_collection(c);
    let err = ws.finish_postman_env_import(done).unwrap_err();
    assert!(
        matches!(err, WorkspaceError::Io(ref e) if e.kind() == std::io::ErrorKind::NotFound),
        "{err:?}"
    );
}
