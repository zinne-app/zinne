mod common;

use std::fs;
use std::path::Path;

use rc_core::collection::RelPath;
use rc_core::vars::VarSource;
use rc_workspace::env_edit::VarScope;
use rc_workspace::settings::Settings;
use rc_workspace::workspace::{CollectionId, TabId, Workspace};
use tempfile::TempDir;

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
    assert!(!read(dir.path(), ".local/state.toml").contains("local"));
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
