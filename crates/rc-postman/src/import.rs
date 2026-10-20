//! Import a Postman collection (with environments and globals) as a new
//! collection folder (D3, R14, R18, R19).
//!
//! The output depends only on the input files and the user's secret choices:
//! every list is written in Postman's order and nothing comes out of a hash map.

use std::io;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use rc_core::collection::{
    Collection, RelPath, ensure_local_ignored, write_atomic, write_new_collection,
};
use rc_core::format::meta::{
    CollectionMeta, Environment, FolderMeta, write_collection, write_environment, write_folder,
    write_secrets,
};
use rc_core::format::write_request;
use rc_core::fsops::slugify;
use rc_core::report::ReportEntry;

use crate::collection::unique;
use crate::{
    FileKind, PmCollection, PmEnvironment, PmFolder, PmNode, PostmanError, ReportItem, ReportKind,
    SecretCandidate, SecretScope, map_collection, map_environment, map_globals, read_file,
    secret_candidates,
};

/// The folder name when the collection has no usable name (R14).
const DEFAULT_FOLDER: &str = "postman";
/// The environment file name when an environment has no usable name.
const DEFAULT_ENV_FILE: &str = "environment";
/// The environment created to hold collection secrets when none is imported (R19).
const DEFAULT_ENV: &str = "default";

/// A collection and its extra files read and mapped, ready to be written.
/// `Send`: build it off the UI thread, and write it there too.
#[derive(Clone, Debug)]
pub struct PostmanImport {
    /// The collection file, absolute.
    pub source: PathBuf,
    /// The suggested folder name (R14).
    pub name: String,
    pub collection: PmCollection,
    /// In the order given; `file_name`s are unique within the import.
    pub environments: Vec<PmEnvironment>,
    /// All globals files merged, first value of a name kept.
    pub globals: IndexMap<String, String>,
    /// R19 candidates in `secret_candidates` order; `secret` is the user's choice.
    pub secrets: Vec<SecretCandidate>,
    /// Everything prepare noticed: the collection's report (moved here, so
    /// `collection.report` is empty), then each extra file's.
    pub report: Vec<ReportItem>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImportSummary {
    pub requests: usize,
    pub folders: usize,
    /// Counts the `default` environment when R19 creates it.
    pub environments: usize,
}

#[derive(Clone, Debug)]
pub struct ImportResult {
    pub root: PathBuf,
    pub report: Vec<ReportEntry>,
    pub requests: usize,
}

/// One environment as written: file stem, `[vars]`, and the secrets in order.
pub(crate) struct EnvOut<'a> {
    pub(crate) file_name: String,
    /// `environment <name>`; `None` for the R19 `default` environment.
    pub(crate) context: Option<String>,
    pub(crate) vars: IndexMap<String, String>,
    pub(crate) secrets: Vec<(&'a str, &'a str)>,
}

impl PostmanImport {
    /// Read + map `collection` and each extra environment/globals file; call off the UI thread.
    /// An extra that is a collection → `NotAnEnvironment`; `collection` not a collection → `NotACollection`.
    pub fn prepare(collection: &Path, extra: &[PathBuf]) -> Result<PostmanImport, PostmanError> {
        let file = read_file(collection)?;
        let found = match file.kind {
            FileKind::Collection(_) => None,
            FileKind::Environment => Some("environment"),
            FileKind::Globals => Some("globals file"),
        };
        if let Some(found) = found {
            return Err(PostmanError::NotACollection {
                path: collection.to_path_buf(),
                found,
            });
        }
        let base_dir = collection.parent().unwrap_or(Path::new(""));
        let mut mapped = map_collection(&file, base_dir);
        // One source of truth: the collection's report moves into `report`.
        let mut report = std::mem::take(&mut mapped.report);

        let mut environments: Vec<PmEnvironment> = Vec::new();
        let mut globals: IndexMap<String, String> = IndexMap::new();
        read_extras(extra, &mut environments, &mut globals, &mut report)?;
        // R18: a name both define keeps the collection's value.
        for (name, value) in &globals {
            if mapped.vars.get(name).is_some_and(|first| first != value) {
                report.push(ReportItem {
                    kind: ReportKind::VariableConflict,
                    item: Some("globals".to_string()),
                    message: format!(
                        "`{name}` keeps the collection's value; the globals value was dropped"
                    ),
                    request: None,
                });
            }
        }
        let secrets = secret_candidates(&environments, &mapped.vars, &globals);
        let name = if mapped.name.chars().any(|c| c.is_ascii_alphanumeric()) {
            slugify(&mapped.name)
        } else {
            DEFAULT_FOLDER.to_string()
        };
        let source = std::path::absolute(collection).map_err(|source| PostmanError::Io {
            path: collection.to_path_buf(),
            source,
        })?;
        Ok(PostmanImport {
            source,
            name,
            collection: mapped,
            environments,
            globals,
            secrets,
            report,
        })
    }

