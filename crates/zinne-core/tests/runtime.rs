use std::fs;

use tempfile::TempDir;
use zinne_core::runtime::{ActiveEnvPref, RuntimeOp, RuntimeScope, RuntimeVars};

fn state_path(dir: &TempDir) -> std::path::PathBuf {
    dir.path().join(".local").join("state.toml")
}

#[test]
fn missing_state_is_empty() {
    let dir = TempDir::new().unwrap();
    let vars = RuntimeVars::load(dir.path()).unwrap();
    assert!(vars.collection.is_empty());
    assert!(vars.env.is_empty());
}

#[test]
fn envs_are_isolated() {
    let mut vars = RuntimeVars::default();
    vars.set_env("local", "token", "A".into());
    assert!(vars.env_vars("staging").is_none());
    assert_eq!(vars.env_vars("local").unwrap()["token"], "A");
}

#[test]
fn persist_roundtrip() {
    let dir = TempDir::new().unwrap();
    let mut vars = RuntimeVars::default();
    vars.set_env("local", "token", "A".into());
    vars.set_env("local", "id", "7".into());
    vars.set_env("staging", "token", "B".into());
    vars.set_collection("shared", "x".into());
    vars.save(dir.path()).unwrap();

    assert!(state_path(&dir).is_file());
    let ignore = fs::read_to_string(dir.path().join(".gitignore")).unwrap();
    assert!(ignore.lines().any(|l| l.trim() == ".local/"));

    let loaded = RuntimeVars::load(dir.path()).unwrap();
    assert_eq!(loaded.collection, vars.collection);
    assert_eq!(loaded.env, vars.env);
    let keys: Vec<_> = loaded.env_vars("local").unwrap().keys().collect();
    assert_eq!(keys, ["token", "id"]);
}

#[test]
fn preserves_foreign_tables() {
    let dir = TempDir::new().unwrap();
    fs::create_dir_all(dir.path().join(".local")).unwrap();
    fs::write(state_path(&dir), "[ui]\ndock=\"right\"\n").unwrap();
    let mut vars = RuntimeVars::load(dir.path()).unwrap();
    vars.set_env("local", "token", "A".into());
    vars.save(dir.path()).unwrap();
    let text = fs::read_to_string(state_path(&dir)).unwrap();
    assert!(text.contains("[ui]\ndock=\"right\""), "{text}");
    assert!(text.contains("token"), "{text}");
}

#[test]
fn clear_var_removes_both_layers() {
    let mut vars = RuntimeVars::default();
    vars.set_env("local", "token", "A".into());
    vars.set_env("local", "keep", "K".into());
    vars.set_collection("token", "C".into());
    vars.clear_var("local", "token");
    assert!(!vars.env_vars("local").unwrap().contains_key("token"));
    assert!(vars.env_vars("local").unwrap().contains_key("keep"));
    assert!(!vars.collection.contains_key("token"));

    vars.clear_var("local", "keep");
    assert!(
        vars.env_vars("local").is_none(),
        "empty env table is dropped"
    );
}

#[test]
fn clear_env_drops_the_environment() {
    let mut vars = RuntimeVars::default();
    vars.set_env("local", "token", "A".into());
    vars.set_env("staging", "token", "B".into());
    vars.clear_env("local");
    assert!(vars.env_vars("local").is_none());
    assert!(vars.env_vars("staging").is_some());
}

#[test]
fn save_removes_cleared_vars_from_file() {
    let dir = TempDir::new().unwrap();
    let mut vars = RuntimeVars::default();
    vars.set_env("local", "token", "A".into());
    vars.set_env("local", "id", "7".into());
    vars.set_env("staging", "token", "B".into());
    vars.set_collection("token", "C".into());
    vars.save(dir.path()).unwrap();

    vars.clear_var("local", "token");
    vars.clear_env("staging");
    vars.save(dir.path()).unwrap();

    let loaded = RuntimeVars::load(dir.path()).unwrap();
    assert_eq!(loaded.env_vars("local").unwrap().len(), 1);
    assert_eq!(loaded.env_vars("local").unwrap()["id"], "7");
    assert!(loaded.env_vars("staging").is_none());
    assert!(loaded.collection.is_empty());
    let text = fs::read_to_string(state_path(&dir)).unwrap();
    assert!(!text.contains("staging"), "{text}");
    assert!(!text.contains("[runtime.collection]"), "{text}");
}

