//! Environments: the switcher in the top bar and the Environments dialog
//! (its scope list and variables editor).

pub mod editor;
pub mod list;
pub mod switcher;

use zinne_workspace::workspace::{CollectionId, Workspace};

/// The collection environment and cookie commands act on: the active tab's,
/// or the first open one when no tab is open.
pub fn current_collection(ws: &Workspace) -> Option<CollectionId> {
    ws.active_tab()
        .and_then(|t| ws.tab(t))
        .map(|t| t.collection)
        .or_else(|| ws.collections().first().map(|c| c.id))
}
