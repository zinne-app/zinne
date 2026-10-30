use std::fs;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use tempfile::TempDir;
use zinne_core::collection::{Collection, EnvNameTaken, Node, RelPath};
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

const CONFLICTED: &str = "name = \"Login\"\n<<<<<<< HEAD\nurl = \"a\" # mine\n=======\nurl = \"b\"\n>>>>>>> other\nunknown = 1\n";

fn assert_refused(err: std::io::Error, file: &Path, before: &str) {
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData, "{err}");
    assert!(err.to_string().contains("malformed"), "{err}");
    assert_eq!(fs::read_to_string(file).unwrap(), before);
}

#[test]
fn save_request_refuses_malformed_existing_file() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    let file = dir.path().join("auth").join("login.toml");
    fs::write(&file, CONFLICTED).unwrap();
    let req = Request {
        name: "Login".into(),
        ..Request::default()
    };
    let err = c
        .save_request(&RelPath::from("auth/login.toml"), &req)
        .unwrap_err();
    assert_refused(err, &file, CONFLICTED);
}

#[test]
fn save_environment_refuses_malformed_existing_file() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    let env = c.environments[0].clone();
    let file = dir
        .path()
        .join("environments")
        .join(format!("{}.toml", env.name));
    let bad = "[vars]\nbaseUrl = \"x\"\nbroken = \n";
    fs::write(&file, bad).unwrap();
    let err = c.save_environment(&env).unwrap_err();
    assert_refused(err, &file, bad);
}

#[test]
fn save_secrets_refuses_malformed_existing_file_without_side_effects() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    let file = dir.path().join(".local").join("secrets").join("local.toml");
    let bad = "[vars]\ntoken='abc'\nbroken = \n";
    fs::write(&file, bad).unwrap();
    let err = c.save_secrets("local", &IndexMap::new()).unwrap_err();
    assert_refused(err, &file, bad);
    assert!(!dir.path().join(".gitignore").exists());
}

fn kind(r: std::io::Result<()>) -> std::io::ErrorKind {
    r.unwrap_err().kind()
}

#[test]
fn save_request_rejects_paths_outside_the_collection() {
    let dir = sample_copy();
    let root = dir.path().join("root");
    copy_dir(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample-api"),
        &root,
    );
    let mut c = Collection::load(&root).unwrap();
    let req = Request::default();
    let mut before = Vec::new();
    snapshot(dir.path(), &mut before);
    for bad in [
        "",
        "../escaped.toml",
        "a/../../escaped.toml",
        "/abs.toml",
        "a//b.toml",
        "./a.toml",
        "a/./b.toml",
        ".hidden.toml",
        "a/.hidden/b.toml",
        ".local/x.toml",
        "environments/x.toml",
        "notes.txt",
        "a/b",
        "collection.toml",
        "a/_folder.toml",
        "a/",
    ] {
        assert_eq!(
            kind(c.save_request(&RelPath::from(bad), &req)),
            std::io::ErrorKind::InvalidInput,
            "{bad:?}"
        );
    }
    let mut after = Vec::new();
    snapshot(dir.path(), &mut after);
    assert_eq!(before, after);
    assert!(!dir.path().join("escaped.toml").exists());

    // Valid nested paths still work, including a folder named like a reserved
    // root entry when it is not at the root.
    c.save_request(&RelPath::from("a/b/c.toml"), &req).unwrap();
    c.save_request(&RelPath::from("x/environments/y.toml"), &req)
        .unwrap();
    assert!(root.join("a").join("b").join("c.toml").is_file());
    assert!(root.join("x").join("environments").join("y.toml").is_file());
}

#[test]
fn env_names_must_be_one_plain_component() {
    let dir = sample_copy();
    let root = dir.path().join("root");
    copy_dir(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample-api"),
        &root,
    );
    let mut c = Collection::load(&root).unwrap();
    let mut before = Vec::new();
    snapshot(dir.path(), &mut before);
    for bad in ["", ".", "..", "../x", "a/b", "a\\b", ".hidden"] {
        let env = zinne_core::format::meta::Environment {
            name: bad.into(),
            vars: IndexMap::new(),
            secret_names: Vec::new(),
        };
        assert_eq!(
            kind(c.save_environment(&env)),
            std::io::ErrorKind::InvalidInput,
            "env {bad:?}"
        );
        assert_eq!(
            kind(c.save_secrets(bad, &IndexMap::new())),
            std::io::ErrorKind::InvalidInput,
            "secrets {bad:?}"
        );
    }
    let mut after = Vec::new();
    snapshot(dir.path(), &mut after);
    assert_eq!(before, after);

    let env = zinne_core::format::meta::Environment {
        name: "prod".into(),
        vars: IndexMap::new(),
        secret_names: Vec::new(),
    };
    c.save_environment(&env).unwrap();
    c.save_secrets("prod", &IndexMap::new()).unwrap();
    assert!(root.join("environments").join("prod.toml").is_file());
    assert!(
        root.join(".local")
            .join("secrets")
            .join("prod.toml")
            .is_file()
    );
}

