use std::fs;
use std::path::Path;

use tempfile::TempDir;
use zinne_core::collection::{Collection, RelPath};
use zinne_core::run_plan::{RunPlan, plan};

const REQ: &str = "name = \"R\"\nmethod = \"GET\"\nurl = \"http://x\"\n";

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

/// Root order b, a; b order y, x; plus b/c/z.toml and other/ok.toml.
fn build() -> TempDir {
    let dir = TempDir::new().unwrap();
    let r = dir.path();
    write(r, "collection.toml", "version = 1\nname = \"T\"\n");
    write(r, "_folder.toml", "order = [\"b\", \"a\"]\n");
    write(r, "a.toml", REQ);
    write(r, "b/_folder.toml", "order = [\"y\", \"x\"]\n");
    write(r, "b/x.toml", REQ);
    write(r, "b/y.toml", REQ);
    write(r, "b/c/z.toml", REQ);
    write(r, "other/ok.toml", REQ);
    dir
}

fn paths(v: &[RelPath]) -> Vec<&str> {
    v.iter().map(|p| p.as_str()).collect()
}

fn skipped(p: &RunPlan) -> Vec<&str> {
    p.skipped.iter().map(|s| s.path.as_str()).collect()
}

#[test]
fn plan_root_depth_first_in_order() {
    let dir = build();
    let c = Collection::load(dir.path()).unwrap();
    let p = plan(&c, &RelPath::root());
    assert_eq!(
        paths(&p.requests),
        [
            "b/y.toml",
            "b/x.toml",
            "b/c/z.toml",
            "a.toml",
            "other/ok.toml"
        ]
    );
    assert!(p.skipped.is_empty());
}

#[test]
fn plan_folder_only() {
    let dir = build();
    let c = Collection::load(dir.path()).unwrap();
    let p = plan(&c, &"b".into());
    assert_eq!(paths(&p.requests), ["b/y.toml", "b/x.toml", "b/c/z.toml"]);
}

#[test]
fn plan_broken_request_listed() {
    let dir = build();
    write(dir.path(), "b/bad.toml", "= not toml [");
    let c = Collection::load(dir.path()).unwrap();
    let p = plan(&c, &"b".into());
    assert!(!paths(&p.requests).contains(&"b/bad.toml"));
    assert_eq!(skipped(&p), ["b/bad.toml"]);
}

#[test]
fn plan_broken_subfolder_skipped_whole() {
    let dir = build();
    write(dir.path(), "b/_folder.toml", "= not toml [");
    let c = Collection::load(dir.path()).unwrap();
    let p = plan(&c, &RelPath::root());
    assert_eq!(paths(&p.requests), ["a.toml", "other/ok.toml"]);
    assert!(skipped(&p).contains(&"b/_folder.toml"));
}

#[test]
fn plan_broken_run_folder_runs_nothing() {
    let dir = build();
    write(dir.path(), "b/_folder.toml", "= not toml [");
    let c = Collection::load(dir.path()).unwrap();
    let p = plan(&c, &"b".into());
    assert!(p.requests.is_empty());
    assert_eq!(skipped(&p), ["b/_folder.toml"]);
}

#[test]
fn plan_broken_ancestor_runs_nothing() {
    let dir = build();
    write(dir.path(), "b/_folder.toml", "= not toml [");
    let c = Collection::load(dir.path()).unwrap();
    let p = plan(&c, &"b/c".into());
    assert!(p.requests.is_empty());
    assert_eq!(skipped(&p), ["b/_folder.toml"]);
}

#[test]
fn plan_broken_root_folder_file_runs_nothing() {
    let dir = build();
    write(dir.path(), "_folder.toml", "= not toml [");
    let c = Collection::load(dir.path()).unwrap();
    let p = plan(&c, &"b".into());
    assert!(p.requests.is_empty());
    assert_eq!(skipped(&p), ["_folder.toml"]);
}

#[test]
fn plan_problems_elsewhere_ignored() {
    let dir = build();
    write(dir.path(), "other/bad.toml", "= not toml [");
    let c = Collection::load(dir.path()).unwrap();
    let p = plan(&c, &"b".into());
    assert!(skipped(&p).is_empty());
    assert_eq!(p.requests.len(), 3);
}
