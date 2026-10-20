//! Importing a Postman collection (plus environments) as a new collection folder.

use std::fs;
use std::path::{Path, PathBuf};

use pretty_assertions::assert_eq;
use tempfile::TempDir;
use zinne_core::collection::{Collection, Folder, Node, RelPath};
use zinne_core::format::meta::{parse_collection, parse_environment, parse_secrets};
use zinne_postman::{
    ImportResult, ImportSummary, PostmanError, PostmanImport, ReportKind, SecretScope,
};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/postman")
        .join(name)
}

fn golden_dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/golden")
        .join(name)
}

fn files(root: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                walk(root, &p, out);
            } else {
                let rel = p.strip_prefix(root).unwrap();
                let rel: Vec<_> = rel.iter().map(|c| c.to_string_lossy()).collect();
                out.push((rel.join("/"), fs::read(&p).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out
}

/// The loaded tree's request paths, depth-first in display order.
fn request_paths(folder: &Folder) -> Vec<RelPath> {
    let mut out = Vec::new();
    for child in &folder.children {
        match child {
            Node::Folder(f) => out.extend(request_paths(f)),
            Node::Request(r) => out.push(r.path.clone()),
        }
    }
    out
}

fn prepare(collection: &str, extras: &[&str]) -> PostmanImport {
    let extras: Vec<PathBuf> = extras.iter().map(|e| fixture(e)).collect();
    PostmanImport::prepare(&fixture(collection), &extras).unwrap()
}

/// Writes `plan` into a fresh temp dir; returns (tmp, root, result).
fn write_result(plan: &PostmanImport) -> (TempDir, PathBuf, ImportResult) {
    let tmp = TempDir::new().unwrap();
    let dest = tmp.path().join("out");
    let result = plan.write(&dest).unwrap();
    assert_eq!(result.root, dest);
    (tmp, dest, result)
}

fn write(plan: &PostmanImport) -> (TempDir, PathBuf) {
    let (tmp, root, _) = write_result(plan);
    (tmp, root)
}

fn edge_cases() -> PostmanImport {
    prepare(
        "edge-cases.v2.1.json",
        &["secrets.postman_environment.json"],
    )
}

fn read(root: &Path, rel: &str) -> String {
    fs::read_to_string(root.join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

fn check_golden(name: &str, got_root: &Path) {
    let golden = golden_dir(name);
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        let _ = fs::remove_dir_all(&golden);
        for (rel, bytes) in files(got_root) {
            let p = golden.join(&rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, bytes).unwrap();
        }
    }
    let got = files(got_root);
    let want = files(&golden);
    assert_eq!(
        got.iter().map(|f| &f.0).collect::<Vec<_>>(),
        want.iter().map(|f| &f.0).collect::<Vec<_>>(),
        "{name}"
    );
    for ((rel, g), (_, w)) in got.iter().zip(&want) {
        assert_eq!(
            String::from_utf8_lossy(g),
            String::from_utf8_lossy(w),
            "{name}: {rel}"
        );
    }
}

#[test]
fn golden_imports() {
    let (_t, root) = write(&prepare("codegen-test-cases.v2.1.json", &[]));
    check_golden("codegen-test-cases", &root);

    let (_t20, root20) = write(&prepare("nested-entities.v2.0.json", &[]));
    let (_t21, root21) = write(&prepare("nested-entities.v2.1.json", &[]));
    // Byte-identical for both schema versions, into one golden.
    assert_eq!(files(&root20), files(&root21));
    check_golden("nested-entities", &root21);

    let (_te, roote) = write(&edge_cases());
    check_golden("edge-cases", &roote);
}

#[test]
fn edge_cases_report() {
    let plan = edge_cases();
    let (_t, root, result) = write_result(&plan);
    let report = &result.report;
    let label = |k: ReportKind| k.label().to_string();
    let want: Vec<(String, &str)> = vec![
        (label(ReportKind::UnsupportedScriptCall), "pm.sendRequest"),
        (label(ReportKind::UnsupportedScriptCall), "pm.cookies.get"),
        (label(ReportKind::GraphQlBody), ""),
        (label(ReportKind::MissingFile), ""),
        (label(ReportKind::MultipleFiles), ""),
        (
            label(ReportKind::MissingFile),
            "`uploads/a.pdf` is resolved against the collection folder when sending",
        ),
        (
            label(ReportKind::UnknownDynamicVariable),
            "$randomFirstName",
        ),
        (label(ReportKind::UnsupportedSetting), "disableBodyPruning"),
        (label(ReportKind::DisabledScript), ""),
        (label(ReportKind::ExamplesDropped), ""),
        (
            label(ReportKind::SecretMoved),
            "apiToken moved to .local/secrets/staging.toml",
        ),
        (
            label(ReportKind::SecretMoved),
            "dbPassword moved to .local/secrets/staging.toml",
        ),
        (
            label(ReportKind::SecretMoved),
            "clientSecret moved to .local/secrets/staging.toml",
        ),
        (
            label(ReportKind::SecretMoved),
            "token moved to .local/secrets/staging.toml",
        ),
    ];
    // `want` is a subsequence of the report, in order.
    let mut it = report.iter();
    for (kind, needle) in &want {
        assert!(
            it.any(|e| &e.kind == kind && e.message.contains(needle)),
            "missing {kind} `{needle}` (in order) in {report:#?}"
        );
    }
    assert_eq!(
        report
            .iter()
            .filter(|e| e.kind == label(ReportKind::SecretMoved))
            .count(),
        4
    );
    assert!(
        report
            .iter()
            .all(|e| e.kind != label(ReportKind::LiteralCredential)),
        "{report:#?}"
    );

    // Request-tied entries link the written request; the rest link none.
    let requests: Vec<(RelPath, String)> = plan
        .collection
        .requests()
        .map(|(p, r)| (p, r.item_path.clone()))
        .collect();
    let mut linked = 0;
    for e in report {
        let tied = requests
            .iter()
            .find(|(_, item)| Some(item) == e.context.as_ref());
        match tied {
            Some((path, _)) => {
                assert_eq!(e.request.as_ref(), Some(path), "{e:?}");
                assert!(path.to_path(&root).is_file());
                linked += 1;
            }
            None => assert_eq!(e.request, None, "{e:?}"),
        }
    }
    assert!(linked >= 7, "{linked}");
}

#[test]
fn same_named_requests_link_their_own_files() {
    // helpers.v2.1 has two items named `OAuth` (oauth1, then oauth2).
    let plan = prepare("helpers.v2.1.json", &[]);
    let (_t, root, result) = write_result(&plan);
    let oauth: Vec<_> = result
        .report
        .iter()
        .filter(|e| e.kind == ReportKind::UnsupportedAuth.label())
        .filter(|e| e.context.as_deref() == Some("OAuth"))
        .map(|e| e.request.clone().expect("linked"))
        .collect();
    assert_eq!(
        oauth,
        [RelPath::from("oauth.toml"), RelPath::from("oauth-2.toml")]
    );
    assert!(read(&root, "oauth-2.toml").contains("name = \"OAuth\""));
}

#[test]
fn protocol_profile_settings() {
    let (_t, root) = write(&edge_cases());
    let c = Collection::load(&root).unwrap();
    let r = c
        .request(&RelPath::from("admin/no-redirects.toml"))
        .unwrap();
    assert_eq!(r.settings.follow_redirects, Some(false));
    assert_eq!(r.settings.skip_tls_verify, Some(true));
}

const SECRET_VALUES: [&str; 4] = ["tok-123", "hunter2", "s3cr3t", "coll-tok-9f3e"];

#[test]
fn secrets_only_under_local() {
    let (_t, root) = write(&edge_cases());
    for (rel, bytes) in files(&root) {
        if rel.starts_with(".local/") {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        for v in SECRET_VALUES {
            assert!(!text.contains(v), "{rel} contains {v}");
        }
    }
    let env = parse_environment("staging", &read(&root, "environments/staging.toml")).unwrap();
    assert_eq!(
        env.secret_names,
        ["apiToken", "dbPassword", "clientSecret", "token"]
    );
    assert_eq!(
        env.vars.keys().collect::<Vec<_>>(),
        ["baseUrl", "region"],
        "secrets leave [vars]"
    );
    let secrets = parse_secrets(&read(&root, ".local/secrets/staging.toml")).unwrap();
    assert_eq!(
        secrets.into_iter().collect::<Vec<_>>(),
        [
            ("apiToken".to_string(), "tok-123".to_string()),
            ("dbPassword".to_string(), "hunter2".to_string()),
            ("clientSecret".to_string(), "s3cr3t".to_string()),
            ("token".to_string(), "coll-tok-9f3e".to_string()),
        ]
    );
    let meta = parse_collection(&read(&root, "collection.toml")).unwrap();
    assert!(!meta.vars.contains_key("token"), "{:?}", meta.vars);
    assert!(read(&root, ".gitignore").lines().any(|l| l == ".local/"));
}

#[test]
fn unticked_candidate_stays() {
    let mut plan = edge_cases();
    assert_eq!(plan.secrets[0].name, "apiToken");
    plan.set_secret(0, false);
    // The last candidate is the collection's `token`.
    let last = plan.secrets.len() - 1;
    assert_eq!(plan.secrets[last].name, "token");
    plan.set_secret(last, false);
    let (_t, root) = write(&plan);
    let env = parse_environment("staging", &read(&root, "environments/staging.toml")).unwrap();
    assert_eq!(
        env.vars.get("apiToken").map(String::as_str),
        Some("tok-123")
    );
    assert_eq!(env.secret_names, ["dbPassword", "clientSecret"]);
    let meta = parse_collection(&read(&root, "collection.toml")).unwrap();
    assert_eq!(
        meta.vars.get("token").map(String::as_str),
        Some("coll-tok-9f3e")
    );
    let secrets = parse_secrets(&read(&root, ".local/secrets/staging.toml")).unwrap();
    assert_eq!(
        secrets.keys().collect::<Vec<_>>(),
        ["dbPassword", "clientSecret"]
    );
}

#[test]
fn default_env_for_collection_secrets() {
    let plan = prepare("edge-cases.v2.1.json", &[]);
    assert_eq!(
        plan.summary(),
        ImportSummary {
            requests: 9,
            folders: 1,
            environments: 1,
        }
    );
    let (_t, root) = write(&plan);
    let env = parse_environment("default", &read(&root, "environments/default.toml")).unwrap();
    assert_eq!(env.secret_names, ["token"]);
    assert!(env.vars.is_empty());
    let secrets = parse_secrets(&read(&root, ".local/secrets/default.toml")).unwrap();
    assert_eq!(
        secrets.get("token").map(String::as_str),
        Some("coll-tok-9f3e")
    );

    // Unticked: no `default` environment at all.
    let mut plan = plan;
    plan.set_secret(0, false);
    assert_eq!(plan.summary().environments, 0);
    let (_t2, root2) = write(&plan);
    assert!(!root2.join("environments").exists());
    assert!(!root2.join(".local/secrets").exists());
}

#[test]
fn imported_collection_loads_clean() {
    let cases: [(&str, &[&str], usize); 3] = [
        ("codegen-test-cases.v2.1.json", &[], 23),
        ("nested-entities.v2.1.json", &[], 2),
        (
            "edge-cases.v2.1.json",
            &["secrets.postman_environment.json"],
            9,
        ),
    ];
    for (name, extras, count) in cases {
        let plan = prepare(name, extras);
        let tmp = TempDir::new().unwrap();
        let result = plan.write(&tmp.path().join("c")).unwrap();
        assert_eq!(result.requests, count, "{name}");
        let c = Collection::load(&result.root).unwrap();
        assert!(c.problems.is_empty(), "{name}: {:?}", c.problems);
        let loaded = request_paths(&c.tree);
        let planned: Vec<RelPath> = plan.collection.requests().map(|(p, _)| p).collect();
        assert_eq!(loaded, planned, "{name}: R14 order survives a load");
    }
}

#[test]
fn imported_tree_inherits_auth_and_scripts() {
    let (_t, root) = write(&edge_cases());
    let c = Collection::load(&root).unwrap();
    assert_eq!(c.meta.name, "Edge Cases");
    let folder = read(&root, "admin/_folder.toml");
    assert!(folder.contains("[auth]"), "{folder}");
    assert!(folder.contains("Admin pre-request script"), "{folder}");
    assert!(folder.starts_with("order = ["), "{folder}");
    assert!(!root.join("_folder.toml").exists(), "root has one child");
}

#[test]
fn folder_name_and_summary() {
    let plan = prepare("nested-entities.v2.1.json", &[]);
    assert_eq!(plan.name, "auth-v1");
    assert_eq!(plan.folder_name(), "auth-v1");
    assert_eq!(
        plan.summary(),
        ImportSummary {
            requests: 2,
            folders: 1,
            environments: 0,
        }
    );
    assert_eq!(
        edge_cases().summary(),
        ImportSummary {
            requests: 9,
            folders: 1,
            environments: 1,
        }
    );
}

#[test]
fn prepare_refuses_wrong_kinds() {
    let e = PostmanImport::prepare(&fixture("secrets.postman_environment.json"), &[]).unwrap_err();
    assert!(matches!(e, PostmanError::NotACollection { .. }), "{e:?}");
    let e = PostmanImport::prepare(
        &fixture("edge-cases.v2.1.json"),
        &[fixture("nested-entities.v2.1.json")],
    )
    .unwrap_err();
    assert!(matches!(e, PostmanError::NotAnEnvironment(_)), "{e:?}");
}

#[test]
fn environment_file_names_are_unique() {
    let tmp = TempDir::new().unwrap();
    let nameless = tmp.path().join(".postman_environment.json");
    fs::write(&nameless, r#"{"values": [{"key": "a", "value": "1"}]}"#).unwrap();
    let plan = PostmanImport::prepare(
        &fixture("nested-entities.v2.1.json"),
        &[
            fixture("secrets.postman_environment.json"),
            fixture("secrets.postman_environment.json"),
            nameless,
        ],
    )
    .unwrap();
    let names: Vec<&str> = plan
        .environments
        .iter()
        .map(|e| e.file_name.as_str())
        .collect();
    assert_eq!(names, ["staging", "staging-2", "environment"]);
    let (_t, root) = write(&plan);
    for n in names {
        assert!(root.join(format!("environments/{n}.toml")).is_file(), "{n}");
    }
}

#[test]
fn existing_destination_refused_nothing_written() {
    let plan = edge_cases();
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join("exists");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("keep.txt"), "x").unwrap();
    let e = plan.write(&dir).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(files(&dir), vec![("keep.txt".to_string(), b"x".to_vec())]);

    let file = tmp.path().join("afile");
    fs::write(&file, "y").unwrap();
    assert_eq!(
        plan.write(&file).unwrap_err().kind(),
        std::io::ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(&file).unwrap(), b"y");

    let mut after: Vec<_> = fs::read_dir(tmp.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    after.sort();
    assert_eq!(
        after,
        [std::ffi::OsString::from("afile"), "exists".into()],
        "no temp dir left behind"
    );
}

#[test]
fn import_is_deterministic() {
    let plan = edge_cases();
    let (_a, ra) = write(&plan);
    let (_b, rb) = write(&plan);
    assert_eq!(files(&ra), files(&rb));
    let (_c, rc) = write(&edge_cases());
    assert_eq!(files(&ra), files(&rc));
}

#[test]
fn globals_follow_collection_vars_and_secrets_move() {
    let tmp = TempDir::new().unwrap();
    let extra = tmp.path().join("more.postman_globals.json");
    fs::write(
        &extra,
        r#"[{"key": "collection", "value": "other"}, {"key": "apiKey", "value": "g-key-1"}]"#,
    )
    .unwrap();
    let plan = PostmanImport::prepare(
        &fixture("nested-entities.v2.1.json"),
        &[
            fixture("globals-env-data-files.postman_globals.json"),
            extra,
        ],
    )
    .unwrap();
    assert!(
        plan.report
            .iter()
            .any(|r| r.kind == ReportKind::VariableConflict
                && r.item.as_deref() == Some("globals")
                && r.message.contains("`collection`")),
        "{:#?}",
        plan.report
    );
    let names: Vec<&str> = plan.secrets.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["apiKey"]);
    let (_t, root) = write(&plan);
    let meta = parse_collection(&read(&root, "collection.toml")).unwrap();
    assert_eq!(
        meta.vars.into_iter().collect::<Vec<_>>(),
        [
            ("collection", "variable"),
            ("folder", "variable"),
            ("request", "variable"),
            ("full_global_url", "https://postman-echo.com/get"),
            ("global_resource_get", "/get"),
            ("Global Foo", "Global Bar"),
            ("Global Phew", "Global Works"),
            ("global", "global1"),
            ("env", "global1"),
            ("data", "global1"),
        ]
        .map(|(n, v)| (n.to_string(), v.to_string()))
    );
    let env = parse_environment("default", &read(&root, "environments/default.toml")).unwrap();
    assert_eq!(env.secret_names, ["apiKey"]);
    let secrets = parse_secrets(&read(&root, ".local/secrets/default.toml")).unwrap();
    assert_eq!(secrets.get("apiKey").map(String::as_str), Some("g-key-1"));
}

#[test]
fn env_value_wins_over_collection_secret_and_is_reported() {
    let tmp = TempDir::new().unwrap();
    let env_file = tmp.path().join("prod.postman_environment.json");
    fs::write(
        &env_file,
        r#"{"name": "Prod", "values": [{"key": "token", "value": "env-tok-77"}, {"key": "baseUrl", "value": "https://prod.example.com"}]}"#,
    )
    .unwrap();
    let plan = PostmanImport::prepare(&fixture("edge-cases.v2.1.json"), &[env_file]).unwrap();
    let scopes: Vec<_> = plan
        .secrets
        .iter()
        .map(|c| (c.scope.clone(), c.name.as_str(), c.secret))
        .collect();
    assert_eq!(
        scopes,
        [
            (SecretScope::Environment("Prod".into()), "token", true),
            (SecretScope::Collection, "token", true),
        ]
    );
    let (_t, root, result) = write_result(&plan);
    let env = parse_environment("prod", &read(&root, "environments/prod.toml")).unwrap();
    assert_eq!(env.secret_names, ["token"]);
    let secrets = parse_secrets(&read(&root, ".local/secrets/prod.toml")).unwrap();
    assert_eq!(
        secrets.into_iter().collect::<Vec<_>>(),
        [("token".to_string(), "env-tok-77".to_string())]
    );
    for (rel, bytes) in files(&root) {
        if rel.starts_with(".local/") {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        for v in ["env-tok-77", "coll-tok-9f3e"] {
            assert!(!text.contains(v), "{rel} contains {v}");
        }
    }
    let conflict = ReportKind::VariableConflict.label();
    let shadowed: Vec<_> = result
        .report
        .iter()
        .filter(|e| e.kind == conflict && e.message.contains("`token`"))
        .collect();
    assert_eq!(shadowed.len(), 2, "{:#?}", result.report);
    assert_eq!(shadowed[0].context.as_deref(), Some("environment Prod"));
    assert!(
        shadowed[0]
            .message
            .contains("environment Prod defines its own value")
    );
    assert_eq!(shadowed[1].context, None);
    assert!(shadowed[1].message.contains("collection value was dropped"));
    for e in &result.report {
        for v in ["env-tok-77", "coll-tok-9f3e"] {
            assert!(!e.message.contains(v), "{e:?}");
        }
    }
    let moved: Vec<&str> = result
        .report
        .iter()
        .filter(|e| e.kind == ReportKind::SecretMoved.label())
        .map(|e| e.message.as_str())
        .collect();
    assert_eq!(moved, ["token moved to .local/secrets/prod.toml"]);
}

#[test]
fn empty_folder_is_written() {
    let tmp = TempDir::new().unwrap();
    let src = tmp.path().join("c.json");
    fs::write(
        &src,
        r#"{"info": {"name": "E"}, "item": [
            {"name": "Empty", "item": []},
            {"name": "R", "request": {"method": "GET", "url": "https://example.com"}}
        ]}"#,
    )
    .unwrap();
    let plan = PostmanImport::prepare(&src, &[]).unwrap();
    assert_eq!(plan.summary().folders, 1);
    let (_t, root) = write(&plan);
    assert!(root.join("empty").is_dir());
    let c = Collection::load(&root).unwrap();
    assert!(c.problems.is_empty(), "{:?}", c.problems);
    assert!(
        c.tree
            .children
            .iter()
            .any(|n| matches!(n, Node::Folder(f) if f.name == "empty"))
    );
}

#[test]
fn report_has_one_source() {
    let plan = prepare("codegen-test-cases.v2.1.json", &[]);
    assert!(plan.collection.report.is_empty(), "moved into plan.report");
    assert_eq!(plan.report.len(), 1);
    let (_t, _root, result) = write_result(&plan);
    assert_eq!(result.report.len(), 1);
}
