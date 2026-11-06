mod common;

use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use zinne_core::collection::RelPath;
use zinne_core::runtime::RuntimeVars;
use zinne_workspace::runner::{RunOptions, RunSnapshot, RunSteps, RunnerState};
use zinne_workspace::settings::Settings;
use zinne_workspace::workspace::{CloseOutcome, FileOp, TabId, Workspace};

fn p(s: &str) -> RelPath {
    RelPath::from(s)
}

fn setup() -> (TempDir, Workspace) {
    let dir = TempDir::new().unwrap();
    common::copy_fixture(dir.path());
    (dir, Workspace::new(Settings::default()))
}

fn running(ws: &mut Workspace, tab: TabId) -> CancellationToken {
    let token = CancellationToken::new();
    ws.runner_mut(tab).unwrap().state = RunnerState::Running {
        run_id: 1,
        cancel: token.clone(),
        steps: RunSteps::default(),
        total: 1,
        skipped: vec![],
        snapshot: Box::new(RunSnapshot::new(
            RunOptions::default(),
            RuntimeVars::default(),
            None,
        )),
    };
    token
}

#[test]
fn open_runner_activates() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_runner(c, p("users"));
    assert_eq!(ws.active_tab(), Some(t));
    assert_eq!(ws.runner(t).unwrap().folder, p("users"));
    assert_eq!(ws.tab(t).unwrap().title(), "Run: users");
}

#[test]
fn runner_tab_never_dirty() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_runner(c, p("users"));
    ws.update_draft(t, |r| r.name = "edited".into());
    assert_ne!(ws.tab(t).unwrap().draft.name, "");
    assert!(!ws.tab(t).unwrap().is_dirty());
    assert!(!ws.dirty_tabs().contains(&t));
}

#[test]
fn open_runner_twice_focuses() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let a = ws.open_runner(c, p("users"));
    let other = ws.open_runner(c, p("auth"));
    assert_ne!(a, other);
    let n = ws.tabs().len();
    assert_eq!(ws.open_runner(c, p("users")), a);
    assert_eq!(ws.tabs().len(), n);
    assert_eq!(ws.active_tab(), Some(a));
}

#[test]
fn root_runner_title_uses_collection_name() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let name = ws.collection(c).unwrap().collection.meta.name.clone();
    let t = ws.open_runner(c, RelPath::root());
    assert_eq!(ws.tab(t).unwrap().title(), format!("Run: {name}"));
}

#[test]
fn runner_tab_not_dirty() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_runner(c, p("users"));
    assert!(!ws.tab(t).unwrap().is_dirty());
    assert_eq!(ws.close_tab(t), CloseOutcome::Closed);
    assert!(ws.tab(t).is_none());
}

#[test]
fn runner_tab_has_no_history_owner() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_runner(c, p("users"));
    assert!(ws.tab(t).unwrap().history_owner().is_none());
}

#[test]
fn start_run_refuses_runner_tab() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_runner(c, p("users"));
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    assert!(ws.start_run(t, rt.handle()).is_none());
}

#[test]
fn runner_follows_folder_rename() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_runner(c, p("users"));
    ws.file_op(
        c,
        FileOp::Rename {
            path: p("users"),
            new_name: "people".into(),
        },
    )
    .unwrap();
    assert_eq!(ws.runner(t).unwrap().folder, p("people"));
    assert_eq!(ws.tab(t).unwrap().title(), "Run: people");
    assert!(!ws.tab(t).unwrap().is_dirty());
}

#[test]
fn runner_rename_matches_path_segments_not_string_prefix() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let sibling = ws.open_runner(c, p("users2"));
    ws.file_op(
        c,
        FileOp::Rename {
            path: p("users"),
            new_name: "people".into(),
        },
    )
    .unwrap();
    assert_eq!(ws.runner(sibling).unwrap().folder, p("users2"));
}

#[test]
fn runner_closes_on_folder_delete() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_runner(c, p("auth"));
    let keep = ws.open_runner(c, p("users"));
    ws.file_op(c, FileOp::Delete { path: p("auth") }).unwrap();
    assert!(ws.tab(t).is_none());
    assert!(ws.tab(keep).is_some());
}

#[test]
fn close_collection_closes_runner() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_runner(c, p("users"));
    ws.force_close_collection(c);
    assert!(ws.tab(t).is_none());
}

#[test]
fn close_running_runner_cancels() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_runner(c, p("users"));
    let token = running(&mut ws, t);
    ws.force_close_tab(t);
    assert!(token.is_cancelled());
}

#[test]
fn close_tab_on_running_runner_cancels() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_runner(c, p("users"));
    let token = running(&mut ws, t);
    assert_eq!(ws.close_tab(t), CloseOutcome::Closed);
    assert!(token.is_cancelled());
}

#[test]
fn runner_tab_refuses_save_and_writes_nothing() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_runner(c, p("users"));
    assert!(ws.begin_save(t).is_err());
    assert!(ws.begin_save_as(t, p("users/new.toml")).is_err());
    assert!(!p("users/new.toml").to_path(dir.path()).exists());
    assert!(ws.tab(t).unwrap().location.is_none());
}

fn csv(dir: &TempDir, name: &str, text: &str) -> std::path::PathBuf {
    let path = dir.path().join(name);
    std::fs::write(&path, text).unwrap();
    path
}

#[test]
fn set_run_data_sets_iterations() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_runner(c, p("users"));
    ws.set_run_data(t, Some(csv(&dir, "d.csv", "u\n1\n2\n3\n")));
    let r = ws.runner(t).unwrap();
    assert_eq!(r.options.iterations, 3);
    assert!(r.data.as_ref().unwrap().loaded.is_ok());
    ws.set_run_data(t, None);
    let r = ws.runner(t).unwrap();
    assert!(r.data.is_none());
    assert_eq!(r.options.iterations, 3);
}

#[test]
fn set_run_data_invalid_keeps_error() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.open_runner(c, p("users"));
    ws.set_run_data(t, Some(csv(&dir, "d.csv", "a,b\n1,2,3\n")));
    let r = ws.runner(t).unwrap();
    assert_eq!(
        r.data
            .as_ref()
            .unwrap()
            .loaded
            .as_ref()
            .err()
            .map(String::as_str),
        Some("row 1 has 3 values but the header has 2")
    );
    assert_eq!(r.options.iterations, 1);
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    assert!(ws.start_collection_run(t, rt.handle()).is_none());
}
