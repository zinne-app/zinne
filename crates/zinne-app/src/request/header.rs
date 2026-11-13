//! The row above the URL bar: where the open request lives, whether it has
//! unsaved edits, and its file actions.

use zinne_core::collection::RelPath;
use zinne_workspace::workspace::{TabId, Workspace};

use crate::model::parent_of;

/// What the header row shows for one request tab.
#[derive(Clone, Debug, PartialEq)]
pub struct Crumbs {
    pub collection: String,
    /// Each folder's last path component and its path, outermost first.
    pub folders: Vec<(String, RelPath)>,
    pub name: String,
    pub edited: bool,
    /// No file yet: Save reads "Save As…".
    pub draft: bool,
}

/// The header of tab `tab`; `None` for a runner or history tab, or an
/// unknown one.
pub fn crumbs(ws: &Workspace, tab: TabId) -> Option<Crumbs> {
    let t = ws.tab(tab)?;
    if t.runner.is_some() || t.history_entry.is_some() {
        return None;
    }
    let collection = ws.collection(t.collection)?.collection.meta.name.clone();
    let folder = match &t.location {
        Some(location) => parent_of(location),
        None => t.folder.clone().unwrap_or_else(RelPath::root),
    };
    let mut folders = Vec::new();
    let mut path = RelPath::root();
    for name in folder.components() {
        path = path.join(name);
        folders.push((name.to_string(), path.clone()));
    }
    Some(Crumbs {
        collection,
        folders,
        name: t.title(),
        edited: t.is_dirty(),
        draft: t.location.is_none(),
    })
}
