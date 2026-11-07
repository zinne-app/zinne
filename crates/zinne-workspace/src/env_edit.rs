//! Editing collection and environment variables, and `{{var}}` chips.

use std::io;
use std::ops::Range;
use std::sync::Arc;

use indexmap::IndexMap;
use zinne_core::collection::{Collection, EnvNameTaken, RelPath};
use zinne_core::format::meta::{CollectionMeta, Environment};
use zinne_core::runtime::{ActiveEnvPref, RuntimeVars};
use zinne_core::vars::{VarContext, VarSource, var_refs};

use crate::runs::RuntimeSave;
use crate::workspace::{CollectionId, TabId, Workspace, WorkspaceError, no_collection};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvRow {
    pub name: String,
    pub value: String,
    pub secret: bool,
    /// The value a run has overridden it with, if any.
    pub runtime_override: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VarScope {
    Collection,
    Environment(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VarChip {
    pub name: String,
    /// Byte range of the whole `{{…}}`.
    pub range: Range<usize>,
    pub value: Option<String>,
    pub source: Option<VarSource>,
    /// The active environment declares the name secret, so the UI masks its
    /// value whichever layer resolved it.
    pub secret: bool,
}

/// Why a proposed environment name is refused; `Display` is the copy the UI
/// shows under the name field.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum EnvNameError {
    #[error("Enter a name.")]
    Empty,
    #[error("Names can't contain / or \\ or start with a dot.")]
    Invalid,
    /// An environment already has the name, ignoring case.
    #[error("An environment named “{0}” already exists.")]
    Taken(String),
    /// Only local secrets of an earlier environment have the name, ignoring
    /// case; it holds their name as spelled on disk.
    #[error("Leftover files for “{0}” exist from an earlier environment.")]
    Leftovers(String),
}

/// `name` trimmed, once it is a usable name for an environment other than
/// `ignoring`.
fn checked_env_name(
    col: &Collection,
    name: &str,
    ignoring: Option<&str>,
) -> Result<String, EnvNameError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(EnvNameError::Empty);
    }
    if Collection::environment_file(name).is_err() {
        return Err(EnvNameError::Invalid);
    }
    match col.env_name_taken(name, ignoring) {
        Some(EnvNameTaken::Environment) => Err(EnvNameError::Taken(name.to_string())),
        Some(EnvNameTaken::Leftovers(stem)) => Err(EnvNameError::Leftovers(stem)),
        None => Ok(name.to_string()),
    }
}

/// The default name for a copy of `source`: `<source> copy`, or the first
/// free `<source> copy N` from 2.
pub fn duplicate_name(col: &Collection, source: &str) -> String {
    let free = |name: &str| col.env_name_taken(name, None).is_none();
    let first = format!("{source} copy");
    if free(&first) {
        return first;
    }
    (2..)
        .map(|n| format!("{source} copy {n}"))
        .find(|name| free(name))
        .expect("an unbounded range has a free name")
}

fn unknown_env(name: &str) -> WorkspaceError {
    WorkspaceError::Io(io::Error::new(
        io::ErrorKind::NotFound,
        format!("no environment `{name}`"),
    ))
}

impl Workspace {
    /// Rows for one scope. Secret rows take their value from the secrets file
    /// (empty when missing).
    pub fn env_rows(&self, c: CollectionId, scope: &VarScope) -> Vec<EnvRow> {
        let Some(open) = self.collection(c) else {
            return Vec::new();
        };
        let col = &open.collection;
        match scope {
            VarScope::Collection => col
                .meta
                .vars
                .iter()
                .map(|(name, value)| EnvRow {
                    name: name.clone(),
                    value: value.clone(),
                    secret: false,
                    runtime_override: open.runtime.collection.get(name).cloned(),
                })
                .collect(),
            VarScope::Environment(env) => {
                let Some(environment) = col.environments.iter().find(|e| &e.name == env) else {
                    return Vec::new();
                };
                let secrets = col.secrets.get(env);
                let runtime = open.runtime.env_vars(env);
                let row = |name: &String, value: String, secret: bool| EnvRow {
                    name: name.clone(),
                    value,
                    secret,
                    runtime_override: runtime.and_then(|r| r.get(name)).cloned(),
                };
                let mut rows: Vec<EnvRow> = environment
                    .vars
                    .iter()
                    .filter(|(name, _)| !environment.secret_names.contains(name))
                    .map(|(name, value)| row(name, value.clone(), false))
                    .collect();
                for name in &environment.secret_names {
                    let value = secrets.and_then(|s| s.get(name)).cloned();
                    rows.push(row(name, value.unwrap_or_default(), true));
                }
                rows
            }
        }
    }

