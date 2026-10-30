mod common;

use std::collections::HashSet;
use std::fs;

use tempfile::TempDir;
use zinne_core::collection::RelPath;
use zinne_workspace::commands::{COMMANDS, CommandId, match_commands};
use zinne_workspace::finder::find_requests;
use zinne_workspace::settings::Settings;
use zinne_workspace::workspace::Workspace;

fn setup() -> (TempDir, Workspace) {
    let dir = TempDir::new().unwrap();
    common::copy_fixture(dir.path());
    // The fixture names this request "Get user"; the finder matches labels, so
    // give it a name `gbi` can hit.
    let file = RelPath::from("users/get-by-id.toml").to_path(dir.path());
    let text = fs::read_to_string(&file).unwrap();
    fs::write(&file, text.replace("Get user", "Get by id")).unwrap();
    let mut ws = Workspace::new(Settings::default());
    ws.open_collection(dir.path()).unwrap();
    (dir, ws)
}

#[test]
fn finder_fuzzy_ranks_and_indices() {
    let (_dir, ws) = setup();
    let hits = find_requests(&ws, "gbi", 10);
    let first = &hits[0];
    assert_eq!(first.path.as_str(), "users/get-by-id.toml");
    assert_eq!(first.label, "users · Get by id");
    assert_eq!(first.method, "GET");
    let chars: Vec<char> = first.label.chars().collect();
    let picked: Vec<char> = first.indices.iter().map(|&i| chars[i]).collect();
    assert_eq!(picked, ['G', 'b', 'i']);
}

#[test]
fn finder_empty_query_lists_all() {
    let (_dir, ws) = setup();
    let hits = find_requests(&ws, "", 100);
    let paths: Vec<&str> = hits.iter().map(|h| h.path.as_str()).collect();
    assert_eq!(paths.len(), 5, "{paths:?}");
    assert!(hits.iter().all(|h| h.indices.is_empty()));
    assert_eq!(find_requests(&ws, "", 2).len(), 2);
    assert!(find_requests(&ws, "zzzzqq", 10).is_empty());
}

#[test]
fn commands_table_complete() {
    for id in CommandId::ALL {
        assert_eq!(
            COMMANDS.iter().filter(|c| c.id == id).count(),
            1,
            "{id:?} must appear exactly once"
        );
    }
    assert_eq!(COMMANDS.len(), CommandId::ALL.len());
    let titles: HashSet<_> = COMMANDS.iter().map(|c| c.title).collect();
    assert_eq!(titles.len(), COMMANDS.len(), "titles are unique");
}

#[test]
fn command_keys_and_match() {
    let by = |id| COMMANDS.iter().find(|c| c.id == id).unwrap();
    assert_eq!(by(CommandId::Send).key_linux, Some("ctrl-enter"));
    assert_eq!(by(CommandId::NextTab).key_mac, Some("ctrl-tab"));
    assert_eq!(by(CommandId::Cancel).context, Some("RequestTab"));
    assert_eq!(by(CommandId::MoveItemUp).context, Some("Sidebar"));
    assert_eq!(by(CommandId::ThemeMocha).key_mac, None);
    let hits = match_commands("toggle sidebar");
    assert_eq!(hits[0].0, CommandId::ToggleSidebar);
    assert_eq!(match_commands("").len(), COMMANDS.len());
}

/// The fixture as shipped: `users/get-by-id.toml` is named "Get user".
fn setup_raw() -> (TempDir, Workspace) {
    let dir = TempDir::new().unwrap();
    common::copy_fixture(dir.path());
    let mut ws = Workspace::new(Settings::default());
    ws.open_collection(dir.path()).unwrap();
    (dir, ws)
}

#[test]
fn finder_matches_file_stem() {
    let (_dir, ws) = setup_raw();
    let hits = find_requests(&ws, "getbyid", 10);
    assert_eq!(hits[0].path.as_str(), "users/get-by-id.toml");
    assert_eq!(hits[0].label, "users · Get user");
    assert!(hits[0].indices.is_empty());
}

#[test]
fn finder_label_match_keeps_indices() {
    let (_dir, ws) = setup_raw();
    let hits = find_requests(&ws, "get user", 10);
    let first = &hits[0];
    assert_eq!(first.path.as_str(), "users/get-by-id.toml");
    let chars: Vec<char> = first.label.chars().collect();
    let picked: String = first.indices.iter().map(|&i| chars[i]).collect();
    assert_eq!(picked, "Get user");
}

#[test]
fn finder_no_duplicate_hits() {
    let (_dir, ws) = setup_raw();
    // "get" matches both the label and the stem of users/get-by-id.toml.
    let hits = find_requests(&ws, "get", 100);
    let mut paths: Vec<&str> = hits.iter().map(|h| h.path.as_str()).collect();
    let n = paths.len();
    paths.sort();
    paths.dedup();
    assert_eq!(paths.len(), n, "{paths:?}");
}

#[test]
fn palette_finds_renamed_commands() {
    for (query, id) in [
        ("cookies", CommandId::ShowCookies),
        ("latest", CommandId::BackToLatest),
    ] {
        assert_eq!(match_commands(query)[0].0, id, "{query}");
    }
    // `environment` ties Switch, Edit and Import Postman Environment; ties
    // keep table order, so Edit is near the top, not first.
    let top: Vec<_> = match_commands("environment")
        .iter()
        .take(3)
        .map(|m| m.0)
        .collect();
    assert!(top.contains(&CommandId::EditEnvironment), "{top:?}");
    let titles: Vec<&str> = COMMANDS.iter().map(|c| c.title).collect();
    for title in [
        "Save As…",
        "Open Collection…",
        "Edit Environments…",
        "Cookies…",
        "Clear All History…",
        "Back to Latest",
    ] {
        assert!(titles.contains(&title), "{title}");
    }
}
