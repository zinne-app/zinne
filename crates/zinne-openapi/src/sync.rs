//! Plan a sync of a collection against a newer spec (§8c, R9–R12).
//!
//! base = generated from the old snapshot, ours = the collection's linked
//! requests, theirs = generated from the new spec. Planning reads only the
//! two specs and the old snapshot's fingerprint; everything about the
//! collection comes from the in-memory [`Collection`] (R12). Applying the
//! plan is a separate step.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use zinne_core::collection::{Collection, Fingerprint, Folder, Node, RelPath, fingerprint_file};
use zinne_core::format::meta::OpenApiSource;
use zinne_core::model::{ApiKeyLocation, Auth, OAuth2Grant, Request};

use crate::generate::unique;
use crate::spec::load_spec_bytes;
use crate::{
    Field, FieldDiff, FieldOutcome, GenEnvironment, GenOperation, Generated, OpenApiError, Pick,
    ReportItem, Snapshot, generate, load_spec, merge, relative_source,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum RemovedChoice {
    #[default]
    Keep,
    Delete,
}

/// The user's picks: conflicting fields (default [`Pick::Mine`]) and
/// removed operations (default [`RemovedChoice::Keep`]).
#[derive(Clone, Debug, Default)]
pub struct Choices {
    pub conflicts: HashMap<(RelPath, Field), Pick>,
    pub removed: HashMap<RelPath, RemovedChoice>,
}

/// An operation new in the spec, with the file it will be written to.
#[derive(Clone, Debug)]
pub struct AddedOp {
    pub key: String,
    pub path: RelPath,
    pub request: Request,
}

/// One linked file whose operation is still in the spec and needs attention.
#[derive(Clone, Debug)]
pub struct ChangedOp {
    pub key: String,
    pub path: RelPath,
    pub base: Option<Request>,
    pub ours: Request,
    pub theirs: Request,
    pub diffs: Vec<FieldDiff>,
    /// "Tag changed from `a` to `b`; the request stays in `folder`"
    pub tag_note: Option<String>,
}

/// One linked file whose operation is gone from the spec.
#[derive(Clone, Debug)]
pub struct RemovedOp {
    pub key: String,
    pub path: RelPath,
    pub request: Request,
}

#[derive(Clone, Debug)]
pub struct SyncPlan {
    /// updated: `source` = new path (relative_source), `snapshot` = new snapshot path
    pub source: OpenApiSource,
    pub old_snapshot: String,
    pub added: Vec<AddedOp>,
    pub changed: Vec<ChangedOp>,
    pub removed: Vec<RemovedOp>,
    pub new_environments: Vec<GenEnvironment>,
    pub new_secret_vars: Vec<String>,
    /// Every secret variable of the new spec (R9: a new environment declares all of them).
    pub secret_vars: Vec<String>,
    pub report: Vec<ReportItem>,
    /// When the spec's global security differs from the base's: sync never
    /// changes the collection's `[auth]` (T14b), so the preview says so.
    pub auth_note: Option<String>,
    pub snapshot: Snapshot,
    /// Every file Apply may write or delete, with the fingerprint it must still have (None = must not exist).
    pub expected: Vec<(RelPath, Option<Fingerprint>)>,
}

impl SyncPlan {
    /// Nothing to add, change or remove, and no new environments or secrets.
    pub fn is_empty(&self) -> bool {
        self.added.is_empty()
            && self.changed.is_empty()
            && self.removed.is_empty()
            && self.new_environments.is_empty()
            && self.new_secret_vars.is_empty()
    }

    /// Changed operations with at least one conflicting field.
    pub fn conflicts(&self) -> impl Iterator<Item = &ChangedOp> {
        self.changed.iter().filter(|c| c.has_conflict())
    }

    /// Request files Apply may write or delete: changed, removed, added.
    pub fn target_paths(&self) -> Vec<RelPath> {
        let changed = self.changed.iter().map(|c| c.path.clone());
        let removed = self.removed.iter().map(|r| r.path.clone());
        let added = self.added.iter().map(|a| a.path.clone());
        changed.chain(removed).chain(added).collect()
    }
}

impl ChangedOp {
    /// The merge with each conflict resolved by `choices` (default: mine).
    pub fn resolved(&self, choices: &Choices) -> Request {
        let pick = |f: &Field| {
            choices
                .conflicts
                .get(&(self.path.clone(), f.clone()))
                .copied()
                .unwrap_or_default()
        };
        merge(self.base.as_ref(), &self.ours, &self.theirs, &pick).merged
    }

    fn has_conflict(&self) -> bool {
        self.diffs
            .iter()
            .any(|d| d.outcome == FieldOutcome::Conflict)
    }
}

/// Plan syncing the requests linked to `source_name` against `new_spec`.
/// Off the UI thread: reads the old snapshot and the new spec.
pub fn plan_sync(
    collection: &Collection,
    source_name: &str,
    new_spec: &Path,
) -> Result<SyncPlan, OpenApiError> {
    let old = collection
        .meta
        .openapi
        .iter()
        .find(|s| s.name == source_name)
        .ok_or_else(|| OpenApiError::UnknownSource(source_name.to_string()))?;
    if old.snapshot.is_empty() {
        return Err(OpenApiError::MissingSnapshot(old.snapshot.clone()));
    }
    if !valid_name(&old.name) || !valid_snapshot(&old.snapshot) {
        return Err(OpenApiError::InvalidSource(old.name.clone()));
    }
    let old_rel = RelPath::from(old.snapshot.as_str());
    let old_path = old_rel.to_path(&collection.root);
    // One read: the fingerprint and the base come from the same bytes.
    let old_bytes = match fs::read(&old_path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(OpenApiError::MissingSnapshot(old.snapshot.clone()));
        }
        Err(source) => {
            return Err(OpenApiError::Io {
                path: old_path,
                source,
            });
        }
    };
    let old_fingerprint = Some(Fingerprint::of(&old_bytes));
    let base = generate(&load_spec_bytes(&old_path, old_bytes)?, source_name);
    let spec = load_spec(new_spec)?;
    let theirs = generate(&spec, source_name);
    let snapshot = spec.snapshot();

    let ours = linked_requests(&collection.tree, source_name);
    let mut ours_by_key: HashMap<&str, Vec<&(String, RelPath, Request)>> = HashMap::new();
    for entry in &ours {
        ours_by_key.entry(entry.0.as_str()).or_default().push(entry);
    }
    let base_by_key: HashMap<&str, &GenOperation> = base
        .operations
        .iter()
        .map(|o| (o.key.as_str(), o))
        .collect();
    let theirs_keys: HashSet<&str> = theirs.operations.iter().map(|o| o.key.as_str()).collect();

    let existing = existing_files(collection);
    let mut added: Vec<AddedOp> = Vec::new();
    let mut changed = Vec::new();
    for op in &theirs.operations {
        let base_op = base_by_key.get(op.key.as_str()).copied();
        match ours_by_key.get(op.key.as_str()) {
            None if base_op.is_none() => {
                let stem = unique(&op.stem, |s| {
                    let p = folded(&op.folder.join(&format!("{s}.toml")));
                    existing.contains(&p) || added.iter().any(|a| folded(&a.path) == p)
                });
                added.push(AddedOp {
                    key: op.key.clone(),
                    path: op.folder.join(&format!("{stem}.toml")),
                    request: op.request.clone(),
                });
            }
            // In base and theirs but no file: the user deleted it (R10).
            None => {}
            Some(files) => {
                for (key, path, request) in files.iter().map(|e| (&e.0, &e.1, &e.2)) {
                    let base_req = base_op.map(|b| &b.request);
                    let m = merge(base_req, request, &op.request, &|_| Pick::Mine);
                    let tag_note = base_op
                        .filter(|b| b.folder != op.folder)
                        .map(|b| tag_note(b, op, path));
                    let has_conflict = m.diffs.iter().any(|d| d.outcome == FieldOutcome::Conflict);
                    if m.merged != *request || has_conflict || tag_note.is_some() {
                        changed.push(ChangedOp {
                            key: key.clone(),
                            path: path.clone(),
                            base: base_req.cloned(),
                            ours: request.clone(),
                            theirs: op.request.clone(),
                            diffs: m.diffs,
                            tag_note,
                        });
                    }
                }
            }
        }
    }

    let removed: Vec<RemovedOp> = ours
        .iter()
        .filter(|(key, _, _)| !theirs_keys.contains(key.as_str()))
        .map(|(key, path, request)| RemovedOp {
            key: key.clone(),
            path: path.clone(),
            request: request.clone(),
        })
        .collect();

    let new_environments = new_environments(collection, &existing, &base, &theirs);
    let new_secret_vars: Vec<String> = theirs
        .secret_vars
        .iter()
        .filter(|v| !base.secret_vars.contains(v))
        .cloned()
        .collect();

    let new_snapshot = format!(".openapi/{source_name}.{}", snapshot.ext);
    let mut expected: Vec<(RelPath, Option<Fingerprint>)> = Vec::new();
    for path in changed
        .iter()
        .map(|c| &c.path)
        .chain(removed.iter().map(|r| &r.path))
    {
        expected.push((path.clone(), collection.fingerprint(path)));
    }
    expected.extend(added.iter().map(|a| (a.path.clone(), None)));
    let collection_file = RelPath::from("collection.toml");
    expected.push((
        collection_file.clone(),
        collection.fingerprint(&collection_file),
    ));
    for env in &new_environments {
        let (env_file, secrets) = env_files(&env.name)?;
        expected.push((env_file, None));
        expected.push((secrets, None));
    }
    if !new_secret_vars.is_empty() {
        for env in &collection.environments {
            let (env_file, secrets) = env_files(&env.name)?;
            let fp = collection.fingerprint(&env_file);
            expected.push((env_file, fp));
            let fp = collection.fingerprint(&secrets);
            expected.push((secrets, fp));
        }
    }
    expected.push((old_rel, old_fingerprint));
    if new_snapshot != old.snapshot {
        // Usually absent; a partway Apply may have left it behind, and a
        // re-run overwrites it.
        let new_rel = RelPath::from(new_snapshot.as_str());
        let fp = fingerprint_file(&new_rel.to_path(&collection.root)).map_err(|source| {
            OpenApiError::Io {
                path: new_rel.to_path(&collection.root),
                source,
            }
        })?;
        expected.push((new_rel, fp));
    }

    let new_spec = absolute(new_spec)?;
    let root = absolute(&collection.root)?;
    Ok(SyncPlan {
        source: OpenApiSource {
            name: source_name.to_string(),
            source: relative_source(&root, &new_spec),
            snapshot: new_snapshot,
        },
        old_snapshot: old.snapshot.clone(),
        added,
        changed,
        removed,
        new_environments,
        new_secret_vars,
        secret_vars: theirs.secret_vars,
        report: theirs.report,
        auth_note: (theirs.auth != base.auth).then(|| {
            format!(
                "The spec now uses {}; set the collection's auth.",
                auth_description(&theirs.auth)
            )
        }),
        snapshot,
        expected,
    })
}