    /// Set a variable, writing the file that owns it (a secret goes to the
    /// secrets file, never to `environments/`), then drop its runtime override.
    /// Touches the disk on the calling thread: the app runs the same steps
    /// split, [`Workspace::begin_env_edit`], [`EnvEditJob::run`] off-thread,
    /// [`Workspace::finish_env_edit`], then the returned [`RuntimeSave`].
    pub fn set_var(
        &mut self,
        c: CollectionId,
        scope: &VarScope,
        name: &str,
        value: String,
    ) -> Result<(), WorkspaceError> {
        self.env_edit(
            c,
            EnvEdit::SetVar {
                scope: scope.clone(),
                name: name.to_string(),
                value,
            },
        )
    }

    pub fn remove_var(
        &mut self,
        c: CollectionId,
        scope: &VarScope,
        name: &str,
    ) -> Result<(), WorkspaceError> {
        self.env_edit(
            c,
            EnvEdit::RemoveVar {
                scope: scope.clone(),
                name: name.to_string(),
            },
        )
    }

    /// Move `name`'s value between the environment file and the secrets file.
    /// The environment file keeps the name in `secrets = [..]` without a value.
    pub fn set_secret(
        &mut self,
        c: CollectionId,
        env: &str,
        name: &str,
        secret: bool,
    ) -> Result<(), WorkspaceError> {
        self.env_edit(
            c,
            EnvEdit::SetSecret {
                env: env.to_string(),
                name: name.to_string(),
                secret,
            },
        )
    }

    /// Add (or set) a secret variable of `env`: its value goes to the
    /// secrets file only, and the environment file lists the name in
    /// `secrets = [..]`, never with its value.
    pub fn add_secret(
        &mut self,
        c: CollectionId,
        env: &str,
        name: &str,
        value: String,
    ) -> Result<(), WorkspaceError> {
        self.env_edit(
            c,
            EnvEdit::AddSecret {
                env: env.to_string(),
                name: name.to_string(),
                value,
            },
        )
    }

    /// Drop one runtime override; with `env` `None`, from the collection set.
    pub fn clear_runtime_var(
        &mut self,
        c: CollectionId,
        env: Option<&str>,
        name: &str,
    ) -> io::Result<()> {
        self.runtime_edit(
            c,
            EnvEdit::ClearRuntimeVar {
                env: env.map(str::to_string),
                name: name.to_string(),
            },
        )
    }

    pub fn clear_runtime_env(&mut self, c: CollectionId, env: &str) -> io::Result<()> {
        self.runtime_edit(
            c,
            EnvEdit::ClearRuntime {
                env: Some(env.to_string()),
            },
        )
    }

    /// Run `edit` start to finish on the calling thread, saving the runtime
    /// values it changes, as the app does across threads.
    pub fn apply_env_edit(&mut self, c: CollectionId, edit: EnvEdit) -> Result<(), WorkspaceError> {
        self.env_edit(c, edit)
    }

    /// Run `edit` start to finish on the calling thread.
    fn env_edit(&mut self, c: CollectionId, edit: EnvEdit) -> Result<(), WorkspaceError> {
        let done = self.begin_env_edit(c, edit)?.run();
        let (result, save) = self.finish_env_edit(done);
        if let Some(save) = save {
            save.run()?;
        }
        result
    }

    /// [`Workspace::env_edit`] for an edit of runtime values only, which
    /// does nothing on a closed collection.
    fn runtime_edit(&mut self, c: CollectionId, edit: EnvEdit) -> io::Result<()> {
        if self.collection(c).is_none() {
            return Ok(());
        }
        self.env_edit(c, edit).map_err(|e| match e {
            WorkspaceError::Io(e) => e,
            e => io::Error::other(e.to_string()),
        })
    }

