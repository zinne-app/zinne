mod common;

use std::fs;
use std::path::Path;

use tempfile::TempDir;
use zinne_core::collection::{Collection, RelPath};
use zinne_core::model::KeyValue;
use zinne_workspace::settings::Settings;
use zinne_workspace::workspace::{
    CloseOutcome, FileOp, LoadedCollection, Workspace, WorkspaceError,
};

fn p(s: &str) -> RelPath {
    RelPath::from(s)
}

fn setup() -> (TempDir, Workspace) {
    let dir = TempDir::new().unwrap();
    common::copy_fixture(dir.path());
    (dir, Workspace::new(Settings::default()))
}

fn read(root: &Path, rel: &str) -> String {
    fs::read_to_string(p(rel).to_path(root)).unwrap()
}

#[test]
fn open_collection_twice_same_id() {
    let (dir, mut ws) = setup();
    let a = ws.open_collection(dir.path()).unwrap();
    let b = ws.open_collection(dir.path()).unwrap();
    assert_eq!(a, b);
    assert_eq!(ws.collections().len(), 1);
    assert_eq!(ws.settings().recent_collections[0], dir.path());
}

#[cfg(unix)]
#[test]
fn same_root_through_a_symlink_is_one_collection() {
    let (dir, mut ws) = setup();
    let links = TempDir::new().unwrap();
    let link = links.path().join("linked");
    std::os::unix::fs::symlink(dir.path(), &link).unwrap();
    let a = ws.open_collection(dir.path()).unwrap();
    // The load resolves the root off the UI thread.
    let loaded = LoadedCollection::load(&link, ws.settings().http_settings()).unwrap();
    assert_eq!(loaded.canonical_root, fs::canonicalize(dir.path()).unwrap());
    assert_eq!(ws.open_loaded(loaded).0, a);
    assert_eq!(ws.open_collection(&link).unwrap(), a);
    assert_eq!(ws.collections().len(), 1);
}

#[test]
fn open_collection_reports_problems() {
    let (dir, mut ws) = setup();
    let id = ws.open_collection(dir.path()).unwrap();
    let problems = &ws.collection(id).unwrap().collection.problems;
    assert!(problems.iter().any(|pr| pr.path == p("broken/bad.toml")));
}

#[test]
fn open_request_reuses_tab() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t1 = ws.open_request(c, &p("users/list.toml")).unwrap();
    let t2 = ws.open_request(c, &p("auth/login.toml")).unwrap();
    let again = ws.open_request(c, &p("users/list.toml")).unwrap();
    assert_eq!(t1, again);
    assert_ne!(t1, t2);
    assert_eq!(ws.tabs().len(), 2);
    assert_eq!(ws.active_tab(), Some(t1));
    assert!(ws.open_request(c, &p("users/nope.toml")).is_none());
}

#[test]
fn edit_makes_dirty_and_save_cleans() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let before = read(dir.path(), "users/list.toml");
    let t = ws.open_request(c, &p("users/list.toml")).unwrap();
    assert!(!ws.tab(t).unwrap().is_dirty());
    ws.update_draft(t, |r| r.url = "{{baseUrl}}/people".into());
    assert!(ws.tab(t).unwrap().is_dirty());
    assert_eq!(ws.dirty_tabs(), vec![t]);
    ws.save_tab(t).unwrap();
    assert!(!ws.tab(t).unwrap().is_dirty());
    assert!(ws.dirty_tabs().is_empty());
    let after = read(dir.path(), "users/list.toml");
    assert_eq!(
        after,
        before.replace(
            "url = \"{{baseUrl}}/users\"",
            "url = \"{{baseUrl}}/people\""
        )
    );
    assert_ne!(after, before);
    let col = &ws.collection(c).unwrap().collection;
    assert_eq!(
        col.request(&p("users/list.toml")).unwrap().url,
        "{{baseUrl}}/people"
    );
}

#[test]
fn close_dirty_tab_needs_confirm() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_request(c, &p("users/list.toml")).unwrap();
    ws.update_draft(t, |r| r.name = "Changed".into());
    assert!(matches!(ws.close_tab(t), CloseOutcome::NeedsConfirm));
    assert!(ws.tab(t).is_some());
    ws.force_close_tab(t);
    assert!(ws.tab(t).is_none());
    assert_eq!(ws.active_tab(), None);

    let clean = ws.open_request(c, &p("users/list.toml")).unwrap();
    assert!(matches!(ws.close_tab(clean), CloseOutcome::Closed));
    assert!(ws.tabs().is_empty());
}

