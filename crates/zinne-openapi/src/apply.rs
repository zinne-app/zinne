//! Apply a [`SyncPlan`] all-or-nothing (D1, R9, R11, R14).
//!
//! Every file the plan may touch is checked against the fingerprint the plan
//! recorded, and every file a `Collection` save will rewrite is checked to be
//! one that save accepts, before the first write. Writes then go through the
//! [`Collection`] methods (reconcile keeps hand formatting; the tree and
//! fingerprints stay current). The snapshot is replaced last.

use std::fs;
use std::io;

use indexmap::IndexMap;
use zinne_core::collection::{
    Collection, RelPath, changed_on_disk, fingerprint_file, write_atomic_bytes,
};
use zinne_core::format::meta::Environment;
use zinne_core::model::Request;

use crate::{Choices, RemovedChoice, SyncPlan};

#[derive(Debug, thiserror::Error)]
pub enum ApplyError {
    #[error("{} file(s) changed on disk since the preview; nothing was written", .0.len())]
    Conflict(Vec<RelPath>),
    #[error(
        "{} file(s) couldn't be read safely; fix them, then preview again; nothing was written",
        .0.len()
    )]
    Unreadable(Vec<RelPath>),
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
/// Conflict, any file a save would refuse to rewrite → Unreadable (nothing
/// written either way). Then, in order: added requests, changed requests
/// (`resolved`), removed (Keep: rewrite without `source`; Delete: delete),
/// new environments + their secrets, secret names appended to existing envs,
/// `collection.toml` (`[[openapi]]` entry updated), and last the new snapshot.
///
/// When the snapshot is renamed (e.g. `.yaml` → `.json`), the new file is
/// written before `collection.toml` points at it, and the old one is removed
/// last; so `collection.toml` never names a snapshot that does not exist.
pub fn apply_sync(
    col: &mut Collection,
    plan: &SyncPlan,
    choices: &Choices,
) -> Result<ApplySummary, ApplyError> {
    let env_updates = existing_env_updates(col, plan);
    precheck(col, plan, choices, &env_updates)?;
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
    // there are never overwritten (the pre-check refused unreadable secrets).
    for (mut env, missing) in env_updates {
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

    let new_snapshot = RelPath::from(plan.source.snapshot.as_str());
    let old_snapshot = RelPath::from(plan.old_snapshot.as_str());
    let renamed = old_snapshot != new_snapshot;
    if renamed {
        write_atomic_bytes(&new_snapshot.to_path(&col.root), &plan.snapshot.bytes)?;
    }

    let mut meta = col.meta.clone();
    match meta.openapi.iter_mut().find(|s| s.name == plan.source.name) {
        Some(slot) => *slot = plan.source.clone(),
        None => meta.openapi.push(plan.source.clone()),
    }
    col.save_collection_meta(&meta)?;
    summary.written.push(RelPath::from("collection.toml"));

    // Last (D1, R14): any error above leaves the old snapshot in place.
    if renamed {
        match fs::remove_file(old_snapshot.to_path(&col.root)) {
            Ok(()) => summary.deleted.push(old_snapshot),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    } else {
        write_atomic_bytes(&new_snapshot.to_path(&col.root), &plan.snapshot.bytes)?;
    }
    summary.written.push(new_snapshot);
    Ok(summary)
}

fn removed_choice(choices: &Choices, path: &RelPath) -> RemovedChoice {
    choices.removed.get(path).copied().unwrap_or_default()
}

/// Existing environments (as in `col`) that lack some of the plan's new
/// secret names, with the names they lack.
fn existing_env_updates(col: &Collection, plan: &SyncPlan) -> Vec<(Environment, Vec<String>)> {
    col.environments
        .iter()
        .filter(|e| !plan.new_environments.iter().any(|n| n.name == e.name))
        .filter_map(|env| {
            let missing: Vec<String> = plan
                .new_secret_vars
                .iter()
                .filter(|n| !env.secret_names.contains(n))
                .cloned()
                .collect();
            (!missing.is_empty()).then(|| (env.clone(), missing))
        })
        .collect()
}

/// D1, before any write:
/// - every `plan.expected` file still has the recorded fingerprint, on disk
///   and in `col` (the saves Apply writes through check the latter);
/// - every existing file a `Collection` save will rewrite is one that save
///   accepts: not a load problem, unchanged and valid TOML (`ensure_unchanged`);
/// - an environment the plan did not record, which Apply would now write, is
///   a conflict (the preview never saw it).
///
/// Conflicts win over unreadable files: the reload they trigger shows both.
fn precheck(
    col: &Collection,
    plan: &SyncPlan,
    choices: &Choices,
    env_updates: &[(Environment, Vec<String>)],
) -> Result<(), ApplyError> {
    let snapshots = [plan.old_snapshot.as_str(), plan.source.snapshot.as_str()];
    let mut conflicts: Vec<RelPath> = Vec::new();
    let mut unreadable: Vec<RelPath> = Vec::new();
    let push = |list: &mut Vec<RelPath>, path: RelPath| {
        if !list.contains(&path) {
            list.push(path);
        }
    };

    for (path, expected) in &plan.expected {
        let on_disk = fingerprint_file(&path.to_path(&col.root))?;
        let tracked = snapshots.contains(&path.as_str()) || col.fingerprint(path) == *expected;
        if on_disk != *expected || !tracked {
            push(&mut conflicts, path.clone());
        }
    }

    // Existing files a save will rewrite (new files have nothing to refuse).
    let mut rewritten: Vec<RelPath> = plan.changed.iter().map(|c| c.path.clone()).collect();
    for op in &plan.removed {
        match removed_choice(choices, &op.path) {
            RemovedChoice::Keep => rewritten.push(op.path.clone()),
            RemovedChoice::Delete => {
                if let Some(folder_file) = order_file_rewritten_by_delete(col, &op.path) {
                    rewritten.push(folder_file);
                }
            }
        }
    }
    for (env, _) in env_updates {
        let env_file = Collection::environment_file(&env.name)?;
        let secrets = Collection::secrets_file(&env.name)?;
        let secrets_exists = secrets.to_path(&col.root).symlink_metadata().is_ok();
        if !plan.expected.iter().any(|(p, _)| *p == env_file) {
            push(&mut conflicts, env_file.clone());
            if secrets_exists {
                push(&mut conflicts, secrets.clone());
            }
        }
        rewritten.push(env_file);
        rewritten.push(secrets);
    }
    rewritten.push(RelPath::from("collection.toml"));

    for path in rewritten {
        if col.problems.iter().any(|p| p.path == path) {
            push(&mut unreadable, path);
            continue;
        }
        if let Err(e) = col.ensure_unchanged(&path) {
            match (changed_on_disk(&e), e.kind()) {
                (Some(changed), _) => push(&mut conflicts, changed.clone()),
                (None, io::ErrorKind::InvalidData) => push(&mut unreadable, path),
                (None, _) => return Err(e.into()),
            }
        }
    }

    if !conflicts.is_empty() {
        Err(ApplyError::Conflict(conflicts))
    } else if !unreadable.is_empty() {
        Err(ApplyError::Unreadable(unreadable))
    } else {
        Ok(())
    }
}

/// The parent's `_folder.toml` when deleting `path` changes its `order`
/// (as `Collection::delete` does), else `None`.
fn order_file_rewritten_by_delete(col: &Collection, path: &RelPath) -> Option<RelPath> {
    let (parent, file) = match path.as_str().rsplit_once('/') {
        Some((parent, file)) => (RelPath::from(parent), file),
        None => (RelPath::root(), path.as_str()),
    };
    let stem = file.strip_suffix(".toml").unwrap_or(file);
    let folder = col.folder_chain(path).pop().filter(|f| f.path == parent)?;
    folder
        .meta
        .order
        .iter()
        .any(|e| e == stem)
        .then(|| parent.join("_folder.toml"))
}
