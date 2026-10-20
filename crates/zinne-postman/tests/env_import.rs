//! Importing Postman environments and globals into an existing collection (R21).

use std::fs;
use std::path::{Path, PathBuf};

use pretty_assertions::assert_eq;
use tempfile::TempDir;
use zinne_core::collection::{Collection, changed_on_disk};
use zinne_core::format::meta::{parse_collection, parse_environment, parse_secrets};
use zinne_postman::{EnvImport, PostmanError};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/postman")
        .join(name)
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let dest = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &dest);
        } else {
            fs::copy(entry.path(), &dest).unwrap();
        }
    }
}

/// A copy of `zinne-core`'s `sample-api` fixture (envs `local` and `staging`),
/// plus a scratch directory for the Postman files to import.
fn sample() -> (TempDir, PathBuf, PathBuf) {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("sample-api");
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../zinne-core/tests/fixtures/sample-api"),
        &root,
    );
    let inputs = tmp.path().join("inputs");
    fs::create_dir_all(&inputs).unwrap();
    (tmp, root, inputs)
}

fn write_env(dir: &Path, name: &str, values: &[(&str, &str)]) -> PathBuf {
    let values: Vec<String> = values
        .iter()
        .map(|(k, v)| format!(r#"{{"key":"{k}","value":"{v}","enabled":true}}"#))
        .collect();
    let path = dir.join(format!("{name}.postman_environment.json"));
    fs::write(
        &path,
        format!(
            r#"{{"name":"{name}","values":[{}],"_postman_variable_scope":"environment"}}"#,
            values.join(",")
        ),
    )
    .unwrap();
    path
}

fn write_globals(dir: &Path, values: &[(&str, &str)]) -> PathBuf {
    let values: Vec<String> = values
        .iter()
        .map(|(k, v)| format!(r#"{{"key":"{k}","value":"{v}","enabled":true}}"#))
        .collect();
    let path = dir.join("workspace.postman_globals.json");
    fs::write(
        &path,
        format!(
            r#"{{"name":"Globals","values":[{}],"_postman_variable_scope":"globals"}}"#,
            values.join(",")
        ),
    )
    .unwrap();
    path
}

fn env_files(root: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(root.join("environments"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn kinds(summary: &zinne_postman::EnvImportSummary, kind: &str) -> Vec<String> {
    summary
        .report
        .iter()
        .filter(|e| e.kind == kind)
        .map(|e| e.message.clone())
        .collect()
}

#[test]
fn env_import_renames_and_never_overwrites() {
    let (_tmp, root, inputs) = sample();
    let before = fs::read(root.join("environments/local.toml")).unwrap();
    let path = write_env(&inputs, "local", &[("baseUrl", "http://imported")]);
    let import = EnvImport::prepare(&[path]).unwrap();
    let mut col = Collection::load(&root).unwrap();

    let summary = import.apply(&mut col).unwrap();

    assert_eq!(summary.environments, ["local-2"]);
    assert_eq!(
        fs::read(root.join("environments/local.toml")).unwrap(),
        before
    );
    let written = parse_environment(
        "local-2",
        &fs::read_to_string(root.join("environments/local-2.toml")).unwrap(),
    )
    .unwrap();
    assert_eq!(written.vars["baseUrl"], "http://imported");
    let renamed = kinds(&summary, "Renamed environment");
    assert_eq!(renamed.len(), 1);
    assert!(renamed[0].contains("local-2"), "{renamed:?}");
    // The collection in memory matches disk.
    assert!(col.environments.iter().any(|e| e.name == "local-2"));
    assert_eq!(
        Collection::load(&root).unwrap().environments.len(),
        col.environments.len()
    );
}

#[test]
fn orphan_secrets_file_skips_name() {
    let (_tmp, root, inputs) = sample();
    fs::write(root.join(".local/secrets/qa.toml"), "token = \"x\"\n").unwrap();
    let path = write_env(&inputs, "qa", &[("baseUrl", "http://qa")]);
    let import = EnvImport::prepare(&[path]).unwrap();
    let mut col = Collection::load(&root).unwrap();

    let summary = import.apply(&mut col).unwrap();

    assert_eq!(summary.environments, ["qa-2"]);
    assert!(!root.join("environments/qa.toml").exists());
    assert!(root.join("environments/qa-2.toml").exists());
    assert_eq!(
        fs::read_to_string(root.join(".local/secrets/qa.toml")).unwrap(),
        "token = \"x\"\n"
    );
}

#[test]
fn globals_add_only_new_vars() {
    let (_tmp, root, inputs) = sample();
    let path = write_globals(&inputs, &[("baseUrl", "x"), ("newVar", "1")]);
    let import = EnvImport::prepare(&[path]).unwrap();
    let mut col = Collection::load(&root).unwrap();

    let summary = import.apply(&mut col).unwrap();

    assert_eq!(summary.added_vars, ["newVar"]);
    assert!(summary.environments.is_empty());
    let meta =
        parse_collection(&fs::read_to_string(root.join("collection.toml")).unwrap()).unwrap();
    assert_eq!(meta.vars["baseUrl"], "https://api.example.com");
    assert_eq!(meta.vars["newVar"], "1");
    assert_eq!(col.meta.vars, meta.vars);
    let conflicts = kinds(&summary, "Variable conflict");
    assert_eq!(conflicts.len(), 1);
    assert!(conflicts[0].contains("baseUrl"), "{conflicts:?}");
    assert_eq!(env_files(&root), ["local.toml", "staging.toml"]);
}

#[test]
fn collection_toml_changed_writes_nothing() {
    let (_tmp, root, inputs) = sample();
    let env = write_env(&inputs, "qa", &[("baseUrl", "http://qa")]);
    let globals = write_globals(&inputs, &[("newVar", "1")]);
    let import = EnvImport::prepare(&[env, globals]).unwrap();
    let mut col = Collection::load(&root).unwrap();
    let edited = "version = 1\nname = \"Edited\"\n";
    fs::write(root.join("collection.toml"), edited).unwrap();

    let err = import.apply(&mut col).unwrap_err();

    assert_eq!(
        changed_on_disk(&err).map(|p| p.as_str().to_string()),
        Some("collection.toml".to_string())
    );
    assert_eq!(env_files(&root), ["local.toml", "staging.toml"]);
    assert!(!root.join(".local/secrets/qa.toml").exists());
    assert_eq!(
        fs::read_to_string(root.join("collection.toml")).unwrap(),
        edited
    );
}

#[test]
fn env_import_secrets() {
    let (_tmp, root, _inputs) = sample();
    let import = EnvImport::prepare(&[fixture("secrets.postman_environment.json")]).unwrap();
    let mut col = Collection::load(&root).unwrap();

    let summary = import.apply(&mut col).unwrap();

    assert_eq!(summary.environments, ["staging-2"]);
    let secrets =
        parse_secrets(&fs::read_to_string(root.join(".local/secrets/staging-2.toml")).unwrap())
            .unwrap();
    let pairs: Vec<(&str, &str)> = secrets
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    assert_eq!(
        pairs,
        [
            ("apiToken", "tok-123"),
            ("dbPassword", "hunter2"),
            ("clientSecret", "s3cr3t")
        ]
    );
    let env = parse_environment(
        "staging-2",
        &fs::read_to_string(root.join("environments/staging-2.toml")).unwrap(),
    )
    .unwrap();
    assert_eq!(env.secret_names, ["apiToken", "dbPassword", "clientSecret"]);
    assert!(!env.vars.contains_key("apiToken"));
    assert_eq!(env.vars["region"], "eu-west-1");
    assert_eq!(kinds(&summary, "Secret moved").len(), 3);
    assert_eq!(col.secrets["staging-2"], secrets);
}

#[test]
fn unticked_secret_stays_a_plain_var() {
    let (_tmp, root, _inputs) = sample();
    let mut import = EnvImport::prepare(&[fixture("secrets.postman_environment.json")]).unwrap();
    let ix = import
        .secrets
        .iter()
        .position(|c| c.name == "apiToken")
        .unwrap();
    import.set_secret(ix, false);
    let mut col = Collection::load(&root).unwrap();

    import.apply(&mut col).unwrap();

    let env = parse_environment(
        "staging-2",
        &fs::read_to_string(root.join("environments/staging-2.toml")).unwrap(),
    )
    .unwrap();
    assert_eq!(env.vars["apiToken"], "tok-123");
    assert_eq!(env.secret_names, ["dbPassword", "clientSecret"]);
}

#[test]
fn planned_names_match_apply() {
    let (_tmp, root, inputs) = sample();
    let a = write_env(&inputs, "local", &[("a", "1")]);
    let b = write_env(&inputs, "qa", &[("b", "2")]);
    fs::create_dir_all(inputs.join("again")).unwrap();
    let c = write_env(&inputs.join("again"), "local", &[("c", "3")]);
    let import = EnvImport::prepare(&[a, b, c]).unwrap();
    let mut col = Collection::load(&root).unwrap();

    let planned = import.planned_names(&col);
    let summary = import.apply(&mut col).unwrap();

    assert_eq!(planned, ["local-2", "qa", "local-3"]);
    assert_eq!(summary.environments, planned);
}

#[test]
fn global_secret_goes_to_existing_environments() {
    let (_tmp, root, inputs) = sample();
    // `local` already declares `password`: it keeps its own value (T12a).
    let path = write_globals(&inputs, &[("apiToken", "g-tok"), ("password", "g-pw")]);
    let import = EnvImport::prepare(&[path]).unwrap();
    let mut col = Collection::load(&root).unwrap();
    let local_secrets_before = fs::read_to_string(root.join(".local/secrets/local.toml")).unwrap();

    let summary = import.apply(&mut col).unwrap();

    assert_eq!(summary.added_vars, ["apiToken", "password"]);
    let meta =
        parse_collection(&fs::read_to_string(root.join("collection.toml")).unwrap()).unwrap();
    assert!(!meta.vars.contains_key("apiToken") && !meta.vars.contains_key("password"));
    let staging = parse_environment(
        "staging",
        &fs::read_to_string(root.join("environments/staging.toml")).unwrap(),
    )
    .unwrap();
    assert_eq!(staging.secret_names, ["apiToken", "password"]);
    let staging_secrets =
        parse_secrets(&fs::read_to_string(root.join(".local/secrets/staging.toml")).unwrap())
            .unwrap();
    assert_eq!(staging_secrets["apiToken"], "g-tok");
    assert_eq!(staging_secrets["password"], "g-pw");
    let local = parse_environment(
        "local",
        &fs::read_to_string(root.join("environments/local.toml")).unwrap(),
    )
    .unwrap();
    assert_eq!(local.secret_names, ["password", "apiToken"]);
    let local_secrets =
        parse_secrets(&fs::read_to_string(root.join(".local/secrets/local.toml")).unwrap())
            .unwrap();
    let before = parse_secrets(&local_secrets_before).unwrap();
    assert_eq!(local_secrets["password"], before["password"]);
    assert_eq!(local_secrets["apiToken"], "g-tok");
    let conflicts = kinds(&summary, "Variable conflict");
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    assert!(conflicts[0].contains("password") && !conflicts[0].contains("g-pw"));
    assert!(conflicts[0].contains("globals value"), "{conflicts:?}");
    assert_eq!(kinds(&summary, "Secret moved").len(), 3);
    assert_eq!(
        col.environments,
        Collection::load(&root).unwrap().environments
    );
}

#[test]
fn existing_env_changed_writes_nothing() {
    let (_tmp, root, inputs) = sample();
    let path = write_globals(&inputs, &[("apiToken", "g-tok"), ("newVar", "1")]);
    let import = EnvImport::prepare(&[path]).unwrap();
    let mut col = Collection::load(&root).unwrap();
    let edited = "[vars]\nbaseUrl = \"https://edited\"\n";
    fs::write(root.join("environments/staging.toml"), edited).unwrap();
    let local_before = fs::read(root.join("environments/local.toml")).unwrap();
    let toml_before = fs::read(root.join("collection.toml")).unwrap();

    let err = import.apply(&mut col).unwrap_err();

    assert_eq!(
        changed_on_disk(&err).map(|p| p.as_str().to_string()),
        Some("environments/staging.toml".to_string())
    );
    assert_eq!(
        fs::read(root.join("environments/local.toml")).unwrap(),
        local_before
    );
    assert_eq!(fs::read(root.join("collection.toml")).unwrap(), toml_before);
    assert!(!root.join(".local/secrets/staging.toml").exists());
}

#[test]
fn a_collection_is_not_an_environment() {
    let err = EnvImport::prepare(&[fixture("nested-entities.v2.1.json")]).unwrap_err();
    assert!(matches!(err, PostmanError::NotAnEnvironment(_)), "{err:?}");
}

#[test]
fn global_secret_without_environments_creates_default() {
    let (_tmp, root, inputs) = sample();
    fs::remove_dir_all(root.join("environments")).unwrap();
    let path = write_globals(&inputs, &[("apiToken", "g-tok")]);
    let import = EnvImport::prepare(&[path]).unwrap();
    let mut col = Collection::load(&root).unwrap();

    assert_eq!(import.planned_names(&col), ["default"]);
    let summary = import.apply(&mut col).unwrap();

    assert_eq!(summary.environments, ["default"]);
    assert_eq!(summary.added_vars, ["apiToken"]);
    let secrets =
        parse_secrets(&fs::read_to_string(root.join(".local/secrets/default.toml")).unwrap())
            .unwrap();
    assert_eq!(secrets["apiToken"], "g-tok");
    let meta =
        parse_collection(&fs::read_to_string(root.join("collection.toml")).unwrap()).unwrap();
    assert!(!meta.vars.contains_key("apiToken"));
}

#[test]
fn secrets_file_appearing_after_load_writes_nothing() {
    let (_tmp, root, inputs) = sample();
    let path = write_env(&inputs, "qa", &[("baseUrl", "http://qa")]);
    let import = EnvImport::prepare(&[path]).unwrap();
    let mut col = Collection::load(&root).unwrap();
    fs::write(root.join(".local/secrets/qa.toml"), "[vars]\nx = \"1\"\n").unwrap();

    // Names come from the loaded collection alone (no disk on the UI thread).
    assert_eq!(import.planned_names(&col), ["qa"]);
    let err = import.apply(&mut col).unwrap_err();

    assert_eq!(
        changed_on_disk(&err).map(|p| p.as_str().to_string()),
        Some(".local/secrets/qa.toml".to_string())
    );
    assert_eq!(env_files(&root), ["local.toml", "staging.toml"]);
    assert_eq!(
        fs::read_to_string(root.join(".local/secrets/qa.toml")).unwrap(),
        "[vars]\nx = \"1\"\n"
    );
}

#[test]
fn planned_names_answer_without_the_collection_on_disk() {
    let (_tmp, root, inputs) = sample();
    fs::write(root.join(".local/secrets/qa.toml"), "[vars]\nx = \"1\"\n").unwrap();
    let a = write_env(&inputs, "local", &[("a", "1")]);
    let b = write_env(&inputs, "qa", &[("b", "2")]);
    let import = EnvImport::prepare(&[a, b]).unwrap();
    let col = Collection::load(&root).unwrap();
    fs::remove_dir_all(&root).unwrap();

    assert_eq!(import.planned_names(&col), ["local-2", "qa-2"]);
}

#[test]
fn added_vars_omits_a_global_every_env_shadows() {
    let (_tmp, root, inputs) = sample();
    let env = write_env(&inputs, "qa", &[("apiToken", "env-tok")]);
    let globals = write_globals(&inputs, &[("apiToken", "g-tok"), ("newVar", "1")]);
    let import = EnvImport::prepare(&[env, globals]).unwrap();
    let mut col = Collection::load(&root).unwrap();

    let summary = import.apply(&mut col).unwrap();

    assert_eq!(summary.added_vars, ["newVar"]);
    let conflicts = kinds(&summary, "Variable conflict");
    assert!(
        conflicts
            .iter()
            .all(|c| !c.contains("collection value") && !c.contains("collection's value")),
        "{conflicts:?}"
    );
    assert!(
        conflicts
            .iter()
            .any(|c| c.contains("globals value was dropped")),
        "{conflicts:?}"
    );
}

#[test]
fn existing_secrets_file_with_a_problem_is_refused() {
    let (_tmp, root, inputs) = sample();
    let bad = "vars = \"oops\"\n";
    fs::write(root.join(".local/secrets/staging.toml"), bad).unwrap();
    let path = write_globals(&inputs, &[("apiToken", "g-tok"), ("newVar", "1")]);
    let import = EnvImport::prepare(&[path]).unwrap();
    let mut col = Collection::load(&root).unwrap();
    let local_before = fs::read(root.join("environments/local.toml")).unwrap();
    let toml_before = fs::read(root.join("collection.toml")).unwrap();

    let err = import.apply(&mut col).unwrap_err();

    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData, "{err}");
    assert_eq!(
        fs::read_to_string(root.join(".local/secrets/staging.toml")).unwrap(),
        bad
    );
    assert_eq!(
        fs::read(root.join("environments/local.toml")).unwrap(),
        local_before
    );
    assert_eq!(fs::read(root.join("collection.toml")).unwrap(), toml_before);
}

/// Ruling T13a: a new environment's secrets are written before the
/// environment, so a failed write never leaves it declaring lost secrets.
#[cfg(unix)]
#[test]
fn new_env_secrets_are_written_before_the_env() {
    use std::os::unix::fs::PermissionsExt;
    let (_tmp, root, _inputs) = sample();
    let import = EnvImport::prepare(&[fixture("secrets.postman_environment.json")]).unwrap();
    let mut col = Collection::load(&root).unwrap();
    let envs = root.join("environments");
    fs::set_permissions(&envs, fs::Permissions::from_mode(0o555)).unwrap();

    let result = import.apply(&mut col);
    fs::set_permissions(&envs, fs::Permissions::from_mode(0o755)).unwrap();

    assert!(result.is_err());
    assert!(!root.join("environments/staging-2.toml").exists());
    assert!(root.join(".local/secrets/staging-2.toml").exists());
}
