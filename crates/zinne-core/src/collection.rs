//! Loading a collection folder into a tree of folders and requests.

use std::collections::HashMap;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use thiserror::Error;

use crate::error::FormatError;
use crate::format::meta::{
    CollectionMeta, Environment, FolderMeta, parse_collection, parse_environment, parse_folder,
    parse_secrets, write_collection, write_environment, write_folder, write_secrets,
};
use crate::format::{parse_request, write_request};
use crate::model::Request;

const COLLECTION_FILE: &str = "collection.toml";
pub(crate) const FOLDER_FILE: &str = "_folder.toml";
pub(crate) const ENVIRONMENTS_DIR: &str = "environments";
pub(crate) const LOCAL_DIR: &str = ".local";

#[derive(Debug, Error)]
pub enum LoadError {
    #[error("collection file not found: {}", .0.display())]
    Missing(PathBuf),
    #[error("i/o error: {0}")]
    Io(#[from] io::Error),
    #[error("invalid collection file: {0}")]
    Format(#[from] FormatError),
    #[error("unsupported collection format version {0}")]
    UnsupportedVersion(u32),
}

/// A '/'-separated path relative to the collection root, e.g. `auth/login.toml`.
/// The root itself is the empty path. It is a logical key: build disk paths with
/// [`RelPath::to_path`], never by joining strings with `/`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RelPath(String);

impl RelPath {
    pub fn root() -> Self {
        RelPath(String::new())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    /// This path with one more component.
    pub fn join(&self, name: &str) -> RelPath {
        if self.is_root() {
            RelPath(name.to_string())
        } else {
            RelPath(format!("{}/{name}", self.0))
        }
    }

    pub fn components(&self) -> impl Iterator<Item = &str> {
        self.0.split('/').filter(|c| !c.is_empty())
    }

    /// Check that this path names a request file inside the collection:
    /// non-empty; no empty, `.`, `..` or hidden (`.`-prefixed) component; not
    /// under the root `environments` folder; ending in `.toml`; and not a
    /// `collection.toml` or `_folder.toml`. Fails with `InvalidInput`.
    pub fn validate_request_path(&self) -> io::Result<()> {
        let bad = |why: &str| {
            Err(invalid_input(format!(
                "invalid request path `{}`: {why}",
                self.0
            )))
        };
        if self.is_root() {
            return bad("empty");
        }
        let comps: Vec<&str> = self.0.split('/').collect();
        if comps.iter().any(|c| c.is_empty() || c.starts_with('.')) {
            return bad("empty, relative or hidden component");
        }
        if comps[0] == ENVIRONMENTS_DIR {
            return bad("inside the environments folder");
        }
        let file = comps[comps.len() - 1];
        if !file.ends_with(".toml") {
            return bad("not a .toml file");
        }
        if file == COLLECTION_FILE || file == FOLDER_FILE {
            return bad("reserved file name");
        }
        Ok(())
    }

    /// The location on disk under `root`, one `Path::join` per component.
    pub fn to_path(&self, root: &Path) -> PathBuf {
        self.components().fold(root.to_path_buf(), |p, c| p.join(c))
    }
}

impl From<&str> for RelPath {
    fn from(s: &str) -> Self {
        RelPath(s.to_string())
    }
}

#[derive(Clone, Debug)]
pub struct Folder {
    pub path: RelPath,
    pub name: String,
    pub meta: FolderMeta,
    pub children: Vec<Node>,
}

// A tree holds few enough nodes that boxing requests gains nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug)]
pub enum Node {
    Folder(Folder),
    Request(RequestEntry),
}

#[derive(Clone, Debug)]
pub struct RequestEntry {
    pub path: RelPath,
    pub request: Request,
}

/// A file that could not be read or parsed; the rest of the collection loaded.
#[derive(Clone, Debug)]
pub struct LoadProblem {
    pub path: RelPath,
    pub error: FormatError,
}

/// A hash of a file's bytes. Only comparable within one process.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Fingerprint(u64);

impl Fingerprint {
    pub fn of(bytes: &[u8]) -> Self {
        let mut h = DefaultHasher::new();
        bytes.hash(&mut h);
        Fingerprint(h.finish())
    }
}

/// The fingerprint of the file at `path`, or `None` when it does not exist.
pub fn fingerprint_file(path: &Path) -> io::Result<Option<Fingerprint>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(Fingerprint::of(&bytes))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// A collection, folder, environment or secrets file changed on disk since
/// it was loaded or last written by us, so the write was refused (nothing
/// written). It travels inside an `io::Error`; find it with
/// [`changed_on_disk`].
#[derive(Debug, Error)]
#[error("{} changed on disk", .0.as_str())]
pub struct ChangedOnDisk(pub RelPath);

/// The file a write was refused for, when `e` is a [`ChangedOnDisk`].
pub fn changed_on_disk(e: &io::Error) -> Option<&RelPath> {
    e.get_ref()
        .and_then(|inner| inner.downcast_ref::<ChangedOnDisk>())
        .map(|c| &c.0)
}

#[derive(Debug, Error)]
pub enum SaveError {
    #[error("file changed on disk")]
    Conflict,
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// What a proposed environment name collides with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EnvNameTaken {
    /// An environment, loaded or not, already has the name.
    Environment,
    /// Only local secrets are left over from an earlier environment: the
    /// name their file has on disk, which may differ in letter case.
    Leftovers(String),
}

#[derive(Clone, Debug)]
pub struct Collection {
    pub root: PathBuf,
    pub meta: CollectionMeta,
    pub tree: Folder,
    pub environments: Vec<Environment>,
    pub secrets: HashMap<String, IndexMap<String, String>>,
    pub problems: Vec<LoadProblem>,
    /// Fingerprint of each file as loaded or last written by us: requests,
    /// `collection.toml`, every `_folder.toml`, `environments/*.toml` and
    /// `.local/secrets/*.toml`.
    pub fingerprints: HashMap<RelPath, Fingerprint>,
}

impl Collection {
    /// Load the collection at `root`. Fails only when `collection.toml` is
    /// missing or invalid; any other bad file is reported in `problems`.
    pub fn load(root: &Path) -> Result<Collection, LoadError> {
        let file = root.join(COLLECTION_FILE);
        let bytes = match fs::read(&file) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(LoadError::Missing(file)),
            Err(e) => return Err(e.into()),
        };
        let mut fingerprints = HashMap::new();
        fingerprints.insert(RelPath::from(COLLECTION_FILE), Fingerprint::of(&bytes));
        let text =
            String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let meta = parse_collection(&text)?;
        if meta.version != 1 {
            return Err(LoadError::UnsupportedVersion(meta.version));
        }

        let mut problems = Vec::new();
        let mut root_meta = FolderMeta {
            headers: meta.headers.clone(),
            auth: meta.auth.clone(),
            scripts: meta.scripts.clone(),
            order: Vec::new(),
        };
        // A root `_folder.toml` may still supply the child order.
        if let Some(m) = read_folder_meta(root, &RelPath::root(), &mut problems, &mut fingerprints)
        {
            root_meta.order = m.order;
        }
        let children = load_children(
            root,
            &RelPath::root(),
            &root_meta.order,
            &mut problems,
            &mut fingerprints,
        );
        let tree = Folder {
            path: RelPath::root(),
            name: meta.name.clone(),
            meta: root_meta,
            children,
        };

        let mut environments = load_environments(root, &mut problems, &mut fingerprints);
        sort_environments(&mut environments, &meta.environments);
        let secrets = load_secrets(root, &mut problems, &mut fingerprints);
        Ok(Collection {
            root: root.to_path_buf(),
            meta,
            tree,
            environments,
            secrets,
            problems,
            fingerprints,
        })
    }

    /// The full environment order: names listed in `collection.toml` that are
    /// loaded or are a broken `environments/<name>.toml`, in list order, then
    /// the loaded environments not listed, in file-name order.
    pub fn environment_order(&self) -> Vec<String> {
        let broken = |name: &str| {
            let file = format!("{ENVIRONMENTS_DIR}/{name}.toml");
            self.problems.iter().any(|p| p.path.as_str() == file)
        };
        let loaded = |name: &str| self.environments.iter().any(|e| e.name == name);
        let mut out: Vec<String> = Vec::new();
        for name in &self.meta.environments {
            if (loaded(name) || broken(name)) && !out.contains(name) {
                out.push(name.clone());
            }
        }
        for env in &self.environments {
            if !out.contains(&env.name) {
                out.push(env.name.clone());
            }
        }
        out
    }

    /// The fingerprint of the file as loaded or last written by us.
    pub fn fingerprint(&self, path: &RelPath) -> Option<Fingerprint> {
        self.fingerprints.get(path).copied()
    }

    pub fn request(&self, path: &RelPath) -> Option<&Request> {
        let mut folder = &self.tree;
        let comps: Vec<&str> = path.components().collect();
        let (_, dirs) = comps.split_last()?;
        for dir in dirs {
            folder = child_folder(folder, dir)?;
        }
        folder.children.iter().find_map(|n| match n {
            Node::Request(r) if r.path == *path => Some(&r.request),
            _ => None,
        })
    }

    /// Write `req` to `path` (creating parent directories), keeping the existing
    /// file's formatting, and update the in-memory tree. Fails with
    /// `InvalidInput` for a path [`RelPath::validate_request_path`] rejects and
    /// with `InvalidData` (touching nothing) when the existing file is not valid TOML.
    pub fn save_request(&mut self, path: &RelPath, req: &Request) -> io::Result<()> {
        path.validate_request_path()?;
        let file = path.to_path(&self.root);
        let existing = read_existing(&file)?;
        let contents = write_request(req, existing.as_deref());
        write_atomic(&file, &contents)?;
        insert_request(&mut self.tree, path, req.clone());
        self.fingerprints
            .insert(path.clone(), Fingerprint::of(contents.as_bytes()));
        Ok(())
    }

    /// Like [`Collection::save_request`], but refuses with `Conflict` (writing
    /// nothing) unless the file on disk is still what we loaded or last saved,
    /// or is absent and was never recorded (a new file).
    pub fn save_request_if_unchanged(
        &mut self,
        path: &RelPath,
        req: &Request,
    ) -> Result<(), SaveError> {
        path.validate_request_path()?;
        let on_disk = fingerprint_file(&path.to_path(&self.root))?;
        if on_disk != self.fingerprints.get(path).copied() {
            return Err(SaveError::Conflict);
        }
        Ok(self.save_request(path, req)?)
    }

    /// Write `collection.toml` (keeping the existing file's formatting) and update
    /// the in-memory meta and the root folder's inherited headers, auth and
    /// scripts. Fails with `InvalidData` (touching nothing) when the existing
    /// file is not valid TOML, and with [`ChangedOnDisk`] (touching nothing)
    /// when it changed on disk since it was loaded or last written by us.
    pub fn save_collection_meta(&mut self, meta: &CollectionMeta) -> io::Result<()> {
        let rel = RelPath::from(COLLECTION_FILE);
        let existing = self.read_unchanged(&rel)?;
        self.write_tracked(&rel, &write_collection(meta, existing.as_deref()))?;
        self.meta = CollectionMeta {
            version: 1,
            ..meta.clone()
        };
        sort_environments(&mut self.environments, &self.meta.environments);
        self.tree.name = meta.name.clone();
        self.tree.meta.headers = meta.headers.clone();
        self.tree.meta.auth = meta.auth.clone();
        self.tree.meta.scripts = meta.scripts.clone();
        Ok(())
    }

    /// Write the `_folder.toml` of `folder` (the root for the empty path) and
    /// update the tree, re-sorting the folder's children by the new `order`. An
    /// empty `meta` for a folder without a `_folder.toml` writes nothing. Fails
    /// with `NotFound` for an unknown folder, with `InvalidData` (touching
    /// nothing) when the existing file is not valid TOML, and with
    /// [`ChangedOnDisk`] (touching nothing) when it changed on disk since it
    /// was loaded or last written by us.
    ///
    /// The root takes only `order` from its `_folder.toml`; its headers, auth and
    /// scripts come from `collection.toml` ([`Collection::save_collection_meta`]),
    /// so those fields of `meta` are ignored and the file's own are kept.
    pub fn save_folder_meta(&mut self, folder: &RelPath, meta: &FolderMeta) -> io::Result<()> {
        if find_folder_mut(&mut self.tree, folder).is_none() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("no folder `{}` in the collection", folder.as_str()),
            ));
        }
        let rel = folder.join(FOLDER_FILE);
        let file = rel.to_path(&self.root);
        let existing = self.read_unchanged(&rel)?;
        let on_disk = if folder.is_root() {
            let mut kept = match existing.as_deref().map(parse_folder).transpose() {
                Ok(m) => m.unwrap_or_default(),
                Err(e) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("{} is malformed, not overwriting: {e}", file.display()),
                    ));
                }
            };
            kept.order = meta.order.clone();
            kept
        } else {
            meta.clone()
        };
        if existing.is_some() || on_disk != FolderMeta::default() {
            self.write_tracked(&rel, &write_folder(&on_disk, existing.as_deref()))?;
        }
        let target = find_folder_mut(&mut self.tree, folder).expect("checked above");
        if folder.is_root() {
            target.meta.order = meta.order.clone();
        } else {
            target.meta = meta.clone();
        }
        sort_children(target);
        Ok(())
    }

    /// Write `environments/<name>.toml` and update the in-memory environment.
    /// Refused like [`Collection::save_collection_meta`].
    pub fn save_environment(&mut self, env: &Environment) -> io::Result<()> {
        let rel = Collection::environment_file(&env.name)?;
        let existing = self.read_unchanged(&rel)?;
        self.write_tracked(&rel, &write_environment(env, existing.as_deref()))?;
        match self.environments.iter_mut().find(|e| e.name == env.name) {
            Some(slot) => *slot = env.clone(),
            None => self.environments.push(env.clone()),
        }
        Ok(())
    }

    /// Write `.local/secrets/<env_name>.toml`, making sure `.local/` is
    /// git-ignored. Refused like [`Collection::save_collection_meta`].
    pub fn save_secrets(
        &mut self,
        env_name: &str,
        vars: &IndexMap<String, String>,
    ) -> io::Result<()> {
        let rel = Collection::secrets_file(env_name)?;
        let existing = self.read_unchanged(&rel)?;
        ensure_local_ignored(&self.root)?;
        self.write_tracked(&rel, &write_secrets(vars, existing.as_deref()))?;
        self.secrets.insert(env_name.to_string(), vars.clone());
        Ok(())
    }

    /// Delete `environments/<name>.toml` (already gone is fine) and forget the
    /// environment. Refused like [`Collection::save_collection_meta`].
    pub fn remove_environment(&mut self, name: &str) -> io::Result<()> {
        let rel = Collection::environment_file(name)?;
        self.remove_tracked(&rel)?;
        self.environments.retain(|e| e.name != name);
        Ok(())
    }

    /// Delete `.local/secrets/<name>.toml` (already gone is fine) and forget
    /// the secrets. Refused like [`Collection::save_collection_meta`].
    pub fn remove_secrets(&mut self, name: &str) -> io::Result<()> {
        let rel = Collection::secrets_file(name)?;
        self.remove_tracked(&rel)?;
        self.secrets.remove(name);
        Ok(())
    }

    /// Rename an environment whose new name differs only in letter case, which
    /// on a case-insensitive file system cannot be a plain rename onto an
    /// existing name: each file goes through `<old>.renaming.tmp`. Refused
    /// like [`Collection::save_collection_meta`], for both files before
    /// either is touched.
    ///
    /// When the secrets file fails to move, the environment file is moved
    /// back, so the environment keeps its old name on disk and in memory. If
    /// even that fails, memory follows the disk: the environment has the new
    /// name and its secrets stay under the old one.
    pub fn rename_environment_case(&mut self, from: &str, to: &str) -> io::Result<()> {
        let env_files = (
            Collection::environment_file(from)?,
            Collection::environment_file(to)?,
        );
        let secret_files = (
            Collection::secrets_file(from)?,
            Collection::secrets_file(to)?,
        );
        self.ensure_unchanged(&env_files.0)?;
        self.ensure_unchanged_to_remove(&secret_files.0)?;
        self.rename_tracked(&env_files.0, &env_files.1)?;
        if let Err(e) = self.rename_tracked(&secret_files.0, &secret_files.1) {
            if self.rename_tracked(&env_files.1, &env_files.0).is_err() {
                self.rename_environment_entry(from, to);
            }
            return Err(e);
        }
        self.rename_environment_entry(from, to);
        if let Some(vars) = self.secrets.remove(from) {
            self.secrets.insert(to.to_string(), vars);
        }
        Ok(())
    }

    /// Move `.local/secrets/<from>.toml` to `<to>.toml` as it is, parsed or
    /// not (a missing file is fine), with the secrets loaded from it.
    /// Refused like [`Collection::save_collection_meta`], for both files.
    pub fn move_secrets(&mut self, from: &str, to: &str) -> io::Result<()> {
        let (src, dest) = (
            Collection::secrets_file(from)?,
            Collection::secrets_file(to)?,
        );
        self.ensure_unchanged_to_remove(&src)?;
        self.ensure_unchanged_to_remove(&dest)?;
        self.rename_tracked(&src, &dest)?;
        if let Some(vars) = self.secrets.remove(from) {
            self.secrets.insert(to.to_string(), vars);
        }
        Ok(())
    }

    fn rename_environment_entry(&mut self, from: &str, to: &str) {
        if let Some(env) = self.environments.iter_mut().find(|e| e.name == from) {
            env.name = to.to_string();
        }
    }

    /// Whether `name` collides, ignoring case, with an environment or with
    /// files of one that no longer loads. `ignoring` is an environment whose
    /// own name and files do not count (a rename keeping its name).
    pub fn env_name_taken(&self, name: &str, ignoring: Option<&str>) -> Option<EnvNameTaken> {
        let same = |other: &str| other.to_lowercase() == name.to_lowercase();
        let skipped = |other: &str| ignoring.is_some_and(|i| i == other);
        let on_disk = |dir: &str| {
            toml_stems(&self.root.join(dir))
                .into_iter()
                .map(|(stem, _)| stem)
                .find(|stem| same(stem) && !skipped(stem))
        };
        if self
            .environments
            .iter()
            .any(|e| same(&e.name) && !skipped(&e.name))
            || on_disk(ENVIRONMENTS_DIR).is_some()
        {
            return Some(EnvNameTaken::Environment);
        }
        on_disk(&format!("{LOCAL_DIR}/secrets")).map(EnvNameTaken::Leftovers)
    }

    /// `environments/<name>.toml`; fails with `InvalidInput` for a bad name.
    pub fn environment_file(name: &str) -> io::Result<RelPath> {
        validate_env_name(name)?;
        Ok(RelPath::from(ENVIRONMENTS_DIR).join(&format!("{name}.toml")))
    }

    /// `.local/secrets/<env_name>.toml`; fails with `InvalidInput` for a bad name.
    pub fn secrets_file(env_name: &str) -> io::Result<RelPath> {
        validate_env_name(env_name)?;
        Ok(RelPath::from(LOCAL_DIR)
            .join("secrets")
            .join(&format!("{env_name}.toml")))
    }

    /// Fail with [`ChangedOnDisk`] unless the file at `rel` is still what we
    /// loaded or last wrote, or is absent and was never recorded (a new
    /// file). Fails with `InvalidData` when it is not valid TOML.
    pub fn ensure_unchanged(&self, rel: &RelPath) -> io::Result<()> {
        self.read_unchanged(rel).map(drop)
    }

    /// Like [`Collection::ensure_unchanged`], for a file about to be deleted
    /// or moved rather than overwritten: one that is not valid TOML is fine.
    pub fn ensure_unchanged_to_remove(&self, rel: &RelPath) -> io::Result<()> {
        let on_disk = match fs::read(rel.to_path(&self.root)) {
            Ok(bytes) => Some(Fingerprint::of(&bytes)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        if on_disk != self.fingerprints.get(rel).copied() {
            return Err(io::Error::other(ChangedOnDisk(rel.clone())));
        }
        Ok(())
    }

    /// The text of the file at `rel` a write is about to replace, checked
    /// like [`Collection::ensure_unchanged`].
    fn read_unchanged(&self, rel: &RelPath) -> io::Result<Option<String>> {
        let existing = read_existing(&rel.to_path(&self.root))?;
        let on_disk = existing.as_deref().map(|t| Fingerprint::of(t.as_bytes()));
        if on_disk != self.fingerprints.get(rel).copied() {
            return Err(io::Error::other(ChangedOnDisk(rel.clone())));
        }
        Ok(existing)
    }

    /// Delete the file at `rel` and its fingerprint, after the changed-on-disk
    /// check. A file that is already gone is fine.
    fn remove_tracked(&mut self, rel: &RelPath) -> io::Result<()> {
        self.ensure_unchanged_to_remove(rel)?;
        match fs::remove_file(rel.to_path(&self.root)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        self.fingerprints.remove(rel);
        Ok(())
    }

    /// Move the file at `from` to `to` through a temporary name and move its
    /// fingerprint. A file that does not exist is skipped. On failure the
    /// file is left at `from`, unless moving it back fails too.
    fn rename_tracked(&mut self, from: &RelPath, to: &RelPath) -> io::Result<()> {
        let (src, dest) = (from.to_path(&self.root), to.to_path(&self.root));
        if !src.is_file() {
            return Ok(());
        }
        let tmp = src.with_extension("renaming.tmp");
        fs::rename(&src, &tmp)?;
        if let Err(e) = fs::rename(&tmp, &dest) {
            let _ = fs::rename(&tmp, &src);
            return Err(e);
        }
        if let Some(fp) = self.fingerprints.remove(from) {
            self.fingerprints.insert(to.clone(), fp);
        }
        Ok(())
    }

    /// Write `contents` to `rel` and record the fingerprint of what was written.
    fn write_tracked(&mut self, rel: &RelPath, contents: &str) -> io::Result<()> {
        write_atomic(&rel.to_path(&self.root), contents)?;
        self.fingerprints
            .insert(rel.clone(), Fingerprint::of(contents.as_bytes()));
        Ok(())
    }

    /// The folders enclosing `path`, root first, down to its parent folder.
    pub fn folder_chain(&self, path: &RelPath) -> Vec<&Folder> {
        let comps: Vec<&str> = path.components().collect();
        let Some((_, dirs)) = comps.split_last() else {
            return Vec::new();
        };
        let mut chain = vec![&self.tree];
        for dir in dirs {
            match child_folder(chain[chain.len() - 1], dir) {
                Some(f) => chain.push(f),
                None => break,
            }
        }
        chain
    }
}

fn read_optional(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Read the file a save is about to replace. A file that is not valid TOML
/// (e.g. one with git conflict markers) is an `InvalidData` error: a save never
/// silently overwrites what it cannot reconcile.
pub(crate) fn read_existing(path: &Path) -> io::Result<Option<String>> {
    let existing = read_optional(path)?;
    if let Some(text) = &existing
        && let Err(e) = text.parse::<toml_edit::DocumentMut>()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is malformed, not overwriting: {e}", path.display()),
        ));
    }
    Ok(existing)
}