#[test]
fn draft_save_needs_location_then_save_as() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.new_draft(c);
    assert_eq!(ws.tab(t).unwrap().title(), "Untitled");
    assert!(ws.tab(t).unwrap().location.is_none());
    // An unsaved draft resolves inherited settings at the collection root.
    assert_eq!(ws.tab(t).unwrap().effective_location(), p("untitled.toml"));
    assert!(ws.tab(t).unwrap().is_dirty());
    assert!(matches!(ws.save_tab(t), Err(WorkspaceError::NeedsLocation)));

    // An existing file is never overwritten by save-as.
    let taken = ws.save_tab_as(t, p("users/list.toml"));
    assert!(matches!(taken, Err(WorkspaceError::Io(_))));
    assert!(read(dir.path(), "users/list.toml").contains("List users"));

    ws.update_draft(t, |r| r.url = "https://example.com/ping".into());
    ws.save_tab_as(t, p("users/ping.toml")).unwrap();
    let tab = ws.tab(t).unwrap();
    assert_eq!(tab.location, Some(p("users/ping.toml")));
    assert_eq!(tab.effective_location(), p("users/ping.toml"));
    assert!(!tab.is_dirty());
    assert!(read(dir.path(), "users/ping.toml").contains("https://example.com/ping"));

    ws.update_draft(t, |r| r.url = "https://example.com/pong".into());
    ws.save_tab(t).unwrap();
    assert!(read(dir.path(), "users/ping.toml").contains("https://example.com/pong"));
}

#[test]
fn rename_request_moves_file_and_retargets_tab() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_request(c, &p("users/list.toml")).unwrap();
    // An unsaved edit stays a draft edit and is not written by the rename.
    ws.update_draft(t, |r| r.url = "{{baseUrl}}/unsaved".into());

    let new = ws
        .file_op(
            c,
            FileOp::Rename {
                path: p("users/list.toml"),
                new_name: "All Users".into(),
            },
        )
        .unwrap();
    assert_eq!(new, Some(p("users/all-users.toml")));
    assert!(!p("users/list.toml").to_path(dir.path()).exists());
    let text = read(dir.path(), "users/all-users.toml");
    assert!(text.contains("name = \"All Users\""));
    assert!(!text.contains("unsaved"));

    let tab = ws.tab(t).unwrap();
    assert_eq!(tab.location, Some(p("users/all-users.toml")));
    assert_eq!(tab.draft.name, "All Users");
    assert_eq!(tab.saved.as_ref().unwrap().name, "All Users");
    assert_eq!(tab.draft.url, "{{baseUrl}}/unsaved");
    assert_eq!(tab.title(), "All Users");

    let col = &ws.collection(c).unwrap().collection;
    assert_eq!(
        col.request(&p("users/all-users.toml")).unwrap().name,
        "All Users"
    );
    assert!(col.request(&p("users/list.toml")).is_none());
}

#[test]
fn move_folder_retargets_nested_tabs() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let login = ws.open_request(c, &p("auth/login.toml")).unwrap();
    let me = ws.open_request(c, &p("auth/me.toml")).unwrap();
    let other = ws.open_request(c, &p("users/list.toml")).unwrap();

    let new = ws
        .file_op(
            c,
            FileOp::Move {
                path: p("auth"),
                dest: p("users"),
            },
        )
        .unwrap();
    assert_eq!(new, Some(p("users/auth")));
    assert!(p("users/auth/login.toml").to_path(dir.path()).exists());
    assert_eq!(
        ws.tab(login).unwrap().location,
        Some(p("users/auth/login.toml"))
    );
    assert_eq!(ws.tab(me).unwrap().location, Some(p("users/auth/me.toml")));
    assert_eq!(ws.tab(other).unwrap().location, Some(p("users/list.toml")));

    // A retargeted tab saves to its new location.
    ws.update_draft(login, |r| r.url = "{{baseUrl}}/signin".into());
    ws.save_tab(login).unwrap();
    assert!(read(dir.path(), "users/auth/login.toml").contains("/signin"));
}

#[test]
fn delete_closes_tabs() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let login = ws.open_request(c, &p("auth/login.toml")).unwrap();
    let me = ws.open_request(c, &p("auth/me.toml")).unwrap();
    let list = ws.open_request(c, &p("users/list.toml")).unwrap();
    ws.update_draft(me, |r| r.name = "dirty".into());

    let res = ws.file_op(c, FileOp::Delete { path: p("auth") }).unwrap();
    assert_eq!(res, None);
    assert!(!p("auth").to_path(dir.path()).exists());
    assert!(ws.tab(login).is_none());
    assert!(ws.tab(me).is_none());
    assert!(ws.tab(list).is_some());
    assert_eq!(ws.tabs().len(), 1);
}

#[test]
fn active_env_defaults_to_first() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    assert_eq!(
        ws.collection(c).unwrap().active_env.as_deref(),
        Some("local")
    );
    ws.set_active_env(c, Some("staging".into()));
    assert_eq!(
        ws.collection(c).unwrap().active_env.as_deref(),
        Some("staging")
    );

    let empty = TempDir::new().unwrap();
    fs::write(
        empty.path().join("collection.toml"),
        "version = 1\nname = \"Empty\"\n",
    )
    .unwrap();
    let e = ws.open_collection(empty.path()).unwrap();
    assert_ne!(e, c);
    assert_eq!(ws.collection(e).unwrap().active_env, None);
}

