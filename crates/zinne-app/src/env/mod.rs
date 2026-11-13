//! Environments: the switcher in the top bar and the Environments dialog
//! (its scope list and variables editor).

pub mod editor;
pub mod list;
pub mod preview;
pub mod switcher;

use zinne_workspace::workspace::{CollectionId, Workspace};

use crate::env::editor::EnvEditor;

/// The collection environment and cookie commands act on: the active tab's,
/// or the first open one when no tab is open.
pub fn current_collection(ws: &Workspace) -> Option<CollectionId> {
    ws.active_tab()
        .and_then(|t| ws.tab(t))
        .map(|t| t.collection)
        .or_else(|| ws.collections().first().map(|c| c.id))
}

/// The environment Rename, Duplicate and Delete Environment act on: the one
/// selected in the open Environments dialog, otherwise the current
/// collection's active environment, if it exists.
pub fn env_target(ws: &Workspace, editor: Option<&EnvEditor>) -> Option<String> {
    if let Some(editor) = editor {
        return editor.selected_env();
    }
    let open = ws.collection(current_collection(ws)?)?;
    let active = open.active_env.as_deref()?;
    open.collection
        .environments
        .iter()
        .any(|e| e.name == active)
        .then(|| active.to_string())
}
