use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zinne_core::collection::{Collection, RelPath, SaveError, fingerprint_file};
use zinne_core::model::Request;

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

fn edited(c: &Collection, path: &RelPath, name: &str) -> Request {
    let mut req = c.request(path).unwrap().clone();
    req.name = name.into();
    req
}

#[test]
fn unchanged_file_saves() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    let path = RelPath::from("auth/login.toml");
    assert!(c.fingerprint(&path).is_some());
    let req = edited(&c, &path, "Renamed");
    c.save_request_if_unchanged(&path, &req).unwrap();
    let again = Collection::load(dir.path()).unwrap();
    assert_eq!(again.request(&path).unwrap().name, "Renamed");
}

#[test]
fn externally_edited_file_conflicts() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    let path = RelPath::from("auth/login.toml");
    let file = path.to_path(dir.path());
    let mut text = fs::read_to_string(&file).unwrap();
    text.push_str("\n# edited elsewhere\n");
    fs::write(&file, &text).unwrap();

    let req = edited(&c, &path, "Mine");
    let err = c.save_request_if_unchanged(&path, &req).unwrap_err();
    assert!(matches!(err, SaveError::Conflict));
    assert_eq!(fs::read_to_string(&file).unwrap(), text);
}

#[test]
fn externally_created_file_conflicts() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    let path = RelPath::from("new/thing.toml");
    assert!(c.fingerprint(&path).is_none());
    let file = path.to_path(dir.path());
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, "name = \"theirs\"\nurl = \"x\"\n").unwrap();

    let req = Request {
        name: "Mine".into(),
        ..Request::default()
    };
    let err = c.save_request_if_unchanged(&path, &req).unwrap_err();
    assert!(matches!(err, SaveError::Conflict));
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "name = \"theirs\"\nurl = \"x\"\n"
    );
}

#[test]
fn new_file_saves() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    let path = RelPath::from("new/thing.toml");
    let req = Request {
        name: "Fresh".into(),
        ..Request::default()
    };
    c.save_request_if_unchanged(&path, &req).unwrap();
    assert!(path.to_path(dir.path()).is_file());
    assert_eq!(
        c.fingerprint(&path),
        fingerprint_file(&path.to_path(dir.path())).unwrap()
    );
}

#[test]
fn externally_deleted_file_conflicts() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    let path = RelPath::from("auth/login.toml");
    let file = path.to_path(dir.path());
    fs::remove_file(&file).unwrap();

    let req = edited(&c, &path, "Mine");
    let err = c.save_request_if_unchanged(&path, &req).unwrap_err();
    assert!(matches!(err, SaveError::Conflict));
    assert!(!file.exists());
}

#[test]
fn fingerprint_updates_after_save() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    let path = RelPath::from("auth/login.toml");
    let first = edited(&c, &path, "One");
    c.save_request_if_unchanged(&path, &first).unwrap();
    let second = edited(&c, &path, "Two");
    c.save_request_if_unchanged(&path, &second).unwrap();
    assert_eq!(
        c.fingerprint(&path),
        fingerprint_file(&path.to_path(dir.path())).unwrap()
    );
}

#[test]
fn force_save_after_conflict() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    let path = RelPath::from("auth/login.toml");
    let file = path.to_path(dir.path());
    let mut text = fs::read_to_string(&file).unwrap();
    text.push_str("\n# edited elsewhere\n");
    fs::write(&file, text).unwrap();

    let mine = edited(&c, &path, "Mine");
    assert!(matches!(
        c.save_request_if_unchanged(&path, &mine),
        Err(SaveError::Conflict)
    ));
    c.save_request(&path, &mine).unwrap();
    let next = edited(&c, &path, "Next");
    c.save_request_if_unchanged(&path, &next).unwrap();
}

#[test]
fn malformed_file_is_fingerprinted_on_load() {
    let dir = sample_copy();
    let c = Collection::load(dir.path()).unwrap();
    assert!(!c.problems.is_empty());
    assert!(c.fingerprint(&RelPath::from("broken/bad.toml")).is_some());
}
