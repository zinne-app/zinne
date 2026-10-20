use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zinne_core::collection::{Collection, Folder, Node, RelPath, fingerprint_file};
use zinne_core::fsops::slugify;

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

fn p(s: &str) -> RelPath {
    RelPath::from(s)
}

/// Every node as `path` (folders with a trailing `/`), in tree order.
fn listing(folder: &Folder, out: &mut Vec<String>) {
    for n in &folder.children {
        match n {
            Node::Folder(f) => {
                out.push(format!("{}/", f.path.as_str()));
                listing(f, out);
            }
            Node::Request(r) => out.push(r.path.as_str().to_string()),
        }
    }
}

fn shape(c: &Collection) -> Vec<String> {
    let mut out = Vec::new();
    listing(&c.tree, &mut out);
    out
}

/// The in-memory collection matches a fresh load, including fingerprints.
fn assert_matches_disk(c: &Collection) {
    let fresh = Collection::load(&c.root).unwrap();
    assert_eq!(shape(c), shape(&fresh));
    assert_eq!(c.fingerprints, fresh.fingerprints);
    assert_eq!(c.tree.meta.order, fresh.tree.meta.order);
    let mut paths = Vec::new();
    collect_folders(&c.tree, &mut paths);
    for (path, order) in paths {
        let f = fresh.folder_chain(&p(&format!("{path}/x.toml")));
        if let Some(f) = f.last() {
            assert_eq!(f.meta.order, order, "order of {path}");
        }
    }
}

fn collect_folders(f: &Folder, out: &mut Vec<(String, Vec<String>)>) {
    for n in &f.children {
        if let Node::Folder(c) = n {
            out.push((c.path.as_str().to_string(), c.meta.order.clone()));
            collect_folders(c, out);
        }
    }
}

#[test]
fn create_rename_move_delete_roundtrip() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();

    let made = c.create_folder(&RelPath::root(), "extras").unwrap();
    assert_eq!(made, p("extras"));
    assert!(dir.path().join("extras").is_dir());
    assert_matches_disk(&c);

    let renamed = c.rename(&p("users/list.toml"), "all").unwrap();
    assert_eq!(renamed, p("users/all.toml"));
    assert!(dir.path().join("users/all.toml").is_file());
    assert!(!dir.path().join("users/list.toml").exists());
    // Only the file is renamed; the display name stays.
    assert_eq!(
        c.request(&renamed).unwrap().name,
        Collection::load(dir.path())
            .unwrap()
            .request(&renamed)
            .unwrap()
            .name
    );
    assert_eq!(c.fingerprint(&p("users/list.toml")), None);
    assert_eq!(
        c.fingerprint(&renamed),
        fingerprint_file(&dir.path().join("users/all.toml")).unwrap()
    );
    assert_matches_disk(&c);

    let moved = c.move_to(&renamed, &p("extras")).unwrap();
    assert_eq!(moved, p("extras/all.toml"));
    assert!(dir.path().join("extras/all.toml").is_file());
    assert_matches_disk(&c);

    // A folder carries every fingerprint under it.
    let folder = c.rename(&p("auth"), "authn").unwrap();
    assert_eq!(folder, p("authn"));
    assert!(c.fingerprint(&p("authn/login.toml")).is_some());
    assert_eq!(c.fingerprint(&p("auth/login.toml")), None);
    assert_matches_disk(&c);
    let into = c.move_to(&folder, &p("extras")).unwrap();
    assert_eq!(into, p("extras/authn"));
    assert!(c.fingerprint(&p("extras/authn/me.toml")).is_some());
    assert_matches_disk(&c);

    c.delete(&p("extras/authn")).unwrap();
    assert!(!dir.path().join("extras/authn").exists());
    assert!(c.fingerprint(&p("extras/authn/me.toml")).is_none());
    assert_matches_disk(&c);
    c.delete(&p("extras/all.toml")).unwrap();
    assert!(!dir.path().join("extras/all.toml").exists());
    assert_matches_disk(&c);
    assert!(dir.path().join(".local/secrets/local.toml").is_file());
}

#[test]
fn rename_updates_parent_order() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    assert_eq!(c.tree.children.len(), 3);
    c.rename(&p("auth/login.toml"), "signin").unwrap();
    let text = fs::read_to_string(dir.path().join("auth/_folder.toml")).unwrap();
    assert!(text.contains(r#"order = ["signin", "refresh"]"#), "{text}");
    assert!(text.contains("[auth]"), "{text}");
    assert_matches_disk(&c);

    // Deleting drops the entry; moving out removes it too.
    c.delete(&p("auth/refresh.toml")).unwrap();
    let text = fs::read_to_string(dir.path().join("auth/_folder.toml")).unwrap();
    assert!(text.contains(r#"order = ["signin"]"#), "{text}");
    c.move_to(&p("auth/signin.toml"), &p("users")).unwrap();
    let text = fs::read_to_string(dir.path().join("auth/_folder.toml")).unwrap();
    assert!(!text.contains("order"), "{text}");
    assert_matches_disk(&c);
}

#[test]
fn move_appends_to_destination_order_only_when_present() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    c.move_to(&p("users/list.toml"), &p("auth")).unwrap();
    assert_eq!(
        c.folder_chain(&p("auth/me.toml"))
            .last()
            .unwrap()
            .meta
            .order,
        ["login", "refresh", "list"]
    );
    assert_matches_disk(&c);
    // `users` has no order, so a move into it adds none.
    c.move_to(&p("auth/me.toml"), &p("users")).unwrap();
    assert!(!dir.path().join("users/_folder.toml").exists());
    assert_matches_disk(&c);
}

#[test]
fn move_folder_into_itself_rejected() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    c.create_folder(&p("auth"), "inner").unwrap();
    let before = shape(&c);
    for dest in ["auth", "auth/inner"] {
        let e = c.move_to(&p("auth"), &p(dest)).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::InvalidInput, "{dest}");
    }
    assert_eq!(shape(&c), before);
    assert!(dir.path().join("auth/login.toml").is_file());
}