pub(crate) fn invalid_input(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

/// An environment name is one plain file-name component: non-empty, without
/// `/` or `\`, not `.` or `..`, and not hidden.
fn validate_env_name(name: &str) -> io::Result<()> {
    if name.is_empty() || name.contains(['/', '\\']) || name.starts_with('.') {
        return Err(invalid_input(format!("invalid environment name `{name}`")));
    }
    Ok(())
}

/// Write `contents` to `path` via `<path>.tmp` in the same directory and a
/// rename, creating parent directories. A reader never sees a half-written file.
pub fn write_atomic(path: &Path, contents: &str) -> io::Result<()> {
    write_atomic_bytes(path, contents.as_bytes())
}

/// [`write_atomic`] for bytes that need not be UTF-8 (e.g. a spec snapshot).
pub fn write_atomic_bytes(path: &Path, contents: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    if let Err(e) = fs::write(&tmp, contents).and_then(|()| fs::rename(&tmp, path)) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

fn node_key(node: &Node) -> String {
    match node {
        Node::Folder(f) => f.name.clone(),
        Node::Request(r) => {
            let name = r.path.components().last().unwrap_or_default();
            name.strip_suffix(".toml").unwrap_or(name).to_string()
        }
    }
}

/// Put `req` at `path` under `folder`, creating missing folders on the way.
/// Children keep the order rule `load` uses: `order` entries, then alphabetical.
fn insert_request(folder: &mut Folder, path: &RelPath, req: Request) {
    let comps: Vec<&str> = path.components().collect();
    let mut cur = folder;
    let mut rel = RelPath::root();
    for dir in &comps[..comps.len() - 1] {
        rel = rel.join(dir);
        let idx = match cur
            .children
            .iter()
            .position(|n| matches!(n, Node::Folder(f) if f.name == *dir))
        {
            Some(i) => i,
            None => {
                cur.children.push(Node::Folder(Folder {
                    path: rel.clone(),
                    name: dir.to_string(),
                    meta: FolderMeta::default(),
                    children: Vec::new(),
                }));
                sort_children(cur);
                cur.children
                    .iter()
                    .position(|n| matches!(n, Node::Folder(f) if f.name == *dir))
                    .expect("folder was just inserted")
            }
        };
        let Node::Folder(next) = &mut cur.children[idx] else {
            unreachable!("index points at a folder");
        };
        cur = next;
    }
    match cur.children.iter_mut().find_map(|n| match n {
        Node::Request(r) if r.path == *path => Some(r),
        _ => None,
    }) {
        Some(entry) => entry.request = req,
        None => {
            cur.children.push(Node::Request(RequestEntry {
                path: path.clone(),
                request: req,
            }));
            sort_children(cur);
        }
    }
}

pub(crate) fn sort_children(folder: &mut Folder) {
    let mut keyed: Vec<(String, Node)> = folder
        .children
        .drain(..)
        .map(|n| (node_key(&n), n))
        .collect();
    keyed.sort_by(|a, b| a.0.cmp(&b.0));
    let mut ordered = Vec::with_capacity(keyed.len());
    for want in &folder.meta.order {
        if let Some(i) = keyed.iter().position(|(n, _)| n == want) {
            ordered.push(keyed.remove(i));
        }
    }
    ordered.extend(keyed);
    folder.children = ordered.into_iter().map(|(_, n)| n).collect();
}

pub(crate) fn find_folder_mut<'a>(root: &'a mut Folder, path: &RelPath) -> Option<&'a mut Folder> {
    path.components().try_fold(root, |folder, name| {
        folder.children.iter_mut().find_map(|n| match n {
            Node::Folder(f) if f.name == name => Some(f),
            _ => None,
        })
    })
}

