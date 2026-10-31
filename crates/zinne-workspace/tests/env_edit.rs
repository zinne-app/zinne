mod common;

use std::fs;
use std::path::Path;

use tempfile::TempDir;
use zinne_core::collection::RelPath;
use zinne_core::vars::VarSource;
use zinne_workspace::env_edit::{EnvEdit, EnvNameError, VarScope, duplicate_name};
use zinne_workspace::settings::Settings;
use zinne_workspace::workspace::{CollectionId, TabId, Workspace, WorkspaceError};

const STATE: &str = r#"[runtime.collection]
baseUrl = "rt"
c = "3"

[runtime.env.local]
email = "runtime@x"
a = "1"
b = "2"
"#;

fn setup() -> (TempDir, Workspace, CollectionId) {
    let dir = TempDir::new().unwrap();
    common::copy_fixture(dir.path());
    fs::write(dir.path().join(".local/state.toml"), STATE).unwrap();
    let mut ws = Workspace::new(Settings::default());
    let c = ws.open_collection(dir.path()).unwrap();
    ws.set_active_env(c, Some("local".to_string()));
    (dir, ws, c)
}

/// `setup` with a runtime table for `qa`, an environment with no files.
fn setup_with_qa_runtime() -> (TempDir, Workspace, CollectionId) {
    let dir = TempDir::new().unwrap();
    common::copy_fixture(dir.path());
    let state = format!("{STATE}\n[runtime.env.qa]\nx = \"1\"\n");
    fs::write(dir.path().join(".local/state.toml"), state).unwrap();
    let mut ws = Workspace::new(Settings::default());
    let c = ws.open_collection(dir.path()).unwrap();
    ws.set_active_env(c, Some("local".to_string()));
    (dir, ws, c)
}

fn read(root: &Path, rel: &str) -> String {
    fs::read_to_string(RelPath::from(rel).to_path(root)).unwrap()
}

fn local() -> VarScope {
    VarScope::Environment("local".to_string())
}

fn tab(ws: &mut Workspace, c: CollectionId) -> TabId {
    ws.new_draft(c)
}

#[test]
fn editing_var_clears_runtime_override() {
    let (dir, mut ws, c) = setup();
    let rows = ws.env_rows(c, &local());
    let email = rows.iter().find(|r| r.name == "email").unwrap();
    assert_eq!(email.runtime_override.as_deref(), Some("runtime@x"));

    let before = ws.write_generation(c);
    ws.set_var(c, &local(), "email", "new@x".to_string())
        .unwrap();
    assert!(ws.write_generation(c) > before);

    let rows = ws.env_rows(c, &local());
    let email = rows.iter().find(|r| r.name == "email").unwrap();
    assert_eq!(email.value, "new@x");
    assert_eq!(email.runtime_override, None);
    assert!(read(dir.path(), "environments/local.toml").contains("new@x"));
    assert!(
        ws.collection(c)
            .unwrap()
            .runtime
            .env_vars("local")
            .unwrap()
            .get("email")
            .is_none()
    );
}

#[test]
fn set_secret_moves_value_out_of_env_file() {
    let (dir, mut ws, c) = setup();
    ws.set_secret(c, "local", "email", true).unwrap();
    let envs = read(dir.path(), "environments/local.toml");
    assert!(!envs.contains("dev@example.com"), "{envs}");
    assert!(envs.contains("\"email\""), "{envs}");
    assert!(read(dir.path(), ".local/secrets/local.toml").contains("dev@example.com"));
    let rows = ws.env_rows(c, &local());
    let email = rows.iter().find(|r| r.name == "email").unwrap();
    assert!(email.secret);
    assert_eq!(email.value, "dev@example.com");

    // Editing a secret writes the secrets file only.
    ws.set_var(c, &local(), "email", "other@x".to_string())
        .unwrap();
    assert!(!read(dir.path(), "environments/local.toml").contains("other@x"));
    assert!(read(dir.path(), ".local/secrets/local.toml").contains("other@x"));

    ws.set_secret(c, "local", "email", false).unwrap();
    assert!(read(dir.path(), "environments/local.toml").contains("other@x"));
    assert!(!read(dir.path(), ".local/secrets/local.toml").contains("other@x"));
}

#[test]
fn remove_var_and_missing_env() {
    let (dir, mut ws, c) = setup();
    ws.remove_var(c, &local(), "email").unwrap();
    assert!(!read(dir.path(), "environments/local.toml").contains("email"));
    ws.remove_var(c, &local(), "password").unwrap();
    assert!(!read(dir.path(), "environments/local.toml").contains("password"));
    assert!(!read(dir.path(), ".local/secrets/local.toml").contains("hunter2"));
    assert!(
        ws.set_var(c, &VarScope::Environment("nope".into()), "a", "b".into())
            .is_err()
    );
}