#[test]
fn malformed_state_reports_line() {
    let dir = TempDir::new().unwrap();
    fs::create_dir_all(dir.path().join(".local")).unwrap();
    fs::write(state_path(&dir), "[runtime.collection]\nx = \n").unwrap();
    let err = RuntimeVars::load(dir.path()).unwrap_err();
    assert_eq!(err.line, Some(2));
}

#[test]
fn save_refuses_to_overwrite_malformed_state() {
    let dir = TempDir::new().unwrap();
    fs::create_dir_all(dir.path().join(".local")).unwrap();
    let bad = "[ui]\ndock = \"right\"\n[runtime\n";
    fs::write(state_path(&dir), bad).unwrap();
    let mut vars = RuntimeVars::default();
    vars.set_env("local", "token", "A".into());
    let err = vars.save(dir.path()).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(fs::read_to_string(state_path(&dir)).unwrap(), bad);
}

#[test]
fn failed_save_does_not_create_gitignore() {
    let dir = TempDir::new().unwrap();
    fs::create_dir_all(dir.path().join(".local")).unwrap();
    let bad = "[runtime\n";
    fs::write(state_path(&dir), bad).unwrap();
    let err = RuntimeVars::default().save(dir.path()).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(!dir.path().join(".gitignore").exists());
    assert_eq!(fs::read_to_string(state_path(&dir)).unwrap(), bad);
}

#[test]
fn save_refuses_to_overwrite_schema_invalid_state() {
    let dir = TempDir::new().unwrap();
    fs::create_dir_all(dir.path().join(".local")).unwrap();
    let bad = "[runtime.collection]\ntoken = 5\n";
    fs::write(state_path(&dir), bad).unwrap();
    assert!(RuntimeVars::load(dir.path()).is_err());
    let mut vars = RuntimeVars::default();
    vars.set_collection("other", "A".into());
    let err = vars.save(dir.path()).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("malformed, not overwriting"));
    assert_eq!(fs::read_to_string(state_path(&dir)).unwrap(), bad);
}

fn op(scope: RuntimeScope, name: &str, value: Option<&str>) -> RuntimeOp {
    RuntimeOp {
        scope,
        name: name.into(),
        value: value.map(String::from),
    }
}

#[test]
fn apply_sets_and_unsets_per_scope() {
    let mut vars = RuntimeVars::default();
    let changed = vars.apply(&[
        op(RuntimeScope::Env("local".into()), "a", Some("1")),
        op(RuntimeScope::Collection, "b", Some("2")),
        op(RuntimeScope::Env("local".into()), "a", None),
    ]);
    assert!(changed);
    assert!(vars.env.is_empty());
    assert_eq!(vars.collection.len(), 1);
    assert_eq!(vars.collection["b"], "2");
}

#[test]
fn apply_same_value_is_no_change() {
    let mut vars = RuntimeVars::default();
    let ops = [op(RuntimeScope::Env("local".into()), "a", Some("1"))];
    assert!(vars.apply(&ops));
    assert!(!vars.apply(&ops));
    assert!(!vars.apply(&[op(RuntimeScope::Collection, "zz", None)]));
}

#[test]
fn apply_unset_env_keeps_collection_value() {
    let mut vars = RuntimeVars::default();
    vars.set_collection("a", "1".into());
    vars.set_env("local", "a", "2".into());
    assert!(vars.apply(&[op(RuntimeScope::Env("local".into()), "a", None)]));
    assert_eq!(vars.collection["a"], "1");
    assert!(vars.env_vars("local").is_none());
}

