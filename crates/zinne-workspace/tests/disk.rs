mod common;

use std::fs;
use std::path::Path;
use std::sync::Arc;

use tempfile::TempDir;
use zinne_core::collection::{Collection, RelPath};
use zinne_core::model::Request;
use zinne_workspace::disk::{DiskSnapshot, Resolution};
use zinne_workspace::settings::Settings;
use zinne_workspace::workspace::{Conflict, Workspace, WorkspaceError};

fn p(s: &str) -> RelPath {
    RelPath::from(s)
}

fn setup() -> (TempDir, Workspace) {
    let dir = TempDir::new().unwrap();
    common::copy_fixture(dir.path());
    (dir, Workspace::new(Settings::default()))
}

/// The value of the request's `page` query parameter.
fn page(req: &Request) -> Option<&str> {
    req.params
        .iter()
        .find(|kv| kv.name == "page")
        .map(|kv| kv.value.as_str())
}

fn read(root: &Path, rel: &str) -> String {
    fs::read_to_string(root.join(rel)).unwrap()
}

/// Rewrite `users/list.toml` on disk with `page = "22"` (another editor, a git pull).
fn edit_list_on_disk(root: &Path) -> String {
    let edited = read(root, "users/list.toml").replace("page = \"1\"", "page = \"22\"");
    fs::write(root.join("users/list.toml"), &edited).unwrap();
    edited
}

#[test]
fn scan_detects_edit_create_delete() {
    let (dir, _) = setup();
    let root = dir.path();
    let base = DiskSnapshot::scan(root);
    assert_eq!(base, DiskSnapshot::scan(root));
    assert!(!base.changed(&DiskSnapshot::scan(root)));

    edit_list_on_disk(root);
    let edited = DiskSnapshot::scan(root);
    assert!(base.changed(&edited));

    fs::write(root.join("users/new.toml"), "name = \"New\"\n").unwrap();
    let created = DiskSnapshot::scan(root);
    assert!(edited.changed(&created));

    fs::remove_file(root.join("auth/me.toml")).unwrap();
    let deleted = DiskSnapshot::scan(root);
    assert!(created.changed(&deleted));
    assert!(!deleted.changed(&DiskSnapshot::scan(root)));
}

#[test]
fn scan_ignores_state_toml() {
    let (dir, _) = setup();
    let root = dir.path();
    fs::create_dir_all(root.join(".git/objects")).unwrap();
    let base = DiskSnapshot::scan(root);

    fs::write(
        root.join(".local/state.toml"),
        "[runtime.env.local]\ntoken = \"abc\"\n",
    )
    .unwrap();
    fs::write(root.join(".git/objects/ab"), "blob").unwrap();
    fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    assert!(!base.changed(&DiskSnapshot::scan(root)));

    // Secrets live under `.local/` too, but they are collection data.
    fs::write(root.join(".local/secrets/local.toml"), "password = \"x\"\n").unwrap();
    assert!(base.changed(&DiskSnapshot::scan(root)));
}

#[test]
fn clean_tab_follows_disk() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_request(c, &p("users/list.toml")).unwrap();
    let other = ws.open_request(c, &p("auth/me.toml")).unwrap();
    let other_before = ws.tab(other).unwrap().draft.clone();
    let engine = Arc::clone(&ws.collection(c).unwrap().engine);

    edit_list_on_disk(dir.path());
    ws.reload_collection(c).unwrap();

    let tab = ws.tab(t).unwrap();
    assert_eq!(page(&tab.draft), Some("22"));
    assert!(!tab.is_dirty());
    assert!(tab.conflict.is_none());
    let untouched = ws.tab(other).unwrap();
    assert_eq!(untouched.draft, other_before);
    assert!(!untouched.is_dirty());
    let open = ws.collection(c).unwrap();
    assert_eq!(
        page(open.collection.request(&p("users/list.toml")).unwrap()),
        Some("22")
    );
    assert!(Arc::ptr_eq(&open.engine, &engine));
}