#[test]
fn close_collection_with_dirty_tab_needs_confirm() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_request(c, &p("users/list.toml")).unwrap();
    ws.update_draft(t, |r| r.url = "x".into());
    assert!(matches!(ws.close_collection(c), CloseOutcome::NeedsConfirm));
    assert!(ws.collection(c).is_some());
    assert!(ws.tab(t).is_some());

    ws.force_close_collection(c);
    assert!(ws.collection(c).is_none());
    assert!(ws.tabs().is_empty());
    assert_eq!(ws.active_tab(), None);

    let c2 = ws.open_collection(dir.path()).unwrap();
    ws.open_request(c2, &p("users/list.toml")).unwrap();
    assert!(matches!(ws.close_collection(c2), CloseOutcome::Closed));
    assert!(ws.collections().is_empty());
    assert!(ws.tabs().is_empty());
}

#[test]
fn new_request_creates_file_and_opens_tab() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let op = || FileOp::NewRequest {
        folder: p("users"),
        name: "Create User".into(),
    };
    let path = ws.file_op(c, op()).unwrap();
    assert_eq!(path, Some(p("users/create-user.toml")));
    assert!(read(dir.path(), "users/create-user.toml").contains("name = \"Create User\""));
    let t = ws.active_tab().unwrap();
    assert_eq!(
        ws.tab(t).unwrap().location,
        Some(p("users/create-user.toml"))
    );
    assert!(!ws.tab(t).unwrap().is_dirty());

    let again = ws.file_op(c, op());
    assert!(
        matches!(again, Err(WorkspaceError::Io(e)) if e.kind() == std::io::ErrorKind::AlreadyExists)
    );
}

#[test]
fn rename_refused_when_file_changed_on_disk() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let file = p("users/list.toml").to_path(dir.path());
    let edited = read(dir.path(), "users/list.toml").replace("page = \"1\"", "page = \"2\"");
    fs::write(&file, &edited).unwrap();
    let res = ws.file_op(
        c,
        FileOp::Rename {
            path: p("users/list.toml"),
            new_name: "All Users".into(),
        },
    );
    assert!(matches!(
        res,
        Err(WorkspaceError::Save(
            zinne_core::collection::SaveError::Conflict
        ))
    ));
    assert_eq!(fs::read_to_string(&file).unwrap(), edited);
    assert!(!p("users/all-users.toml").to_path(dir.path()).exists());
}

#[test]
fn schema_invalid_state_opens_and_is_never_overwritten() {
    let (dir, mut ws) = setup();
    let state = dir.path().join(".local").join("state.toml");
    let bad = "[runtime.collection]\ntoken = 5\n";
    fs::write(&state, bad).unwrap();
    let c = ws.open_collection(dir.path()).unwrap();
    let open = ws.collection(c).unwrap();
    assert!(
        open.collection
            .problems
            .iter()
            .any(|pr| pr.path == p(".local/state.toml"))
    );
    assert!(open.runtime.collection.is_empty());

    let mut runtime = open.runtime.clone();
    runtime.set_collection("token", "fresh".into());
    let err = runtime.save(dir.path()).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(fs::read_to_string(&state).unwrap(), bad);
}

#[test]
fn new_request_in_unknown_folder_is_refused() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let res = ws.file_op(
        c,
        FileOp::NewRequest {
            folder: p("nowhere"),
            name: "Ping".into(),
        },
    );
    assert!(matches!(res, Err(WorkspaceError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound));
    assert!(!p("nowhere").to_path(dir.path()).exists());
    assert!(ws.tabs().is_empty());
}

#[test]
fn open_loaded_matches_open_collection() {
    let (dir, mut ws) = setup();
    let root = dir.path().to_path_buf();
    let http = ws.settings().http_settings();
    // The load runs off the calling thread, as the app does it.
    let loaded = std::thread::spawn(move || LoadedCollection::load(&root, http))
        .join()
        .unwrap()
        .unwrap();
    let (id, _) = ws.open_loaded(loaded);
    let open = ws.collection(id).unwrap();
    assert!(
        open.collection
            .problems
            .iter()
            .any(|pr| pr.path == p("broken/bad.toml"))
    );
    assert_eq!(
        open.active_env.as_deref(),
        open.collection
            .environments
            .first()
            .map(|e| e.name.as_str())
    );
    assert_eq!(ws.settings().recent_collections[0], dir.path());

    // A second load of an already-open root keeps the first.
    let again = LoadedCollection::load(dir.path(), ws.settings().http_settings()).unwrap();
    assert_eq!(ws.open_loaded(again).0, id);
    assert_eq!(ws.open_collection(dir.path()).unwrap(), id);
    assert_eq!(ws.collections().len(), 1);
}