    /// Plan `edit` on collection `c` from its current files, recording the
    /// write so an in-flight reload is recognised as stale. An edit of runtime
    /// values only writes no collection file and records nothing. Refuses an
    /// unknown environment. Touches no files.
    pub fn begin_env_edit(
        &mut self,
        c: CollectionId,
        edit: EnvEdit,
    ) -> Result<EnvEditJob, WorkspaceError> {
        let open = self.collection(c).ok_or_else(|| no_collection(c))?;
        let (writes, clear) = plan(&open.collection, edit)?;
        let collection = if writes.is_empty() {
            None
        } else {
            self.note_write(c);
            Some(Arc::clone(&self.collection(c).expect("checked").collection))
        };
        Ok(EnvEditJob {
            c,
            generation: self.write_generation(c),
            collection,
            writes,
            clear,
        })
    }

    /// Install the collection an [`EnvEditJob`] wrote through, then drop the
    /// runtime overrides the edit replaces and follow a renamed or deleted
    /// active environment. Returns the edit's result and, when runtime
    /// values changed, the snapshot to write to `.local/state.toml` (off the
    /// UI thread, in order with other runtime saves). Touches no files.
    ///
    /// Refused with [`WorkspaceError::StaleEnvEdit`] when the workspace wrote
    /// files of the collection since the job began: the job's collection
    /// predates that write, so it is not installed and the app reloads the
    /// collection. The write did land, so the overrides are still dropped. A
    /// failed write reports its own error and changes no runtime value.
    /// Either way the write generation moves, so a reload that loaded while
    /// the job ran is recognised as stale.
    pub fn finish_env_edit(
        &mut self,
        done: EnvEditDone,
    ) -> (Result<(), WorkspaceError>, Option<RuntimeSave>) {
        let Some(open) = self.collection_mut(done.c) else {
            return (Err(no_collection(done.c)), None);
        };
        let mut stale = false;
        if let Some(collection) = done.collection {
            stale = open.write_generation != done.generation;
            if !stale {
                // Installed even on failure: a later file may have failed
                // after an earlier one was written.
                open.collection = Arc::new(collection);
            }
            open.write_generation += 1;
        }
        if let Err(e) = done.result {
            return (Err(e), None);
        }
        let save = done.clear.and_then(|clear| {
            let before = open.runtime.clone();
            clear.apply(&mut open.runtime, &mut open.active_env);
            (open.runtime != before).then(|| RuntimeSave {
                root: open.collection.root.clone(),
                runtime: open.runtime.clone(),
            })
        });
        let result = if stale {
            Err(WorkspaceError::StaleEnvEdit)
        } else {
            Ok(())
        };
        (result, save)
    }

    /// One chip per `{{name}}` in `text`, resolved against the tab's collection
    /// and its active environment.
    pub fn var_chips(&self, tab: TabId, text: &str) -> Vec<VarChip> {
        let Some(open) = self.tab(tab).and_then(|t| self.collection(t.collection)) else {
            return Vec::new();
        };
        let ctx = VarContext::new(&open.collection, open.active_env.as_deref(), &open.runtime);
        var_refs(text)
            .into_iter()
            .map(|(range, name)| {
                let found = ctx.lookup(&name);
                VarChip {
                    // Declared secret, whichever layer (a capture, say) resolved it.
                    secret: matches!(&found, Some((_, s)) if *s != VarSource::Dynamic)
                        && ctx.is_secret(&name),
                    source: found.as_ref().map(|(_, s)| *s),
                    value: found.map(|(v, _)| v),
                    name,
                    range,
                }
            })
            .collect()
    }
}

fn apply(vars: &mut IndexMap<String, String>, name: &str, value: Option<String>) {
    match value {
        Some(v) => {
            vars.insert(name.to_string(), v);
        }
        None => {
            vars.shift_remove(name);
        }
    }
}