    /// The suggested folder name (R14).
    pub fn folder_name(&self) -> &str {
        &self.name
    }

    pub fn summary(&self) -> ImportSummary {
        ImportSummary {
            requests: self.collection.requests().count(),
            folders: self.collection.folder_count(),
            environments: self.environments.len() + usize::from(self.needs_default_env()),
        }
    }

    /// Tick or untick candidate `ix`; out of range is ignored.
    pub fn set_secret(&mut self, ix: usize, secret: bool) {
        if let Some(c) = self.secrets.get_mut(ix) {
            c.secret = secret;
        }
    }

    /// Write at `dest` (which must not exist) via `write_new_collection`; off the UI thread.
    pub fn write(&self, dest: &Path) -> io::Result<ImportResult> {
        let dest = std::path::absolute(dest)?;
        let result = write_new_collection(&dest, |tmp| self.write_into(tmp))?;
        Ok(ImportResult {
            root: dest,
            ..result
        })
    }

    /// R19: confirmed collection or global secrets and no environment to hold them.
    fn needs_default_env(&self) -> bool {
        self.environments.is_empty() && !self.collection_secrets().is_empty()
    }

    /// The confirmed `Collection`-scope secret names, in candidate order.
    fn collection_secrets(&self) -> Vec<&str> {
        collection_secrets(&self.secrets)
    }

    /// The collection's `[vars]` then the globals it lacks (R18), secrets included.
    fn merged_vars(&self) -> IndexMap<String, String> {
        let mut vars = self.collection.vars.clone();
        for (name, value) in &self.globals {
            if !vars.contains_key(name) {
                vars.insert(name.clone(), value.clone());
            }
        }
        vars
    }

    /// The environments to write, R19 applied: [`environments_out`], plus
    /// the `default` environment when there is none to hold a collection secret.
    fn environments_out<'a>(
        &'a self,
        merged: &'a IndexMap<String, String>,
    ) -> (Vec<EnvOut<'a>>, Vec<ReportEntry>) {
        let shared: Vec<(&str, &str)> = self
            .collection_secrets()
            .into_iter()
            .map(|name| (name, merged.get(name).map_or("", String::as_str)))
            .collect();
        let (mut out, conflicts, _) = environments_out(
            &self.environments,
            &self.secrets,
            &shared,
            SharedFrom::Collection,
        );
        if out.is_empty() && !shared.is_empty() {
            out.push(EnvOut {
                file_name: DEFAULT_ENV.to_string(),
                context: None,
                vars: IndexMap::new(),
                secrets: shared,
            });
        }
        (out, conflicts)
    }

    /// Fill `dir`, the temp sibling `write_new_collection` renames into place.
    fn write_into(&self, dir: &Path) -> io::Result<ImportResult> {
        let c = &self.collection;
        let merged = self.merged_vars();
        let shared = self.collection_secrets();
        let meta = CollectionMeta {
            version: 1,
            name: if c.name.trim().is_empty() {
                self.name.clone()
            } else {
                c.name.clone()
            },
            vars: merged
                .iter()
                .filter(|(n, _)| !shared.contains(&n.as_str()))
                .map(|(n, v)| (n.clone(), v.clone()))
                .collect(),
            headers: Vec::new(),
            auth: c.auth.clone(),
            scripts: c.scripts.clone(),
            openapi: Vec::new(),
        };
        write_atomic(&dir.join("collection.toml"), &write_collection(&meta, None))?;
        write_folders(dir, &c.root, &RelPath::root())?;

        let paths: Vec<RelPath> = c.requests().map(|(p, _)| p).collect();
        for (path, r) in c.requests() {
            write_atomic(&path.to_path(dir), &write_request(&r.request, None))?;
        }

        let mut moved: Vec<ReportEntry> = Vec::new();
        let (envs, conflicts) = self.environments_out(&merged);
        for env in envs {
            let env_file = Collection::environment_file(&env.file_name)?;
            let e = Environment {
                name: env.file_name.clone(),
                vars: env.vars,
                secret_names: env.secrets.iter().map(|s| s.0.to_string()).collect(),
            };
            write_atomic(&env_file.to_path(dir), &write_environment(&e, None))?;
            if env.secrets.is_empty() {
                continue;
            }
            let secrets_file = Collection::secrets_file(&env.file_name)?;
            let values: IndexMap<String, String> = env
                .secrets
                .iter()
                .map(|(n, v)| (n.to_string(), v.to_string()))
                .collect();
            write_atomic(&secrets_file.to_path(dir), &write_secrets(&values, None))?;
            for (name, _) in &env.secrets {
                moved.push(secret_moved(name, &secrets_file, env.context.clone()));
            }
        }
        ensure_local_ignored(dir)?;

        let mut report = report_entries(&self.report, &paths);
        report.extend(conflicts);
        report.extend(moved);
        Ok(ImportResult {
            root: dir.to_path_buf(),
            report,
            requests: paths.len(),
        })
    }
}

