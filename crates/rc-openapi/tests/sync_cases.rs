//! Table-driven sync cases (§8c, §14): import `v1.yaml`, lay `ours/` over it
//! (and delete what `delete.txt` lists), plan against `v2.yaml`, apply with
//! `choices.toml`, and compare the tree with `expected/`. `UPDATE_GOLDEN=1`
//! regenerates `expected/`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use pretty_assertions::assert_eq;
use rc_core::collection::{Collection, RelPath};
use rc_openapi::{
    ApplyError, Choices, Field, ImportPlan, Pick, RemovedChoice, apply_sync, plan_sync,
};
use tempfile::TempDir;

const SOURCE: &str = "shop";

fn case_dir(case: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/sync")
        .join(case)
}

/// Every file under `dir` by '/'-joined relative path, skipping the top-level
/// directories in `skip`.
fn read_tree(dir: &Path, skip: &[&str]) -> BTreeMap<String, Vec<u8>> {
    fn walk(dir: &Path, prefix: &str, skip: &[&str], out: &mut BTreeMap<String, Vec<u8>>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.map(Result::unwrap) {
            let name = entry.file_name().into_string().unwrap();
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            if prefix.is_empty() && skip.contains(&name.as_str()) {
                continue;
            }
            if entry.file_type().unwrap().is_dir() {
                walk(&entry.path(), &rel, skip, out);
            } else {
                out.insert(rel, fs::read(entry.path()).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, "", skip, &mut out);
    out
}

fn copy_tree(from: &Path, to: &Path) {
    for (rel, bytes) in read_tree(from, &[]) {
        let dest = RelPath::from(rel.as_str()).to_path(to);
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::write(dest, bytes).unwrap();
    }
}

/// `<tmp>/v1.yaml`, `<tmp>/v2.yaml` and the collection `<tmp>/c`: v1
/// imported, `ours/` copied over it and `delete.txt` applied.
fn setup(case: &str) -> (TempDir, Collection, PathBuf) {
    let dir = case_dir(case);
    let tmp = TempDir::new().unwrap();
    let v1 = tmp.path().join("v1.yaml");
    let v2 = tmp.path().join("v2.yaml");
    fs::copy(dir.join("v1.yaml"), &v1).unwrap();
    fs::copy(dir.join("v2.yaml"), &v2).unwrap();
    let root = tmp.path().join("c");
    ImportPlan::prepare(&v1).unwrap().write(&root).unwrap();
    copy_tree(&dir.join("ours"), &root);
    if let Ok(list) = fs::read_to_string(dir.join("delete.txt")) {
        for line in list.lines().map(str::trim).filter(|l| !l.is_empty()) {
            fs::remove_file(RelPath::from(line).to_path(&root)).unwrap();
        }
    }
    let col = Collection::load(&root).unwrap();
    (tmp, col, v2)
}

/// `name`, `method`, `url`, `body`, `auth`, `param:<name>:<n>` or
/// `header:<lower-cased name>:<n>`.
fn field(s: &str) -> Field {
    let nth = |rest: &str| {
        let (name, n) = rest.rsplit_once(':').expect("<name>:<n>");
        (name.to_string(), n.parse().unwrap())
    };
    match s {
        "name" => Field::Name,
        "method" => Field::Method,
        "url" => Field::Url,
        "body" => Field::Body,
        "auth" => Field::Auth,
        _ => match s.split_once(':') {
            Some(("param", rest)) => {
                let (n, i) = nth(rest);
                Field::Param(n, i)
            }
            Some(("header", rest)) => {
                let (n, i) = nth(rest);
                Field::Header(n, i)
            }
            _ => panic!("unknown field `{s}`"),
        },
    }
}

/// `choices.toml`: `[[conflict]] path, field, pick = "mine"|"spec"` and
/// `[[removed]] path, choice = "keep"|"delete"`.
fn choices(case: &str) -> Choices {
    let mut out = Choices::default();
    let Ok(text) = fs::read_to_string(case_dir(case).join("choices.toml")) else {
        return out;
    };
    let table: toml::Table = text.parse().unwrap();
    let entries = |key: &str| {
        table
            .get(key)
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default()
    };
    let s = |v: &toml::Value, k: &str| v[k].as_str().unwrap().to_string();
    for c in entries("conflict") {
        let pick = match s(&c, "pick").as_str() {
            "mine" => Pick::Mine,
            "spec" => Pick::Spec,
            p => panic!("unknown pick `{p}`"),
        };
        out.conflicts.insert(
            (
                RelPath::from(s(&c, "path").as_str()),
                field(&s(&c, "field")),
            ),
            pick,
        );
    }
    for r in entries("removed") {
        let choice = match s(&r, "choice").as_str() {
            "keep" => RemovedChoice::Keep,
            "delete" => RemovedChoice::Delete,
            c => panic!("unknown choice `{c}`"),
        };
        out.removed
            .insert(RelPath::from(s(&r, "path").as_str()), choice);
    }
    out
}

fn run_case(case: &str) {
    let (tmp, mut col, v2) = setup(case);
    let plan = plan_sync(&col, SOURCE, &v2).unwrap();
    apply_sync(&mut col, &plan, &choices(case)).unwrap();

    let root = tmp.path().join("c");
    let snapshots = read_tree(&root.join(".openapi"), &[]);
    let v2_bytes = fs::read(&v2).unwrap();
    assert_eq!(
        snapshots,
        BTreeMap::from([("shop.yaml".to_string(), v2_bytes)]),
        ".openapi/ holds exactly the v2 bytes"
    );

    // The in-memory collection is what a reload sees.
    let reloaded = Collection::load(&root).unwrap();
    assert_eq!(
        reloaded.fingerprints, col.fingerprints,
        "fingerprints current"
    );
    assert!(reloaded.problems.is_empty(), "{:?}", reloaded.problems);

    let actual = read_tree(&root, &[".openapi"]);
    let golden = case_dir(case).join("expected");
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        let _ = fs::remove_dir_all(&golden);
        for (rel, bytes) in &actual {
            let dest = RelPath::from(rel.as_str()).to_path(&golden);
            fs::create_dir_all(dest.parent().unwrap()).unwrap();
            fs::write(dest, bytes).unwrap();
        }
        return;
    }
    let expected = read_tree(&golden, &[]);
    assert_eq!(
        actual.keys().collect::<Vec<_>>(),
        expected.keys().collect::<Vec<_>>(),
        "file list of {case}"
    );
    for (rel, bytes) in &expected {
        assert_eq!(
            String::from_utf8_lossy(&actual[rel]),
            String::from_utf8_lossy(bytes),
            "{case}: {rel}"
        );
    }
}

macro_rules! sync_cases {
    ($($case:ident),* $(,)?) => {
        $(
            #[test]
            fn $case() {
                run_case(stringify!($case));
            }
        )*
    };
}

sync_cases!(
    theirs_only,
    ours_only,
    both_same,
    both_conflict_keep_mine,
    both_conflict_take_spec,
    added,
    removed_keep,
    removed_delete,
    renamed_moved,
    tag_change,
    user_additions_kept,
    user_deleted_file,
    param_removed_by_spec,
    new_server_and_scheme,
    hand_made_untouched,
);

#[test]
fn precheck_failure_writes_nothing() {
    let (tmp, mut col, v2) = setup("new_server_and_scheme");
    let plan = plan_sync(&col, SOURCE, &v2).unwrap();
    let target = RelPath::from("environments/production.toml");
    assert!(plan.expected.iter().any(|(p, _)| *p == target));
    let file = target.to_path(&col.root);
    fs::write(&file, "[vars]\nbaseUrl = \"https://edited.test\"\n").unwrap();
    let before = read_tree(tmp.path(), &[]);

    let err = apply_sync(&mut col, &plan, &Choices::default()).unwrap_err();
    match err {
        ApplyError::Conflict(paths) => assert_eq!(paths, vec![target]),
        e => panic!("expected Conflict, got {e:?}"),
    }
    assert_eq!(read_tree(tmp.path(), &[]), before, "every byte unchanged");
}

#[test]
fn precheck_lists_every_mismatch() {
    let (tmp, mut col, v2) = setup("theirs_only");
    let plan = plan_sync(&col, SOURCE, &v2).unwrap();
    let request = RelPath::from("items/listitems.toml");
    fs::remove_file(request.to_path(&col.root)).unwrap();
    fs::write(col.root.join(".openapi/shop.yaml"), "edited").unwrap();
    let before = read_tree(tmp.path(), &[]);

    match apply_sync(&mut col, &plan, &Choices::default()) {
        Err(ApplyError::Conflict(paths)) => assert_eq!(
            paths,
            vec![request, RelPath::from(".openapi/shop.yaml")],
            "every mismatching path, in plan order"
        ),
        r => panic!("expected Conflict, got {r:?}"),
    }
    assert_eq!(read_tree(tmp.path(), &[]), before);
}

#[cfg(unix)]
#[test]
fn snapshot_replaced_last() {
    use std::os::unix::fs::PermissionsExt;

    let (tmp, mut col, v2) = setup("theirs_only");
    let plan = plan_sync(&col, SOURCE, &v2).unwrap();
    let dir = col.root.join(".openapi");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
    let probe = dir.join("probe");
    if fs::write(&probe, "").is_ok() {
        let _ = fs::remove_file(&probe);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        println!("snapshot_replaced_last skipped: permissions are not enforced (root?)");
        return;
    }

    let result = apply_sync(&mut col, &plan, &Choices::default());
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(result, Err(ApplyError::Io(_))), "{result:?}");

    let root = tmp.path().join("c");
    let request = fs::read_to_string(root.join("items/listitems.toml")).unwrap();
    assert!(request.contains("limit = \"25\""), "{request}");
    let meta = fs::read_to_string(root.join("collection.toml")).unwrap();
    assert!(meta.contains("source = \"../v2.yaml\""), "{meta}");
    assert_eq!(
        read_tree(&dir, &[]),
        BTreeMap::from([(
            "shop.yaml".to_string(),
            fs::read(tmp.path().join("v1.yaml")).unwrap()
        )]),
        "old snapshot intact, no temp file left"
    );
}

#[test]
fn snapshot_renamed_removes_old() {
    let (tmp, mut col, _) = setup("theirs_only");
    let v2 = tmp.path().join("v2.json");
    fs::write(
        &v2,
        r#"{"openapi": "3.0.3", "info": {"title": "Shop", "version": "2"},
  "servers": [{"url": "https://api.shop.test", "description": "Production"}],
  "paths": {"/orders": {"get": {"operationId": "listOrders", "summary": "List orders",
    "tags": ["orders"], "responses": {"200": {"description": "ok"}}}}}}"#,
    )
    .unwrap();
    let plan = plan_sync(&col, SOURCE, &v2).unwrap();
    let summary = apply_sync(&mut col, &plan, &Choices::default()).unwrap();

    let root = tmp.path().join("c");
    assert_eq!(
        read_tree(&root.join(".openapi"), &[]),
        BTreeMap::from([("shop.json".to_string(), fs::read(&v2).unwrap())])
    );
    assert!(
        summary
            .written
            .contains(&RelPath::from(".openapi/shop.json"))
    );
    assert!(
        summary
            .deleted
            .contains(&RelPath::from(".openapi/shop.yaml"))
    );
    let meta = fs::read_to_string(root.join("collection.toml")).unwrap();
    assert!(meta.contains("snapshot = \".openapi/shop.json\""), "{meta}");
}