#[test]
fn file_op_split_runs_off_thread_then_applies() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_request(c, &p("users/list.toml")).unwrap();
    let job = ws
        .begin_file_op(
            c,
            FileOp::Rename {
                path: p("users/list.toml"),
                new_name: "All Users".into(),
            },
        )
        .unwrap();
    let done = std::thread::spawn(move || job.run()).join().unwrap();
    assert_eq!(done.collection_id(), c);
    // The disk changed; the workspace has not been touched yet.
    assert!(p("users/all-users.toml").to_path(dir.path()).exists());
    assert_eq!(ws.tab(t).unwrap().location, Some(p("users/list.toml")));
    let col = &ws.collection(c).unwrap().collection;
    assert!(col.request(&p("users/list.toml")).is_some());

    let new = ws.finish_file_op(done).unwrap();
    assert_eq!(new, Some(p("users/all-users.toml")));
    let tab = ws.tab(t).unwrap();
    assert_eq!(tab.location, Some(p("users/all-users.toml")));
    assert_eq!(tab.draft.name, "All Users");
    assert!(!tab.is_dirty());
    let col = &ws.collection(c).unwrap().collection;
    assert!(col.request(&p("users/list.toml")).is_none());
    assert!(col.request(&p("users/all-users.toml")).is_some());

    // A new request opens its tab when applied.
    let job = ws
        .begin_file_op(
            c,
            FileOp::NewRequest {
                folder: p("auth"),
                name: "Logout".into(),
            },
        )
        .unwrap();
    let done = std::thread::spawn(move || job.run()).join().unwrap();
    assert_eq!(
        ws.finish_file_op(done).unwrap(),
        Some(p("auth/logout.toml"))
    );
    let active = ws.active_tab().unwrap();
    assert_eq!(
        ws.tab(active).unwrap().location,
        Some(p("auth/logout.toml"))
    );
}

#[test]
fn file_op_split_failure_applies_nothing_but_the_error() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let job = ws
        .begin_file_op(
            c,
            FileOp::NewRequest {
                folder: p("nope"),
                name: "X".into(),
            },
        )
        .unwrap();
    let done = job.run();
    assert!(matches!(
        ws.finish_file_op(done),
        Err(WorkspaceError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound
    ));
    assert!(ws.tabs().is_empty());
}

#[test]
fn stale_file_op_keeps_collection_but_follows_tabs() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_request(c, &p("users/list.toml")).unwrap();
    let login = ws.open_request(c, &p("auth/login.toml")).unwrap();
    let job = ws
        .begin_file_op(
            c,
            FileOp::Rename {
                path: p("users/list.toml"),
                new_name: "All Users".into(),
            },
        )
        .unwrap();
    // Another write lands while the job is in flight.
    ws.update_draft(login, |r| r.url = "{{baseUrl}}/signin".into());
    ws.save_tab(login).unwrap();
    let generation = ws.write_generation(c);

    let done = std::thread::spawn(move || job.run()).join().unwrap();
    assert!(matches!(
        ws.finish_file_op(done),
        Err(WorkspaceError::StaleFileOp)
    ));
    // Finishing counts as a write too, so a reload that read the disk
    // before it is dropped.
    assert_eq!(ws.write_generation(c), generation + 1);
    // The rename did happen on disk, so the tab follows the file.
    assert_eq!(ws.tab(t).unwrap().location, Some(p("users/all-users.toml")));
    assert_eq!(ws.tab(t).unwrap().draft.name, "All Users");
    // The collection is not installed: it predates the racing save.
    let col = &ws.collection(c).unwrap().collection;
    assert!(col.request(&p("users/list.toml")).is_some());
    assert!(col.request(&p("users/all-users.toml")).is_none());
    // The save that raced it is kept.
    assert!(
        col.request(&p("auth/login.toml"))
            .unwrap()
            .url
            .ends_with("/signin")
    );

    // A reload brings the workspace in line with the disk.
    ws.reload_collection(c).unwrap();
    let col = &ws.collection(c).unwrap().collection;
    assert!(col.request(&p("users/all-users.toml")).is_some());
    let tab = ws.tab(t).unwrap();
    assert!(tab.conflict.is_none());
    assert!(!tab.is_dirty());
    assert_eq!(tab.location, Some(p("users/all-users.toml")));
}

#[test]
fn stale_delete_still_closes_its_tabs() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let me = ws.open_request(c, &p("auth/me.toml")).unwrap();
    ws.update_draft(me, |r| r.url = "{{baseUrl}}/edited".into());
    let list = ws.open_request(c, &p("users/list.toml")).unwrap();
    let job = ws
        .begin_file_op(c, FileOp::Delete { path: p("auth") })
        .unwrap();
    ws.save_tab(list).unwrap();
    let done = job.run();
    assert!(matches!(
        ws.finish_file_op(done),
        Err(WorkspaceError::StaleFileOp)
    ));
    assert!(!p("auth").to_path(dir.path()).exists());
    assert!(ws.tab(me).is_none());
    assert!(ws.tab(list).is_some());
}

