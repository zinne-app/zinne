use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zinne_core::collection::{Collection, RelPath};
use zinne_core::format::meta::{
    FolderMeta, parse_collection, parse_folder, write_collection, write_folder,
};

fn fixture(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample-api");
    fs::read_to_string(path.join(name)).unwrap()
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

fn sample_copy() -> TempDir {
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample-api");
    let dir = TempDir::new().unwrap();
    copy_dir(&src, dir.path());
    dir
}

const COMMENTED: &str = r#"# My API
version = 1
name = "Sample API"   # shown in the sidebar

[vars]
# where it lives
baseUrl = "https://api.example.com"
port = 8080

[headers]
Accept = "application/json"

[headers_disabled]
X-Debug = "1"

[auth]
type = "bearer"
token = "{{token}}"

[script]
pre = "log('hi')"
"#;

fn changed_lines(a: &str, b: &str) -> usize {
    a.lines().zip(b.lines()).filter(|(x, y)| x != y).count()
        + a.lines().count().abs_diff(b.lines().count())
}

#[test]
fn collection_roundtrip_byte_identical() {
    for text in [fixture("collection.toml"), COMMENTED.to_string()] {
        let meta = parse_collection(&text).unwrap();
        assert_eq!(write_collection(&meta, Some(&text)), text);
    }
}

#[test]
fn folder_roundtrip_byte_identical() {
    let text = fixture("auth/_folder.toml");
    let meta = parse_folder(&text).unwrap();
    assert_eq!(write_folder(&meta, Some(&text)), text);
}

#[test]
fn fresh_collection_is_canonical_and_parses_back() {
    let meta = parse_collection(COMMENTED).unwrap();
    let text = write_collection(&meta, None);
    assert!(text.starts_with("version = 1\nname = \"Sample API\"\n"));
    let back = parse_collection(&text).unwrap();
    assert_eq!(back, meta);
}

#[test]
fn edit_collection_var_touches_one_line() {
    let mut meta = parse_collection(COMMENTED).unwrap();
    meta.vars
        .insert("baseUrl".into(), "https://staging.example.com".into());
    let out = write_collection(&meta, Some(COMMENTED));
    assert_eq!(changed_lines(COMMENTED, &out), 1);
    assert!(out.contains("baseUrl = \"https://staging.example.com\""));
    assert!(out.contains("# where it lives"));
}

#[test]
fn typed_collection_var_kept() {
    let mut meta = parse_collection(COMMENTED).unwrap();
    assert_eq!(meta.vars["port"], "8080");
    meta.name = "Renamed".into();
    let out = write_collection(&meta, Some(COMMENTED));
    assert!(out.contains("port = 8080\n"), "{out}");
    assert_eq!(changed_lines(COMMENTED, &out), 1);
}

#[test]
fn folder_order_edit_touches_one_line() {
    let text = fixture("auth/_folder.toml");
    let mut meta = parse_folder(&text).unwrap();
    meta.order = vec!["refresh".into(), "login".into()];
    let out = write_folder(&meta, Some(&text));
    assert_eq!(changed_lines(&text, &out), 1);
    assert!(out.contains(r#"order = ["refresh", "login"]"#));
}

#[test]
fn removing_collection_auth_and_headers_cleans_up() {
    let mut meta = parse_collection(COMMENTED).unwrap();
    meta.auth = zinne_core::model::Auth::None;
    meta.headers.clear();
    let out = write_collection(&meta, Some(COMMENTED));
    let back = parse_collection(&out).unwrap();
    assert_eq!(back, meta);
    assert!(
        !out.contains("[auth]") && !out.contains("[headers"),
        "{out}"
    );
}

#[test]
fn empty_folder_meta_writes_no_file() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    let folder = RelPath::from("users");
    assert!(!dir.path().join("users/_folder.toml").exists());
    c.save_folder_meta(&folder, &FolderMeta::default()).unwrap();
    assert!(!dir.path().join("users/_folder.toml").exists());
}

#[test]
fn save_folder_meta_updates_disk_and_tree_order() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    let folder = RelPath::from("auth");
    let mut meta = c.folder_chain(&RelPath::from("auth/login.toml"))[1]
        .meta
        .clone();
    meta.order = vec!["refresh".into(), "login".into()];
    c.save_folder_meta(&folder, &meta).unwrap();
    let disk = fs::read_to_string(dir.path().join("auth/_folder.toml")).unwrap();
    assert!(disk.contains(r#"order = ["refresh", "login"]"#));
    let again = Collection::load(dir.path()).unwrap();
    let names = |c: &Collection| {
        c.folder_chain(&RelPath::from("auth/x.toml"))[1]
            .children
            .iter()
            .map(|n| match n {
                zinne_core::collection::Node::Request(r) => r.path.as_str().to_string(),
                zinne_core::collection::Node::Folder(f) => f.name.clone(),
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&c), names(&again));
    assert!(names(&c)[0].ends_with("refresh.toml"));
}

#[test]
fn root_folder_meta_writes_only_order() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    let mut meta = c.tree.meta.clone();
    meta.order = vec!["users".into()];
    c.save_folder_meta(&RelPath::root(), &meta).unwrap();
    let disk = fs::read_to_string(dir.path().join("_folder.toml")).unwrap();
    assert_eq!(disk, "order = [\"users\"]\n");
    assert_eq!(c.tree.meta.headers, meta.headers);
}

#[test]
fn unknown_folder_is_not_found() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    let err = c
        .save_folder_meta(&RelPath::from("nope"), &FolderMeta::default())
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::NotFound);
}

#[test]
fn save_collection_meta_updates_disk_and_memory() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    let mut meta = c.meta.clone();
    meta.vars.insert("port".into(), "8080".into());
    c.save_collection_meta(&meta).unwrap();
    let disk = fs::read_to_string(dir.path().join("collection.toml")).unwrap();
    assert!(disk.contains("port = \"8080\""));
    assert_eq!(c.meta, meta);
    assert_eq!(Collection::load(dir.path()).unwrap().meta, meta);
}

