use std::fs;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use rc_core::collection::{Collection, Node, RelPath};
use rc_core::model::Request;
use tempfile::TempDir;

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

fn snapshot(root: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
    for entry in fs::read_dir(root).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            snapshot(&entry.path(), out);
        } else {
            out.push((entry.path(), fs::read(entry.path()).unwrap()));
        }
    }
    out.sort();
}

fn request_paths(node: &Node, out: &mut Vec<RelPath>) {
    match node {
        Node::Folder(f) => f.children.iter().for_each(|n| request_paths(n, out)),
        Node::Request(r) => out.push(r.path.clone()),
    }
}

#[test]
fn save_unchanged_is_noop_on_disk() {
    let dir = sample_copy();
    let mut before = Vec::new();
    snapshot(dir.path(), &mut before);

    let mut c = Collection::load(dir.path()).unwrap();
    let mut paths = Vec::new();
    for child in c.tree.children.clone() {
        request_paths(&child, &mut paths);
    }
    assert!(!paths.is_empty());
    for p in paths {
        let req = c.request(&p).unwrap().clone();
        c.save_request(&p, &req).unwrap();
    }

    let mut after = Vec::new();
    snapshot(dir.path(), &mut after);
    assert_eq!(before, after);
}

#[test]
fn save_new_request_creates_file_and_tree_entry() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    let req = Request {
        name: "Create order".into(),
        url: "{{baseUrl}}/orders".into(),
        ..Request::default()
    };
    let path = RelPath::from("orders/create.toml");
    c.save_request(&path, &req).unwrap();

    assert!(dir.path().join("orders").join("create.toml").is_file());
    assert_eq!(c.request(&path).unwrap().name, "Create order");

    let again = Collection::load(dir.path()).unwrap();
    assert_eq!(again.request(&path).unwrap(), &req);
    assert!(!dir.path().join("orders").join("create.toml.tmp").exists());
}

#[test]
fn save_secrets_creates_gitignore() {
    let dir = sample_copy();
    assert!(!dir.path().join(".gitignore").exists());
    let mut c = Collection::load(dir.path()).unwrap();
    let mut vars = IndexMap::new();
    vars.insert("password".to_string(), "new".to_string());
    c.save_secrets("local", &vars).unwrap();

    let ignore = fs::read_to_string(dir.path().join(".gitignore")).unwrap();
    assert!(ignore.lines().any(|l| l == ".local/"));
    assert_eq!(c.secrets["local"]["password"], "new");
}

#[test]
fn marking_secret_moves_value() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    let mut env = c
        .environments
        .iter()
        .find(|e| e.name == "local")
        .unwrap()
        .clone();
    env.vars.insert("api_key".into(), "abc".into());
    c.save_environment(&env).unwrap();

    env.vars.shift_remove("api_key");
    env.secret_names.push("api_key".into());
    c.save_environment(&env).unwrap();
    let mut secrets = c.secrets.get("local").cloned().unwrap_or_default();
    secrets.insert("api_key".into(), "abc".into());
    c.save_secrets("local", &secrets).unwrap();

    let text = fs::read_to_string(dir.path().join("environments").join("local.toml")).unwrap();
    assert!(text.contains("api_key"));
    let reloaded = Collection::load(dir.path()).unwrap();
    let e = reloaded
        .environments
        .iter()
        .find(|e| e.name == "local")
        .unwrap();
    assert_eq!(
        e.secret_names,
        vec!["password".to_string(), "api_key".to_string()]
    );

    let mut all = Vec::new();
    snapshot(&dir.path().join("environments"), &mut all);
    for (path, bytes) in all {
        assert!(!String::from_utf8_lossy(&bytes).contains("abc"), "{path:?}");
    }
    assert_eq!(reloaded.secrets["local"]["api_key"], "abc");
}
