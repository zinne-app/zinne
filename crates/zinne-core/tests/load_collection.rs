use std::fs;
use std::path::PathBuf;

use zinne_core::collection::{Collection, LoadError, Node, RelPath, ensure_local_ignored};

fn sample() -> Collection {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample-api");
    Collection::load(&root).unwrap()
}

fn names(children: &[Node]) -> Vec<String> {
    children
        .iter()
        .map(|n| match n {
            Node::Folder(f) => f.name.clone(),
            Node::Request(r) => r
                .path
                .as_str()
                .rsplit('/')
                .next()
                .unwrap()
                .trim_end_matches(".toml")
                .to_string(),
        })
        .collect()
}

fn folder<'a>(c: &'a Collection, name: &str) -> &'a zinne_core::collection::Folder {
    c.tree
        .children
        .iter()
        .find_map(|n| match n {
            Node::Folder(f) if f.name == name => Some(f),
            _ => None,
        })
        .unwrap()
}

fn all_requests(f: &zinne_core::collection::Folder, out: &mut Vec<String>) {
    for n in &f.children {
        match n {
            Node::Folder(f) => all_requests(f, out),
            Node::Request(r) => out.push(r.path.as_str().to_string()),
        }
    }
}

#[test]
fn loads_sample_tree() {
    let c = sample();
    assert_eq!(c.meta.name, "Sample API");
    assert_eq!(c.tree.name, "Sample API");
    assert_eq!(c.tree.path, RelPath::root());
    assert_eq!(names(&c.tree.children), ["auth", "broken", "users"]);
    assert_eq!(
        names(&folder(&c, "auth").children),
        ["login", "refresh", "me"]
    );
    assert_eq!(names(&folder(&c, "users").children), ["get-by-id", "list"]);
    assert_eq!(c.request(&"auth/login.toml".into()).unwrap().name, "Login");
    assert!(c.request(&"auth/nope.toml".into()).is_none());
}

#[test]
fn environments_and_secrets() {
    let c = sample();
    let envs: Vec<_> = c.environments.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(envs, ["local", "staging"]);
    let local = &c.environments[0];
    assert_eq!(local.secret_names, ["password"]);
    assert_eq!(local.vars["baseUrl"], "http://localhost:8080");
    assert_eq!(c.secrets["local"]["password"], "hunter2");
}

#[test]
fn bad_file_reported_not_fatal() {
    let c = sample();
    assert_eq!(c.problems.len(), 1);
    assert_eq!(c.problems[0].path, RelPath::from("broken/bad.toml"));
    assert!(c.request(&"users/list.toml".into()).is_some());
    assert!(c.request(&"broken/bad.toml".into()).is_none());
    assert!(folder(&c, "broken").children.is_empty());
}

#[test]
fn skips_local_and_environments() {
    let c = sample();
    let mut all = Vec::new();
    all_requests(&c.tree, &mut all);
    assert_eq!(all.len(), 5);
    assert!(
        all.iter()
            .all(|p| !p.starts_with(".local/") && !p.starts_with("environments/"))
    );
}

#[test]
fn missing_collection_toml_is_error() {
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(
        Collection::load(dir.path()),
        Err(LoadError::Missing(_))
    ));
}

#[test]
fn unsupported_version_is_error() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("collection.toml"),
        "version = 2\nname = \"x\"\n",
    )
    .unwrap();
    assert!(matches!(
        Collection::load(dir.path()),
        Err(LoadError::UnsupportedVersion(2))
    ));
}

#[test]
fn folder_chain_for_login() {
    let c = sample();
    let chain = c.folder_chain(&"auth/login.toml".into());
    let paths: Vec<&str> = chain.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["", "auth"]);
    assert_eq!(c.folder_chain(&"users/list.toml".into()).len(), 2);
}

#[test]
fn meta_files_are_parsed() {
    let c = sample();
    assert_eq!(c.meta.vars["baseUrl"], "https://api.example.com");
    assert_eq!(c.meta.headers.len(), 1);
    assert_eq!(c.meta.auth, zinne_core::model::Auth::None);
    assert_eq!(folder(&c, "auth").meta.order, ["login", "refresh"]);
    assert_eq!(
        folder(&c, "users").meta.auth,
        zinne_core::model::Auth::Inherit
    );
}

