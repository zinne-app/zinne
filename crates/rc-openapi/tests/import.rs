use std::fs;
use std::path::{Path, PathBuf};

use pretty_assertions::assert_eq;
use rc_core::collection::{Collection, RelPath};
use rc_core::format::meta::OpenApiSource;
use rc_openapi::{ImportPlan, relative_source};
use tempfile::TempDir;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/specs")
        .join(name)
}

/// Copy `spec` to `<tmp>/specs/<spec>` so the relative source is machine-independent.
fn stage(spec: &str) -> (TempDir, PathBuf) {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join("specs");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(spec);
    fs::copy(fixture(spec), &path).unwrap();
    (tmp, path)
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

#[test]
fn petstore_import_matches_golden() {
    let (tmp, spec) = stage("petstore-3.0.yaml");
    let dest = tmp.path().join("petstore");
    ImportPlan::prepare(&spec).unwrap().write(&dest).unwrap();
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/golden/petstore");
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        let _ = fs::remove_dir_all(&golden);
        for (rel, bytes) in files(&dest) {
            let p = golden.join(&rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, bytes).unwrap();
        }
    }
    let got = files(&dest);
    let want = files(&golden);
    assert_eq!(
        got.iter().map(|f| &f.0).collect::<Vec<_>>(),
        want.iter().map(|f| &f.0).collect::<Vec<_>>()
    );
    for ((name, g), (_, w)) in got.iter().zip(&want) {
        assert_eq!(
            String::from_utf8_lossy(g),
            String::from_utf8_lossy(w),
            "{name}"
        );
    }
}

#[test]
fn imported_collection_loads_clean() {
    let (tmp, spec) = stage("petstore-3.0.yaml");
    let dest = tmp.path().join("petstore");
    let plan = ImportPlan::prepare(&spec).unwrap();
    assert_eq!(plan.folder_name(), "swagger-petstore");
    let result = plan.write(&dest).unwrap();
    let c = Collection::load(&result.root).unwrap();
    assert!(c.problems.is_empty(), "{:?}", c.problems);
    assert_eq!(
        c.meta.openapi,
        vec![OpenApiSource {
            name: "swagger-petstore".to_string(),
            source: "../specs/petstore-3.0.yaml".to_string(),
            snapshot: ".openapi/swagger-petstore.yaml".to_string(),
        }]
    );
    assert_eq!(result.requests, plan.generated.operations.len());
    let snap = fs::read(dest.join(".openapi/swagger-petstore.yaml")).unwrap();
    assert_eq!(snap, fs::read(&spec).unwrap());
}

#[test]
fn secrets_only_under_local() {
    let (tmp, spec) = stage("security.yaml");
    let dest = tmp.path().join("sec");
    let plan = ImportPlan::prepare(&spec).unwrap();
    let names = plan.generated.secret_vars.clone();
    assert!(!names.is_empty());
    plan.write(&dest).unwrap();
    let c = Collection::load(&dest).unwrap();
    assert!(c.problems.is_empty(), "{:?}", c.problems);
    for env in &c.environments {
        assert_eq!(env.secret_names, names);
        let secrets = &c.secrets[&env.name];
        assert_eq!(secrets.len(), names.len());
        assert!(secrets.values().all(String::is_empty));
        assert!(
            dest.join(format!(".local/secrets/{}.toml", env.name))
                .is_file()
        );
    }
    assert!(
        fs::read_to_string(dest.join(".gitignore"))
            .unwrap()
            .contains(".local/")
    );
    // no secret-looking file outside .local/
    for (rel, _) in files(&dest) {
        if !rel.starts_with(".local/") {
            assert!(!rel.contains("secrets"), "{rel}");
        }
    }
}

#[test]
fn existing_destination_refused_nothing_written() {
    let (tmp, spec) = stage("petstore-3.0.yaml");
    let plan = ImportPlan::prepare(&spec).unwrap();
    let before: Vec<_> = fs::read_dir(tmp.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();

    let dir = tmp.path().join("exists");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("keep.txt"), "x").unwrap();
    let e = plan.write(&dir).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(files(&dir), vec![("keep.txt".to_string(), b"x".to_vec())]);

    let empty = tmp.path().join("empty");
    fs::create_dir(&empty).unwrap();
    assert_eq!(
        plan.write(&empty).unwrap_err().kind(),
        std::io::ErrorKind::AlreadyExists
    );
    assert!(files(&empty).is_empty());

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
    let mut expect = before;
    expect.extend(["exists".into(), "empty".into(), "afile".into()]);
    expect.sort();
    assert_eq!(after, expect, "no temp dir left behind");
}

#[test]
fn failed_write_leaves_no_temp_dir() {
    let (tmp, spec) = stage("petstore-3.0.yaml");
    let mut plan = ImportPlan::prepare(&spec).unwrap();
    plan.generated.environments[0].name = "bad/name".to_string();
    let dest = tmp.path().join("out");
    assert!(plan.write(&dest).is_err());
    assert!(!dest.exists());
    let names: Vec<_> = fs::read_dir(tmp.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, vec![std::ffi::OsString::from("specs")]);
}

#[test]
fn report_entries_link_requests() {
    let (tmp, spec) = stage("unsupported-3.1.yaml");
    let plan = ImportPlan::prepare(&spec).unwrap();
    let result = plan.write(&tmp.path().join("u")).unwrap();
    assert_eq!(result.report.len(), plan.generated.report.len());
    assert!(result.report.iter().any(|e| e.item.operation.is_some()));
    for e in &result.report {
        match &e.item.operation {
            Some(key) => {
                let op = plan
                    .generated
                    .operations
                    .iter()
                    .find(|o| &o.key == key)
                    .unwrap();
                let p: RelPath = e.request.clone().expect("linked");
                assert_eq!(p, op.path());
                assert!(p.to_path(&result.root).is_file());
            }
            None => assert_eq!(e.request, None),
        }
    }
}

#[test]
fn relative_source_cases() {
    let p = Path::new;
    assert_eq!(
        relative_source(p("/a/b/c"), p("/a/b/specs/a.yaml")),
        "../specs/a.yaml"
    );
    assert_eq!(
        relative_source(p("/a/b/c"), p("/a/b/c/spec.yaml")),
        "spec.yaml"
    );
    assert_eq!(
        relative_source(p("/a/b/c"), p("/a/b/c/d/spec.yaml")),
        "d/spec.yaml"
    );
    assert_eq!(
        relative_source(p("/a/b"), p("/x/y/spec.yaml")),
        "/x/y/spec.yaml"
    );
    assert_eq!(relative_source(p("/a/b"), p("/spec.yaml")), "/spec.yaml");
}

#[test]
fn title_without_letters_or_digits_names_folder_api() {
    let tmp = TempDir::new().unwrap();
    let spec = tmp.path().join("spec.yaml");
    for title in ["'日本語'", "'!!!'"] {
        fs::write(
            &spec,
            format!("openapi: 3.0.3\ninfo: {{title: {title}, version: '1'}}\npaths: {{}}\n"),
        )
        .unwrap();
        assert_eq!(
            ImportPlan::prepare(&spec).unwrap().folder_name(),
            "api",
            "{title}"
        );
    }
}
