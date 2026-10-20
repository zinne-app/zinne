//! Importing Postman environments into an open collection, in begin / run /
//! finish form like the other disk operations.

use std::io;
use std::sync::Arc;

use zinne_core::collection::Collection;
use zinne_postman::{EnvImport, EnvImportSummary};

use crate::workspace::{CollectionId, Workspace, WorkspaceError, no_collection};

impl Workspace {
    /// Snapshot the collection for an environment import, recording the write
    /// so an in-flight reload is recognised as stale. Touches no files.
    pub fn begin_postman_env_import(
        &mut self,
        c: CollectionId,
        plan: Arc<EnvImport>,
    ) -> Result<EnvImportJob, WorkspaceError> {
        if self.collection(c).is_none() {
            return Err(no_collection(c));
        }
        self.note_write(c);
        let open = self.collection(c).expect("checked");
        Ok(EnvImportJob {
            c,
            generation: open.write_generation,
            collection: Collection::clone(&open.collection),
            plan,
        })
    }

    /// Not stale: install the job's collection. Stale: the job's collection
    /// predates a later write and is not installed, and a success reports
    /// [`WorkspaceError::StaleEnvImport`] with its summary (the writes landed);
    /// the app reloads. A failure reports its own error, and installs the
    /// job's collection unless stale, since `apply` leaves it consistent with
    /// the files already written. The active environment never changes, and
    /// the write generation moves. Touches no files.
    pub fn finish_postman_env_import(
        &mut self,
        done: EnvImportDone,
    ) -> Result<EnvImportSummary, WorkspaceError> {
        let open = self
            .collection_mut(done.c)
            .ok_or_else(|| no_collection(done.c))?;
        let stale = open.write_generation != done.generation;
        // A reload that read the disk while the job ran must not apply.
        open.write_generation += 1;
        if !stale {
            open.collection = Arc::new(done.collection);
        }
        match done.result {
            Ok(summary) if stale => Err(WorkspaceError::StaleEnvImport(summary)),
            result => result.map_err(WorkspaceError::from),
        }
    }

    /// Run an environment import on the calling thread. The app runs the same
    /// steps split, through the disk queue.
    pub fn import_postman_environments(
        &mut self,
        c: CollectionId,
        plan: Arc<EnvImport>,
    ) -> Result<EnvImportSummary, WorkspaceError> {
        let done = self.begin_postman_env_import(c, plan)?.run();
        self.finish_postman_env_import(done)
    }
}

/// An environment import snapshotted by
/// [`Workspace::begin_postman_env_import`], ready to run off the UI thread.
pub struct EnvImportJob {
    c: CollectionId,
    generation: u64,
    collection: Collection,
    plan: Arc<EnvImport>,
}

impl EnvImportJob {
    /// Write the environments. Touches only the collection's files; off the UI thread.
    pub fn run(mut self) -> EnvImportDone {
        let result = self.plan.apply(&mut self.collection);
        EnvImportDone {
            c: self.c,
            generation: self.generation,
            collection: self.collection,
            result,
        }
    }
}

/// A finished [`EnvImportJob`], for [`Workspace::finish_postman_env_import`].
pub struct EnvImportDone {
    c: CollectionId,
    generation: u64,
    collection: Collection,
    result: io::Result<EnvImportSummary>,
}

impl EnvImportDone {
    pub fn collection_id(&self) -> CollectionId {
        self.c
    }
}
