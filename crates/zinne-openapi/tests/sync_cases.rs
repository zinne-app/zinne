//! Table-driven sync cases (§8c, §14): import `v1.yaml`, lay `ours/` over it
//! (and delete what `delete.txt` lists), plan against `v2.yaml`, apply with
//! `choices.toml`, and compare the tree with `expected/`. `UPDATE_GOLDEN=1`
//! regenerates `expected/`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use pretty_assertions::assert_eq;
use tempfile::TempDir;
use zinne_core::collection::{Collection, RelPath};
use zinne_openapi::{
    ApplyError, Choices, Field, FieldOutcome, ImportPlan, Pick, RemovedChoice, apply_sync,
    plan_sync,
};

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

/// `name`, `method`, `url`, `body`, `auth`, `param:<name>:<n>`, `path:<name>:<n>` or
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
            Some(("path", rest)) => {
                let (n, i) = nth(rest);
                Field::PathParam(n, i)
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

    assert_golden(case, &root);
}

/// The tree at `root` (without `.openapi/`) equals `<case>/expected`
/// (rewritten instead with `UPDATE_GOLDEN=1`).
fn assert_golden(case: &str, root: &Path) {
    let actual = read_tree(root, &[".openapi"]);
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
    old_path_vars,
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

/// Make `dir` read-only; false (restored, with a note) when permissions
/// are not enforced, e.g. when running as root.
#[cfg(unix)]
fn make_read_only(dir: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).unwrap();
    let probe = dir.join("probe");
    if fs::write(&probe, "").is_ok() {
        let _ = fs::remove_file(&probe);
        restore_writable(dir);
        println!("skipped: permissions are not enforced (root?)");
        return false;
    }
    true
}