#[test]
fn collection_scope_edit_writes_collection_toml() {
    let (dir, mut ws, c) = setup();
    ws.set_var(c, &VarScope::Collection, "baseUrl", "https://new".into())
        .unwrap();
    assert!(read(dir.path(), "collection.toml").contains("https://new"));
    let rows = ws.env_rows(c, &VarScope::Collection);
    assert_eq!(rows[0].value, "https://new");
    assert_eq!(rows[0].runtime_override, None);
}

#[test]
fn clear_runtime_helpers() {
    let (dir, mut ws, c) = setup();
    ws.clear_runtime_var(c, Some("local"), "a").unwrap();
    ws.clear_runtime_var(c, None, "c").unwrap();
    let rt = &ws.collection(c).unwrap().runtime;
    assert!(!rt.collection.contains_key("c"));
    assert!(rt.env_vars("local").unwrap().get("a").is_none());
    assert!(rt.env_vars("local").unwrap().contains_key("b"));
    ws.clear_runtime_env(c, "local").unwrap();
    assert!(
        ws.collection(c)
            .unwrap()
            .runtime
            .env_vars("local")
            .is_none()
    );
    assert!(!read(dir.path(), ".local/state.toml").contains("runtime.env.local"));
}

#[test]
fn secret_chip_flagged() {
    let (_dir, mut ws, c) = setup();
    let t = tab(&mut ws, c);
    let text = "a {{password}} b {{email}}";
    let chips = ws.var_chips(t, text);
    assert_eq!(chips.len(), 2);
    assert_eq!(chips[0].name, "password");
    assert_eq!(&text[chips[0].range.clone()], "{{password}}");
    assert_eq!(chips[0].value.as_deref(), Some("hunter2"));
    assert_eq!(chips[0].source, Some(VarSource::Secret));
    assert!(chips[0].secret);
    assert!(!chips[1].secret);
    assert_eq!(chips[1].source, Some(VarSource::RuntimeEnv)); // overridden by STATE
}

#[test]
fn runtime_value_of_a_secret_name_chip_is_secret() {
    let (dir, mut ws, c) = setup();
    // `password` is declared secret; a run captured a value for it.
    let state = format!("{STATE}password = \"captured\"\n");
    fs::write(dir.path().join(".local/state.toml"), state).unwrap();
    ws.force_close_collection(c);
    let c = ws.open_collection(dir.path()).unwrap();
    ws.set_active_env(c, Some("local".to_string()));
    let t = tab(&mut ws, c);
    let chips = ws.var_chips(t, "{{password}} {{email}}");
    assert_eq!(chips[0].source, Some(VarSource::RuntimeEnv));
    assert_eq!(chips[0].value.as_deref(), Some("captured"));
    assert!(chips[0].secret);
    assert!(!chips[1].secret);
}

#[test]
fn unresolved_chip_has_no_value() {
    let (_dir, mut ws, c) = setup();
    let t = tab(&mut ws, c);
    let chips = ws.var_chips(t, "{{ nope }}");
    assert_eq!(chips.len(), 1);
    assert_eq!(chips[0].name, "nope");
    assert_eq!(chips[0].value, None);
    assert_eq!(chips[0].source, None);
    assert!(!chips[0].secret);
}

fn email_override(ws: &Workspace, c: CollectionId) -> Option<String> {
    ws.env_rows(c, &local())
        .into_iter()
        .find(|r| r.name == "email")
        .and_then(|r| r.runtime_override)
}

#[test]
fn env_edit_split_writes_off_thread_then_applies() {
    let (dir, mut ws, c) = setup();
    let before = ws.write_generation(c);
    let job = ws
        .begin_env_edit(
            c,
            EnvEdit::SetVar {
                scope: local(),
                name: "email".into(),
                value: "new@x".into(),
            },
        )
        .unwrap();
    assert!(ws.write_generation(c) > before);
    let done = std::thread::spawn(move || job.run()).join().unwrap();
    // The disk changed, the workspace not yet.
    assert!(read(dir.path(), "environments/local.toml").contains("new@x"));
    assert_eq!(email_override(&ws, c).as_deref(), Some("runtime@x"));

    let (result, save) = ws.finish_env_edit(done);
    result.unwrap();
    let rows = ws.env_rows(c, &local());
    let email = rows.iter().find(|r| r.name == "email").unwrap();
    assert_eq!(
        (email.value.as_str(), email.runtime_override.clone()),
        ("new@x", None)
    );
    // The state file is written by the caller, from the returned snapshot.
    assert!(read(dir.path(), ".local/state.toml").contains("runtime@x"));
    let save = save.expect("the override was dropped");
    assert_eq!(save.runtime, ws.collection(c).unwrap().runtime);
    save.run().unwrap();
    assert!(!read(dir.path(), ".local/state.toml").contains("runtime@x"));
}

#[test]
fn begin_env_edit_validates_before_touching_anything() {
    let (_dir, mut ws, c) = setup();
    let before = ws.write_generation(c);
    let edit = EnvEdit::SetVar {
        scope: VarScope::Environment("nope".into()),
        name: "a".into(),
        value: "b".into(),
    };
    assert!(ws.begin_env_edit(c, edit.clone()).is_err());
    assert_eq!(ws.write_generation(c), before);
    assert!(ws.begin_env_edit(CollectionId(99), edit).is_err());
}