#[test]
fn remove_environment_deletes_file_and_entry() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    c.remove_environment("staging").unwrap();
    assert!(!dir.path().join("environments/staging.toml").exists());
    assert!(c.environments.iter().all(|e| e.name != "staging"));
    assert!(
        !c.fingerprints
            .contains_key(&Collection::environment_file("staging").unwrap())
    );
    c.remove_environment("staging").unwrap();
}

#[test]
fn remove_secrets_deletes_file_and_entry() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    let mut vars = IndexMap::new();
    vars.insert("password".to_string(), "p".to_string());
    c.save_secrets("local", &vars).unwrap();
    c.remove_secrets("local").unwrap();
    assert!(!dir.path().join(".local/secrets/local.toml").exists());
    assert!(!c.secrets.contains_key("local"));
    c.remove_secrets("local").unwrap();
}

#[test]
fn rename_environment_case_keeps_contents() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    let mut vars = IndexMap::new();
    vars.insert("password".to_string(), "p".to_string());
    c.save_secrets("local", &vars).unwrap();
    c.rename_environment_case("local", "Local").unwrap();

    let names = |d: PathBuf| {
        let mut v: Vec<String> = fs::read_dir(d)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    };
    let envs = names(dir.path().join("environments"));
    assert!(envs.contains(&"Local.toml".to_string()), "{envs:?}");
    assert!(!envs.contains(&"local.toml".to_string()), "{envs:?}");
    let secrets = names(dir.path().join(".local/secrets"));
    assert_eq!(secrets, ["Local.toml"]);
    let text = fs::read_to_string(dir.path().join(".local/secrets/Local.toml")).unwrap();
    assert!(text.contains("password"), "{text}");
    assert!(c.environments.iter().any(|e| e.name == "Local"));
    assert_eq!(c.secrets["Local"]["password"], "p");
    // The moved fingerprints still match, so the next write is not refused.
    c.save_secrets("Local", &vars).unwrap();
    let reloaded = Collection::load(dir.path()).unwrap();
    assert!(reloaded.environments.iter().any(|e| e.name == "Local"));
}

#[test]
fn rename_environment_case_failure_moves_env_file_back() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    // The secrets file cannot take its temporary name.
    let blocker = dir.path().join(".local/secrets/local.renaming.tmp");
    fs::create_dir(&blocker).unwrap();
    fs::write(blocker.join("keep"), "").unwrap();

    assert!(c.rename_environment_case("local", "Local").is_err());
    let envs: Vec<String> = fs::read_dir(dir.path().join("environments"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(envs.contains(&"local.toml".to_string()), "{envs:?}");
    assert!(!envs.contains(&"Local.toml".to_string()), "{envs:?}");
    assert!(!dir.path().join("environments/local.renaming.tmp").exists());
    assert!(c.environments.iter().any(|e| e.name == "local"));
    assert_eq!(c.secrets["local"]["password"], "hunter2");
    // Fingerprints are back under the old names, so writes still go through.
    let env = c
        .environments
        .iter()
        .find(|e| e.name == "local")
        .unwrap()
        .clone();
    c.save_environment(&env).unwrap();
    c.save_secrets("local", &c.secrets["local"].clone())
        .unwrap();
}

#[test]
fn env_name_taken_is_case_insensitive() {
    let dir = sample_copy();
    let c = Collection::load(dir.path()).unwrap();
    assert_eq!(
        c.env_name_taken("LOCAL", None),
        Some(EnvNameTaken::Environment)
    );
    assert_eq!(c.env_name_taken("fresh", None), None);
}

#[test]
fn env_name_taken_sees_broken_env_file() {
    let dir = sample_copy();
    fs::write(dir.path().join("environments/mid.toml"), "= not toml").unwrap();
    let c = Collection::load(dir.path()).unwrap();
    assert_eq!(
        c.env_name_taken("mid", None),
        Some(EnvNameTaken::Environment)
    );
}

#[test]
fn env_name_taken_sees_orphan_secrets() {
    let dir = sample_copy();
    fs::create_dir_all(dir.path().join(".local/secrets")).unwrap();
    fs::write(dir.path().join(".local/secrets/qa.toml"), "k = \"v\"\n").unwrap();
    let c = Collection::load(dir.path()).unwrap();
    assert_eq!(
        c.env_name_taken("QA", None),
        Some(EnvNameTaken::Leftovers("qa".into()))
    );
}

#[test]
fn env_name_taken_ignores_self() {
    let dir = sample_copy();
    let c = Collection::load(dir.path()).unwrap();
    assert_eq!(c.env_name_taken("Local", Some("local")), None);
}

#[test]
fn env_name_taken_ignores_a_directory_in_place_of_a_file() {
    let dir = sample_copy();
    fs::create_dir_all(dir.path().join(".local/secrets/dev.toml")).unwrap();
    let c = Collection::load(dir.path()).unwrap();
    assert_eq!(c.env_name_taken("dev", None), None);
}
