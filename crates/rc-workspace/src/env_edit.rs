//! Editing collection and environment variables, and `{{var}}` chips.

use std::io;
use std::ops::Range;
use std::sync::Arc;

use indexmap::IndexMap;
use rc_core::collection::Collection;
use rc_core::format::meta::{CollectionMeta, Environment};
use rc_core::runtime::RuntimeVars;
use rc_core::vars::{VarContext, VarSource, var_refs};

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
    /// The resolved value is a secret, so the UI masks it.
    pub secret: bool,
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
    pub fn set_var(
        &mut self,
        c: CollectionId,
        scope: &VarScope,
        name: &str,
        value: String,
    ) -> Result<(), WorkspaceError> {
        self.edit_vars(c, scope, name, Some(value))
    }

    pub fn remove_var(
        &mut self,
        c: CollectionId,
        scope: &VarScope,
        name: &str,
    ) -> Result<(), WorkspaceError> {
        self.edit_vars(c, scope, name, None)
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
        let open = self.collection(c).ok_or_else(|| no_collection(c))?;
        let col = &open.collection;
        let mut environment = col
            .environments
            .iter()
            .find(|e| e.name == env)
            .cloned()
            .ok_or_else(|| unknown_env(env))?;
        let mut secrets = col.secrets.get(env).cloned().unwrap_or_default();
        let was_secret = environment.secret_names.iter().any(|n| n == name);
        if was_secret == secret {
            return Ok(());
        }
        if secret {
            let value = environment.vars.shift_remove(name).unwrap_or_default();
            secrets.insert(name.to_string(), value);
            environment.secret_names.push(name.to_string());
        } else {
            let value = secrets.shift_remove(name).unwrap_or_default();
            environment.vars.insert(name.to_string(), value);
            environment.secret_names.retain(|n| n != name);
        }
        self.note_write(c);
        // Write the destination first so a failure never loses the value.
        if secret {
            write_secrets(self.col_mut(c), env, &secrets)?;
            write_env(self.col_mut(c), &environment)?;
        } else {
            write_env(self.col_mut(c), &environment)?;
            write_secrets(self.col_mut(c), env, &secrets)?;
        }
        Ok(())
    }

    /// Drop one runtime override; with `env` `None`, from the collection set.
    pub fn clear_runtime_var(
        &mut self,
        c: CollectionId,
        env: Option<&str>,
        name: &str,
    ) -> io::Result<()> {
        self.edit_runtime(c, |rt| match env {
            Some(env) => rt.clear_var(env, name),
            None => {
                rt.collection.shift_remove(name);
            }
        })
    }

    pub fn clear_runtime_env(&mut self, c: CollectionId, env: &str) -> io::Result<()> {
        self.edit_runtime(c, |rt| rt.clear_env(env))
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
                    secret: matches!(found, Some((_, VarSource::Secret))),
                    source: found.as_ref().map(|(_, s)| *s),
                    value: found.map(|(v, _)| v),
                    name,
                    range,
                }
            })
            .collect()
    }

    /// Shared body of `set_var` (`Some(value)`) and `remove_var` (`None`): write
    /// the file that owns the variable, then drop its runtime override.
    fn edit_vars(
        &mut self,
        c: CollectionId,
        scope: &VarScope,
        name: &str,
        value: Option<String>,
    ) -> Result<(), WorkspaceError> {
        let open = self.collection(c).ok_or_else(|| no_collection(c))?;
        let col = &open.collection;
        let env = match scope {
            VarScope::Collection => {
                let mut meta = col.meta.clone();
                apply(&mut meta.vars, name, value);
                self.note_write(c);
                write_meta(self.col_mut(c), &meta)?;
                None
            }
            VarScope::Environment(env) => {
                let mut environment = col
                    .environments
                    .iter()
                    .find(|e| &e.name == env)
                    .cloned()
                    .ok_or_else(|| unknown_env(env))?;
                let secret = environment.secret_names.iter().any(|n| n == name);
                if secret {
                    let mut secrets = col.secrets.get(env).cloned().unwrap_or_default();
                    let removing = value.is_none();
                    apply(&mut secrets, name, value);
                    if removing {
                        environment.secret_names.retain(|n| n != name);
                    }
                    self.note_write(c);
                    write_secrets(self.col_mut(c), env, &secrets)?;
                    if removing {
                        write_env(self.col_mut(c), &environment)?;
                    }
                } else {
                    apply(&mut environment.vars, name, value);
                    self.note_write(c);
                    write_env(self.col_mut(c), &environment)?;
                }
                Some(env.as_str())
            }
        };
        Ok(self.edit_runtime(c, |rt| match env {
            Some(env) => rt.clear_var(env, name),
            None => {
                rt.collection.shift_remove(name);
            }
        })?)
    }

    fn col_mut(&mut self, c: CollectionId) -> &mut Collection {
        Arc::make_mut(
            &mut self
                .collection_mut(c)
                .expect("collection checked")
                .collection,
        )
    }

    /// Mutate the runtime variables and save them to `.local/state.toml`.
    fn edit_runtime(
        &mut self,
        c: CollectionId,
        change: impl FnOnce(&mut RuntimeVars),
    ) -> io::Result<()> {
        if self.collection(c).is_none() {
            return Ok(());
        }
        self.note_write(c);
        let open = self.collection_mut(c).expect("checked");
        change(&mut open.runtime);
        open.runtime.save(&open.collection.root)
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

// One small helper per file kind, so the app can later run each write off the
// UI thread.

fn write_meta(col: &mut Collection, meta: &CollectionMeta) -> io::Result<()> {
    col.save_collection_meta(meta)
}

fn write_env(col: &mut Collection, env: &Environment) -> io::Result<()> {
    col.save_environment(env)
}

fn write_secrets(
    col: &mut Collection,
    env: &str,
    vars: &IndexMap<String, String>,
) -> io::Result<()> {
    col.save_secrets(env, vars)
}