#[test]
fn malformed_collection_toml_refused() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    let meta = c.meta.clone();
    let broken = "<<<<<<< HEAD\nname = \"x\"\n";
    fs::write(dir.path().join("collection.toml"), broken).unwrap();
    let err = c.save_collection_meta(&meta).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidData);
    assert_eq!(
        fs::read_to_string(dir.path().join("collection.toml")).unwrap(),
        broken
    );

    fs::write(dir.path().join("auth/_folder.toml"), broken).unwrap();
    let err = c
        .save_folder_meta(&RelPath::from("auth"), &FolderMeta::default())
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidData);
}

const ROOT_FOLDER: &str = r#"# child order
order = ["auth", "users"]

[headers]
X-Team = "core"

[auth]
type = "bearer"
token = "{{token}}"

[script]
pre = "log('root')"
"#;

#[test]
fn root_folder_order_edit_keeps_other_fields() {
    let dir = sample_copy();
    fs::write(dir.path().join("_folder.toml"), ROOT_FOLDER).unwrap();
    let mut c = Collection::load(dir.path()).unwrap();
    let mut meta = c.tree.meta.clone();
    meta.order = vec!["users".into(), "auth".into()];
    c.save_folder_meta(&RelPath::root(), &meta).unwrap();
    let disk = fs::read_to_string(dir.path().join("_folder.toml")).unwrap();
    assert_eq!(changed_lines(ROOT_FOLDER, &disk), 1);
    assert_eq!(
        disk,
        ROOT_FOLDER.replace(r#"["auth", "users"]"#, r#"["users", "auth"]"#)
    );
}

#[test]
fn schema_invalid_root_folder_refused() {
    let dir = sample_copy();
    let bad = "order = [\"auth\"]\n\n[auth]\ntype = \"bogus\"\n";
    fs::write(dir.path().join("_folder.toml"), bad).unwrap();
    let mut c = Collection::load(dir.path()).unwrap();
    let mut meta = c.tree.meta.clone();
    meta.order = vec!["users".into()];
    let err = c.save_folder_meta(&RelPath::root(), &meta).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidData);
    assert_eq!(
        fs::read_to_string(dir.path().join("_folder.toml")).unwrap(),
        bad
    );
}