#[test]
fn new_secret_names_never_overwrite() {
    let (tmp, _, v2) = setup("new_server_and_scheme");
    let root = tmp.path().join("c");
    let declared = "secrets = [\"token\"]\n\n[vars]\nbaseUrl = \"https://api.shop.test\"\n";
    fs::write(root.join("environments/production.toml"), declared).unwrap();
    fs::create_dir_all(root.join(".local/secrets")).unwrap();
    let kept = "[vars]\ntoken = \"s3cret\"\n";
    fs::write(root.join(".local/secrets/production.toml"), kept).unwrap();
    fs::write(
        root.join("environments/dev.toml"),
        "[vars]\nbaseUrl = \"http://localhost\"\n",
    )
    .unwrap();
    fs::write(
        root.join(".local/secrets/dev.toml"),
        "[vars]\nother = \"x\"\n",
    )
    .unwrap();
    let mut col = Collection::load(&root).unwrap();

    let plan = plan_sync(&col, SOURCE, &v2).unwrap();
    let summary = apply_sync(&mut col, &plan, &Choices::default()).unwrap();
    assert_eq!(summary.environments, vec!["staging".to_string()]);

    let read = |rel: &str| fs::read_to_string(root.join(rel)).unwrap();
    assert_eq!(read("environments/production.toml"), declared);
    assert_eq!(read(".local/secrets/production.toml"), kept);
    assert_eq!(
        read("environments/dev.toml"),
        "secrets = [\"token\"]\n[vars]\nbaseUrl = \"http://localhost\"\n"
    );
    assert_eq!(
        read(".local/secrets/dev.toml"),
        "[vars]\nother = \"x\"\ntoken = \"\"\n"
    );
    assert!(read(".gitignore").lines().any(|l| l == ".local/"));
}
