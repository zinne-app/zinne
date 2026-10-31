//! Per-environment runtime variables (captured tokens, `environment.set`),
//! persisted in `.local/state.toml` and never committed.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use toml_edit::{DocumentMut, Item};

use crate::collection::{LOCAL_DIR, ensure_local_ignored, write_atomic};
use crate::error::FormatError;
use crate::format::request::from_toml;
use crate::format::write::{Schema, reconcile, to_document};

const STATE_FILE: &str = "state.toml";

/// The environment remembered for a collection between sessions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActiveEnvPref {
    Named(String),
    /// Requests are sent with no environment.
    NoEnvironment,
}

/// Runtime values: one set per environment plus a collection-wide set.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RuntimeVars {
    /// The remembered active environment; `None` when never chosen.
    pub active_env: Option<ActiveEnvPref>,
    pub collection: IndexMap<String, String>,
    pub env: IndexMap<String, IndexMap<String, String>>,
}

/// Where a runtime write lands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeScope {
    Env(String),
    Collection,
}

/// One runtime write. `value: None` unsets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeOp {
    pub scope: RuntimeScope,
    pub name: String,
    pub value: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct FileState {
    /// `""` is [`ActiveEnvPref::NoEnvironment`].
    #[serde(skip_serializing_if = "Option::is_none")]
    active_env: Option<String>,
    #[serde(skip_serializing_if = "FileRuntime::is_empty")]
    runtime: FileRuntime,
}

/// Plain `collection` values come before the `env` tables.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct FileRuntime {
    #[serde(skip_serializing_if = "IndexMap::is_empty")]
    collection: IndexMap<String, String>,
    #[serde(skip_serializing_if = "IndexMap::is_empty")]
    env: IndexMap<String, IndexMap<String, String>>,
}

impl FileRuntime {
    fn is_empty(&self) -> bool {
        self.collection.is_empty() && self.env.is_empty()
    }
}

fn state_file(root: &Path) -> PathBuf {
    root.join(LOCAL_DIR).join(STATE_FILE)
}

