//! Import Postman environments and globals into an existing collection (R21).
//!
//! Nothing that exists is replaced: a taken environment name is renamed,
//! globals only add names `[vars]` lacks, and every file to be written is
//! pre-checked before the first write.

use std::io;
use std::path::PathBuf;

use indexmap::IndexMap;
use zinne_core::collection::{ChangedOnDisk, Collection, RelPath, fingerprint_file};
use zinne_core::format::meta::{CollectionMeta, Environment};
use zinne_core::report::ReportEntry;

use crate::collection::unique;
use crate::import::{
    EnvOut, SharedFrom, collection_secrets, conflict, dropped, env_base, environments_out,
    read_extras, report_entries, secret_moved, shadowed,
};
use crate::{
    PmEnvironment, PostmanError, ReportItem, ReportKind, SecretCandidate, secret_candidates,
};

const COLLECTION_FILE: &str = "collection.toml";
/// The environment created to hold global secrets when the collection has none (R19).
const DEFAULT_ENV: &str = "default";

/// Environment and globals files read and mapped, ready to apply to a collection.
/// `Send`: build it off the UI thread.
#[derive(Clone, Debug)]
pub struct EnvImport {
    pub sources: Vec<PathBuf>,
    /// In the order given; `file_name`s are unique within the import (not
    /// yet against the collection: see [`EnvImport::planned_names`]).
    pub environments: Vec<PmEnvironment>,
    /// All globals files merged, first value of a name kept.
    pub globals: IndexMap<String, String>,
    /// R19 candidates (environments, then globals as `Collection` scope);
    /// `secret` is the user's choice.
    pub secrets: Vec<SecretCandidate>,
    pub report: Vec<ReportItem>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EnvImportSummary {
    /// final names, in order
    pub environments: Vec<String>,
    /// Global names added to the collection: to `[vars]`, or as a secret
    /// variable of at least one environment. In globals order.
    pub added_vars: Vec<String>,
    pub report: Vec<ReportEntry>,
}

/// Everything `apply` will write, resolved against one collection.
struct Plan<'a> {
    /// New environments, `file_name` final; the R19 `default` included.
    new_envs: Vec<EnvOut<'a>>,
    /// Existing environments gaining secret variables, with their full new secrets.
    existing: Vec<(Environment, IndexMap<String, String>)>,
    /// `collection.toml`'s new meta, when globals add plain variables.
    meta: Option<CollectionMeta>,
    added_vars: Vec<String>,
    report: Vec<ReportEntry>,
}

impl EnvImport {
    /// Each path must be an environment or globals file; a collection → NotAnEnvironment. Off the UI thread.
    pub fn prepare(paths: &[PathBuf]) -> Result<EnvImport, PostmanError> {
        let mut environments = Vec::new();
        let mut globals = IndexMap::new();
        let mut report = Vec::new();
        read_extras(paths, &mut environments, &mut globals, &mut report)?;
        let secrets = secret_candidates(&environments, &IndexMap::new(), &globals);
        Ok(EnvImport {
            sources: paths.to_vec(),
            environments,
            globals,
            secrets,
            report,
        })
    }

    /// Tick or untick candidate `ix`; out of range is ignored.
    pub fn set_secret(&mut self, ix: usize, secret: bool) {
        if let Some(c) = self.secrets.get_mut(ix) {
            c.secret = secret;
        }
    }

    /// The names `apply` would use against `col` now (for the dialog).
    pub fn planned_names(&self, col: &Collection) -> Vec<String> {
        self.plan(col)
            .new_envs
            .into_iter()
            .map(|e| e.file_name)
            .collect()
    }