#[test]
fn runtime_only_edit_writes_no_collection_file() {
    let (dir, mut ws, c) = setup();
    let before = ws.write_generation(c);
    let job = ws
        .begin_env_edit(
            c,
            EnvEdit::ClearRuntime {
                env: Some("local".into()),
            },
        )
        .unwrap();
    assert_eq!(ws.write_generation(c), before);
    let done = job.run();
    assert!(
        ws.collection(c)
            .unwrap()
            .runtime
            .env_vars("local")
            .is_some()
    );
    let (result, save) = ws.finish_env_edit(done);
    result.unwrap();
    assert!(
        ws.collection(c)
            .unwrap()
            .runtime
            .env_vars("local")
            .is_none()
    );
    save.unwrap().run().unwrap();
    assert!(!read(dir.path(), ".local/state.toml").contains("runtime.env.local"));

    // Nothing left to clear: nothing to save.
    let job = ws
        .begin_env_edit(
            c,
            EnvEdit::ClearRuntime {
                env: Some("local".into()),
            },
        )
        .unwrap();
    let (result, save) = ws.finish_env_edit(job.run());
    result.unwrap();
    assert!(save.is_none());

    // `None` clears the collection-wide values.
    let job = ws
        .begin_env_edit(c, EnvEdit::ClearRuntime { env: None })
        .unwrap();
    let (result, save) = ws.finish_env_edit(job.run());
    result.unwrap();
    assert!(save.is_some());
    assert!(ws.collection(c).unwrap().runtime.collection.is_empty());
}

#[test]
fn stale_env_edit_is_refused_but_the_runtime_follows_the_disk() {
    let (dir, mut ws, c) = setup();
    let job = ws
        .begin_env_edit(
            c,
            EnvEdit::SetVar {
                scope: local(),
                name: "email".into(),
                value: "new@x".into(),
            },
        )
        .unwrap();
    // Another write lands first.
    ws.set_var(c, &VarScope::Collection, "other", "1".into())
        .unwrap();
    let generation = ws.write_generation(c);
    let done = std::thread::spawn(move || job.run()).join().unwrap();
    let (result, save) = ws.finish_env_edit(done);
    assert!(
        matches!(result, Err(WorkspaceError::StaleEnvEdit)),
        "{result:?}"
    );
    assert!(ws.write_generation(c) > generation);
    // The job's collection predates the other write, so it is not installed…
    let rows = ws.env_rows(c, &local());
    assert_eq!(
        rows.iter().find(|r| r.name == "email").unwrap().value,
        "dev@example.com"
    );
    assert!(read(dir.path(), "collection.toml").contains("other"));
    // …but the write landed, so its override is dropped.
    assert_eq!(email_override(&ws, c), None);
    assert!(save.is_some());
}

#[test]
fn failed_env_edit_keeps_the_override() {
    let (dir, mut ws, c) = setup();
    fs::write(dir.path().join("environments/local.toml"), "not = [toml").unwrap();
    let job = ws
        .begin_env_edit(
            c,
            EnvEdit::SetVar {
                scope: local(),
                name: "email".into(),
                value: "new@x".into(),
            },
        )
        .unwrap();
    let (result, save) = ws.finish_env_edit(job.run());
    assert!(result.is_err());
    assert!(save.is_none());
    assert_eq!(email_override(&ws, c).as_deref(), Some("runtime@x"));
}

#[test]
fn set_secret_split_moves_the_value() {
    let (dir, mut ws, c) = setup();
    let job = ws
        .begin_env_edit(
            c,
            EnvEdit::SetSecret {
                env: "local".into(),
                name: "email".into(),
                secret: true,
            },
        )
        .unwrap();
    let (result, save) = ws.finish_env_edit(job.run());
    result.unwrap();
    assert!(save.is_none());
    assert!(!read(dir.path(), "environments/local.toml").contains("dev@example.com"));
    assert!(read(dir.path(), ".local/secrets/local.toml").contains("dev@example.com"));
    let rows = ws.env_rows(c, &local());
    assert!(rows.iter().find(|r| r.name == "email").unwrap().secret);
}