#[test]
fn stale_new_request_leaves_opening_to_the_caller() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let list = ws.open_request(c, &p("users/list.toml")).unwrap();
    let job = ws
        .begin_file_op(
            c,
            FileOp::NewRequest {
                folder: p("auth"),
                name: "Logout".into(),
            },
        )
        .unwrap();
    ws.save_tab(list).unwrap();
    let done = job.run();
    assert_eq!(done.opens(), Some(&p("auth/logout.toml")));
    assert!(matches!(
        ws.finish_file_op(done),
        Err(WorkspaceError::StaleFileOp)
    ));
    // Not in the collection yet, so no tab: the app opens it after reloading.
    assert_eq!(ws.tabs().len(), 1);
    assert!(p("auth/logout.toml").to_path(dir.path()).exists());
}

#[test]
fn tabs_under_lists_tabs_at_or_below_a_path() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let login = ws.open_request(c, &p("auth/login.toml")).unwrap();
    let me = ws.open_request(c, &p("auth/me.toml")).unwrap();
    ws.open_request(c, &p("users/list.toml")).unwrap();
    let under: Vec<_> = ws.tabs_under(c, &p("auth")).map(|t| t.id).collect();
    assert_eq!(under, vec![login, me]);
    let one: Vec<_> = ws.tabs_under(c, &p("auth/me.toml")).map(|t| t.id).collect();
    assert_eq!(one, vec![me]);
    // `auth` is not a prefix match for a sibling such as `authz`.
    assert_eq!(ws.tabs_under(c, &p("aut")).count(), 0);
}

#[test]
fn save_split_writes_off_thread_then_marks_clean() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_request(c, &p("users/list.toml")).unwrap();
    ws.update_draft(t, |r| r.url = "{{baseUrl}}/people".into());
    let before = ws.write_generation(c);
    let job = ws.begin_save(t).unwrap();
    // `begin` records the write but touches no files.
    assert_eq!(ws.write_generation(c), before + 1);
    assert!(!read(dir.path(), "users/list.toml").contains("/people"));

    let done = std::thread::spawn(move || job.run()).join().unwrap();
    // The disk changed; the workspace has not been touched yet.
    assert!(read(dir.path(), "users/list.toml").contains("/people"));
    assert!(ws.tab(t).unwrap().is_dirty());

    // An edit made while the save ran stays unsaved.
    ws.update_draft(t, |r| r.name = "People".into());
    ws.finish_save(done).unwrap();
    let tab = ws.tab(t).unwrap();
    assert_eq!(tab.saved.as_ref().unwrap().url, "{{baseUrl}}/people");
    assert_eq!(tab.saved.as_ref().unwrap().name, "List users");
    assert!(tab.is_dirty());
    let col = &ws.collection(c).unwrap().collection;
    assert_eq!(
        col.request(&p("users/list.toml")).unwrap().url,
        "{{baseUrl}}/people"
    );

    // The collection's fingerprint moved with the write: the next save goes through.
    ws.save_tab(t).unwrap();
    assert!(!ws.tab(t).unwrap().is_dirty());
    assert!(read(dir.path(), "users/list.toml").contains("name = \"People\""));
}

#[test]
fn begin_save_validates_before_touching_anything() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let draft = ws.new_draft(c);
    let before = ws.write_generation(c);
    assert!(matches!(
        ws.begin_save(draft),
        Err(WorkspaceError::NeedsLocation)
    ));
    assert_eq!(ws.write_generation(c), before);

    let t = ws.open_request(c, &p("users/list.toml")).unwrap();
    ws.update_draft(t, |r| r.url = "{{baseUrl}}/mine".into());
    fs::write(
        p("users/list.toml").to_path(dir.path()),
        "name = \"List users\"\nurl = \"{{baseUrl}}/theirs\"\n",
    )
    .unwrap();
    ws.reload_collection(c).unwrap();
    assert!(ws.tab(t).unwrap().conflict.is_some());
    let before_conflict = ws.write_generation(c);
    assert!(matches!(
        ws.begin_save(t),
        Err(WorkspaceError::ConflictPending)
    ));

    ws.force_close_tab(t);
    assert!(ws.begin_save(t).is_err());
    // Nothing was recorded as a write.
    assert_eq!(ws.write_generation(c), before_conflict);
}

#[test]
fn save_split_failure_keeps_the_tab_dirty() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_request(c, &p("users/list.toml")).unwrap();
    ws.update_draft(t, |r| r.url = "{{baseUrl}}/mine".into());
    let job = ws.begin_save(t).unwrap();
    // Someone else edits the file before the job writes.
    let file = p("users/list.toml").to_path(dir.path());
    fs::write(
        &file,
        "name = \"List users\"\nurl = \"{{baseUrl}}/theirs\"\n",
    )
    .unwrap();
    let done = std::thread::spawn(move || job.run()).join().unwrap();
    assert!(matches!(ws.finish_save(done), Err(WorkspaceError::Save(_))));
    assert!(ws.tab(t).unwrap().is_dirty());
    assert!(fs::read_to_string(&file).unwrap().contains("/theirs"));
}