#[test]
fn dirty_tab_gets_conflict_and_save_refused() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_request(c, &p("users/list.toml")).unwrap();
    ws.update_draft(t, |r| r.url = "{{baseUrl}}/people".into());
    let mine = ws.tab(t).unwrap().draft.clone();

    let edited = edit_list_on_disk(dir.path());
    ws.reload_collection(c).unwrap();

    let tab = ws.tab(t).unwrap();
    assert_eq!(tab.draft, mine);
    assert!(tab.is_dirty());
    match &tab.conflict {
        Some(Conflict::Changed { disk }) => {
            assert_eq!(page(disk), Some("22"));
            assert_eq!(disk.url, "{{baseUrl}}/users");
        }
        other => panic!("expected a Changed conflict, got {other:?}"),
    }
    assert!(matches!(
        ws.save_tab(t),
        Err(WorkspaceError::ConflictPending)
    ));
    assert_eq!(read(dir.path(), "users/list.toml"), edited);
}

#[test]
fn take_disk_replaces_draft() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_request(c, &p("users/list.toml")).unwrap();
    ws.update_draft(t, |r| r.url = "{{baseUrl}}/people".into());
    edit_list_on_disk(dir.path());
    ws.reload_collection(c).unwrap();

    ws.resolve_conflict(t, Resolution::TakeDisk).unwrap();
    let tab = ws.tab(t).unwrap();
    assert!(tab.conflict.is_none());
    assert!(!tab.is_dirty());
    assert_eq!(tab.draft.url, "{{baseUrl}}/users");
    assert_eq!(page(&tab.draft), Some("22"));

    // Take disk on a deleted file closes the tab.
    let u = ws.open_request(c, &p("auth/me.toml")).unwrap();
    ws.update_draft(u, |r| r.url = "{{baseUrl}}/whoami".into());
    fs::remove_file(dir.path().join("auth/me.toml")).unwrap();
    ws.reload_collection(c).unwrap();
    assert!(matches!(
        ws.tab(u).unwrap().conflict,
        Some(Conflict::Deleted)
    ));
    ws.resolve_conflict(u, Resolution::TakeDisk).unwrap();
    assert!(ws.tab(u).is_none());
    assert!(!dir.path().join("auth/me.toml").exists());
}

#[test]
fn keep_mine_then_save_overwrites() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_request(c, &p("users/list.toml")).unwrap();
    ws.update_draft(t, |r| r.url = "{{baseUrl}}/people".into());
    edit_list_on_disk(dir.path());
    ws.reload_collection(c).unwrap();

    ws.resolve_conflict(t, Resolution::KeepMine).unwrap();
    let tab = ws.tab(t).unwrap();
    assert!(tab.conflict.is_none());
    assert!(tab.is_dirty());
    assert_eq!(tab.draft.url, "{{baseUrl}}/people");
    assert_eq!(page(tab.saved.as_ref().unwrap()), Some("22"));

    // Saving writes mine over the disk version the user was shown.
    ws.save_tab(t).unwrap();
    let saved = read(dir.path(), "users/list.toml");
    assert!(saved.contains("url = \"{{baseUrl}}/people\""));
    assert!(saved.contains("page = \"1\""));
    assert!(!ws.tab(t).unwrap().is_dirty());

    // Keep mine never overwrites a version the user was not shown.
    ws.update_draft(t, |r| r.url = "{{baseUrl}}/humans".into());
    let shown = saved.replace("{{baseUrl}}/people", "{{baseUrl}}/folks");
    fs::write(dir.path().join("users/list.toml"), &shown).unwrap();
    ws.reload_collection(c).unwrap();
    ws.resolve_conflict(t, Resolution::KeepMine).unwrap();
    let unseen = shown.replace("{{baseUrl}}/folks", "{{baseUrl}}/others");
    fs::write(dir.path().join("users/list.toml"), &unseen).unwrap();
    assert!(matches!(
        ws.save_tab(t),
        Err(WorkspaceError::Save(
            zinne_core::collection::SaveError::Conflict
        ))
    ));
    assert_eq!(read(dir.path(), "users/list.toml"), unseen);
}

#[test]
fn keep_mine_on_deleted_file_recreates_it() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_request(c, &p("auth/me.toml")).unwrap();
    ws.update_draft(t, |r| r.url = "{{baseUrl}}/whoami".into());
    fs::remove_file(dir.path().join("auth/me.toml")).unwrap();
    ws.reload_collection(c).unwrap();
    assert!(matches!(
        ws.tab(t).unwrap().conflict,
        Some(Conflict::Deleted)
    ));

    ws.resolve_conflict(t, Resolution::KeepMine).unwrap();
    let tab = ws.tab(t).unwrap();
    assert!(tab.conflict.is_none());
    assert!(tab.saved.is_none());
    assert!(tab.is_dirty());
    assert_eq!(tab.location, Some(p("auth/me.toml")));

    ws.save_tab(t).unwrap();
    assert!(read(dir.path(), "auth/me.toml").contains("{{baseUrl}}/whoami"));
    assert!(!ws.tab(t).unwrap().is_dirty());
}

