use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use pretty_assertions::assert_eq;
use zinne_postman::{
    PmEnvironment, ReportKind, SecretCandidate, SecretReason, SecretScope, looks_secret,
    map_environment, map_globals, read_file, secret_candidates,
};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/postman")
        .join(name)
}

fn env_of(name: &str) -> (PmEnvironment, Vec<zinne_postman::ReportItem>) {
    map_environment(&read_file(&fixture(name)).unwrap())
}

fn pairs(vars: &IndexMap<String, String>) -> Vec<(&str, &str)> {
    vars.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect()
}

fn count(report: &[zinne_postman::ReportItem], kind: ReportKind) -> usize {
    report.iter().filter(|r| r.kind == kind).count()
}

#[test]
fn disabled_and_duplicates() {
    let (env, report) = env_of("disabled-and-duplicates.postman_environment.json");
    assert_eq!(pairs(&env.vars), [("oneDisabled", "1"), ("duplicate", "2")]);
    assert_eq!(count(&report, ReportKind::DisabledVariable), 2);
    assert_eq!(count(&report, ReportKind::DuplicateVariable), 1);
    let messages: String = report.iter().map(|r| r.message.clone()).collect();
    assert!(messages.contains("justDisabled") && messages.contains("oneDisabled"));
}

#[test]
fn old_style_environment() {
    let (env, report) = env_of("globals-env-data-files.postman_environment.json");
    assert_eq!(env.name, "testEnv");
    assert_eq!(env.file_name, "testenv");
    let names: Vec<&str> = env.vars.keys().map(String::as_str).collect();
    assert_eq!(names, ["hKey", "hburl", "tempKey", "url", "env", "data"]);
    assert!(report.is_empty(), "{report:?}");
}

#[test]
fn globals_array() {
    let (vars, _) =
        map_globals(&read_file(&fixture("globals-env-data-files.postman_globals.json")).unwrap());
    assert_eq!(vars.len(), 7);
    assert_eq!(vars["Global Foo"], "Global Bar");
}

#[test]
fn utf16_environment() {
    let (env, _) = env_of("utf16-le-encoding-in-env.postman_environment.json");
    assert_eq!(env.name, "Localhost REST API - QA_master_localhost");
    assert_eq!(env.vars.len(), 4);
    assert!(
        env.vars.values().any(|v| v.starts_with("<root xmlns:xsi=")),
        "{:?}",
        env.vars
    );
}

#[test]
fn name_falls_back_to_file_stem() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("My Env.postman_environment.json");
    std::fs::write(&path, r#"{"values":[{"key":"a","value":1}]}"#).unwrap();
    let (env, _) = map_environment(&read_file(&path).unwrap());
    assert_eq!(env.name, "My Env");
    assert_eq!(env.file_name, "my-env");
    assert_eq!(pairs(&env.vars), [("a", "1")]);
}

#[test]
fn secret_candidates_table() {
    let (env, _) = env_of("secrets.postman_environment.json");
    assert_eq!(env.name, "Staging");
    assert_eq!(env.marked_secret, ["dbPassword"]);
    assert!(!env.vars.contains_key("oldKey"));
    let collection: IndexMap<String, String> = [("apiKey", "k"), ("page", "1")]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let got = secret_candidates(&[env], &collection, &IndexMap::new());
    let c = |scope: SecretScope, name: &str, reason| SecretCandidate {
        scope,
        name: name.to_string(),
        reason,
        secret: true,
    };
    let staging = || SecretScope::Environment("Staging".to_string());
    assert_eq!(
        got,
        [
            c(staging(), "apiToken", SecretReason::LooksSecret),
            c(staging(), "dbPassword", SecretReason::MarkedSecret),
            c(staging(), "clientSecret", SecretReason::LooksSecret),
            c(SecretScope::Collection, "apiKey", SecretReason::LooksSecret),
        ]
    );
}

#[test]
fn globals_are_candidates_after_collection_vars() {
    let globals: IndexMap<String, String> = [("authToken".to_string(), "t".to_string())]
        .into_iter()
        .collect();
    let got = secret_candidates(&[], &IndexMap::new(), &globals);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].name, "authToken");
    assert_eq!(got[0].scope, SecretScope::Collection);
}

#[test]
fn looks_secret_table() {
    for yes in [
        "csrfToken",
        "X-Api-Key",
        "client_secret",
        "password",
        "DB_PASSWD",
        "accessKey",
        "private-key",
        "credentials",
        "apiKey",
    ] {
        assert!(looks_secret(yes), "{yes}");
    }
    for no in ["hKey", "tempKey", "region", "baseUrl", "monkey", ""] {
        assert!(!looks_secret(no), "{no}");
    }
}