#[test]
fn env_edit_refused_after_external_edit_writes_nothing() {
    let (dir, mut ws, c) = setup();
    let env = dir.path().join("environments/local.toml");
    let external = fs::read_to_string(&env)
        .unwrap()
        .replace("[vars]\n", "[vars]\nadded = \"elsewhere\"\n");
    fs::write(&env, &external).unwrap();
    let secrets_before = read(dir.path(), ".local/secrets/local.toml");

    // Making `email` secret writes the secrets file first: neither is written.
    let err = ws.set_secret(c, "local", "email", true).unwrap_err();
    assert!(
        matches!(&err, WorkspaceError::ChangedOnDisk(p) if p.as_str() == "environments/local.toml"),
        "{err:?}"
    );
    assert_eq!(
        err.to_string(),
        "environments/local.toml changed on disk; reloaded — please redo the edit"
    );
    assert_eq!(fs::read_to_string(&env).unwrap(), external);
    assert_eq!(
        read(dir.path(), ".local/secrets/local.toml"),
        secrets_before
    );
    // The override stays: nothing changed.
    assert_eq!(email_override(&ws, c).as_deref(), Some("runtime@x"));

    // After a reload the edit goes through, keeping the external change.
    ws.reload_collection(c).unwrap();
    ws.set_var(c, &local(), "email", "new@x".into()).unwrap();
    let text = fs::read_to_string(&env).unwrap();
    assert!(
        text.contains("added = \"elsewhere\"") && text.contains("new@x"),
        "{text}"
    );
}

#[test]
fn file_op_refused_after_external_order_edit() {
    let (dir, mut ws, c) = setup();
    let file = dir.path().join("auth/_folder.toml");
    let external = fs::read_to_string(&file).unwrap() + "# edited elsewhere\n";
    fs::write(&file, &external).unwrap();
    let err = ws
        .file_op(
            c,
            zinne_workspace::workspace::FileOp::Reorder {
                folder: RelPath::from("auth"),
                order: vec!["refresh".into(), "login".into()],
            },
        )
        .unwrap_err();
    assert!(matches!(err, WorkspaceError::ChangedOnDisk(_)), "{err:?}");
    assert_eq!(fs::read_to_string(&file).unwrap(), external);
}