impl RuntimeVars {
    /// Read `.local/state.toml`; a missing file is an empty store.
    pub fn load(root: &Path) -> Result<RuntimeVars, FormatError> {
        let text = match fs::read_to_string(state_file(root)) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(FormatError::new(format!("cannot read {STATE_FILE}: {e}"))),
        };
        let state: FileState = from_toml(&text)?;
        let active_env = state.active_env.map(|n| match n.is_empty() {
            true => ActiveEnvPref::NoEnvironment,
            false => ActiveEnvPref::Named(n),
        });
        Ok(RuntimeVars {
            active_env,
            collection: state.runtime.collection,
            env: state.runtime.env,
        })
    }

    /// Write `.local/state.toml` atomically, keeping tables other than
    /// `runtime` (e.g. UI state) and the file's formatting. An existing file
    /// that is not valid TOML or does not fit the state schema is an
    /// `InvalidData` error and nothing is written.
    pub fn save(&self, root: &Path) -> io::Result<()> {
        let file = state_file(root);
        let malformed = |e: &dyn std::fmt::Display| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{STATE_FILE} is malformed, not overwriting: {e}"),
            )
        };
        let existing = match fs::read_to_string(&file) {
            Ok(t) => {
                let doc = t.parse::<DocumentMut>().map_err(|e| malformed(&e))?;
                // Valid TOML that does not fit the schema would lose its
                // runtime values in the reconcile below.
                from_toml::<FileState>(&t).map_err(|e| malformed(&e))?;
                Some(doc)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        let fresh = to_document(&FileState {
            active_env: self.active_env.as_ref().map(|p| match p {
                ActiveEnvPref::Named(n) => n.clone(),
                ActiveEnvPref::NoEnvironment => String::new(),
            }),
            runtime: FileRuntime {
                collection: self.collection.clone(),
                env: self.env.clone(),
            },
        });
        let text = match existing {
            Some(mut doc) => {
                reconcile(&mut doc, &fresh, &StateSchema);
                doc.to_string()
            }
            None => fresh.to_string(),
        };
        ensure_local_ignored(root)?;
        write_atomic(&file, &text)
    }

    pub fn set_env(&mut self, env: &str, name: &str, value: String) {
        self.env
            .entry(env.to_string())
            .or_default()
            .insert(name.to_string(), value);
    }

    pub fn set_collection(&mut self, name: &str, value: String) {
        self.collection.insert(name.to_string(), value);
    }

    pub fn env_vars(&self, env: &str) -> Option<&IndexMap<String, String>> {
        self.env.get(env)
    }

    /// Remove `name` from `env`'s set and from the collection set.
    pub fn clear_var(&mut self, env: &str, name: &str) {
        self.collection.shift_remove(name);
        if let Some(vars) = self.env.get_mut(env) {
            vars.shift_remove(name);
            if vars.is_empty() {
                self.env.shift_remove(env);
            }
        }
    }

    /// Apply in order; returns whether anything changed. Unset of an env name
    /// removes it from that env's set only (unlike `clear_var`), dropping the
    /// env table when it empties.
    pub fn apply(&mut self, ops: &[RuntimeOp]) -> bool {
        let mut changed = false;
        for op in ops {
            let set = match &op.scope {
                RuntimeScope::Collection => Some(&mut self.collection),
                RuntimeScope::Env(env) => match (&op.value, self.env.contains_key(env)) {
                    (None, false) => None,
                    _ => Some(self.env.entry(env.clone()).or_default()),
                },
            };
            let Some(set) = set else { continue };
            match &op.value {
                Some(v) => {
                    if set.get(&op.name) != Some(v) {
                        set.insert(op.name.clone(), v.clone());
                        changed = true;
                    }
                }
                None => changed |= set.shift_remove(&op.name).is_some(),
            }
            if let RuntimeScope::Env(env) = &op.scope
                && self.env.get(env).is_some_and(|m| m.is_empty())
            {
                self.env.shift_remove(env);
            }
        }
        changed
    }

    /// The ops that turn `start` into `end` for the collection scope and,
    /// when `env` is Some, that env's scope: changed or added names → set,
    /// names missing from `end` → unset. Equal values produce no op.
    pub fn net_changes(
        start: &RuntimeVars,
        end: &RuntimeVars,
        env: Option<&str>,
    ) -> Vec<RuntimeOp> {
        let mut ops = scope_diff(
            &RuntimeScope::Collection,
            &start.collection,
            &end.collection,
        );
        if let Some(env) = env {
            let empty = IndexMap::new();
            ops.extend(scope_diff(
                &RuntimeScope::Env(env.to_string()),
                start.env.get(env).unwrap_or(&empty),
                end.env.get(env).unwrap_or(&empty),
            ));
        }
        ops
    }

    pub fn clear_env(&mut self, env: &str) {
        self.env.shift_remove(env);
    }
}

/// Set ops for names that are new or differ in `end`, then unset ops for
/// names `end` lacks.
fn scope_diff(
    scope: &RuntimeScope,
    start: &IndexMap<String, String>,
    end: &IndexMap<String, String>,
) -> Vec<RuntimeOp> {
    let op = |name: &String, value: Option<String>| RuntimeOp {
        scope: scope.clone(),
        name: name.clone(),
        value,
    };
    let sets = end
        .iter()
        .filter(|(k, v)| start.get(*k) != Some(*v))
        .map(|(k, v)| op(k, Some(v.clone())));
    let unsets = start
        .keys()
        .filter(|k| !end.contains_key(*k))
        .map(|k| op(k, None));
    sets.chain(unsets).collect()
}

/// Owns `active_env` and `runtime` with its whole subtree; any other top-level table is kept.
/// An empty table equals the key being absent.
struct StateSchema;

impl Schema for StateSchema {
    fn owns(&self, path: &[&str], key: &str) -> bool {
        match path {
            [] => key == "runtime" || key == "active_env",
            _ => path[0] == "runtime",
        }
    }

    fn ordered(&self, path: &[&str]) -> bool {
        matches!(path, ["runtime", "collection"] | ["runtime", "env", _])
    }

    fn is_default(&self, _path: &[&str], _key: &str, item: &Item) -> bool {
        matches!(item, Item::Table(_))
            || matches!(item, Item::Value(toml_edit::Value::InlineTable(_)))
    }
}