    /// R21. Pre-checks every target, then writes through `col`'s fingerprint-checked saves.
    pub fn apply(&self, col: &mut Collection) -> io::Result<EnvImportSummary> {
        let plan = self.plan(col);

        // Pre-check every target against the disk; any failure writes
        // nothing. New files must be absent and never recorded (as `save_*`
        // requires); a file that appeared since the load → `ChangedOnDisk`.
        for env in &plan.new_envs {
            for rel in [
                Collection::environment_file(&env.file_name)?,
                Collection::secrets_file(&env.file_name)?,
            ] {
                if col.fingerprint(&rel).is_some()
                    || fingerprint_file(&rel.to_path(&col.root))?.is_some()
                {
                    return Err(io::Error::other(ChangedOnDisk(rel)));
                }
            }
        }
        for (env, _) in &plan.existing {
            let secrets = Collection::secrets_file(&env.name)?;
            // A secrets file that failed to load would lose its entries.
            if col.problems.iter().any(|p| p.path == secrets) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{} is malformed, not overwriting", secrets.as_str()),
                ));
            }
            col.ensure_unchanged(&Collection::environment_file(&env.name)?)?;
            col.ensure_unchanged(&secrets)?;
        }
        if plan.meta.is_some() {
            col.ensure_unchanged(&RelPath::from(COLLECTION_FILE))?;
        }

        // New environments (each one's secrets before its file, Ruling
        // T13a, so a failed write never leaves an environment declaring
        // secrets whose values were lost), then existing environments'
        // secrets and declarations, in the same order, then `collection.toml`.
        for env in &plan.new_envs {
            if !env.secrets.is_empty() {
                let values: IndexMap<String, String> = env
                    .secrets
                    .iter()
                    .map(|(n, v)| (n.to_string(), v.to_string()))
                    .collect();
                col.save_secrets(&env.file_name, &values)?;
            }
            col.save_environment(&Environment {
                name: env.file_name.clone(),
                vars: env.vars.clone(),
                secret_names: env.secrets.iter().map(|s| s.0.to_string()).collect(),
            })?;
        }
        for (env, secrets) in &plan.existing {
            col.save_secrets(&env.name, secrets)?;
            col.save_environment(env)?;
        }
        if let Some(meta) = &plan.meta {
            col.save_collection_meta(meta)?;
        }

        Ok(EnvImportSummary {
            environments: plan.new_envs.into_iter().map(|e| e.file_name).collect(),
            added_vars: plan.added_vars,
            report: plan.report,
        })
    }

    /// Resolve names, globals and secret placement against `col` as it is now.
    fn plan(&self, col: &Collection) -> Plan<'_> {
        let mut report = report_entries(&self.report, &[]);

        // R21: globals add only names `[vars]` lacks.
        let mut new_globals: Vec<&str> = Vec::new();
        for (name, value) in &self.globals {
            match col.meta.vars.get(name) {
                Some(kept) if kept != value => report.push(conflict(
                    format!("`{name}` keeps the collection's value; the globals value was dropped"),
                    Some("globals".to_string()),
                )),
                Some(_) => {}
                None => new_globals.push(name),
            }
        }
        let confirmed = collection_secrets(&self.secrets);
        let shared: Vec<(&str, &str)> = new_globals
            .iter()
            .copied()
            .filter(|n| confirmed.contains(n))
            .map(|n| (n, self.globals[n].as_str()))
            .collect();

        let (mut new_envs, conflicts, mut placed) = environments_out(
            &self.environments,
            &self.secrets,
            &shared,
            SharedFrom::Globals,
        );
        report.extend(conflicts);

        // R21: a taken file name is renamed `<n>-2`, `<n>-3`, … The base is
        // the environment's own slug, so two imported `local`s against a
        // collection with `local` give `local-2` and `local-3`.
        let mut names: Vec<String> = Vec::new();
        for (env, out) in self.environments.iter().zip(new_envs.iter_mut()) {
            let base = env_base(env);
            let name = unique(&base, |n| {
                names.iter().any(|t| t == n) || name_taken(col, n)
            });
            if name != base {
                report.push(ReportEntry {
                    kind: ReportKind::RenamedEnvironment.label().to_string(),
                    message: format!("`{base}` is taken; written as `{name}`"),
                    context: Some(format!("environment {}", env.name)),
                    request: None,
                });
            }
            out.file_name = name.clone();
            names.push(name);
        }

        // With no environment written, global secrets go to the existing
        // environments (each one that doesn't define the name itself), or to
        // a new `default` when the collection has none (R19).
        let mut existing = Vec::new();
        if new_envs.is_empty() && !shared.is_empty() {
            if col.environments.is_empty() {
                new_envs.push(EnvOut {
                    file_name: unique(DEFAULT_ENV, |n| name_taken(col, n)),
                    context: None,
                    vars: IndexMap::new(),
                    secrets: shared.clone(),
                });
                placed.extend(shared.iter().map(|s| s.0));
            }
            for env in &col.environments {
                let context = Some(format!("environment {}", env.name));
                let mut updated = env.clone();
                let mut secrets = col.secrets.get(&env.name).cloned().unwrap_or_default();
                let mut added = Vec::new();
                for &(name, value) in &shared {
                    if env.vars.contains_key(name) || env.secret_names.iter().any(|s| s == name) {
                        report.push(shadowed(
                            name,
                            &env.name,
                            SharedFrom::Globals,
                            context.clone(),
                        ));
                    } else {
                        updated.secret_names.push(name.to_string());
                        secrets.insert(name.to_string(), value.to_string());
                        added.push(name);
                    }
                }
                if added.is_empty() {
                    continue;
                }
                if let Ok(file) = Collection::secrets_file(&env.name) {
                    report.extend(
                        added
                            .iter()
                            .map(|n| secret_moved(n, &file, context.clone())),
                    );
                }
                placed.extend(added);
                existing.push((updated, secrets));
            }
            for &(name, _) in &shared {
                if !placed.contains(&name) {
                    report.push(dropped(name, SharedFrom::Globals));
                }
            }
        }
        for env in &new_envs {
            if let Ok(file) = Collection::secrets_file(&env.file_name) {
                report.extend(
                    env.secrets
                        .iter()
                        .map(|(n, _)| secret_moved(n, &file, env.context.clone())),
                );
            }
        }

        let plain: Vec<&str> = new_globals
            .iter()
            .copied()
            .filter(|n| !confirmed.contains(n))
            .collect();
        let meta = (!plain.is_empty()).then(|| {
            let mut meta = col.meta.clone();
            for name in &plain {
                meta.vars
                    .insert(name.to_string(), self.globals[*name].clone());
            }
            meta
        });
        let added_vars = new_globals
            .iter()
            .filter(|n| plain.contains(n) || placed.contains(n))
            .map(|n| n.to_string())
            .collect();

        Plan {
            new_envs,
            existing,
            meta,
            added_vars,
            report,
        }
    }
}

/// R21: `name` is taken by a loaded environment or secrets, or by an
/// `environments/<n>.toml` or `.local/secrets/<n>.toml` the load recorded or
/// failed to read. In memory only: the dialog calls this on the UI thread;
/// `apply`'s pre-check catches a file that appeared since the load.
fn name_taken(col: &Collection, name: &str) -> bool {
    if col.environments.iter().any(|e| e.name == name) || col.secrets.contains_key(name) {
        return true;
    }
    let (Ok(env), Ok(secrets)) = (
        Collection::environment_file(name),
        Collection::secrets_file(name),
    ) else {
        // An invalid name is refused by `apply`'s pre-check.
        return false;
    };
    [env, secrets]
        .iter()
        .any(|rel| col.fingerprint(rel).is_some() || col.problems.iter().any(|p| &p.path == rel))
}