/// A change to a collection's variables, planned by
/// [`Workspace::begin_env_edit`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EnvEdit {
    SetVar {
        scope: VarScope,
        name: String,
        value: String,
    },
    RemoveVar {
        scope: VarScope,
        name: String,
    },
    SetSecret {
        env: String,
        name: String,
        secret: bool,
    },
    /// Set `name` in `env` as a secret: the value goes to the secrets file
    /// only, never to the environment file.
    AddSecret {
        env: String,
        name: String,
        value: String,
    },
    /// Drop one runtime override; with `env` `None`, from the collection set.
    ClearRuntimeVar {
        env: Option<String>,
        name: String,
    },
    /// Drop every runtime value of `env`; with `None`, the collection set.
    ClearRuntime {
        env: Option<String>,
    },
    /// Create an empty environment, last in the order.
    AddEnvironment {
        name: String,
    },
    /// Copy `from`'s variables and secrets (not its runtime values) to a new
    /// environment `to`, placed right after `from`.
    DuplicateEnvironment {
        from: String,
        to: String,
    },
    /// Move `name` to `to_index` of [`Collection::environment_order`].
    MoveEnvironment {
        name: String,
        to_index: usize,
    },
    /// Delete the local secrets and runtime values of an environment that no
    /// longer loads, found by `name` ignoring case. Never touches an
    /// environment file.
    RemoveLeftovers {
        name: String,
    },
    /// Give `from` the name `to`, with its secrets, runtime values, place in
    /// the order and, if it is active, the active environment.
    RenameEnvironment {
        from: String,
        to: String,
    },
    /// Delete an environment's files and runtime values. Deleting the active
    /// environment leaves no environment active.
    DeleteEnvironment {
        name: String,
    },
}

/// One file an edit writes, in order.
#[derive(Debug)]
enum EnvWrite {
    /// Boxed: much larger than the other writes.
    Meta(Box<CollectionMeta>),
    Env(Environment),
    Secrets(String, IndexMap<String, String>),
    RemoveEnv(String),
    RemoveSecrets(String),
    /// Move an environment's secrets file as it is, parsed or not.
    MoveSecrets {
        from: String,
        to: String,
    },
    /// Rename an environment and its secrets to a name that differs only in
    /// letter case. Core checks the secrets file for changes on disk too.
    RenameCase {
        from: String,
        to: String,
    },
}

impl EnvWrite {
    /// The file this write replaces.
    fn file(&self) -> io::Result<RelPath> {
        match self {
            EnvWrite::Meta(_) => Ok(RelPath::from("collection.toml")),
            EnvWrite::Env(env) => Collection::environment_file(&env.name),
            EnvWrite::RemoveEnv(env) | EnvWrite::RenameCase { from: env, .. } => {
                Collection::environment_file(env)
            }
            EnvWrite::Secrets(env, _)
            | EnvWrite::RemoveSecrets(env)
            | EnvWrite::MoveSecrets { from: env, .. } => Collection::secrets_file(env),
        }
    }

    /// Fail unless [`EnvWrite::file`] is still what was loaded or last
    /// written. A file that goes away may be one that failed to parse.
    fn ensure_unchanged(&self, col: &Collection) -> io::Result<()> {
        let file = self.file()?;
        match self {
            EnvWrite::RemoveEnv(_) | EnvWrite::RemoveSecrets(_) => {
                col.ensure_unchanged_to_remove(&file)
            }
            // The destination too: one made since the plan would refuse
            // the move only once the files before it were written.
            EnvWrite::MoveSecrets { to, .. } => {
                col.ensure_unchanged_to_remove(&file)?;
                col.ensure_unchanged_to_remove(&Collection::secrets_file(to)?)
            }
            _ => col.ensure_unchanged(&file),
        }
    }

    fn apply(&self, col: &mut Collection) -> io::Result<()> {
        match self {
            EnvWrite::Meta(meta) => col.save_collection_meta(meta),
            EnvWrite::Env(env) => col.save_environment(env),
            EnvWrite::Secrets(env, vars) => col.save_secrets(env, vars),
            EnvWrite::RemoveEnv(env) => col.remove_environment(env),
            EnvWrite::RemoveSecrets(env) => col.remove_secrets(env),
            EnvWrite::MoveSecrets { from, to } => col.move_secrets(from, to),
            EnvWrite::RenameCase { from, to } => col.rename_environment_case(from, to),
        }
    }
}

