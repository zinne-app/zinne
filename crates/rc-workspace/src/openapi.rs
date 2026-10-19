//! Syncing a collection with its OpenAPI spec (§8c): a read-only preview job
//! and an all-or-nothing Apply job, each split into a main-thread `begin`, an
//! off-thread `run` on owned data and (for Apply) a main-thread `finish`, like
//! the file operations.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rc_core::collection::{Collection, RelPath};
use rc_core::format::meta::OpenApiSource;
use rc_openapi::{ApplyError, ApplySummary, Choices, SyncPlan, apply_sync, plan_sync};

use crate::workspace::{CollectionId, Workspace, WorkspaceError, no_collection};

impl From<ApplyError> for WorkspaceError {
    fn from(e: ApplyError) -> Self {
        match e {
            ApplyError::Conflict(paths) => WorkspaceError::ApplyConflict(paths),
            ApplyError::Unreadable(paths) => WorkspaceError::ApplyUnreadable(paths),
            // Sorts a `ChangedOnDisk` from the rest.
            ApplyError::Io(e) => e.into(),
        }
    }
}

impl Workspace {
    /// The `[[openapi]]` entries of collection `c` (none for an unknown one).
    pub fn openapi_sources(&self, c: CollectionId) -> Vec<OpenApiSource> {
        self.collection(c)
            .map(|o| o.collection.meta.openapi.clone())
            .unwrap_or_default()
    }

    /// The spec path to offer: `source` resolved against the root (absolute stays absolute).
    pub fn openapi_source_path(&self, c: CollectionId, name: &str) -> Option<PathBuf> {
        let col = &self.collection(c)?.collection;
        let source = col.meta.openapi.iter().find(|s| s.name == name)?;
        Some(col.root.join(Path::new(&source.source)))
    }

    /// Read-only (R12): snapshot `Arc<Collection>`; no `note_write`. The
    /// preview runs outside the write queue and touches no files here.
    pub fn begin_openapi_preview(
        &self,
        c: CollectionId,
        name: &str,
        spec: PathBuf,
    ) -> Result<PreviewJob, WorkspaceError> {
        let open = self.collection(c).ok_or_else(|| no_collection(c))?;
        Ok(PreviewJob {
            c,
            collection: Arc::clone(&open.collection),
            name: name.to_string(),
            spec,
        })
    }

    /// Plan, apply and install a sync on the calling thread. The app runs the
    /// same steps split: [`Workspace::begin_openapi_apply`],
    /// [`ApplyJob::run`] off-thread, then [`Workspace::finish_openapi_apply`].
    pub fn apply_openapi_sync(
        &mut self,
        c: CollectionId,
        plan: SyncPlan,
        choices: Choices,
    ) -> Result<ApplySummary, WorkspaceError> {
        let done = self.begin_openapi_apply(c, plan, choices)?.run();
        self.finish_openapi_apply(done)
    }

    /// Snapshot what Apply needs, recording the write so an in-flight reload
    /// is recognised as stale. Touches no files.
    pub fn begin_openapi_apply(
        &mut self,
        c: CollectionId,
        plan: SyncPlan,
        choices: Choices,
    ) -> Result<ApplyJob, WorkspaceError> {
        self.note_write(c);
        let open = self.collection(c).ok_or_else(|| no_collection(c))?;
        Ok(ApplyJob {
            c,
            generation: open.write_generation,
            collection: Arc::clone(&open.collection),
            plan,
            choices,
        })
    }

    /// Not stale → install via `apply_reload` (tabs follow; dirty tabs get conflicts). Stale → `StaleApply`.
    /// Conflict → `ApplyConflict`, nothing installed. Either way the write generation moves.
    ///
    /// A conflicting or unreadable pre-check wrote nothing, so it installs
    /// nothing and the caller reloads. An I/O error partway is installed like
    /// a success: the job's collection records what was written. Stale means
    /// the workspace wrote files of the collection since the job began; the
    /// writes landed (R14) but the job's collection predates that write, so
    /// the app reloads instead. Touches no files.
    pub fn finish_openapi_apply(
        &mut self,
        done: ApplyDone,
    ) -> Result<ApplySummary, WorkspaceError> {
        let c = done.c;
        let open = self.collection_mut(c).ok_or_else(|| no_collection(c))?;
        let stale = open.write_generation != done.generation;
        // A reload that read the disk while the job ran must not apply.
        open.write_generation += 1;
        let result = match done.result {
            Err(e @ (ApplyError::Conflict(_) | ApplyError::Unreadable(_))) => {
                return Err(e.into());
            }
            result => result,
        };
        if stale {
            return Err(WorkspaceError::StaleApply);
        }
        self.apply_reload(c, done.collection)?;
        result.map_err(WorkspaceError::from)
    }

    /// Paths of `paths` that have an open tab with unsaved edits (R13).
    pub fn dirty_paths(&self, c: CollectionId, paths: &[RelPath]) -> Vec<RelPath> {
        paths
            .iter()
            .filter(|path| {
                self.tabs().iter().any(|t| {
                    t.collection == c && t.location.as_ref() == Some(*path) && t.is_dirty()
                })
            })
            .cloned()
            .collect()
    }
}

/// A sync preview snapshotted by [`Workspace::begin_openapi_preview`], ready
/// to run off the UI thread.
pub struct PreviewJob {
    c: CollectionId,
    collection: Arc<Collection>,
    name: String,
    spec: PathBuf,
}

impl PreviewJob {
    pub fn collection_id(&self) -> CollectionId {
        self.c
    }

    /// Read the snapshot and the new spec and plan the sync against the
    /// in-memory collection (R12). Writes nothing.
    pub fn run(self) -> Result<SyncPlan, WorkspaceError> {
        Ok(plan_sync(&self.collection, &self.name, &self.spec)?)
    }
}

/// An Apply snapshotted by [`Workspace::begin_openapi_apply`], ready to run
/// off the UI thread.
pub struct ApplyJob {
    c: CollectionId,
    generation: u64,
    collection: Arc<Collection>,
    plan: SyncPlan,
    choices: Choices,
}

/// What [`ApplyJob::run`] did, for [`Workspace::finish_openapi_apply`] to apply.
pub struct ApplyDone {
    c: CollectionId,
    generation: u64,
    collection: Collection,
    result: Result<ApplySummary, ApplyError>,
}

impl ApplyJob {
    /// Apply the plan to the disk and to an owned copy of the collection
    /// (copied here, off the UI thread).
    pub fn run(self) -> ApplyDone {
        let mut collection = Arc::unwrap_or_clone(self.collection);
        let result = apply_sync(&mut collection, &self.plan, &self.choices);
        ApplyDone {
            c: self.c,
            generation: self.generation,
            collection,
            result,
        }
    }
}

impl ApplyDone {
    pub fn collection_id(&self) -> CollectionId {
        self.c
    }
}