/// The confirmed `Collection`-scope secret names, in candidate order.
pub(crate) fn collection_secrets(secrets: &[SecretCandidate]) -> Vec<&str> {
    secrets
        .iter()
        .filter(|c| c.secret && c.scope == SecretScope::Collection)
        .map(|c| c.name.as_str())
        .collect()
}

/// For each candidate, the index of the environment it belongs to.
/// `secret_candidates` lists each environment's candidates in turn, in
/// its variable order, so a walk in that order pairs them up even when
/// two environments share a name.
fn candidate_owners(
    environments: &[PmEnvironment],
    secrets: &[SecretCandidate],
) -> Vec<Option<usize>> {
    let mut owners = vec![None; secrets.len()];
    let mut next = 0;
    for (ix, env) in environments.iter().enumerate() {
        for name in env.vars.keys() {
            if let Some(c) = secrets.get(next)
                && matches!(c.scope, SecretScope::Environment(_))
                && &c.name == name
            {
                owners[next] = Some(ix);
                next += 1;
            }
        }
    }
    owners
}

/// A `VariableConflict` report entry.
pub(crate) fn conflict(message: String, context: Option<String>) -> ReportEntry {
    ReportEntry {
        kind: ReportKind::VariableConflict.label().to_string(),
        message,
        context,
        request: None,
    }
}

/// Where a shared (collection-scope) secret's value came from, for the report.
#[derive(Clone, Copy)]
pub(crate) enum SharedFrom {
    Collection,
    Globals,
}

/// Ruling T12a: environment `env` defines `name` itself, so the shared
/// value was not copied there. Never carries a value.
pub(crate) fn shadowed(
    name: &str,
    env: &str,
    from: SharedFrom,
    context: Option<String>,
) -> ReportEntry {
    let whose = match from {
        SharedFrom::Collection => "the collection's value",
        SharedFrom::Globals => "the globals value",
    };
    conflict(
        format!("`{name}`: environment {env} defines its own value; {whose} was not copied there"),
        context,
    )
}

/// Ruling T12a: no environment took the shared value of `name`.
pub(crate) fn dropped(name: &str, from: SharedFrom) -> ReportEntry {
    let noun = match from {
        SharedFrom::Collection => "collection",
        SharedFrom::Globals => "globals",
    };
    conflict(
        format!("`{name}`'s {noun} value was dropped: every environment defines its own"),
        None,
    )
}

/// A `SecretMoved` report entry for `name`, now in `file`.
pub(crate) fn secret_moved(name: &str, file: &RelPath, context: Option<String>) -> ReportEntry {
    ReportEntry {
        kind: ReportKind::SecretMoved.label().to_string(),
        message: format!("{name} moved to {}", file.as_str()),
        context,
        request: None,
    }
}

/// `prepare`'s report as generic entries; `paths` maps request indices.
pub(crate) fn report_entries(items: &[ReportItem], paths: &[RelPath]) -> Vec<ReportEntry> {
    items
        .iter()
        .map(|item| ReportEntry {
            kind: item.kind.label().to_string(),
            message: item.message.clone(),
            context: item.item.clone(),
            request: item.request.and_then(|ix| paths.get(ix).cloned()),
        })
        .collect()
}