#[test]
fn collision_is_already_exists() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    let before = shape(&c);
    let kind = |r: std::io::Result<RelPath>| r.unwrap_err().kind();
    assert_eq!(
        kind(c.create_folder(&RelPath::root(), "auth")),
        ErrorKind::AlreadyExists
    );
    assert_eq!(
        kind(c.rename(&p("auth/login.toml"), "me")),
        ErrorKind::AlreadyExists
    );
    assert_eq!(
        kind(c.rename(&p("users"), "auth")),
        ErrorKind::AlreadyExists
    );
    c.create_folder(&p("users"), "auth").unwrap();
    assert_eq!(
        kind(c.move_to(&p("auth"), &p("users"))),
        ErrorKind::AlreadyExists
    );
    c.delete(&p("users/auth")).unwrap();
    assert_eq!(shape(&c), before);
    assert_matches_disk(&c);
}

#[test]
fn invalid_names_rejected() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    for bad in ["", ".hidden", "a/b", "a\\b", "environments"] {
        let e = c.create_folder(&RelPath::root(), bad).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::InvalidInput, "folder {bad:?}");
    }
    for bad in ["", ".x", "a/b", "collection", "_folder", "../x"] {
        let e = c.rename(&p("auth/me.toml"), bad).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::InvalidInput, "stem {bad:?}");
    }
    c.create_folder(&p("auth"), "environments").unwrap();
    assert!(c.rename(&p("auth"), "environments").is_err());
    assert_matches_disk(&c);
}

#[test]
fn duplicate_names_copy_then_copy_2() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    let name = c.request(&p("auth/me.toml")).unwrap().name.clone();
    let one = c.duplicate_request(&p("auth/me.toml")).unwrap();
    assert_eq!(one, p("auth/me-copy.toml"));
    let two = c.duplicate_request(&p("auth/me.toml")).unwrap();
    assert_eq!(two, p("auth/me-copy-2.toml"));
    let three = c.duplicate_request(&one).unwrap();
    assert_eq!(three, p("auth/me-copy-copy.toml"));
    assert_eq!(c.request(&one).unwrap().name, format!("{name} (copy)"));
    assert!(dir.path().join("auth/me-copy-2.toml").is_file());
    assert_matches_disk(&c);
    assert_eq!(
        c.duplicate_request(&p("auth")).unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
}

#[test]
fn reorder_writes_only_order_line() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    let file = dir.path().join("auth/_folder.toml");
    let before = fs::read_to_string(&file).unwrap();
    c.reorder(&p("auth"), vec!["refresh".into(), "login".into()])
        .unwrap();
    let after = fs::read_to_string(&file).unwrap();
    assert_eq!(
        after,
        before.replace(
            r#"order = ["login", "refresh"]"#,
            r#"order = ["refresh", "login"]"#
        )
    );
    assert_ne!(before, after);
    let names: Vec<_> = c
        .folder_chain(&p("auth/me.toml"))
        .last()
        .unwrap()
        .children
        .iter()
        .map(|n| match n {
            Node::Request(r) => r.path.as_str().to_string(),
            Node::Folder(f) => f.path.as_str().to_string(),
        })
        .collect();
    assert_eq!(
        names,
        ["auth/refresh.toml", "auth/login.toml", "auth/me.toml"]
    );
    assert_matches_disk(&c);

    // Root order goes to the root `_folder.toml`.
    c.reorder(&RelPath::root(), vec!["users".into()]).unwrap();
    assert_matches_disk(&c);
}

#[test]
fn slugify_cases() {
    assert_eq!(slugify("Get User By ID!"), "get-user-by-id");
    assert_eq!(slugify("  "), "request");
    assert_eq!(slugify(""), "request");
    assert_eq!(slugify("Ünïcode"), "n-code");
    assert_eq!(slugify("--a__b--"), "a-b");
}

#[test]
fn move_validates_name_at_destination() {
    let dir = sample_copy();
    fs::remove_dir_all(dir.path().join("environments")).unwrap();
    let mut c = Collection::load(dir.path()).unwrap();
    c.create_folder(&p("auth"), "environments").unwrap();
    let before = shape(&c);
    let e = c
        .move_to(&p("auth/environments"), &RelPath::root())
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::InvalidInput);
    assert!(!dir.path().join("environments").exists());
    assert!(dir.path().join("auth/environments").is_dir());
    assert_eq!(shape(&c), before);
}

#[test]
fn unknown_path_is_not_found() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    let nf = ErrorKind::NotFound;
    assert_eq!(c.rename(&p("nope.toml"), "x").unwrap_err().kind(), nf);
    assert_eq!(c.delete(&p("nope")).unwrap_err().kind(), nf);
    assert_eq!(c.move_to(&p("auth"), &p("nope")).unwrap_err().kind(), nf);
    assert_eq!(c.create_folder(&p("nope"), "x").unwrap_err().kind(), nf);
}

#[test]
fn malformed_parent_folder_file_fails_without_changes() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    let file = dir.path().join("auth/_folder.toml");
    fs::write(&file, "order = [\"login\"\n<<<<<<< broken\n").unwrap();
    let before = shape(&c);
    let e = c.rename(&p("auth/login.toml"), "signin").unwrap_err();
    assert_eq!(e.kind(), ErrorKind::InvalidData);
    assert!(dir.path().join("auth/login.toml").is_file());
    assert!(!dir.path().join("auth/signin.toml").exists());
    assert_eq!(shape(&c), before);
}
