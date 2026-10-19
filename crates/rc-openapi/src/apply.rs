//! Apply a [`SyncPlan`] all-or-nothing (D1, R9, R11, R14).
//!
//! Every file the plan may touch is checked against the fingerprint the plan
//! recorded before the first write. Writes then go through the
//! [`Collection`] methods (reconcile keeps hand formatting; the tree and
//! fingerprints stay current), and the new snapshot is written last.

use std::fs;
use std::io;

use indexmap::IndexMap;
use rc_core::collection::{
    Collection, RelPath, changed_on_disk, fingerprint_file, write_atomic_bytes,
};
use rc_core::format::meta::Environment;
use rc_core::model::Request;

use crate::{Choices, RemovedChoice, SyncPlan};

#[derive(Debug, thiserror::Error)]
pub enum ApplyError {
    #[error("{} file(s) changed on disk since the preview; nothing was written", .0.len())]
    Conflict(Vec<RelPath>),
    #[error(transparent)]
    Io(#[from] io::Error),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApplySummary {
    pub written: Vec<RelPath>,
    pub deleted: Vec<RelPath>,
    pub environments: Vec<String>,
}

/// Pre-check every `plan.expected` entry against the disk; any mismatch →
/// Conflict (nothing written). Then, in order: added requests, changed
/// requests (`resolved`), removed (Keep: rewrite without `source`; Delete:
/// delete), new environments + their secrets, secret names appended to
/// existing envs, `collection.toml` (`[[openapi]]` entry updated), and last
/// the new snapshot (old one removed if renamed).
pub fn apply_sync(
    col: &mut Collection,
    plan: &SyncPlan,
    choices: &Choices,
) -> Result<ApplySummary, ApplyError> {
    precheck(col, plan, choices)?;
    let mut summary = ApplySummary::default();

    for op in &plan.added {
        col.save_request(&op.path, &op.request)?;
        summary.written.push(op.path.clone());
    }
    for op in &plan.changed {
        col.save_request(&op.path, &op.resolved(choices))?;
        summary.written.push(op.path.clone());
    }
    for op in &plan.removed {
        match removed_choice(choices, &op.path) {
            RemovedChoice::Keep => {
                let unlinked = Request {
                    source: None,
                    ..op.request.clone()
                };
                col.save_request(&op.path, &unlinked)?;
                summary.written.push(op.path.clone());
            }
            RemovedChoice::Delete => {
                col.delete(&op.path)?;
                summary.deleted.push(op.path.clone());
            }
        }
    }

    for env in &plan.new_environments {
        col.save_environment(&Environment {
            name: env.name.clone(),
            vars: IndexMap::from([("baseUrl".to_string(), env.base_url.clone())]),
            secret_names: plan.secret_vars.clone(),
        })?;
        summary
            .written
            .push(Collection::environment_file(&env.name)?);
        if !plan.secret_vars.is_empty() {
            let empty = plan
                .secret_vars
                .iter()
                .map(|n| (n.clone(), String::new()))
                .collect();
            col.save_secrets(&env.name, &empty)?;
            summary.written.push(Collection::secrets_file(&env.name)?);
        }
        summary.environments.push(env.name.clone());
    }

    // R9: new secret names join each existing environment; values already
    // there are never overwritten.
    let existing: Vec<Environment> = col
        .environments
        .iter()
        .filter(|e| !summary.environments.contains(&e.name))
        .cloned()
        .collect();
    for mut env in existing {
        let missing: Vec<String> = plan
            .new_secret_vars
            .iter()
            .filter(|n| !env.secret_names.contains(n))
            .cloned()
            .collect();
        if missing.is_empty() {
            continue;
        }
        env.secret_names.extend(missing.iter().cloned());
        col.save_environment(&env)?;
        summary
            .written
            .push(Collection::environment_file(&env.name)?);
        let mut secrets = col.secrets.get(&env.name).cloned().unwrap_or_default();
        let before = secrets.len();
        for name in missing {
            secrets.entry(name).or_default();
        }
        if secrets.len() != before {
            col.save_secrets(&env.name, &secrets)?;
            summary.written.push(Collection::secrets_file(&env.name)?);
        }
    }

    let mut meta = col.meta.clone();
    match meta.openapi.iter_mut().find(|s| s.name == plan.source.name) {
        Some(slot) => *slot = plan.source.clone(),
        None => meta.openapi.push(plan.source.clone()),
    }
    col.save_collection_meta(&meta)?;
    summary.written.push(RelPath::from("collection.toml"));

    // Last: the snapshot (D1, R14). Any error above leaves the old one alone.
    let new_snapshot = RelPath::from(plan.source.snapshot.as_str());
    write_atomic_bytes(&new_snapshot.to_path(&col.root), &plan.snapshot.bytes)?;
    summary.written.push(new_snapshot.clone());
    let old_snapshot = RelPath::from(plan.old_snapshot.as_str());
    if old_snapshot != new_snapshot {
        match fs::remove_file(old_snapshot.to_path(&col.root)) {
            Ok(()) => summary.deleted.push(old_snapshot),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(summary)
}

fn removed_choice(choices: &Choices, path: &RelPath) -> RemovedChoice {
    choices.removed.get(path).copied().unwrap_or_default()
}

/// D1: every expected file still has the fingerprint the plan recorded, on
/// disk and in `col` (the methods Apply writes through check the latter).
/// Also the `_folder.toml` a delete may rewrite, and every environment file
/// a new secret name may be appended to.
fn precheck(col: &Collection, plan: &SyncPlan, choices: &Choices) -> Result<(), ApplyError> {
    let snapshots = [plan.old_snapshot.as_str(), plan.source.snapshot.as_str()];
    let mut conflicts = Vec::new();
    for (path, expected) in &plan.expected {
        let on_disk = fingerprint_file(&path.to_path(&col.root))?;
        let tracked = snapshots.contains(&path.as_str()) || col.fingerprint(path) == *expected;
        if on_disk != *expected || !tracked {
            conflicts.push(path.clone());
        }
    }
    if !plan.new_secret_vars.is_empty() {
        for env in &col.environments {
            let file = Collection::environment_file(&env.name)?;
            let secrets = Collection::secrets_file(&env.name)?;
            for path in [file, secrets] {
                if !plan.expected.iter().any(|(p, _)| *p == path) && !conflicts.contains(&path) {
                    conflicts.push(path);
                }
            }
        }
    }
    for op in &plan.removed {
        if removed_choice(choices, &op.path) != RemovedChoice::Delete {
            continue;
        }
        let folder = match op.path.as_str().rsplit_once('/') {
            Some((parent, _)) => RelPath::from(parent),
            None => RelPath::root(),
        };
        let folder_file = folder.join("_folder.toml");
        if let Err(e) = col.ensure_unchanged(&folder_file) {
            match changed_on_disk(&e) {
                Some(path) if !conflicts.contains(path) => conflicts.push(path.clone()),
                Some(_) => {}
                None => return Err(e.into()),
            }
        }
    }
    if conflicts.is_empty() {
        Ok(())
    } else {
        Err(ApplyError::Conflict(conflicts))
    }
}