#[cfg(unix)]
fn restore_writable(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[test]
fn snapshot_replaced_last() {
    let (tmp, mut col, v2) = setup("theirs_only");
    let plan = plan_sync(&col, SOURCE, &v2).unwrap();
    let dir = col.root.join(".openapi");
    if !make_read_only(&dir) {
        return;
    }

    let result = apply_sync(&mut col, &plan, &Choices::default());
    restore_writable(&dir);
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

/// `<tmp>/v2.json`: Shop with only listOrders, so the snapshot moves from
/// `.openapi/shop.yaml` to `.openapi/shop.json`.
fn write_json_v2(tmp: &TempDir) -> PathBuf {
    let v2 = tmp.path().join("v2.json");
    fs::write(
        &v2,
        r#"{"openapi": "3.0.3", "info": {"title": "Shop", "version": "2"},
  "servers": [{"url": "https://api.shop.test", "description": "Production"}],
  "paths": {"/orders": {"get": {"operationId": "listOrders", "summary": "List orders",
    "tags": ["orders"], "responses": {"200": {"description": "ok"}}}}}}"#,
    )
    .unwrap();
    v2
}

/// T14d: a secrets file that is a load problem (schema-invalid or not TOML)
/// would be rewritten from an empty map; Apply refuses before any write.
#[test]
fn unreadable_secrets_refused_nothing_written() {
    for bad in [
        "[vars]\nkeep = \"s3cret\"\nbad = [1]\n",
        "[vars\nkeep = \"s3cret\"\n",
    ] {
        let (tmp, _, v2) = setup("new_server_and_scheme");
        let root = tmp.path().join("c");
        let rel = RelPath::from(".local/secrets/production.toml");
        fs::create_dir_all(root.join(".local/secrets")).unwrap();
        fs::write(rel.to_path(&root), bad).unwrap();
        let mut col = Collection::load(&root).unwrap();
        assert!(col.problems.iter().any(|p| p.path == rel), "{bad}");
        let plan = plan_sync(&col, SOURCE, &v2).unwrap();
        let before = read_tree(tmp.path(), &[]);

        match apply_sync(&mut col, &plan, &Choices::default()) {
            Err(ApplyError::Unreadable(paths)) => assert_eq!(paths, vec![rel.clone()], "{bad}"),
            r => panic!("expected Unreadable for {bad:?}, got {r:?}"),
        }
        assert_eq!(read_tree(tmp.path(), &[]), before, "every byte unchanged");
        assert_eq!(fs::read_to_string(rel.to_path(&root)).unwrap(), bad);
    }
}

/// T14e / R14: an I/O error after the environment writes leaves the old
/// snapshot; the re-plan sees the new server's environment as existing, and
/// the re-run converges to the same tree as a clean run.
#[cfg(unix)]
#[test]
fn io_error_after_env_writes_converges() {
    let (tmp, mut col, v2) = setup("new_server_and_scheme");
    let root = tmp.path().join("c");
    let plan = plan_sync(&col, SOURCE, &v2).unwrap();
    let dir = root.join(".openapi");
    if !make_read_only(&dir) {
        return;
    }
    let result = apply_sync(&mut col, &plan, &Choices::default());
    restore_writable(&dir);
    assert!(matches!(result, Err(ApplyError::Io(_))), "{result:?}");
    assert!(root.join("environments/staging.toml").exists());

    let mut col = Collection::load(&root).unwrap();
    let plan = plan_sync(&col, SOURCE, &v2).unwrap();
    assert!(
        plan.new_environments.is_empty(),
        "{:?}",
        plan.new_environments
    );
    apply_sync(&mut col, &plan, &Choices::default()).unwrap();
    assert_eq!(
        read_tree(&dir, &[]),
        BTreeMap::from([("shop.yaml".to_string(), fs::read(&v2).unwrap())])
    );
    assert_golden("new_server_and_scheme", &root);
}

/// T14f: with a renamed snapshot, a failed snapshot write leaves
/// `collection.toml` naming the old (intact) one, and a re-run converges.
#[cfg(unix)]
#[test]
fn renamed_snapshot_write_fails_then_converges() {
    let (tmp, mut col, _) = setup("theirs_only");
    let v2 = write_json_v2(&tmp);
    let root = tmp.path().join("c");
    let plan = plan_sync(&col, SOURCE, &v2).unwrap();
    let dir = root.join(".openapi");
    if !make_read_only(&dir) {
        return;
    }
    let result = apply_sync(&mut col, &plan, &Choices::default());
    restore_writable(&dir);
    assert!(matches!(result, Err(ApplyError::Io(_))), "{result:?}");
    let meta = fs::read_to_string(root.join("collection.toml")).unwrap();
    assert!(meta.contains("snapshot = \".openapi/shop.yaml\""), "{meta}");
    assert_eq!(
        read_tree(&dir, &[]),
        BTreeMap::from([(
            "shop.yaml".to_string(),
            fs::read(tmp.path().join("v1.yaml")).unwrap()
        )])
    );

    let mut col = Collection::load(&root).unwrap();
    let plan = plan_sync(&col, SOURCE, &v2).unwrap();
    apply_sync(&mut col, &plan, &Choices::default()).unwrap();
    assert_eq!(
        read_tree(&dir, &[]),
        BTreeMap::from([("shop.json".to_string(), fs::read(&v2).unwrap())])
    );
}

/// T14f: the new snapshot is written before `collection.toml`; when that
/// write fails the new file is left behind, and the re-plan records its
/// fingerprint so the re-run overwrites it and converges.
#[cfg(unix)]
#[test]
fn renamed_snapshot_collection_write_fails_then_converges() {
    let (tmp, mut col, _) = setup("theirs_only");
    let v2 = write_json_v2(&tmp);
    let root = tmp.path().join("c");
    let plan = plan_sync(&col, SOURCE, &v2).unwrap();
    if !make_read_only(&root) {
        return;
    }
    let result = apply_sync(&mut col, &plan, &Choices::default());
    restore_writable(&root);
    assert!(matches!(result, Err(ApplyError::Io(_))), "{result:?}");
    let meta = fs::read_to_string(root.join("collection.toml")).unwrap();
    assert!(meta.contains("snapshot = \".openapi/shop.yaml\""), "{meta}");
    let dir = root.join(".openapi");
    assert_eq!(
        read_tree(&dir, &[]).keys().collect::<Vec<_>>(),
        vec!["shop.json", "shop.yaml"]
    );

    let mut col = Collection::load(&root).unwrap();
    let plan = plan_sync(&col, SOURCE, &v2).unwrap();
    let new = RelPath::from(".openapi/shop.json");
    assert!(
        plan.expected
            .iter()
            .any(|(p, fp)| *p == new && fp.is_some())
    );
    apply_sync(&mut col, &plan, &Choices::default()).unwrap();
    assert_eq!(
        read_tree(&dir, &[]),
        BTreeMap::from([("shop.json".to_string(), fs::read(&v2).unwrap())])
    );
    let meta = fs::read_to_string(root.join("collection.toml")).unwrap();
    assert!(meta.contains("snapshot = \".openapi/shop.json\""), "{meta}");
}

#[test]
fn removed_keep_edited_after_preview_conflicts() {
    let (tmp, mut col, v2) = setup("removed_keep");
    let plan = plan_sync(&col, SOURCE, &v2).unwrap();
    let rel = RelPath::from("items/getitem.toml");
    let file = rel.to_path(&col.root);
    let edited = fs::read_to_string(&file).unwrap() + "# edited after the preview\n";
    fs::write(&file, edited).unwrap();
    let before = read_tree(tmp.path(), &[]);

    match apply_sync(&mut col, &plan, &Choices::default()) {
        Err(ApplyError::Conflict(paths)) => assert_eq!(paths, vec![rel]),
        r => panic!("expected Conflict, got {r:?}"),
    }
    assert_eq!(read_tree(tmp.path(), &[]), before);
}

/// `removed_delete` with an `items/_folder.toml` `order`, edited after the
/// preview: a conflict only when the deleted stem is in that `order`.
#[test]
fn delete_checks_folder_order_file() {
    for (order, conflicts) in [
        ("[\"getitem\", \"listitems\"]", true),
        ("[\"listitems\"]", false),
    ] {
        let (tmp, _, v2) = setup("removed_delete");
        let root = tmp.path().join("c");
        let folder_file = RelPath::from("items/_folder.toml");
        fs::write(folder_file.to_path(&root), format!("order = {order}\n")).unwrap();
        let mut col = Collection::load(&root).unwrap();
        let plan = plan_sync(&col, SOURCE, &v2).unwrap();
        let edited = format!("# edited after the preview\norder = {order}\n");
        fs::write(folder_file.to_path(&root), &edited).unwrap();
        let before = read_tree(tmp.path(), &[]);

        let result = apply_sync(&mut col, &plan, &choices("removed_delete"));
        if conflicts {
            match result {
                Err(ApplyError::Conflict(paths)) => assert_eq!(paths, vec![folder_file]),
                r => panic!("expected Conflict, got {r:?}"),
            }
            assert_eq!(read_tree(tmp.path(), &[]), before);
        } else {
            result.unwrap();
            assert!(!root.join("items/getitem.toml").exists());
            assert_eq!(
                fs::read_to_string(folder_file.to_path(&root)).unwrap(),
                edited
            );
        }
    }
}

/// An environment the preview never saw, which Apply would now write, is a
/// conflict: its env file, plus its secrets file when that exists.
#[test]
fn unrecorded_environment_conflicts() {
    let (tmp, mut col, v2) = setup("new_server_and_scheme");
    let plan = plan_sync(&col, SOURCE, &v2).unwrap();
    let root = tmp.path().join("c");
    fs::write(
        root.join("environments/dev.toml"),
        "[vars]\nbaseUrl = \"http://localhost\"\n",
    )
    .unwrap();
    // `qa` already declares the new name, so Apply would not write it.
    fs::write(
        root.join("environments/qa.toml"),
        "secrets = [\"token\"]\n[vars]\nbaseUrl = \"http://qa\"\n",
    )
    .unwrap();
    col = Collection::load(&root).unwrap();
    let before = read_tree(tmp.path(), &[]);

    match apply_sync(&mut col, &plan, &Choices::default()) {
        Err(ApplyError::Conflict(paths)) => {
            assert_eq!(paths, vec![RelPath::from("environments/dev.toml")])
        }
        r => panic!("expected Conflict, got {r:?}"),
    }
    assert_eq!(read_tree(tmp.path(), &[]), before);
}

/// R4 / Review Focus #4: an old `{{petId}}` collection syncs with no
/// conflict; the URL diff is only an informational KeepOurs, never a rewrite.
#[test]
fn old_path_vars_plan_has_no_conflict_or_url_rewrite() {
    let (_tmp, col, v2) = setup("old_path_vars");
    let plan = plan_sync(&col, SOURCE, &v2).unwrap();
    assert_eq!(plan.conflicts().count(), 0);
    assert_eq!(plan.changed.len(), 1);
    let op = &plan.changed[0];
    let url: Vec<_> = op.diffs.iter().filter(|d| d.field == Field::Url).collect();
    assert!(
        url.iter().all(|d| d.outcome == FieldOutcome::KeepOurs),
        "{url:?}"
    );
    assert_eq!(
        plan.changed[0].resolved(&Choices::default()).url,
        "{{baseUrl}}/pets/{{petId}}"
    );
}