#[test]
fn stale_save_is_refused_but_the_tab_follows_the_disk() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_request(c, &p("users/list.toml")).unwrap();
    let login = ws.open_request(c, &p("auth/login.toml")).unwrap();
    ws.update_draft(t, |r| r.url = "{{baseUrl}}/people".into());
    let job = ws.begin_save(t).unwrap();
    // Another write lands while the save is in flight.
    ws.update_draft(login, |r| r.url = "{{baseUrl}}/signin".into());
    ws.save_tab(login).unwrap();
    let generation = ws.write_generation(c);

    let done = std::thread::spawn(move || job.run()).join().unwrap();
    assert!(matches!(
        ws.finish_save(done),
        Err(WorkspaceError::StaleSave)
    ));
    // Finishing counts as a write too, so a reload that read the disk
    // before it is dropped.
    assert_eq!(ws.write_generation(c), generation + 1);
    // The collection is not installed: it predates the racing save, which is kept.
    let col = &ws.collection(c).unwrap().collection;
    assert_eq!(
        col.request(&p("users/list.toml")).unwrap().url,
        "{{baseUrl}}/users"
    );
    assert!(
        col.request(&p("auth/login.toml"))
            .unwrap()
            .url
            .ends_with("/signin")
    );
    // The write did land, so the tab records it as saved.
    assert!(!ws.tab(t).unwrap().is_dirty());

    // A reload brings the workspace in line without a conflict.
    ws.reload_collection(c).unwrap();
    let col = &ws.collection(c).unwrap().collection;
    assert_eq!(
        col.request(&p("users/list.toml")).unwrap().url,
        "{{baseUrl}}/people"
    );
    let tab = ws.tab(t).unwrap();
    assert!(tab.conflict.is_none());
    assert!(!tab.is_dirty());
}

#[test]
fn collections_revision_moves_with_collections_not_drafts() {
    let (dir, mut ws) = setup();
    let r0 = ws.collections_revision();
    let c = ws.open_collection(dir.path()).unwrap();
    let r1 = ws.collections_revision();
    assert_ne!(r0, r1);

    let t = ws.open_request(c, &p("users/list.toml")).unwrap();
    ws.update_draft(t, |r| r.url = "{{baseUrl}}/people".into());
    ws.activate_tab(t);
    assert_eq!(ws.collections_revision(), r1);

    ws.save_tab(t).unwrap();
    let r2 = ws.collections_revision();
    assert_ne!(r2, r1);
    ws.file_op(
        c,
        FileOp::CreateFolder {
            parent: RelPath::root(),
            name: "admin".into(),
        },
    )
    .unwrap();
    let r3 = ws.collections_revision();
    assert_ne!(r3, r2);
    ws.reload_collection(c).unwrap();
    let r4 = ws.collections_revision();
    assert_ne!(r4, r3);
    ws.force_close_collection(c);
    assert_ne!(ws.collections_revision(), r4);
}

#[test]
fn reload_loaded_before_a_save_finished_is_dropped() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_request(c, &p("users/list.toml")).unwrap();
    ws.update_draft(t, |r| r.url = "{{baseUrl}}/people".into());
    let job = ws.begin_save(t).unwrap();
    // A reload starts after `begin` and reads the disk before the job writes.
    let generation = ws.write_generation(c);
    let fresh = Collection::load(dir.path()).unwrap();
    let done = job.run();
    ws.finish_save(done).unwrap();
    assert!(!ws.apply_reload_if_current(c, fresh, generation).unwrap());
    let tab = ws.tab(t).unwrap();
    assert!(!tab.is_dirty() && tab.conflict.is_none());
    assert_eq!(tab.draft.url, "{{baseUrl}}/people");
    // The fingerprint still matches the disk: the next save goes through.
    ws.update_draft(t, |r| r.url = "{{baseUrl}}/folks".into());
    ws.save_tab(t).unwrap();
}

#[test]
fn reload_loaded_before_a_file_op_finished_is_dropped() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_request(c, &p("users/list.toml")).unwrap();
    let job = ws
        .begin_file_op(
            c,
            FileOp::Rename {
                path: p("users/list.toml"),
                new_name: "All Users".into(),
            },
        )
        .unwrap();
    let generation = ws.write_generation(c);
    let fresh = Collection::load(dir.path()).unwrap();
    let done = job.run();
    ws.finish_file_op(done).unwrap();
    assert!(!ws.apply_reload_if_current(c, fresh, generation).unwrap());
    let col = &ws.collection(c).unwrap().collection;
    assert!(col.request(&p("users/all-users.toml")).is_some());
    assert_eq!(ws.tab(t).unwrap().location, Some(p("users/all-users.toml")));
}

