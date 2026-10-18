//! Noticing changes on disk and folding them into the workspace. The app
//! polls [`DiskSnapshot::scan`] off the UI thread and, when the snapshot
//! changed, loads the collection off-thread and hands it to
//! [`Workspace::apply_reload`]. Tabs with unsaved edits get a [`Conflict`]
//! that [`Workspace::resolve_conflict`] settles.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

use rc_core::collection::Collection;

use crate::workspace::{
    CollectionId, Conflict, TabId, Workspace, WorkspaceError, no_collection, no_tab,
};

/// Written on every run that captures a value; never a reason to reload.
const STATE_FILE: &str = ".local/state.toml";

/// The modification time and length of every file under a collection root.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct DiskSnapshot {
    /// Relative path (`/`-separated) → (mtime, len).
    files: BTreeMap<String, (Option<SystemTime>, u64)>,
}

impl DiskSnapshot {
    /// Record all files under `root`, skipping `.git/` and `.local/state.toml`.
    /// Symlinked directories are not followed. Unreadable entries are left out.
    pub fn scan(root: &Path) -> DiskSnapshot {
        let mut snapshot = DiskSnapshot::default();
        snapshot.walk(root, "");
        snapshot
    }

    fn walk(&mut self, dir: &Path, prefix: &str) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name == ".git" {
                continue;
            }
            let rel = format!("{prefix}{name}");
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                self.walk(&entry.path(), &format!("{rel}/"));
            } else if rel != STATE_FILE
                && let Ok(meta) = entry.metadata()
            {
                self.files.insert(rel, (meta.modified().ok(), meta.len()));
            }
        }
    }

    /// Whether `newer` differs from this snapshot in any file.
    pub fn changed(&self, newer: &DiskSnapshot) -> bool {
        self != newer
    }
}

/// How the user settles a tab's [`Conflict`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    KeepMine,
    TakeDisk,
}

impl Workspace {
    /// Load collection `c` from disk again and apply it with
    /// [`Workspace::apply_reload`]. This reads the disk on the calling thread;
    /// UI callers run `Collection::load` off-thread and call `apply_reload`.
    pub fn reload_collection(&mut self, c: CollectionId) -> Result<(), WorkspaceError> {
        let root = self
            .collection(c)
            .ok_or_else(|| no_collection(c))?
            .collection
            .root
            .clone();
        let fresh = Collection::load(&root)?;
        self.apply_reload(c, fresh)
    }

    /// Replace collection `c` with `fresh` (already loaded from disk) and bring
    /// its tabs in line; touches no files, so it is safe on the UI thread.
    /// Runtime values and the cookie jar are kept; environments, secrets and
    /// problems come from `fresh`. The active environment is kept if it still
    /// exists, otherwise the first one becomes active. For each tab with a file:
    /// - file gone: a dirty tab gets `Conflict::Deleted`; a clean one becomes
    ///   an unsaved draft (no location, nothing saved) with the same content;
    /// - disk equals `saved`: nothing changes (a stale conflict is cleared);
    /// - disk differs, tab clean: the tab takes the disk version;
    /// - disk differs, tab dirty: the tab gets `Conflict::Changed`.
    ///
    /// A file that is now malformed is listed in `problems` and its tabs are
    /// left alone.
    pub fn apply_reload(
        &mut self,
        c: CollectionId,
        fresh: Collection,
    ) -> Result<(), WorkspaceError> {
        let open = self.collection_mut(c).ok_or_else(|| no_collection(c))?;
        let env_kept = open
            .active_env
            .as_ref()
            .is_some_and(|name| fresh.environments.iter().any(|e| &e.name == name));
        if !env_kept {
            open.active_env = fresh.environments.first().map(|e| e.name.clone());
        }
        // A new Arc: runs in flight keep the snapshot they started with.
        open.collection = Arc::new(fresh);
        let col = Arc::clone(&open.collection);

        for t in self.tabs_mut().filter(|t| t.collection == c) {
            let Some(location) = &t.location else {
                continue;
            };
            match col.request(location) {
                Some(disk) if t.saved.as_ref() == Some(disk) => t.conflict = None,
                Some(disk) if !t.is_dirty() => {
                    t.saved = Some(disk.clone());
                    t.draft = disk.clone();
                    t.conflict = None;
                    t.force_next_save = false;
                }
                Some(disk) => {
                    t.conflict = Some(Conflict::Changed { disk: disk.clone() });
                }
                None if col.problems.iter().any(|p| &p.path == location) => {}
                None if t.is_dirty() => t.conflict = Some(Conflict::Deleted),
                None => {
                    t.location = None;
                    t.saved = None;
                    t.conflict = None;
                }
            }
        }
        Ok(())
    }

    /// Settle the tab's conflict. `TakeDisk` replaces the draft with the disk
    /// version (closing the tab if the file was deleted). `KeepMine` keeps the
    /// draft and lets the next save overwrite the file once. No-op without a
    /// conflict.
    pub fn resolve_conflict(&mut self, tab: TabId, how: Resolution) -> Result<(), WorkspaceError> {
        let t = self.tab_mut(tab).ok_or_else(|| no_tab(tab))?;
        let Some(conflict) = t.conflict.take() else {
            return Ok(());
        };
        match (how, conflict) {
            (Resolution::TakeDisk, Conflict::Changed { disk }) => {
                t.saved = Some(disk.clone());
                t.draft = disk;
                t.force_next_save = false;
            }
            (Resolution::TakeDisk, Conflict::Deleted) => self.force_close_tab(tab),
            (Resolution::KeepMine, Conflict::Changed { disk }) => {
                t.saved = Some(disk);
                t.force_next_save = true;
            }
            (Resolution::KeepMine, Conflict::Deleted) => {
                t.saved = None;
                t.force_next_save = true;
            }
        }
        Ok(())
    }
}