#[test]
fn active_env_round_trips_named_and_none() {
    let dir = TempDir::new().unwrap();
    let mut vars = RuntimeVars::default();
    vars.set_env("local", "token", "A".into());
    vars.active_env = Some(ActiveEnvPref::Named("staging".into()));
    vars.save(dir.path()).unwrap();
    let text = fs::read_to_string(state_path(&dir)).unwrap();
    assert!(text.contains("active_env = \"staging\""), "{text}");
    assert!(text.contains("[runtime.env.local]"), "{text}");
    assert_eq!(
        RuntimeVars::load(dir.path()).unwrap().active_env,
        vars.active_env
    );

    vars.active_env = Some(ActiveEnvPref::NoEnvironment);
    vars.save(dir.path()).unwrap();
    let text = fs::read_to_string(state_path(&dir)).unwrap();
    assert!(text.contains("active_env = \"\""), "{text}");
    assert_eq!(
        RuntimeVars::load(dir.path()).unwrap().active_env,
        Some(ActiveEnvPref::NoEnvironment)
    );

    vars.active_env = None;
    vars.save(dir.path()).unwrap();
    let text = fs::read_to_string(state_path(&dir)).unwrap();
    assert!(!text.contains("active_env"), "{text}");
}

#[test]
fn missing_active_env_is_none() {
    let dir = TempDir::new().unwrap();
    fs::create_dir_all(dir.path().join(".local")).unwrap();
    fs::write(state_path(&dir), "[runtime.collection]\nx = \"1\"\n").unwrap();
    assert_eq!(RuntimeVars::load(dir.path()).unwrap().active_env, None);
}

fn env_op(env: &str, name: &str, value: Option<&str>) -> RuntimeOp {
    op(RuntimeScope::Env(env.into()), name, value)
}

#[test]
fn net_changes_env_changed_added_removed() {
    let mut start = RuntimeVars::default();
    start.set_env("local", "a", "1".into());
    start.set_env("local", "gone", "x".into());
    let mut end = RuntimeVars::default();
    end.set_env("local", "a", "2".into());
    end.set_env("local", "new", "n".into());
    let ops = RuntimeVars::net_changes(&start, &end, Some("local"));
    assert_eq!(ops.len(), 3);
    assert!(ops.contains(&env_op("local", "a", Some("2"))));
    assert!(ops.contains(&env_op("local", "new", Some("n"))));
    assert!(ops.contains(&env_op("local", "gone", None)));
}

#[test]
fn net_changes_restored_value_is_no_op() {
    let mut start = RuntimeVars::default();
    start.set_env("local", "a", "1".into());
    let mut end = start.clone();
    end.set_env("local", "a", "2".into());
    end.set_env("local", "a", "1".into());
    assert!(RuntimeVars::net_changes(&start, &end, Some("local")).is_empty());
}

#[test]
fn net_changes_collection_scope() {
    let mut start = RuntimeVars::default();
    start.collection.insert("k".into(), "1".into());
    let mut end = start.clone();
    end.collection.insert("k".into(), "2".into());
    let expected = vec![op(RuntimeScope::Collection, "k", Some("2"))];
    assert_eq!(RuntimeVars::net_changes(&start, &end, None), expected);
    assert_eq!(
        RuntimeVars::net_changes(&start, &end, Some("local")),
        expected
    );
}

#[test]
fn net_changes_env_none_only_collection_and_other_envs_ignored() {
    let start = RuntimeVars::default();
    let mut end = RuntimeVars::default();
    end.set_env("local", "a", "1".into());
    end.set_env("staging", "b", "2".into());
    end.collection.insert("c".into(), "3".into());
    assert_eq!(
        RuntimeVars::net_changes(&start, &end, None),
        vec![op(RuntimeScope::Collection, "c", Some("3"))]
    );
    assert_eq!(
        RuntimeVars::net_changes(&start, &end, Some("local")),
        vec![
            op(RuntimeScope::Collection, "c", Some("3")),
            env_op("local", "a", Some("1"))
        ]
    );
}