#[test]
fn stale_save_that_failed_reports_its_own_error() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_request(c, &p("users/list.toml")).unwrap();
    let login = ws.open_request(c, &p("auth/login.toml")).unwrap();
    ws.update_draft(t, |r| r.url = "{{baseUrl}}/mine".into());
    let job = ws.begin_save(t).unwrap();
    ws.update_draft(login, |r| r.url = "{{baseUrl}}/signin".into());
    ws.save_tab(login).unwrap();
    fs::write(
        p("users/list.toml").to_path(dir.path()),
        "name = \"List users\"\nurl = \"{{baseUrl}}/theirs\"\n",
    )
    .unwrap();
    let done = job.run();
    assert!(matches!(ws.finish_save(done), Err(WorkspaceError::Save(_))));
    assert!(ws.tab(t).unwrap().is_dirty());
}

#[test]
fn save_as_split_writes_off_thread_then_moves_the_tab() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.new_draft(c);
    ws.update_draft(t, |r| r.url = "https://example.com/ping".into());
    let before = ws.write_generation(c);
    let job = ws.begin_save_as(t, p("users/ping.toml")).unwrap();
    // `begin` records the write but touches no files.
    assert_eq!(ws.write_generation(c), before + 1);
    assert!(!p("users/ping.toml").to_path(dir.path()).exists());

    let done = std::thread::spawn(move || job.run()).join().unwrap();
    assert!(read(dir.path(), "users/ping.toml").contains("https://example.com/ping"));
    assert!(ws.tab(t).unwrap().location.is_none());

    ws.finish_save(done).unwrap();
    let tab = ws.tab(t).unwrap();
    assert_eq!(tab.location, Some(p("users/ping.toml")));
    assert!(!tab.is_dirty());
    let col = &ws.collection(c).unwrap().collection;
    assert!(col.request(&p("users/ping.toml")).is_some());

    // The next save goes through the fingerprint check.
    ws.update_draft(t, |r| r.url = "https://example.com/pong".into());
    ws.save_tab(t).unwrap();
    assert!(read(dir.path(), "users/ping.toml").contains("https://example.com/pong"));
}

#[test]
fn save_as_split_checks_before_and_never_overwrites() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.new_draft(c);
    let before = ws.write_generation(c);
    // A bad path is refused before anything is recorded.
    let bad = ws.begin_save_as(t, p("users/.hidden.toml"));
    assert!(
        matches!(&bad, Err(WorkspaceError::Io(e)) if e.kind() == std::io::ErrorKind::InvalidInput)
    );
    assert_eq!(ws.write_generation(c), before);

    // An existing file is found by the job, off the UI thread, and kept.
    let job = ws.begin_save_as(t, p("users/list.toml")).unwrap();
    let done = job.run();
    let err = ws.finish_save(done).unwrap_err();
    assert!(err.to_string().contains("already exists"), "{err}");
    assert!(read(dir.path(), "users/list.toml").contains("List users"));
    let tab = ws.tab(t).unwrap();
    assert!(tab.location.is_none());
    assert!(tab.is_dirty());
}

fn kv(name: &str, value: &str, enabled: bool) -> KeyValue {
    KeyValue {
        name: name.into(),
        value: value.into(),
        enabled,
    }
}

#[test]
fn url_edits_keep_path_param_values() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.new_draft(c);
    ws.set_draft_url(t, "/u/:i".into());
    ws.update_draft(t, |r| {
        r.path_params
            .iter_mut()
            .find(|k| k.name == "i")
            .unwrap()
            .value = "42".into()
    });
    ws.set_draft_url(t, "/u/:id".into());
    assert_eq!(
        ws.tab(t).unwrap().draft.path_params,
        vec![kv("id", "42", true)]
    );
    ws.set_draft_url(t, "/u/:id/p/:p".into());
    assert_eq!(
        ws.tab(t).unwrap().draft.path_params,
        vec![kv("id", "42", true), kv("p", "", true)]
    );
    ws.set_draft_url(t, "/u".into());
    assert!(ws.tab(t).unwrap().draft.path_params.is_empty());
    assert_eq!(ws.tab(t).unwrap().draft.url, "/u");
}

#[test]
fn same_url_keeps_mismatched_list() {
    let (dir, mut ws) = setup();
    fs::write(
        dir.path().join("users/odd.toml"),
        "name = \"Odd\"\nurl = \"/u/:id\"\n\n[path_params]\nextra = \"x\"\n",
    )
    .unwrap();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_request(c, &p("users/odd.toml")).unwrap();
    assert_eq!(
        ws.tab(t).unwrap().draft.path_params,
        vec![kv("extra", "x", true)]
    );
    ws.set_draft_url(t, "/u/:id".into());
    assert_eq!(
        ws.tab(t).unwrap().draft.path_params,
        vec![kv("extra", "x", true)]
    );
    assert!(!ws.tab(t).unwrap().is_dirty());
}