/// The runtime values an edit drops or moves once its files are written,
/// and the active environment it changes.
#[derive(Debug)]
enum RuntimeClear {
    Var {
        env: Option<String>,
        name: String,
    },
    All {
        env: Option<String>,
    },
    /// Move `from`'s runtime values to `to`; the active `from` becomes `to`.
    Rename {
        from: String,
        to: String,
    },
    /// Drop `env`'s runtime values; an active `env` leaves none active.
    Drop {
        env: String,
    },
}

impl RuntimeClear {
    /// `active` is the collection's active environment, remembered in `rt`
    /// whenever it changes.
    fn apply(&self, rt: &mut RuntimeVars, active: &mut Option<String>) {
        match self {
            RuntimeClear::Var {
                env: Some(env),
                name,
            } => rt.clear_var(env, name),
            RuntimeClear::Var { env: None, name } => {
                rt.collection.shift_remove(name);
            }
            RuntimeClear::All { env: Some(env) } => rt.clear_env(env),
            RuntimeClear::All { env: None } => rt.collection.clear(),
            RuntimeClear::Rename { from, to } => {
                rt.clear_env(to);
                if let Some(vars) = rt.env.shift_remove(from) {
                    rt.env.insert(to.clone(), vars);
                }
                if active.as_deref() == Some(from.as_str()) {
                    *active = Some(to.clone());
                    rt.active_env = Some(ActiveEnvPref::Named(to.clone()));
                }
            }
            RuntimeClear::Drop { env } => {
                rt.clear_env(env);
                if active.as_deref() == Some(env.as_str()) {
                    *active = None;
                    rt.active_env = Some(ActiveEnvPref::NoEnvironment);
                }
            }
        }
    }
}

/// An edit planned by [`Workspace::begin_env_edit`], ready to run off the UI
/// thread.
pub struct EnvEditJob {
    c: CollectionId,
    generation: u64,
    /// `None` when the edit writes no collection file.
    collection: Option<Arc<Collection>>,
    writes: Vec<EnvWrite>,
    clear: Option<RuntimeClear>,
}

/// What [`EnvEditJob::run`] did, for [`Workspace::finish_env_edit`] to apply.
pub struct EnvEditDone {
    c: CollectionId,
    generation: u64,
    collection: Option<Collection>,
    clear: Option<RuntimeClear>,
    result: Result<(), WorkspaceError>,
}

impl EnvEditJob {
    /// Write the edit's files through an owned copy of the collection
    /// (copied here, off the UI thread), stopping at the first failure. A
    /// file changed on disk since it was loaded refuses the whole edit with
    /// [`WorkspaceError::ChangedOnDisk`] before anything is written.
    pub fn run(self) -> EnvEditDone {
        let mut collection = self.collection.map(Arc::unwrap_or_clone);
        let result = match &mut collection {
            // Every file is checked before the first is written, so an edit
            // refused for a file changed on disk writes nothing at all.
            Some(col) => self
                .writes
                .iter()
                .try_for_each(|w| w.ensure_unchanged(col))
                .and_then(|()| self.writes.iter().try_for_each(|w| w.apply(col)))
                .map_err(WorkspaceError::from),
            None => Ok(()),
        };
        EnvEditDone {
            c: self.c,
            generation: self.generation,
            collection,
            clear: self.clear,
            result,
        }
    }
}

impl EnvEditDone {
    pub fn collection_id(&self) -> CollectionId {
        self.c
    }
}

/// `env` has a secrets file, whether or not it loaded. Touches the disk.
fn secrets_on_disk(col: &Collection, env: &str) -> bool {
    Collection::secrets_file(env).is_ok_and(|rel| rel.to_path(&col.root).is_file())
}

/// `collection.toml`'s meta with the environment `order` replaced.
fn meta_with_order(col: &Collection, order: Vec<String>) -> CollectionMeta {
    CollectionMeta {
        environments: order,
        ..col.meta.clone()
    }
}