#[test]
fn add_secret_never_writes_the_value_to_the_env_file() {
    let (dir, mut ws, c) = setup();
    ws.add_secret(c, "local", "apiKey", "s3cr3t-value".into())
        .unwrap();
    let env = read(dir.path(), "environments/local.toml");
    assert!(!env.contains("s3cr3t-value"), "{env}");
    assert!(env.contains(r#""apiKey""#), "{env}");
    assert!(read(dir.path(), ".local/secrets/local.toml").contains("s3cr3t-value"));
    let rows = ws.env_rows(c, &local());
    let key = rows.iter().find(|r| r.name == "apiKey").unwrap();
    assert!(key.secret);
    assert_eq!(key.value, "s3cr3t-value");
}

fn add(name: &str) -> EnvEdit {
    EnvEdit::AddEnvironment { name: name.into() }
}

fn order(ws: &Workspace, c: CollectionId) -> Vec<String> {
    ws.collection(c).unwrap().collection.environment_order()
}

fn name_err(r: Result<(), WorkspaceError>) -> EnvNameError {
    match r {
        Err(WorkspaceError::EnvName(e)) => e,
        other => panic!("expected an EnvName error, got {other:?}"),
    }
}

fn fingerprint(
    ws: &Workspace,
    c: CollectionId,
    rel: &str,
) -> Option<zinne_core::collection::Fingerprint> {
    ws.collection(c)
        .unwrap()
        .collection
        .fingerprint(&RelPath::from(rel))
}

#[test]
fn add_environment_writes_empty_file_and_order() {
    let (dir, mut ws, c) = setup();
    ws.apply_env_edit(c, add("qa")).unwrap();
    assert!(dir.path().join("environments/qa.toml").is_file());
    assert!(
        read(dir.path(), "collection.toml")
            .contains(r#"environments = ["local", "staging", "qa"]"#)
    );
    assert_eq!(order(&ws, c), ["local", "staging", "qa"]);
    assert_eq!(
        ws.collection(c).unwrap().active_env.as_deref(),
        Some("local")
    );
}

#[test]
fn add_environment_trims_and_validates() {
    let (dir, mut ws, c) = setup();
    assert_eq!(
        name_err(ws.apply_env_edit(c, add("  "))),
        EnvNameError::Empty
    );
    assert_eq!(
        name_err(ws.apply_env_edit(c, add(".x"))),
        EnvNameError::Invalid
    );
    assert_eq!(
        name_err(ws.apply_env_edit(c, add("a/b"))),
        EnvNameError::Invalid
    );
    let taken = name_err(ws.apply_env_edit(c, add(" Local ")));
    assert_eq!(taken, EnvNameError::Taken("Local".into()));
    assert_eq!(
        taken.to_string(),
        "An environment named “Local” already exists."
    );
    assert_eq!(EnvNameError::Empty.to_string(), "Enter a name.");
    assert_eq!(
        EnvNameError::Invalid.to_string(),
        "Names can't contain / or \\ or start with a dot."
    );
    assert!(!read(dir.path(), "collection.toml").contains("environments"));
}

#[test]
fn add_over_orphan_secrets_is_leftovers_then_remove_clears_them() {
    let (dir, mut ws, c) = setup_with_qa_runtime();
    fs::write(dir.path().join(".local/secrets/qa.toml"), "k = \"v\"\n").unwrap();
    ws.reload_collection(c).unwrap();
    assert!(ws.collection(c).unwrap().runtime.env_vars("qa").is_some());

    let err = name_err(ws.apply_env_edit(c, add("qa")));
    assert_eq!(err, EnvNameError::Leftovers("qa".into()));
    assert_eq!(
        err.to_string(),
        "Leftover files for “qa” exist from an earlier environment."
    );

    ws.apply_env_edit(c, EnvEdit::RemoveLeftovers { name: "qa".into() })
        .unwrap();
    assert!(!dir.path().join(".local/secrets/qa.toml").exists());
    assert!(ws.collection(c).unwrap().runtime.env_vars("qa").is_none());
    ws.apply_env_edit(c, add("qa")).unwrap();
    assert!(dir.path().join("environments/qa.toml").is_file());
}

#[test]
fn remove_leftovers_never_deletes_env_file() {
    let (dir, mut ws, c) = setup();
    let before = read(dir.path(), "environments/local.toml");
    let err = name_err(ws.apply_env_edit(
        c,
        EnvEdit::RemoveLeftovers {
            name: "local".into(),
        },
    ));
    assert!(matches!(err, EnvNameError::Taken(_)));
    assert_eq!(read(dir.path(), "environments/local.toml"), before);
    assert!(dir.path().join(".local/secrets/local.toml").is_file());
}

#[test]
fn add_over_broken_env_file_is_taken() {
    let dir = TempDir::new().unwrap();
    common::copy_fixture(dir.path());
    fs::write(dir.path().join("environments/qa.toml"), "not = [toml").unwrap();
    let mut ws = Workspace::new(Settings::default());
    let c = ws.open_collection(dir.path()).unwrap();
    assert!(matches!(
        name_err(ws.apply_env_edit(c, add("QA"))),
        EnvNameError::Taken(_)
    ));
    assert_eq!(read(dir.path(), "environments/qa.toml"), "not = [toml");
}

#[test]
fn add_clears_stale_runtime_table() {
    let (dir, mut ws, c) = setup_with_qa_runtime();
    assert!(ws.collection(c).unwrap().runtime.env_vars("qa").is_some());
    ws.apply_env_edit(c, add("qa")).unwrap();
    assert!(ws.collection(c).unwrap().runtime.env_vars("qa").is_none());
    assert!(!read(dir.path(), ".local/state.toml").contains("runtime.env.qa"));
}

#[test]
fn duplicate_copies_vars_and_secrets_not_runtime() {
    let (dir, mut ws, c) = setup();
    let secrets = read(dir.path(), ".local/secrets/local.toml");
    ws.apply_env_edit(
        c,
        EnvEdit::DuplicateEnvironment {
            from: "local".into(),
            to: "local copy".into(),
        },
    )
    .unwrap();
    let scope = VarScope::Environment("local copy".into());
    let rows = |s: &VarScope| {
        ws.env_rows(c, s)
            .into_iter()
            .map(|r| (r.name, r.value, r.secret))
            .collect::<Vec<_>>()
    };
    assert_eq!(rows(&scope), rows(&local()));
    assert_eq!(read(dir.path(), ".local/secrets/local copy.toml"), secrets);
    assert!(
        ws.collection(c)
            .unwrap()
            .runtime
            .env_vars("local copy")
            .is_none()
    );
    assert!(
        ws.collection(c)
            .unwrap()
            .runtime
            .env_vars("local")
            .is_some()
    );
    assert_eq!(order(&ws, c), ["local", "local copy", "staging"]);
    assert_eq!(
        ws.collection(c).unwrap().active_env.as_deref(),
        Some("local")
    );
}

#[test]
fn duplicate_name_skips_taken() {
    let (_dir, mut ws, c) = setup();
    let name = |ws: &Workspace| duplicate_name(&ws.collection(c).unwrap().collection, "local");
    assert_eq!(name(&ws), "local copy");
    ws.apply_env_edit(c, add("local copy")).unwrap();
    assert_eq!(name(&ws), "local copy 2");
    ws.apply_env_edit(c, add("Local Copy 2")).unwrap();
    assert_eq!(name(&ws), "local copy 3");
}

#[test]
fn move_environment_rewrites_order_only() {
    let (dir, mut ws, c) = setup();
    let local_fp = fingerprint(&ws, c, "environments/local.toml");
    let staging_fp = fingerprint(&ws, c, "environments/staging.toml");
    ws.apply_env_edit(
        c,
        EnvEdit::MoveEnvironment {
            name: "staging".into(),
            to_index: 0,
        },
    )
    .unwrap();
    assert_eq!(order(&ws, c), ["staging", "local"]);
    assert!(read(dir.path(), "collection.toml").contains(r#"environments = ["staging", "local"]"#));
    assert_eq!(fingerprint(&ws, c, "environments/local.toml"), local_fp);
    assert_eq!(fingerprint(&ws, c, "environments/staging.toml"), staging_fp);
    assert_eq!(
        ws.collection(c).unwrap().active_env.as_deref(),
        Some("local")
    );
}

#[test]
fn order_write_keeps_broken_env_in_place() {
    let dir = TempDir::new().unwrap();
    common::copy_fixture(dir.path());
    fs::write(dir.path().join("environments/qa.toml"), "not = [toml").unwrap();
    let meta = read(dir.path(), "collection.toml");
    let meta = format!("environments = [\"local\", \"qa\", \"staging\"]\n{meta}");
    fs::write(dir.path().join("collection.toml"), meta).unwrap();
    let mut ws = Workspace::new(Settings::default());
    let c = ws.open_collection(dir.path()).unwrap();
    assert_eq!(order(&ws, c), ["local", "qa", "staging"]);
    ws.apply_env_edit(
        c,
        EnvEdit::MoveEnvironment {
            name: "staging".into(),
            to_index: 0,
        },
    )
    .unwrap();
    assert!(
        read(dir.path(), "collection.toml")
            .contains(r#"environments = ["staging", "local", "qa"]"#)
    );
    assert_eq!(read(dir.path(), "environments/qa.toml"), "not = [toml");
}

#[test]
fn add_over_external_change_is_refused() {
    let (dir, mut ws, c) = setup();
    let file = dir.path().join("collection.toml");
    fs::write(
        &file,
        read(dir.path(), "collection.toml") + "# edited elsewhere\n",
    )
    .unwrap();
    let err = ws.apply_env_edit(c, add("qa")).unwrap_err();
    assert!(
        matches!(&err, WorkspaceError::ChangedOnDisk(p) if p.as_str() == "collection.toml"),
        "{err:?}"
    );
    assert!(!dir.path().join("environments/qa.toml").exists());
}

fn rename(from: &str, to: &str) -> EnvEdit {
    EnvEdit::RenameEnvironment {
        from: from.into(),
        to: to.into(),
    }
}

fn delete(name: &str) -> EnvEdit {
    EnvEdit::DeleteEnvironment { name: name.into() }
}

fn active(ws: &Workspace, c: CollectionId) -> Option<String> {
    ws.collection(c).unwrap().active_env.clone()
}

fn listing(root: &Path, dir: &str) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(root.join(dir))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn secret_value(ws: &Workspace, c: CollectionId, env: &str, name: &str) -> Option<String> {
    ws.env_rows(c, &VarScope::Environment(env.into()))
        .into_iter()
        .find(|r| r.name == name && r.secret)
        .map(|r| r.value)
}

#[test]
fn rename_moves_files_secrets_runtime_and_active() {
    let (dir, mut ws, c) = setup();
    let env = read(dir.path(), "environments/local.toml");
    let secrets = read(dir.path(), ".local/secrets/local.toml");
    let runtime = ws
        .collection(c)
        .unwrap()
        .runtime
        .env_vars("local")
        .cloned()
        .unwrap();

    ws.apply_env_edit(c, rename("local", "dev")).unwrap();

    assert!(!dir.path().join("environments/local.toml").exists());
    assert!(!dir.path().join(".local/secrets/local.toml").exists());
    assert_eq!(read(dir.path(), "environments/dev.toml"), env);
    assert_eq!(read(dir.path(), ".local/secrets/dev.toml"), secrets);
    let open = ws.collection(c).unwrap();
    assert_eq!(open.runtime.env_vars("dev"), Some(&runtime));
    assert!(open.runtime.env_vars("local").is_none());
    assert_eq!(active(&ws, c).as_deref(), Some("dev"));
    assert_eq!(order(&ws, c), ["dev", "staging"]);
    assert!(read(dir.path(), "collection.toml").contains(r#"environments = ["dev", "staging"]"#));
    let state = read(dir.path(), ".local/state.toml");
    assert!(state.contains(r#"active_env = "dev""#), "{state}");
    assert!(state.contains("[runtime.env.dev]"), "{state}");
    assert!(!state.contains("[runtime.env.local]"), "{state}");
}

#[test]
fn rename_inactive_keeps_active() {
    let (dir, mut ws, c) = setup();
    ws.apply_env_edit(c, rename("staging", "prod")).unwrap();
    assert!(!dir.path().join("environments/staging.toml").exists());
    assert!(dir.path().join("environments/prod.toml").is_file());
    assert!(!dir.path().join(".local/secrets/prod.toml").exists());
    assert_eq!(active(&ws, c).as_deref(), Some("local"));
    assert_eq!(order(&ws, c), ["local", "prod"]);
}

#[test]
fn rename_to_same_name_writes_nothing() {
    let (dir, mut ws, c) = setup();
    let fp = fingerprint(&ws, c, "collection.toml");
    ws.apply_env_edit(c, rename("local", " local ")).unwrap();
    assert_eq!(fingerprint(&ws, c, "collection.toml"), fp);
    assert!(!read(dir.path(), "collection.toml").contains("environments"));
}

#[test]
fn rename_case_only_survives() {
    let (dir, mut ws, c) = setup();
    assert_eq!(
        secret_value(&ws, c, "local", "password").as_deref(),
        Some("hunter2")
    );

    ws.apply_env_edit(c, rename("local", "Local")).unwrap();
    assert_eq!(
        listing(dir.path(), "environments"),
        ["Local.toml", "staging.toml"]
    );
    assert_eq!(listing(dir.path(), ".local/secrets"), ["Local.toml"]);
    assert_eq!(
        secret_value(&ws, c, "Local", "password").as_deref(),
        Some("hunter2")
    );
    assert_eq!(active(&ws, c).as_deref(), Some("Local"));
    assert_eq!(order(&ws, c), ["Local", "staging"]);
    assert!(
        ws.collection(c)
            .unwrap()
            .runtime
            .env_vars("Local")
            .is_some()
    );

    ws.apply_env_edit(c, rename("Local", "local")).unwrap();
    assert_eq!(
        listing(dir.path(), "environments"),
        ["local.toml", "staging.toml"]
    );
    assert_eq!(listing(dir.path(), ".local/secrets"), ["local.toml"]);
    assert_eq!(
        secret_value(&ws, c, "local", "password").as_deref(),
        Some("hunter2")
    );
    assert_eq!(active(&ws, c).as_deref(), Some("local"));
    assert!(read(dir.path(), ".local/state.toml").contains(r#"active_env = "local""#));
}

#[test]
fn rename_case_only_failure_rolls_back() {
    let (dir, mut ws, c) = setup();
    // The secrets file cannot move to its temporary name, after the
    // environment file already has.
    let blocker = dir.path().join(".local/secrets/local.renaming.tmp");
    fs::create_dir(&blocker).unwrap();
    fs::write(blocker.join("keep"), "").unwrap();

    assert!(ws.apply_env_edit(c, rename("local", "Local")).is_err());
    assert_eq!(
        listing(dir.path(), "environments"),
        ["local.toml", "staging.toml"]
    );
    assert!(dir.path().join(".local/secrets/local.toml").is_file());
    assert_eq!(active(&ws, c).as_deref(), Some("local"));
    assert_eq!(order(&ws, c), ["local", "staging"]);
    assert_eq!(
        secret_value(&ws, c, "local", "password").as_deref(),
        Some("hunter2")
    );
    // Memory still matches the disk, so later edits are not refused.
    ws.set_var(c, &local(), "email", "after@x".into()).unwrap();

    fs::remove_dir_all(&blocker).unwrap();
    ws.apply_env_edit(c, rename("local", "Local")).unwrap();
    assert_eq!(listing(dir.path(), ".local/secrets"), ["Local.toml"]);
    assert_eq!(active(&ws, c).as_deref(), Some("Local"));
}

#[test]
fn rename_to_taken_is_refused() {
    let (dir, mut ws, c) = setup();
    let before = listing(dir.path(), "environments");
    let err = name_err(ws.apply_env_edit(c, rename("staging", "LOCAL")));
    assert_eq!(err, EnvNameError::Taken("LOCAL".into()));
    assert_eq!(listing(dir.path(), "environments"), before);
    assert_eq!(order(&ws, c), ["local", "staging"]);
    assert!(!read(dir.path(), "collection.toml").contains("environments"));
}

#[test]
fn rename_failure_keeps_old_env() {
    let (dir, mut ws, c) = setup();
    // `Secrets(dev)` cannot write its temporary file, after `Env(dev)` landed.
    let blocker = dir.path().join(".local/secrets/dev.toml.tmp");
    fs::create_dir(&blocker).unwrap();
    fs::write(blocker.join("keep"), "").unwrap();

    assert!(ws.apply_env_edit(c, rename("local", "dev")).is_err());
    assert!(dir.path().join("environments/local.toml").is_file());
    assert!(dir.path().join(".local/secrets/local.toml").is_file());
    assert_eq!(active(&ws, c).as_deref(), Some("local"));

    ws.reload_collection(c).unwrap();
    let names: Vec<String> = ws
        .collection(c)
        .unwrap()
        .collection
        .environments
        .iter()
        .map(|e| e.name.clone())
        .collect();
    assert!(names.contains(&"local".to_string()), "{names:?}");
    assert!(names.contains(&"dev".to_string()), "{names:?}");
}

#[test]
fn delete_active_sets_no_environment() {
    let (dir, mut ws, c) = setup();
    ws.apply_env_edit(c, delete("local")).unwrap();
    assert!(!dir.path().join("environments/local.toml").exists());
    assert!(!dir.path().join(".local/secrets/local.toml").exists());
    let open = ws.collection(c).unwrap();
    assert!(open.runtime.env_vars("local").is_none());
    assert_eq!(open.active_env, None);
    let state = read(dir.path(), ".local/state.toml");
    assert!(state.contains(r#"active_env = """#), "{state}");
    assert!(!state.contains("runtime.env.local"), "{state}");
    assert_eq!(order(&ws, c), ["staging"]);
    assert!(read(dir.path(), "collection.toml").contains(r#"environments = ["staging"]"#));
}

#[test]
fn delete_inactive_keeps_active() {
    let (dir, mut ws, c) = setup();
    ws.apply_env_edit(c, delete("staging")).unwrap();
    assert!(!dir.path().join("environments/staging.toml").exists());
    assert!(dir.path().join(".local/secrets/local.toml").is_file());
    let open = ws.collection(c).unwrap();
    assert_eq!(open.active_env.as_deref(), Some("local"));
    assert!(open.runtime.env_vars("local").is_some());
    assert_eq!(order(&ws, c), ["local"]);
}

#[test]
fn leftovers_spelled_differently_are_removed_by_their_own_name() {
    let (dir, mut ws, c) = setup_with_qa_runtime();
    fs::write(dir.path().join(".local/secrets/qa.toml"), "k = \"v\"\n").unwrap();
    ws.reload_collection(c).unwrap();

    // The note names the files as they are on disk.
    let err = name_err(ws.apply_env_edit(c, add("QA")));
    assert_eq!(err, EnvNameError::Leftovers("qa".into()));

    ws.apply_env_edit(c, EnvEdit::RemoveLeftovers { name: "QA".into() })
        .unwrap();
    assert_eq!(listing(dir.path(), ".local/secrets"), ["local.toml"]);
    assert!(ws.collection(c).unwrap().runtime.env_vars("qa").is_none());
    ws.apply_env_edit(c, add("QA")).unwrap();
    assert!(dir.path().join("environments/QA.toml").is_file());
}

#[test]
fn delete_removes_secrets_that_failed_to_load() {
    for broken in ["not = [toml", "[vars]\nk = [1]\n"] {
        let (dir, mut ws, c) = setup();
        fs::write(dir.path().join(".local/secrets/staging.toml"), broken).unwrap();
        ws.reload_collection(c).unwrap();
        ws.apply_env_edit(c, delete("staging")).unwrap();
        assert_eq!(
            listing(dir.path(), ".local/secrets"),
            ["local.toml"],
            "{broken}"
        );
        assert!(!dir.path().join("environments/staging.toml").exists());
    }
}

#[test]
fn delete_refuses_secrets_that_failed_to_load_and_changed_since() {
    let (dir, mut ws, c) = setup();
    let file = dir.path().join(".local/secrets/staging.toml");
    fs::write(&file, "not = [toml").unwrap();
    ws.reload_collection(c).unwrap();
    fs::write(&file, "still = [broken").unwrap();
    let err = ws.apply_env_edit(c, delete("staging")).unwrap_err();
    assert!(matches!(err, WorkspaceError::ChangedOnDisk(_)), "{err:?}");
    assert!(dir.path().join("environments/staging.toml").is_file());
    assert_eq!(
        read(dir.path(), ".local/secrets/staging.toml"),
        "still = [broken"
    );
}

#[test]
fn rename_moves_secrets_that_failed_to_load() {
    for broken in ["not = [toml", "[vars]\nk = [1]\n"] {
        for to in ["dev", "Staging"] {
            let (dir, mut ws, c) = setup();
            fs::write(dir.path().join(".local/secrets/staging.toml"), broken).unwrap();
            ws.reload_collection(c).unwrap();
            ws.apply_env_edit(c, rename("staging", to)).unwrap();
            let moved = format!("{to}.toml");
            let mut expected = vec!["local.toml".to_string(), moved.clone()];
            expected.sort();
            assert_eq!(
                listing(dir.path(), ".local/secrets"),
                expected,
                "{broken} -> {to}"
            );
            assert_eq!(read(dir.path(), &format!(".local/secrets/{moved}")), broken);
        }
    }
}

#[test]
fn rename_refuses_secrets_that_failed_to_load_when_their_new_name_appeared_since() {
    let (dir, mut ws, c) = setup();
    fs::write(
        dir.path().join(".local/secrets/staging.toml"),
        "not = [toml",
    )
    .unwrap();
    ws.reload_collection(c).unwrap();
    let job = ws.begin_env_edit(c, rename("staging", "dev")).unwrap();
    // A leftover made between the plan and the run.
    fs::write(
        dir.path().join(".local/secrets/dev.toml"),
        "made = \"since\"\n",
    )
    .unwrap();
    let (result, _) = ws.finish_env_edit(job.run());
    let err = result.unwrap_err();
    assert!(
        matches!(&err, WorkspaceError::ChangedOnDisk(p) if p.as_str() == ".local/secrets/dev.toml"),
        "{err:?}"
    );
    // Refused before anything was written: no half-renamed environment.
    assert!(!dir.path().join("environments/dev.toml").exists());
    assert!(dir.path().join("environments/staging.toml").is_file());
    assert_eq!(
        read(dir.path(), ".local/secrets/staging.toml"),
        "not = [toml"
    );
    assert_eq!(
        read(dir.path(), ".local/secrets/dev.toml"),
        "made = \"since\"\n"
    );
}