#[test]
fn ensure_local_ignored_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(".gitignore"), "target/").unwrap();
    ensure_local_ignored(dir.path()).unwrap();
    ensure_local_ignored(dir.path()).unwrap();
    let text = fs::read_to_string(dir.path().join(".gitignore")).unwrap();
    assert!(text.lines().any(|l| l == "target/"));
    assert_eq!(text.lines().filter(|l| *l == ".local/").count(), 1);
}

#[test]
fn ensure_local_ignored_creates_file() {
    let dir = tempfile::tempdir().unwrap();
    ensure_local_ignored(dir.path()).unwrap();
    assert_eq!(
        fs::read_to_string(dir.path().join(".gitignore")).unwrap(),
        ".local/\n"
    );
}

#[test]
fn scalar_vars_in_collection_and_environment_load() {
    let dir = tempfile::TempDir::new().unwrap();
    let root = dir.path();
    fs::write(
        root.join("collection.toml"),
        "version = 1\nname = \"T\"\n\n[vars]\nport = 8080\nflag = false\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("environments")).unwrap();
    fs::write(
        root.join("environments").join("local.toml"),
        "[vars]\nport = 9090\nratio = 0.25\n",
    )
    .unwrap();
    let c = Collection::load(root).unwrap();
    assert!(c.problems.is_empty(), "{:?}", c.problems);
    assert_eq!(c.meta.vars["port"], "8080");
    assert_eq!(c.meta.vars["flag"], "false");
    let env = &c.environments[0];
    assert_eq!(env.vars["port"], "9090");
    assert_eq!(env.vars["ratio"], "0.25");
}

/// A temp copy of `sample-api` (environments `local` and `staging`).
fn sample_copy() -> tempfile::TempDir {
    fn copy(from: &std::path::Path, to: &std::path::Path) {
        fs::create_dir_all(to).unwrap();
        for e in fs::read_dir(from).unwrap().flatten() {
            let dest = to.join(e.file_name());
            if e.file_type().unwrap().is_dir() {
                copy(&e.path(), &dest);
            } else {
                fs::copy(e.path(), dest).unwrap();
            }
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample-api");
    copy(&src, dir.path());
    dir
}

fn set_environment_order(dir: &std::path::Path, order: &str) {
    let file = dir.join("collection.toml");
    let text = fs::read_to_string(&file).unwrap();
    fs::write(
        file,
        text.replacen(
            "name = \"Sample API\"\n",
            &format!("name = \"Sample API\"\nenvironments = {order}\n"),
            1,
        ),
    )
    .unwrap();
}

fn env_names(c: &Collection) -> Vec<&str> {
    c.environments.iter().map(|e| e.name.as_str()).collect()
}

#[test]
fn environments_follow_the_order_key() {
    let dir = sample_copy();
    set_environment_order(dir.path(), r#"["staging", "local"]"#);
    let c = Collection::load(dir.path()).unwrap();
    assert_eq!(env_names(&c), ["staging", "local"]);
}

#[test]
fn unlisted_environments_come_last_in_file_order() {
    let dir = sample_copy();
    fs::write(dir.path().join("environments/alpha.toml"), "").unwrap();
    set_environment_order(dir.path(), r#"["staging"]"#);
    let c = Collection::load(dir.path()).unwrap();
    assert_eq!(env_names(&c), ["staging", "alpha", "local"]);
}

#[test]
fn listed_names_without_files_are_ignored() {
    let dir = sample_copy();
    set_environment_order(dir.path(), r#"["gone", "local"]"#);
    let c = Collection::load(dir.path()).unwrap();
    assert_eq!(env_names(&c), ["local", "staging"]);
    assert_eq!(c.environment_order(), ["local", "staging"]);
}

#[test]
fn broken_env_keeps_its_place_in_environment_order() {
    let dir = sample_copy();
    fs::write(dir.path().join("environments/mid.toml"), "not toml [").unwrap();
    set_environment_order(dir.path(), r#"["local", "mid", "staging"]"#);
    let c = Collection::load(dir.path()).unwrap();
    assert_eq!(c.environment_order(), ["local", "mid", "staging"]);
    assert_eq!(env_names(&c), ["local", "staging"]);
}

#[test]
fn save_collection_meta_reorders_environments() {
    let dir = sample_copy();
    let mut c = Collection::load(dir.path()).unwrap();
    assert_eq!(env_names(&c), ["local", "staging"]);
    let mut meta = c.meta.clone();
    meta.environments = vec!["staging".into(), "local".into()];
    c.save_collection_meta(&meta).unwrap();
    assert_eq!(env_names(&c), ["staging", "local"]);
}