/// The files `edit` writes and the runtime values it then drops, worked out
/// from `col` as it is now.
fn plan(
    col: &Collection,
    edit: EnvEdit,
) -> Result<(Vec<EnvWrite>, Option<RuntimeClear>), WorkspaceError> {
    let environment = |env: &str| {
        col.environments
            .iter()
            .find(|e| e.name == env)
            .cloned()
            .ok_or_else(|| unknown_env(env))
    };
    let (scope, name, value) = match edit {
        EnvEdit::SetVar { scope, name, value } => (scope, name, Some(value)),
        EnvEdit::RemoveVar { scope, name } => (scope, name, None),
        EnvEdit::SetSecret { env, name, secret } => {
            let mut environment = environment(&env)?;
            let mut secrets = col.secrets.get(&env).cloned().unwrap_or_default();
            let was_secret = environment.secret_names.contains(&name);
            if was_secret == secret {
                return Ok((Vec::new(), None));
            }
            // Write the destination first so a failure never loses the value.
            let writes = if secret {
                let value = environment.vars.shift_remove(&name).unwrap_or_default();
                secrets.insert(name.clone(), value);
                environment.secret_names.push(name);
                vec![EnvWrite::Secrets(env, secrets), EnvWrite::Env(environment)]
            } else {
                let value = secrets.shift_remove(&name).unwrap_or_default();
                environment.vars.insert(name.clone(), value);
                environment.secret_names.retain(|n| *n != name);
                vec![EnvWrite::Env(environment), EnvWrite::Secrets(env, secrets)]
            };
            return Ok((writes, None));
        }
        EnvEdit::AddSecret { env, name, value } => {
            let mut environment = environment(&env)?;
            let mut secrets = col.secrets.get(&env).cloned().unwrap_or_default();
            secrets.insert(name.clone(), value);
            let mut writes = vec![EnvWrite::Secrets(env.clone(), secrets)];
            if !environment.secret_names.contains(&name) || environment.vars.contains_key(&name) {
                environment.vars.shift_remove(&name);
                if !environment.secret_names.contains(&name) {
                    environment.secret_names.push(name.clone());
                }
                writes.push(EnvWrite::Env(environment));
            }
            let clear = RuntimeClear::Var {
                env: Some(env),
                name,
            };
            return Ok((writes, Some(clear)));
        }
        EnvEdit::ClearRuntimeVar { env, name } => {
            return Ok((Vec::new(), Some(RuntimeClear::Var { env, name })));
        }
        EnvEdit::ClearRuntime { env } => {
            return Ok((Vec::new(), Some(RuntimeClear::All { env })));
        }
        EnvEdit::AddEnvironment { name } => {
            let name = checked_env_name(col, &name, None)?;
            let mut order = col.environment_order();
            order.push(name.clone());
            let writes = vec![
                EnvWrite::Env(Environment {
                    name: name.clone(),
                    vars: IndexMap::new(),
                    secret_names: Vec::new(),
                }),
                EnvWrite::Meta(Box::new(meta_with_order(col, order))),
            ];
            return Ok((writes, Some(RuntimeClear::All { env: Some(name) })));
        }
        EnvEdit::DuplicateEnvironment { from, to } => {
            let source = environment(&from)?;
            let to = checked_env_name(col, &to, None)?;
            let mut order = col.environment_order();
            let at = order
                .iter()
                .position(|n| *n == from)
                .map_or(order.len(), |i| i + 1);
            order.insert(at, to.clone());
            let mut writes = vec![EnvWrite::Env(Environment {
                name: to.clone(),
                ..source
            })];
            if let Some(secrets) = col.secrets.get(&from) {
                writes.push(EnvWrite::Secrets(to.clone(), secrets.clone()));
            }
            writes.push(EnvWrite::Meta(Box::new(meta_with_order(col, order))));
            return Ok((writes, Some(RuntimeClear::All { env: Some(to) })));
        }
        EnvEdit::MoveEnvironment { name, to_index } => {
            let mut order = col.environment_order();
            let from = order
                .iter()
                .position(|n| *n == name)
                .ok_or_else(|| unknown_env(&name))?;
            let moved = order.remove(from);
            order.insert(to_index.min(order.len()), moved);
            if order == col.environment_order() {
                return Ok((Vec::new(), None));
            }
            return Ok((
                vec![EnvWrite::Meta(Box::new(meta_with_order(col, order)))],
                None,
            ));
        }
        EnvEdit::RemoveLeftovers { name } => {
            // Only secrets-only leftovers may go: an environment file never.
            // They go by their name on disk, whatever case `name` is in.
            let name = match checked_env_name(col, &name, None) {
                Ok(name) | Err(EnvNameError::Leftovers(name)) => name,
                Err(e) => return Err(e.into()),
            };
            let clear = RuntimeClear::All {
                env: Some(name.clone()),
            };
            return Ok((vec![EnvWrite::RemoveSecrets(name)], Some(clear)));
        }
        EnvEdit::RenameEnvironment { from, to } => {
            let source = environment(&from)?;
            if to.trim() == from {
                return Ok((Vec::new(), None));
            }
            let to = checked_env_name(col, &to, Some(&from))?;
            let order = col
                .environment_order()
                .into_iter()
                .map(|n| if n == from { to.clone() } else { n })
                .collect();
            let meta = EnvWrite::Meta(Box::new(meta_with_order(col, order)));
            let clear = RuntimeClear::Rename {
                from: from.clone(),
                to: to.clone(),
            };
            if to.to_lowercase() == from.to_lowercase() {
                return Ok((vec![EnvWrite::RenameCase { from, to }, meta], Some(clear)));
            }
            // New files first, old ones last: until the old files go, a
            // failure leaves the old environment complete.
            let secrets = col.secrets.get(&from);
            let mut writes = vec![EnvWrite::Env(Environment {
                name: to.clone(),
                ..source
            })];
            match secrets {
                Some(secrets) => writes.push(EnvWrite::Secrets(to, secrets.clone())),
                // A secrets file that failed to load can only move as it is.
                None if secrets_on_disk(col, &from) => {
                    writes.push(EnvWrite::MoveSecrets {
                        from: from.clone(),
                        to,
                    });
                }
                None => {}
            }
            writes.push(meta);
            writes.push(EnvWrite::RemoveEnv(from.clone()));
            if secrets.is_some() {
                writes.push(EnvWrite::RemoveSecrets(from));
            }
            return Ok((writes, Some(clear)));
        }
        EnvEdit::DeleteEnvironment { name } => {
            environment(&name)?;
            let mut writes = Vec::new();
            if col.secrets.contains_key(&name) || secrets_on_disk(col, &name) {
                writes.push(EnvWrite::RemoveSecrets(name.clone()));
            }
            writes.push(EnvWrite::RemoveEnv(name.clone()));
            let mut order = col.environment_order();
            order.retain(|n| *n != name);
            writes.push(EnvWrite::Meta(Box::new(meta_with_order(col, order))));
            return Ok((writes, Some(RuntimeClear::Drop { env: name })));
        }
    };
    let (writes, env) = match scope {
        VarScope::Collection => {
            let mut meta = col.meta.clone();
            apply(&mut meta.vars, &name, value);
            (vec![EnvWrite::Meta(Box::new(meta))], None)
        }
        VarScope::Environment(env) => {
            let mut environment = environment(&env)?;
            let writes = if environment.secret_names.contains(&name) {
                let mut secrets = col.secrets.get(&env).cloned().unwrap_or_default();
                let removing = value.is_none();
                apply(&mut secrets, &name, value);
                let mut writes = vec![EnvWrite::Secrets(env.clone(), secrets)];
                if removing {
                    environment.secret_names.retain(|n| *n != name);
                    writes.push(EnvWrite::Env(environment));
                }
                writes
            } else {
                apply(&mut environment.vars, &name, value);
                vec![EnvWrite::Env(environment)]
            };
            (writes, Some(env))
        }
    };
    Ok((writes, Some(RuntimeClear::Var { env, name })))
}