fn child_folder<'a>(folder: &'a Folder, name: &str) -> Option<&'a Folder> {
    folder.children.iter().find_map(|n| match n {
        Node::Folder(f) if f.name == name => Some(f),
        _ => None,
    })
}

fn problem(path: RelPath, message: impl ToString) -> LoadProblem {
    LoadProblem {
        path,
        error: FormatError::new(message.to_string()),
    }
}

/// Read `_folder.toml` in the directory `rel`, if there is one.
fn read_folder_meta(
    root: &Path,
    rel: &RelPath,
    problems: &mut Vec<LoadProblem>,
    fingerprints: &mut HashMap<RelPath, Fingerprint>,
) -> Option<FolderMeta> {
    let path = rel.join(FOLDER_FILE);
    let text = match read_tracked(&path.to_path(root), &path, fingerprints) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(e) => {
            problems.push(problem(path, e));
            return None;
        }
    };
    match parse_folder(&text) {
        Ok(m) => Some(m),
        Err(error) => {
            problems.push(LoadProblem { path, error });
            None
        }
    }
}

fn load_children(
    root: &Path,
    dir: &RelPath,
    order: &[String],
    problems: &mut Vec<LoadProblem>,
    fingerprints: &mut HashMap<RelPath, Fingerprint>,
) -> Vec<Node> {
    let mut found: Vec<(String, Node)> = Vec::new();
    let entries = match fs::read_dir(dir.to_path(root)) {
        Ok(e) => e,
        Err(e) => {
            problems.push(problem(dir.clone(), e));
            return Vec::new();
        }
    };
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let rel = dir.join(&name);
        if kind.is_dir() {
            if name.starts_with('.') || (dir.is_root() && name == ENVIRONMENTS_DIR) {
                continue;
            }
            let meta = read_folder_meta(root, &rel, problems, fingerprints).unwrap_or_default();
            let children = load_children(root, &rel, &meta.order, problems, fingerprints);
            found.push((
                name.clone(),
                Node::Folder(Folder {
                    path: rel,
                    name,
                    meta,
                    children,
                }),
            ));
        } else if kind.is_file() {
            let Some(stem) = name.strip_suffix(".toml") else {
                continue;
            };
            if name == COLLECTION_FILE || name == FOLDER_FILE {
                continue;
            }
            let parsed = fs::read(entry.path())
                .map_err(|e| FormatError::new(e.to_string()))
                .and_then(|bytes| {
                    fingerprints.insert(rel.clone(), Fingerprint::of(&bytes));
                    let text = String::from_utf8(bytes)
                        .map_err(|e| FormatError::new(e.utf8_error().to_string()))?;
                    parse_request(&text)
                });
            match parsed {
                Ok(request) => found.push((
                    stem.to_string(),
                    Node::Request(RequestEntry { path: rel, request }),
                )),
                Err(error) => problems.push(LoadProblem { path: rel, error }),
            }
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));

    // `order` entries first, in the listed order; the rest stay alphabetical.
    let mut ordered = Vec::with_capacity(found.len());
    for want in order {
        if let Some(i) = found.iter().position(|(n, _)| n == want) {
            ordered.push(found.remove(i));
        }
    }
    ordered.extend(found);
    ordered.into_iter().map(|(_, n)| n).collect()
}

