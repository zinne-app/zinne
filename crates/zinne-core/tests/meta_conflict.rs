//! Writers of collection, folder, environment and secrets files refuse to
//! write over a file that changed on disk since it was loaded or last
//! written by us, like request saves do.

use std::fs;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use tempfile::TempDir;
use zinne_core::collection::{Collection, RelPath, changed_on_disk};
use zinne_core::format::meta::{Environment, FolderMeta};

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

fn setup() -> (TempDir, Collection) {
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample-api");
    let dir = TempDir::new().unwrap();
    copy_dir(&src, dir.path());
    let c = Collection::load(dir.path()).unwrap();
    (dir, c)
}

fn p(s: &str) -> RelPath {
    RelPath::from(s)
}

/// Append a comment to `rel`, as another editor would, and return the text.
fn edit_externally(root: &Path, rel: &str) -> String {
    let file = p(rel).to_path(root);
    let text = fs::read_to_string(&file).unwrap_or_default() + "# edited elsewhere\n";
    fs::write(&file, &text).unwrap();
    text
}

fn assert_refused(err: std::io::Error, root: &Path, rel: &str, disk: &str) {
    assert_eq!(changed_on_disk(&err), Some(&p(rel)), "{err}");
    assert!(err.to_string().contains("changed on disk"), "{err}");
    assert_eq!(fs::read_to_string(p(rel).to_path(root)).unwrap(), disk);
}

fn local(c: &Collection) -> Environment {
    c.environments
        .iter()
        .find(|e| e.name == "local")
        .unwrap()
        .clone()
}

#[test]
fn collection_meta_refused_after_external_edit() {
    let (dir, mut c) = setup();
    let mut meta = c.meta.clone();
    meta.vars.insert("port".into(), "1".into());
    // Our own writes move the recorded fingerprint along.
    c.save_collection_meta(&meta).unwrap();
    meta.vars.insert("port".into(), "2".into());
    c.save_collection_meta(&meta).unwrap();

    let disk = edit_externally(dir.path(), "collection.toml");
    meta.vars.insert("port".into(), "3".into());
    let err = c.save_collection_meta(&meta).unwrap_err();
    assert_refused(err, dir.path(), "collection.toml", &disk);
    assert_eq!(c.meta.vars["port"], "2");
}

#[test]
fn folder_meta_refused_after_external_edit() {
    let (dir, mut c) = setup();
    let meta = FolderMeta {
        order: vec!["refresh".into(), "login".into()],
        ..c.folder_chain(&p("auth/x.toml"))[1].meta.clone()
    };
    c.save_folder_meta(&p("auth"), &meta).unwrap();
    let disk = edit_externally(dir.path(), "auth/_folder.toml");
    let err = c.save_folder_meta(&p("auth"), &meta).unwrap_err();
    assert_refused(err, dir.path(), "auth/_folder.toml", &disk);

    // A `_folder.toml` that appeared since the load is not ours to replace.
    let disk = edit_externally(dir.path(), "users/_folder.toml");
    let meta = FolderMeta {
        order: vec!["list".into()],
        ..FolderMeta::default()
    };
    let err = c.save_folder_meta(&p("users"), &meta).unwrap_err();
    assert_refused(err, dir.path(), "users/_folder.toml", &disk);
}

#[test]
fn new_folder_meta_file_is_written() {
    let (dir, mut c) = setup();
    let meta = FolderMeta {
        order: vec!["list".into()],
        ..FolderMeta::default()
    };
    c.save_folder_meta(&p("users"), &meta).unwrap();
    assert!(dir.path().join("users/_folder.toml").is_file());
    c.save_folder_meta(&p("users"), &FolderMeta::default())
        .unwrap();
}

#[test]
fn environment_refused_after_external_edit_or_delete() {
    let (dir, mut c) = setup();
    let mut env = local(&c);
    env.vars.insert("a".into(), "1".into());
    c.save_environment(&env).unwrap();
    let disk = edit_externally(dir.path(), "environments/local.toml");
    env.vars.insert("a".into(), "2".into());
    let err = c.save_environment(&env).unwrap_err();
    assert_refused(err, dir.path(), "environments/local.toml", &disk);

    // Deleted elsewhere: not recreated.
    let (dir, mut c) = setup();
    fs::remove_file(dir.path().join("environments/staging.toml")).unwrap();
    let staging = c
        .environments
        .iter()
        .find(|e| e.name == "staging")
        .unwrap()
        .clone();
    let err = c.save_environment(&staging).unwrap_err();
    assert_eq!(changed_on_disk(&err), Some(&p("environments/staging.toml")));
    assert!(!dir.path().join("environments/staging.toml").exists());

    // A new environment file is fine.
    let new = Environment {
        name: "prod".into(),
        vars: IndexMap::new(),
        secret_names: Vec::new(),
    };
    c.save_environment(&new).unwrap();
    c.save_environment(&new).unwrap();
}

#[test]
fn secrets_refused_after_external_edit() {
    let (dir, mut c) = setup();
    let mut vars = IndexMap::new();
    vars.insert("password".to_string(), "one".to_string());
    c.save_secrets("local", &vars).unwrap();
    let disk = edit_externally(dir.path(), ".local/secrets/local.toml");
    vars.insert("password".to_string(), "two".to_string());
    let err = c.save_secrets("local", &vars).unwrap_err();
    assert_refused(err, dir.path(), ".local/secrets/local.toml", &disk);
    assert_eq!(c.secrets["local"]["password"], "one");

    // A secrets file for an environment that had none is new.
    c.save_secrets("staging", &vars).unwrap();
}

#[test]
fn file_ops_refuse_before_touching_disk_when_the_order_file_changed() {
    let (dir, mut c) = setup();
    let disk = edit_externally(dir.path(), "auth/_folder.toml");

    let err = c
        .reorder(&p("auth"), vec!["refresh".into(), "login".into()])
        .unwrap_err();
    assert_refused(err, dir.path(), "auth/_folder.toml", &disk);

    let err = c.rename(&p("auth/login.toml"), "signin").unwrap_err();
    assert_refused(err, dir.path(), "auth/_folder.toml", &disk);
    assert!(dir.path().join("auth/login.toml").is_file());
    assert!(!dir.path().join("auth/signin.toml").exists());

    let err = c.delete(&p("auth/refresh.toml")).unwrap_err();
    assert_refused(err, dir.path(), "auth/_folder.toml", &disk);
    assert!(dir.path().join("auth/refresh.toml").is_file());

    let err = c.move_to(&p("auth/login.toml"), &p("users")).unwrap_err();
    assert_refused(err, dir.path(), "auth/_folder.toml", &disk);
    assert!(dir.path().join("auth/login.toml").is_file());
}

#[test]
fn moved_and_renamed_folders_keep_their_order_file_fingerprint() {
    let (dir, mut c) = setup();
    let auth = c.rename(&p("auth"), "session").unwrap();
    assert_eq!(auth, p("session"));
    // Still recognised as ours at its new place.
    let meta = FolderMeta {
        order: vec!["refresh".into(), "login".into()],
        ..c.folder_chain(&p("session/x.toml"))[1].meta.clone()
    };
    c.save_folder_meta(&p("session"), &meta).unwrap();
    assert!(dir.path().join("session/_folder.toml").is_file());
    let fresh = Collection::load(dir.path()).unwrap();
    assert_eq!(c.fingerprints, fresh.fingerprints);
}