/// `(operation key, path, request)` of every request linked to `name`, in
/// tree order.
fn linked_requests(tree: &Folder, name: &str) -> Vec<(String, RelPath, Request)> {
    fn walk(folder: &Folder, name: &str, out: &mut Vec<(String, RelPath, Request)>) {
        for child in &folder.children {
            match child {
                Node::Folder(f) => walk(f, name, out),
                Node::Request(entry) => {
                    if let Some(source) =
                        entry.request.source.as_ref().filter(|s| s.openapi == name)
                    {
                        out.push((
                            source.operation.clone(),
                            entry.path.clone(),
                            entry.request.clone(),
                        ));
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(tree, name, &mut out);
    out
}

/// A path compared case-insensitively (macOS file systems fold case).
fn folded(path: &RelPath) -> String {
    path.as_str().to_lowercase()
}

/// `[[openapi]] name` is used as a file-name stem.
fn valid_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\\'])
}

/// `snapshot` must be exactly `.openapi/<file>`.
fn valid_snapshot(snapshot: &str) -> bool {
    match snapshot.split_once('/') {
        Some((".openapi", file)) => {
            !file.is_empty() && file != "." && file != ".." && !file.contains(['/', '\\'])
        }
        _ => false,
    }
}

/// Every file the collection knows of (loaded, recorded or unreadable),
/// [`folded`].
fn existing_files(collection: &Collection) -> HashSet<String> {
    fn walk(folder: &Folder, out: &mut HashSet<String>) {
        for child in &folder.children {
            match child {
                Node::Folder(f) => walk(f, out),
                Node::Request(entry) => {
                    out.insert(folded(&entry.path));
                }
            }
        }
    }
    let mut out: HashSet<String> = collection.fingerprints.keys().map(folded).collect();
    out.extend(collection.problems.iter().map(|p| folded(&p.path)));
    walk(&collection.tree, &mut out);
    out
}

fn tag_note(base: &GenOperation, theirs: &GenOperation, path: &RelPath) -> String {
    let tag = |t: &Option<String>| match t {
        Some(t) => format!("`{t}`"),
        None => "no tag".to_string(),
    };
    let folder = match path.as_str().rsplit_once('/') {
        Some((parent, _)) => format!("`{parent}`"),
        None => "the collection root".to_string(),
    };
    format!(
        "Tag changed from {} to {}; the request stays in {folder}",
        tag(&base.tag),
        tag(&theirs.tag)
    )
}

/// Theirs' servers whose URL no base server has, named per R9 against the
/// collection's environments (and leftover env or secrets files) and each other.
fn new_environments(
    collection: &Collection,
    existing: &HashSet<String>,
    base: &Generated,
    theirs: &Generated,
) -> Vec<GenEnvironment> {
    let mut out: Vec<GenEnvironment> = Vec::new();
    for env in &theirs.environments {
        // A server an environment already points at (e.g. one a partway
        // Apply created before failing) is not new (R14 convergence).
        if base.environments.iter().any(|b| b.base_url == env.base_url)
            || collection
                .environments
                .iter()
                .any(|e| e.vars.get("baseUrl") == Some(&env.base_url))
        {
            continue;
        }
        let name = unique(&env.name, |n| {
            collection.environments.iter().any(|e| e.name == n)
                || out.iter().any(|e| e.name == n)
                || Collection::environment_file(n).is_ok_and(|f| existing.contains(&folded(&f)))
                || Collection::secrets_file(n).is_ok_and(|f| existing.contains(&folded(&f)))
        });
        out.push(GenEnvironment {
            name,
            base_url: env.base_url.clone(),
        });
    }
    out
}

/// How a generated collection auth reads in a sentence.
fn auth_description(auth: &Auth) -> String {
    match auth {
        Auth::Inherit | Auth::None => "no authentication".into(),
        Auth::Bearer { .. } => "bearer token auth".into(),
        Auth::Basic { .. } => "basic auth".into(),
        Auth::Digest { .. } => "digest auth".into(),
        Auth::AwsSigV4(_) => "an AWS signature".into(),
        Auth::OAuth2(o) => match &o.grant {
            OAuth2Grant::ClientCredentials => "OAuth 2.0 client credentials".into(),
            OAuth2Grant::AuthorizationCode { .. } => "OAuth 2.0 authorization code".into(),
            OAuth2Grant::Password { .. } => "OAuth 2.0 password grant".into(),
        },
        Auth::ApiKey { key, location, .. } => {
            let place = match location {
                ApiKeyLocation::Header => "header",
                ApiKeyLocation::Query => "query parameter",
            };
            format!("an API key in the `{key}` {place}")
        }
    }
}

/// `environments/<name>.toml` and `.local/secrets/<name>.toml`.
fn env_files(name: &str) -> Result<(RelPath, RelPath), OpenApiError> {
    let err = |source| OpenApiError::Io {
        path: PathBuf::from(name),
        source,
    };
    Ok((
        Collection::environment_file(name).map_err(err)?,
        Collection::secrets_file(name).map_err(err)?,
    ))
}

fn absolute(path: &Path) -> Result<PathBuf, OpenApiError> {
    std::path::absolute(path).map_err(|source| OpenApiError::Io {
        path: path.to_path_buf(),
        source,
    })
}