fn open_with_state(
    state: Option<&str>,
    order: Option<&str>,
) -> (TempDir, Workspace, Option<String>) {
    let (dir, mut ws) = setup();
    if let Some(state) = state {
        fs::create_dir_all(dir.path().join(".local")).unwrap();
        fs::write(dir.path().join(".local/state.toml"), state).unwrap();
    }
    if let Some(order) = order {
        let meta = format!(
            "environments = {order}\n{}",
            read(dir.path(), "collection.toml")
        );
        fs::write(dir.path().join("collection.toml"), meta).unwrap();
    }
    let c = ws.open_collection(dir.path()).unwrap();
    let active = ws.collection(c).unwrap().active_env.clone();
    (dir, ws, active)
}

#[test]
fn open_uses_remembered_env() {
    let (_dir, _ws, active) = open_with_state(Some("active_env = \"staging\"\n"), None);
    assert_eq!(active.as_deref(), Some("staging"));
}

#[test]
fn open_with_explicit_none() {
    let (_dir, _ws, active) = open_with_state(Some("active_env = \"\"\n"), None);
    assert_eq!(active, None);
}

#[test]
fn open_without_pref_uses_first_in_order() {
    let (_dir, _ws, active) = open_with_state(None, Some(r#"["staging", "local"]"#));
    assert_eq!(active.as_deref(), Some("staging"));
}

#[test]
fn open_with_gone_pref_falls_back() {
    let (_dir, _ws, active) = open_with_state(Some("active_env = \"prod\"\n"), None);
    assert_eq!(active.as_deref(), Some("local"));
}

#[test]
fn gone_pref_is_forgotten_so_a_later_namesake_is_not_activated() {
    let (dir, _ws, _) = open_with_state(Some("active_env = \"prod\"\n"), None);
    assert!(!read(dir.path(), ".local/state.toml").contains("prod"));
    // An environment that comes later with the remembered name is new.
    fs::copy(
        dir.path().join("environments/staging.toml"),
        dir.path().join("environments/prod.toml"),
    )
    .unwrap();
    let mut ws = Workspace::new(Settings::default());
    let c = ws.open_collection(dir.path()).unwrap();
    assert_eq!(
        ws.collection(c).unwrap().active_env.as_deref(),
        Some("local")
    );
}

#[test]
fn a_load_writes_nothing_and_only_a_new_open_forgets_a_gone_pref() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    // A gone pref on disk while open, as after its file was deleted outside.
    fs::create_dir_all(dir.path().join(".local")).unwrap();
    fs::write(
        dir.path().join(".local/state.toml"),
        "active_env = \"prod\"\n",
    )
    .unwrap();
    // The load runs off the UI thread, so a runtime save of the open
    // collection can land meanwhile: it must not write over that.
    let loaded = LoadedCollection::load(dir.path(), ws.settings().http_settings()).unwrap();
    assert_eq!(
        read(dir.path(), ".local/state.toml"),
        "active_env = \"prod\"\n"
    );
    // Already open: its own runtime saves are the newer, so none here.
    let (id, save) = ws.open_loaded(loaded);
    assert_eq!(id, c);
    assert!(save.is_none());

    // A new open forgets it, in a save written like any other.
    let mut fresh = Workspace::new(Settings::default());
    let loaded = LoadedCollection::load(dir.path(), fresh.settings().http_settings()).unwrap();
    let (c, save) = fresh.open_loaded(loaded);
    assert_eq!(
        fresh.collection(c).unwrap().active_env.as_deref(),
        Some("local")
    );
    save.expect("a gone pref is forgotten").run().unwrap();
    assert!(!read(dir.path(), ".local/state.toml").contains("prod"));
}

#[test]
fn pref_for_an_env_that_fails_to_load_is_kept() {
    let (dir, mut ws) = setup();
    fs::create_dir_all(dir.path().join(".local")).unwrap();
    fs::write(
        dir.path().join(".local/state.toml"),
        "active_env = \"staging\"\n",
    )
    .unwrap();
    fs::write(dir.path().join("environments/staging.toml"), "not = [toml").unwrap();
    let c = ws.open_collection(dir.path()).unwrap();
    assert_eq!(
        ws.collection(c).unwrap().active_env.as_deref(),
        Some("local")
    );
    assert!(read(dir.path(), ".local/state.toml").contains(r#"active_env = "staging""#));
}

#[test]
fn set_active_env_returns_save() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    ws.set_active_env(c, Some("staging".into()))
        .expect("a changed environment is saved")
        .run()
        .unwrap();
    assert!(read(dir.path(), ".local/state.toml").contains(r#"active_env = "staging""#));
    assert!(ws.set_active_env(c, Some("staging".into())).is_none());

    ws.set_active_env(c, None).unwrap().run().unwrap();
    assert!(read(dir.path(), ".local/state.toml").contains(r#"active_env = """#));
    let reopened = {
        let mut ws = Workspace::new(Settings::default());
        let c = ws.open_collection(dir.path()).unwrap();
        ws.collection(c).unwrap().active_env.clone()
    };
    assert_eq!(reopened, None);
}