/// Stable-sort `envs` by position in `order`; unlisted names go last.
fn sort_environments(envs: &mut [Environment], order: &[String]) {
    envs.sort_by_key(|e| {
        order
            .iter()
            .position(|n| *n == e.name)
            .unwrap_or(usize::MAX)
    });
}

fn toml_stems(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let stem = name.strip_suffix(".toml")?.to_string();
            Some((stem, e.path()))
        })
        .collect();
    out.sort();
    out
}

/// Read the text file at `path` (`rel` in the collection), recording the
/// fingerprint of its bytes even when they are not UTF-8.
fn read_tracked(
    path: &Path,
    rel: &RelPath,
    fingerprints: &mut HashMap<RelPath, Fingerprint>,
) -> io::Result<String> {
    let bytes = fs::read(path)?;
    fingerprints.insert(rel.clone(), Fingerprint::of(&bytes));
    String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn load_environments(
    root: &Path,
    problems: &mut Vec<LoadProblem>,
    fingerprints: &mut HashMap<RelPath, Fingerprint>,
) -> Vec<Environment> {
    let rel = RelPath::from(ENVIRONMENTS_DIR);
    let mut out = Vec::new();
    for (stem, path) in toml_stems(&rel.to_path(root)) {
        let file = rel.join(&format!("{stem}.toml"));
        let parsed = read_tracked(&path, &file, fingerprints)
            .map_err(|e| FormatError::new(e.to_string()))
            .and_then(|t| parse_environment(&stem, &t));
        match parsed {
            Ok(env) => out.push(env),
            Err(error) => problems.push(LoadProblem { path: file, error }),
        }
    }
    out
}

fn load_secrets(
    root: &Path,
    problems: &mut Vec<LoadProblem>,
    fingerprints: &mut HashMap<RelPath, Fingerprint>,
) -> HashMap<String, IndexMap<String, String>> {
    let rel = RelPath::from(LOCAL_DIR).join("secrets");
    let mut out = HashMap::new();
    for (stem, path) in toml_stems(&rel.to_path(root)) {
        let file = rel.join(&format!("{stem}.toml"));
        let parsed = read_tracked(&path, &file, fingerprints)
            .map_err(|e| FormatError::new(e.to_string()))
            .and_then(|t| parse_secrets(&t));
        match parsed {
            Ok(vars) => {
                out.insert(stem, vars);
            }
            Err(error) => problems.push(LoadProblem { path: file, error }),
        }
    }
    out
}

/// Make sure the collection's `.gitignore` has a `.local/` line (secrets and
/// runtime state live there). Creates the file if needed; safe to repeat.
pub fn ensure_local_ignored(root: &Path) -> io::Result<()> {
    let path = root.join(".gitignore");
    let mut text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    if text.lines().any(|l| l.trim() == ".local/") {
        return Ok(());
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(".local/\n");
    fs::write(path, text)
}

/// Create an empty collection named `name` in the new folder `dest` (must not
/// exist): a `collection.toml` and a `.gitignore` for `.local/`. Returns the
/// absolute root. Off the UI thread.
pub fn create_collection(dest: &Path, name: &str) -> io::Result<PathBuf> {
    let dest = std::path::absolute(dest)?;
    let meta = CollectionMeta {
        version: 1,
        name: name.to_string(),
        environments: Vec::new(),
        vars: IndexMap::new(),
        headers: Vec::new(),
        auth: crate::model::Auth::None,
        scripts: Default::default(),
        openapi: Vec::new(),
    };
    write_new_collection(&dest, |dir| {
        write_atomic(&dir.join(COLLECTION_FILE), &write_collection(&meta, None))?;
        ensure_local_ignored(dir)
    })?;
    Ok(dest)
}

/// Create the collection folder `dest` (must not exist, as a file or dir): run `fill` on a fresh hidden
/// sibling `.<name>.importing-<pid>`, then rename it to `dest`. On any error the sibling is removed.
pub fn write_new_collection<T>(
    dest: &Path,
    fill: impl FnOnce(&Path) -> io::Result<T>,
) -> io::Result<T> {
    let dest = std::path::absolute(dest)?;
    if dest.symlink_metadata().is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} already exists", dest.display()),
        ));
    }
    let file_name = dest
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no folder name"))?
        .to_string_lossy()
        .into_owned();
    let parent = dest.parent().map(Path::to_path_buf).unwrap_or_default();
    fs::create_dir_all(&parent)?;
    let tmp = parent.join(format!(".{file_name}.importing-{}", std::process::id()));
    if tmp.symlink_metadata().is_ok() {
        fs::remove_dir_all(&tmp)?;
    }
    fs::create_dir(&tmp)?;
    let result = fill(&tmp).and_then(|r| fs::rename(&tmp, &dest).map(|()| r));
    if result.is_err() {
        let _ = fs::remove_dir_all(&tmp);
    }
    result
}