#[test]
fn stale_reload_after_write_is_dropped() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.new_draft(c);
    let generation = ws.write_generation(c);
    // The off-thread load runs before the save lands.
    let fresh = Collection::load(dir.path()).unwrap();

    ws.save_tab_as(t, p("users/new.toml")).unwrap();
    assert_ne!(ws.write_generation(c), generation);
    assert!(!ws.apply_reload_if_current(c, fresh, generation).unwrap());
    let tab = ws.tab(t).unwrap();
    assert_eq!(tab.location, Some(p("users/new.toml")));
    assert!(!tab.is_dirty());
    assert!(
        ws.collection(c)
            .unwrap()
            .collection
            .request(&p("users/new.toml"))
            .is_some()
    );

    // A load taken after the write applies.
    let generation = ws.write_generation(c);
    let fresh = Collection::load(dir.path()).unwrap();
    assert!(ws.apply_reload_if_current(c, fresh, generation).unwrap());
    assert_eq!(ws.tab(t).unwrap().location, Some(p("users/new.toml")));
}

#[test]
fn deleted_file_clean_tab_becomes_draft() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_request(c, &p("auth/me.toml")).unwrap();
    let content = ws.tab(t).unwrap().draft.clone();

    fs::remove_file(dir.path().join("auth/me.toml")).unwrap();
    ws.reload_collection(c).unwrap();

    let tab = ws.tab(t).unwrap();
    assert!(tab.location.is_none());
    assert!(tab.saved.is_none());
    assert!(tab.conflict.is_none());
    assert_eq!(tab.draft, content);
    assert!(tab.is_dirty());
    assert!(
        ws.collection(c)
            .unwrap()
            .collection
            .request(&p("auth/me.toml"))
            .is_none()
    );
}

#[test]
fn env_edit_on_disk_reloads_envs() {
    let (dir, mut ws) = setup();
    let root = dir.path();
    fs::write(
        root.join(".local/state.toml"),
        "[runtime.env.staging]\ntoken = \"t1\"\n",
    )
    .unwrap();
    let c = ws.open_collection(root).unwrap();
    ws.set_active_env(c, Some("staging".into()));
    let runtime = ws.collection(c).unwrap().runtime.clone();
    assert!(runtime.env_vars("staging").is_some());

    fs::write(
        root.join("environments/staging.toml"),
        "[vars]\nbaseUrl = \"https://staging2.example.com\"\n",
    )
    .unwrap();
    fs::write(
        root.join(".local/secrets/local.toml"),
        "[vars]\npassword = \"new\"\n",
    )
    .unwrap();
    // Runtime values on disk change too, but reload leaves the in-memory ones alone.
    fs::write(
        root.join(".local/state.toml"),
        "[runtime.env.staging]\ntoken = \"t2\"\n",
    )
    .unwrap();
    ws.reload_collection(c).unwrap();

    let open = ws.collection(c).unwrap();
    let staging = open
        .collection
        .environments
        .iter()
        .find(|e| e.name == "staging")
        .unwrap();
    assert_eq!(
        staging.vars.get("baseUrl").map(String::as_str),
        Some("https://staging2.example.com")
    );
    assert_eq!(
        open.collection.secrets["local"]
            .get("password")
            .map(String::as_str),
        Some("new")
    );
    assert_eq!(open.active_env.as_deref(), Some("staging"));
    assert_eq!(open.runtime, runtime);

    // The active environment is deleted: fall back to the first one.
    fs::remove_file(root.join("environments/staging.toml")).unwrap();
    ws.reload_collection(c).unwrap();
    let open = ws.collection(c).unwrap();
    let first = open.collection.environments[0].name.clone();
    assert_eq!(open.active_env.as_deref(), Some(first.as_str()));
    assert!(
        open.collection
            .environments
            .iter()
            .all(|e| e.name != "staging")
    );
}

#[test]
fn no_environment_survives_reload() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    ws.set_active_env(c, None);
    ws.reload_collection(c).unwrap();
    let open = ws.collection(c).unwrap();
    assert!(!open.collection.environments.is_empty());
    assert_eq!(open.active_env, None);
}