/// The imported environments as written, R19 applied: each keeps its
/// confirmed secrets apart, and takes each `shared` (collection or global)
/// secret it doesn't define itself. Also returns a `VariableConflict` entry
/// for each environment that keeps its own value of a shared secret (Ruling
/// T12a), and one more when that leaves a shared value in no environment.
/// `from` names where `shared` came from in those entries. Also returns the
/// `shared` names some environment took.
/// No environments → no entries; the caller decides where `shared` goes.
pub(crate) fn environments_out<'a>(
    environments: &'a [PmEnvironment],
    secrets: &'a [SecretCandidate],
    shared: &[(&'a str, &'a str)],
    from: SharedFrom,
) -> (Vec<EnvOut<'a>>, Vec<ReportEntry>, Vec<&'a str>) {
    let owners = candidate_owners(environments, secrets);
    let mut conflicts: Vec<ReportEntry> = Vec::new();
    let mut placed: Vec<&str> = Vec::new();
    let out: Vec<EnvOut> = environments
        .iter()
        .enumerate()
        .map(|(ix, env)| {
            let context = Some(format!("environment {}", env.name));
            let mut vars = env.vars.clone();
            let mut env_secrets = Vec::new();
            for (c, owner) in secrets.iter().zip(&owners) {
                if c.secret && *owner == Some(ix) {
                    let value = env.vars.get(&c.name).map_or("", String::as_str);
                    env_secrets.push((c.name.as_str(), value));
                    vars.shift_remove(&c.name);
                }
            }
            // The environment's own value of a name wins there (Postman priority).
            for &(name, value) in shared {
                if env.vars.contains_key(name) {
                    conflicts.push(shadowed(name, &env.name, from, context.clone()));
                } else {
                    env_secrets.push((name, value));
                    if !placed.contains(&name) {
                        placed.push(name);
                    }
                }
            }
            EnvOut {
                file_name: env.file_name.clone(),
                context,
                vars,
                secrets: env_secrets,
            }
        })
        .collect();
    if !out.is_empty() {
        for &(name, _) in shared {
            if !placed.contains(&name) {
                conflicts.push(dropped(name, from));
            }
        }
    }
    (out, conflicts, placed)
}

/// An environment's file name before de-duplication: its slug, or
/// `environment` when the name has nothing to slug.
pub(crate) fn env_base(env: &PmEnvironment) -> String {
    if env.name.chars().any(|c| c.is_ascii_alphanumeric()) {
        slugify(&env.name)
    } else {
        DEFAULT_ENV_FILE.to_string()
    }
}

/// Read + map each environment or globals file in `paths` (a collection →
/// `NotAnEnvironment`). Environment `file_name`s are made unique within the
/// import; globals files merge, first value of a name kept.
pub(crate) fn read_extras(
    paths: &[PathBuf],
    environments: &mut Vec<PmEnvironment>,
    globals: &mut IndexMap<String, String>,
    report: &mut Vec<ReportItem>,
) -> Result<(), PostmanError> {
    for path in paths {
        let file = read_file(path)?;
        match file.kind {
            FileKind::Collection(_) => {
                return Err(PostmanError::NotAnEnvironment(path.clone()));
            }
            FileKind::Environment => {
                let (mut env, items) = map_environment(&file);
                report.extend(items);
                env.file_name = unique(&env_base(&env), |n| {
                    environments.iter().any(|e| e.file_name == n)
                });
                environments.push(env);
            }
            FileKind::Globals => {
                let (vars, items) = map_globals(&file);
                report.extend(items);
                for (name, value) in vars {
                    merge_first(globals, name, value, "globals", report);
                }
            }
        }
    }
    Ok(())
}

/// Each folder's `_folder.toml` when it isn't the default (R14: `order` with
/// two or more children). The root takes only `order`.
fn write_folders(dir: &Path, folder: &PmFolder, at: &RelPath) -> io::Result<()> {
    let order = if folder.children.len() >= 2 {
        folder
            .children
            .iter()
            .map(|child| match child {
                PmNode::Folder(f) => f.dir.clone(),
                PmNode::Request(r) => r.stem.clone(),
            })
            .collect()
    } else {
        Vec::new()
    };
    let meta = if at.is_root() {
        FolderMeta {
            order,
            ..FolderMeta::default()
        }
    } else {
        FolderMeta {
            headers: Vec::new(),
            auth: folder.auth.clone(),
            scripts: folder.scripts.clone(),
            order,
        }
    };
    if !at.is_root() {
        // An empty folder still gets its directory, matching `summary().folders`.
        std::fs::create_dir_all(at.to_path(dir))?;
    }
    if meta != FolderMeta::default() {
        let path = at.join("_folder.toml").to_path(dir);
        write_atomic(&path, &write_folder(&meta, None))?;
    }
    for child in &folder.children {
        if let PmNode::Folder(f) = child {
            write_folders(dir, f, &at.join(&f.dir))?;
        }
    }
    Ok(())
}

/// Adds `name` unless present; a different later value is reported `VariableConflict`.
fn merge_first(
    vars: &mut IndexMap<String, String>,
    name: String,
    value: String,
    scope: &str,
    report: &mut Vec<ReportItem>,
) {
    match vars.get(&name) {
        Some(first) if *first != value => report.push(ReportItem {
            kind: ReportKind::VariableConflict,
            item: Some(scope.to_string()),
            message: format!("`{name}` keeps its first value; a later one was dropped"),
            request: None,
        }),
        Some(_) => {}
        None => {
            vars.insert(name, value);
        }
    }
}
