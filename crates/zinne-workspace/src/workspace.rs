//! The headless workspace: open collections, request tabs with their drafts,
//! saving, closing and file operations. The UI renders and drives this model.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tokio_util::sync::CancellationToken;
use zinne_core::collection::{
    Collection, EnvNameTaken, LoadError, LoadProblem, RelPath, SaveError, changed_on_disk,
};
use zinne_core::format::parse_request;
use zinne_core::fsops::slugify;
use zinne_core::model::{Body, Method, Request};
use zinne_core::path_params::sync_path_params;
use zinne_core::runtime::{ActiveEnvPref, RuntimeVars};
use zinne_http::{HttpEngine, HttpError, HttpSettings};
use zinne_runner::RunResult;

use uuid::Uuid;
use zinne_history::{HistoryHandle, Owner, StoredSend};

use crate::grpc::is_grpc_url;
use crate::history::{HistoryKey, SessionHistory};
use crate::runner::{RunOptions, RunnerState, RunnerTab};
use crate::runs::RuntimeSave;
use crate::sent_mask::SentMask;
use crate::settings::Settings;
use crate::websocket::{WsState, is_ws_url};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CollectionId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TabId(pub u64);

pub struct OpenCollection {
    pub id: CollectionId,
    /// Shared so a run in flight keeps its own snapshot; mutate via `Arc::make_mut`.
    pub collection: Arc<Collection>,
    pub runtime: RuntimeVars,
    pub active_env: Option<String>,
    /// One engine, and so one cookie jar, per collection.
    pub engine: Arc<HttpEngine>,
    /// Bumped by every workspace operation that writes this collection's files.
    pub(crate) write_generation: u64,
    /// The root with symlinks resolved, worked out when it was loaded, so
    /// telling whether a root is already open never touches the disk.
    canonical_root: PathBuf,
}

impl OpenCollection {
    /// The root with symlinks resolved, worked out when the collection was
    /// loaded. History is keyed by it; reading it touches no files.
    pub fn canonical_root(&self) -> &Path {
        &self.canonical_root
    }
}

/// Whose history a run in flight belongs to. Shared between the workspace
/// (which rewrites it when the request is renamed, deleted or saved while the
/// run is out) and the readers that record the send, each of which reads it
/// at its own time.
#[derive(Clone, Debug)]
pub struct RunOwner {
    pub key: HistoryKey,
    /// The request was deleted meanwhile: its session history is dropped, so
    /// this send is kept on disk only, under a `Deleted` owner.
    pub deleted: bool,
}

pub type OwnerCell = Arc<Mutex<RunOwner>>;

#[derive(Debug)]
pub struct Tab {
    pub id: TabId,
    pub collection: CollectionId,
    /// `None` for an unsaved draft.
    pub location: Option<RelPath>,
    /// The request as last loaded or saved; `None` for an unsaved draft.
    pub saved: Option<Request>,
    pub draft: Request,
    pub conflict: Option<Conflict>,
    pub run: RunState,
    /// What to mask in the request as sent by the tab's latest run.
    pub sent_mask: Arc<SentMask>,
    /// The connection and messages of a WebSocket request.
    pub ws: WsState,
    /// The identity of a tab created without a location, kept for its life so
    /// its sends stay together (and follow it when it is saved).
    pub draft_id: Option<Uuid>,
    /// A draft's folder (set by "Open as draft").
    pub folder: Option<RelPath>,
    /// The saved send a read-only history tab shows.
    pub history_entry: Option<(i64, Arc<StoredSend>)>,
    /// Set for a collection-runner tab; its draft only carries the name.
    pub runner: Option<RunnerTab>,
}

/// The file behind a tab changed on disk while the tab had unsaved edits.
/// One per tab at most, so the unboxed `Request` costs little.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug)]
pub enum Conflict {
    Changed { disk: Request },
    Deleted,
}

#[derive(Clone, Debug)]
pub enum RunState {
    Idle,
    Running {
        run_id: u64,
        cancel: CancellationToken,
    },
    Done(Arc<RunResult>),
}

/// Where "Open as draft" put the draft.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftFolder {
    /// The original request's folder.
    Original,
    /// The collection root: the original folder is gone.
    Root,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseOutcome {
    Closed,
    NeedsConfirm,
}

#[derive(Debug, thiserror::Error)]
pub enum WorkspaceError {
    #[error(transparent)]
    Load(#[from] LoadError),
    #[error(transparent)]
    Save(#[from] SaveError),
    /// Any I/O error but [`WorkspaceError::ChangedOnDisk`]; `From<io::Error>`
    /// sorts them.
    #[error(transparent)]
    Io(io::Error),
    /// A collection, folder, environment or secrets file changed on disk
    /// since it was loaded; nothing was written. The app reloads the
    /// collection.
    #[error("{} changed on disk; reloaded — please redo the edit", .0.as_str())]
    ChangedOnDisk(RelPath),
    #[error(transparent)]
    Http(#[from] HttpError),
    #[error("unsaved draft needs a location")]
    NeedsLocation,
    #[error("resolve the conflict first")]
    ConflictPending,
    #[error("the collection changed while the file operation ran; reloading it from disk")]
    StaleFileOp,
    #[error("the collection changed while saving; reloading it from disk")]
    StaleSave,
    #[error("the collection changed while editing variables; reloading it from disk")]
    StaleEnvEdit,
    #[error(transparent)]
    EnvName(#[from] crate::env_edit::EnvNameError),
    #[error(transparent)]
    OpenApi(#[from] zinne_openapi::OpenApiError),
    /// Apply's pre-check found files that differ from the preview; nothing
    /// was written. The app reloads the collection.
    #[error("{} file(s) changed on disk since the preview; nothing was written: {}", .0.len(), list(.0))]
    ApplyConflict(Vec<RelPath>),
    /// Apply's pre-check found files it can't rewrite safely; nothing was
    /// written. The app reloads the collection.
    #[error("{} file(s) couldn't be read safely; fix them, then preview again; nothing was written: {}", .0.len(), list(.0))]
    ApplyUnreadable(Vec<RelPath>),
    /// Apply succeeded and its writes landed (R14), but the collection
    /// changed meanwhile, so the app reports the summary and reloads.
    #[error("the collection changed while applying; reloading it from disk")]
    StaleApply(zinne_openapi::ApplySummary),
    #[error(transparent)]
    Postman(#[from] zinne_postman::PostmanError),
    /// The import succeeded and its writes landed, but the collection
    /// changed meanwhile, so the app reports the summary and reloads.
    #[error("the collection changed while importing environments; reloading it from disk")]
    StaleEnvImport(zinne_postman::EnvImportSummary),
}

/// `a, b, c`: paths relative to the collection root.
fn list(paths: &[RelPath]) -> String {
    paths
        .iter()
        .map(RelPath::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

impl From<io::Error> for WorkspaceError {
    fn from(e: io::Error) -> Self {
        match changed_on_disk(&e) {
            Some(path) => WorkspaceError::ChangedOnDisk(path.clone()),
            None => WorkspaceError::Io(e),
        }
    }
}

#[derive(Clone, Debug)]
pub enum FileOp {
    CreateFolder {
        parent: RelPath,
        name: String,
    },
    /// For a request, `new_name` is the display name and the file becomes
    /// `slugify(new_name).toml`; for a folder it is the directory name.
    Rename {
        path: RelPath,
        new_name: String,
    },
    Move {
        path: RelPath,
        dest: RelPath,
    },
    Duplicate {
        path: RelPath,
    },
    Delete {
        path: RelPath,
    },
    Reorder {
        folder: RelPath,
        order: Vec<String>,
    },
    NewRequest {
        folder: RelPath,
        name: String,
    },
}

impl Tab {
    /// A runner tab never is: its draft is a placeholder, not an edit.
    pub fn is_dirty(&self) -> bool {
        self.runner.is_none() && self.saved.as_ref() != Some(&self.draft)
    }

    pub fn title(&self) -> String {
        if self.runner.is_some() {
            format!("Run: {}", self.draft.name)
        } else if self.draft.name.is_empty() {
            "Untitled".to_string()
        } else {
            self.draft.name.clone()
        }
    }

    /// Whose sends this tab's runs belong to: its file, else its draft id;
    /// `None` for a history tab.
    pub fn history_owner(&self) -> Option<Owner> {
        if self.history_entry.is_some() || self.runner.is_some() {
            return None;
        }
        match (&self.location, self.draft_id) {
            (Some(l), _) => Some(Owner::Request(l.as_str().to_string())),
            (None, Some(id)) => Some(Owner::Draft(id)),
            (None, None) => None,
        }
    }

    /// Where the request resolves inherited settings from: its file, or for
    /// an unsaved draft `untitled.toml` in its folder (the collection root
    /// without one), so it inherits that folder's settings.
    pub fn effective_location(&self) -> RelPath {
        self.location.clone().unwrap_or_else(|| {
            self.folder
                .clone()
                .unwrap_or_else(RelPath::root)
                .join("untitled.toml")
        })
    }
}

/// A collection read from disk with its runtime values and HTTP engine, so
/// the whole load can run off the UI thread before [`Workspace::open_loaded`].
pub struct LoadedCollection {
    pub collection: Collection,
    pub runtime: RuntimeVars,
    pub engine: HttpEngine,
    /// `collection.root` with symlinks resolved (as given when that fails).
    pub canonical_root: PathBuf,
    /// The remembered environment had no file left and was dropped from
    /// `runtime`, but not yet from disk.
    forgot_env: bool,
}

impl LoadedCollection {
    pub fn load(root: &Path, http: HttpSettings) -> Result<LoadedCollection, WorkspaceError> {
        let mut collection = Collection::load(root)?;
        // A malformed state file is a load problem, not a reason to refuse opening.
        let mut runtime = RuntimeVars::load(root).unwrap_or_else(|error| {
            collection.problems.push(LoadProblem {
                path: RelPath::from(".local/state.toml"),
                error,
            });
            RuntimeVars::default()
        });
        // A remembered environment with no file left is forgotten, so one
        // made later under its name is never activated by it. Not written
        // here: the root may already be open, with newer runtime saves.
        let forgot_env = matches!(&runtime.active_env, Some(ActiveEnvPref::Named(name))
            if collection.env_name_taken(name, None) != Some(EnvNameTaken::Environment));
        if forgot_env {
            runtime.active_env = None;
        }
        let engine = HttpEngine::new(http)?;
        Ok(LoadedCollection {
            collection,
            runtime,
            engine,
            canonical_root: canonical(root),
            forgot_env,
        })
    }
}

pub struct Workspace {
    settings: Settings,
    collections: Vec<OpenCollection>,
    /// In tab-strip order.
    tabs: Vec<Tab>,
    active_tab: Option<TabId>,
    next_collection: u32,
    next_tab: u64,
    next_run: u64,
    /// Bumped whenever the set of collections or one of them may change.
    collections_revision: u64,
    history: Option<HistoryHandle>,
    session: SessionHistory,
    /// The owner cell of every run in flight, by run id.
    inflight: HashMap<u64, OwnerCell>,
    /// Opens the authorization URL of an OAuth 2.0 sign-in.
    pub(crate) browser: Option<zinne_runner::BrowserOpener>,
}

/// `path` is `ancestor` or lies below it.
pub(crate) fn is_within(path: &RelPath, ancestor: &RelPath) -> bool {
    path == ancestor
        || path
            .as_str()
            .strip_prefix(ancestor.as_str())
            .is_some_and(|rest| rest.starts_with('/'))
}

/// `path` (within `old`) re-rooted under `new`.
pub(crate) fn reroot(path: &RelPath, old: &RelPath, new: &RelPath) -> RelPath {
    RelPath::from(format!("{}{}", new.as_str(), &path.as_str()[old.as_str().len()..]).as_str())
}

/// The last segment of a folder path.
fn folder_name(folder: &RelPath) -> String {
    folder
        .as_str()
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_string()
}

fn parent_of(path: &RelPath) -> RelPath {
    match path.as_str().rsplit_once('/') {
        Some((parent, _)) => RelPath::from(parent),
        None => RelPath::root(),
    }
}

fn already_exists(path: &RelPath) -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("`{}` already exists", path.as_str()),
    )
}

/// The active environment of a collection just opened: the remembered one
/// while it still loads, none when no environment was remembered as the
/// choice, and otherwise the first in the order.
fn initial_active_env(col: &Collection, runtime: &RuntimeVars) -> Option<String> {
    let loaded = |name: &str| col.environments.iter().any(|e| e.name == name);
    match &runtime.active_env {
        Some(ActiveEnvPref::Named(name)) if loaded(name) => Some(name.clone()),
        Some(ActiveEnvPref::NoEnvironment) => None,
        _ => col.environments.first().map(|e| e.name.clone()),
    }
}

/// `root` with symlinks resolved, or as given when that fails. Touches the disk.
fn canonical(root: &Path) -> PathBuf {
    fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf())
}

impl Workspace {
    pub fn new(settings: Settings) -> Workspace {
        Workspace {
            settings,
            collections: Vec::new(),
            tabs: Vec::new(),
            active_tab: None,
            next_collection: 1,
            next_tab: 1,
            next_run: 1,
            collections_revision: 0,
            history: None,
            session: SessionHistory::new(),
            inflight: HashMap::new(),
            browser: None,
        }
    }

    pub fn set_history(&mut self, h: HistoryHandle) {
        self.history = Some(h);
    }

    pub fn history(&self) -> Option<&HistoryHandle> {
        self.history.as_ref()
    }

    pub fn session(&self) -> &SessionHistory {
        &self.session
    }

    pub(crate) fn session_mut(&mut self) -> &mut SessionHistory {
        &mut self.session
    }

    pub(crate) fn register_inflight(&mut self, run_id: u64, cell: OwnerCell) {
        self.inflight.insert(run_id, cell);
    }

    /// The owner of run `run_id` as it is now; the run leaves the table.
    pub(crate) fn take_inflight(&mut self, run_id: u64) -> Option<RunOwner> {
        let cell = self.inflight.remove(&run_id)?;
        let owner = cell.lock().unwrap_or_else(|e| e.into_inner()).clone();
        Some(owner)
    }

    /// Rewrite the cells of in-flight runs of collection `c` whose owner is a
    /// request at or under `old` to the same place under `new`.
    fn inflight_retarget(&mut self, c: CollectionId, old: &RelPath, new: &RelPath) {
        for cell in self.inflight.values() {
            let mut o = cell.lock().unwrap_or_else(|e| e.into_inner());
            if o.key.collection != c || o.deleted {
                continue;
            }
            if let Owner::Request(p) = &o.key.owner {
                let p = RelPath::from(p.as_str());
                if is_within(&p, old) {
                    o.key.owner = Owner::Request(reroot(&p, old, new).as_str().to_string());
                }
            }
        }
    }

    /// In-flight runs of requests at or under `path` are of deleted requests.
    fn inflight_delete(&mut self, c: CollectionId, path: &RelPath) {
        for cell in self.inflight.values() {
            let mut o = cell.lock().unwrap_or_else(|e| e.into_inner());
            if o.key.collection == c
                && !o.deleted
                && matches!(&o.key.owner, Owner::Request(p) if is_within(&RelPath::from(p.as_str()), path))
            {
                o.key.owner = Owner::Deleted(Uuid::new_v4());
                o.deleted = true;
            }
        }
    }

    /// In-flight runs of draft `id` now belong to the request at `path`.
    fn inflight_draft_saved(&mut self, c: CollectionId, id: Uuid, path: &RelPath) {
        for cell in self.inflight.values() {
            let mut o = cell.lock().unwrap_or_else(|e| e.into_inner());
            if o.key.collection == c && o.key.owner == Owner::Draft(id) {
                o.key.owner = Owner::Request(path.as_str().to_string());
            }
        }
    }

    /// The history identity of the tab's request, `None` for an unknown tab
    /// or a history tab.
    pub fn history_key(&self, tab: TabId) -> Option<HistoryKey> {
        let t = self.tab(tab)?;
        Some(HistoryKey {
            collection: t.collection,
            owner: t.history_owner()?,
        })
    }

    /// Forget one request's history: its session list and its saved sends.
    pub fn clear_request_history(&mut self, key: &HistoryKey) {
        self.session.clear(key);
        if let (Some(h), Some(open)) = (&self.history, self.collection(key.collection)) {
            h.clear_owner(open.canonical_root.clone(), key.owner.clone());
        }
    }

    /// Forget all history. The receiver resolves when the saved file is
    /// cleared; `None` without a history.
    pub fn clear_all_history(&mut self) -> Option<std::sync::mpsc::Receiver<Result<(), String>>> {
        self.session.clear_all();
        self.history.as_ref().map(HistoryHandle::clear_all)
    }

    /// Canonical root of collection `c` and the history handle, when both exist.
    pub(crate) fn history_root(&self, c: CollectionId) -> Option<(HistoryHandle, PathBuf)> {
        let h = self.history.clone()?;
        Some((h, self.collection(c)?.canonical_root.clone()))
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn settings_mut(&mut self) -> &mut Settings {
        &mut self.settings
    }

    /// A fresh id for a run, unique within this workspace.
    pub(crate) fn next_run_id(&mut self) -> u64 {
        let id = self.next_run;
        self.next_run += 1;
        id
    }

    /// Open the collection at `root`, or return the id it is already open under.
    /// Reads the disk on the calling thread; the app loads a
    /// [`LoadedCollection`] off-thread and calls [`Workspace::open_loaded`].
    pub fn open_collection(&mut self, root: &Path) -> Result<CollectionId, WorkspaceError> {
        if let Some(id) = self.find_open(&canonical(root)) {
            self.settings.push_recent(root.to_path_buf());
            return Ok(id);
        }
        let loaded = LoadedCollection::load(root, self.settings.http_settings())?;
        let (id, save) = self.open_loaded(loaded);
        // Best effort: should the write fail, the next runtime save does it.
        if let Some(save) = save {
            save.run().ok();
        }
        Ok(id)
    }

    /// Add a collection loaded off-thread, or return the id its root is
    /// already open under (the load is then dropped). The save, when there
    /// is one, forgets a remembered environment with no file left; write
    /// it in order with the collection's other runtime saves.
    pub fn open_loaded(&mut self, loaded: LoadedCollection) -> (CollectionId, Option<RuntimeSave>) {
        let root = loaded.collection.root.clone();
        let mut save = None;
        let id = match self.find_open(&loaded.canonical_root) {
            Some(id) => id,
            None => {
                if loaded.forgot_env {
                    save = Some(RuntimeSave {
                        root: root.clone(),
                        runtime: loaded.runtime.clone(),
                    });
                }
                let id = CollectionId(self.next_collection);
                self.next_collection += 1;
                self.collections_revision += 1;
                let active_env = initial_active_env(&loaded.collection, &loaded.runtime);
                self.collections.push(OpenCollection {
                    id,
                    collection: Arc::new(loaded.collection),
                    runtime: loaded.runtime,
                    active_env,
                    engine: Arc::new(loaded.engine),
                    write_generation: 0,
                    canonical_root: loaded.canonical_root,
                });
                id
            }
        };
        self.settings.push_recent(root);
        (id, save)
    }

    /// The collection open at `canonical_root` (symlinks resolved). Touches
    /// no files.
    fn find_open(&self, canonical_root: &Path) -> Option<CollectionId> {
        self.collections
            .iter()
            .find(|c| c.canonical_root == canonical_root)
            .map(|c| c.id)
    }

    /// The collection open at `canonical_root` (symlinks resolved), the form
    /// history records. Touches no files.
    pub fn collection_at(&self, canonical_root: &Path) -> Option<CollectionId> {
        self.find_open(canonical_root)
    }

    /// The read-only tab showing saved send `id`, if one is open.
    pub fn history_tab(&self, id: i64) -> Option<TabId> {
        self.tabs
            .iter()
            .find(|t| t.history_entry.as_ref().is_some_and(|(i, _)| *i == id))
            .map(|t| t.id)
    }

    pub fn close_collection(&mut self, id: CollectionId) -> CloseOutcome {
        if self.tabs.iter().any(|t| t.collection == id && t.is_dirty()) {
            return CloseOutcome::NeedsConfirm;
        }
        self.force_close_collection(id);
        CloseOutcome::Closed
    }

    pub fn force_close_collection(&mut self, id: CollectionId) {
        let tabs: Vec<TabId> = self
            .tabs
            .iter()
            .filter(|t| t.collection == id)
            .map(|t| t.id)
            .collect();
        for tab in tabs {
            self.force_close_tab(tab);
        }
        self.session.clear_collection(id);
        self.collections.retain(|c| c.id != id);
        self.collections_revision += 1;
    }

    pub fn collections(&self) -> &[OpenCollection] {
        &self.collections
    }

    pub fn collection(&self, id: CollectionId) -> Option<&OpenCollection> {
        self.collections.iter().find(|c| c.id == id)
    }

    /// Every mutable access counts as a change for [`Workspace::collections_revision`].
    pub(crate) fn collection_mut(&mut self, id: CollectionId) -> Option<&mut OpenCollection> {
        self.collections_revision += 1;
        self.collections.iter_mut().find(|c| c.id == id)
    }

    /// A counter that moves whenever a collection is opened, closed or
    /// changed (its tree, problems, environments or runtime values), but not
    /// on tab or draft edits. Views that render collections compare it to
    /// skip work while the user types.
    pub fn collections_revision(&self) -> u64 {
        self.collections_revision
    }

    /// How many times the workspace has written files of collection `c` (0
    /// for an unknown collection). The app reads it before starting an
    /// off-thread `Collection::load` and passes it to
    /// [`Workspace::apply_reload_if_current`], which drops a load that a write
    /// may have raced.
    pub fn write_generation(&self, c: CollectionId) -> u64 {
        self.collection(c).map_or(0, |o| o.write_generation)
    }

    /// Record that collection `c`'s files are about to be written. Call it
    /// before every write so an in-flight reload is recognised as stale.
    pub(crate) fn note_write(&mut self, c: CollectionId) {
        if let Some(open) = self.collection_mut(c) {
            open.write_generation += 1;
        }
    }

    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    pub fn tab(&self, id: TabId) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    pub(crate) fn tab_mut(&mut self, id: TabId) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    pub(crate) fn tabs_mut(&mut self) -> impl Iterator<Item = &mut Tab> {
        self.tabs.iter_mut()
    }

    pub fn active_tab(&self) -> Option<TabId> {
        self.active_tab
    }

    pub fn activate_tab(&mut self, id: TabId) {
        if self.tab(id).is_some() {
            self.active_tab = Some(id);
        }
    }

    pub(crate) fn push_tab(
        &mut self,
        collection: CollectionId,
        location: Option<RelPath>,
        saved: Option<Request>,
        draft: Request,
    ) -> TabId {
        let id = TabId(self.next_tab);
        self.next_tab += 1;
        let draft_id = location.is_none().then(Uuid::new_v4);
        self.tabs.push(Tab {
            id,
            collection,
            draft_id,
            folder: None,
            history_entry: None,
            runner: None,
            location,
            saved,
            draft,
            conflict: None,
            run: RunState::Idle,
            sent_mask: Arc::default(),
            ws: WsState::default(),
        });
        self.active_tab = Some(id);
        id
    }

    /// Open the request at `path` in a tab (reusing one already open on it) and
    /// make it active. `None` when the collection has no such request.
    pub fn open_request(&mut self, c: CollectionId, path: &RelPath) -> Option<TabId> {
        if let Some(tab) = self
            .tabs
            .iter()
            .find(|t| t.collection == c && t.location.as_ref() == Some(path))
        {
            let id = tab.id;
            self.active_tab = Some(id);
            return Some(id);
        }
        let req = self.collection(c)?.collection.request(path)?.clone();
        Some(self.push_tab(c, Some(path.clone()), Some(req.clone()), req))
    }

    /// Focus the runner tab open on `folder` of collection `c`, else open one
    /// and make it active. `folder` is `RelPath::root()` for the whole collection.
    pub fn open_runner(&mut self, c: CollectionId, folder: RelPath) -> TabId {
        if let Some(t) = self
            .tabs
            .iter()
            .find(|t| t.collection == c && t.runner.as_ref().is_some_and(|r| r.folder == folder))
        {
            let id = t.id;
            self.active_tab = Some(id);
            return id;
        }
        let name = self.runner_name(c, &folder);
        let draft = Request {
            name,
            ..Request::default()
        };
        let tab = self.push_tab(c, None, Some(draft.clone()), draft);
        if let Some(t) = self.tab_mut(tab) {
            t.draft_id = None;
            t.runner = Some(RunnerTab {
                folder,
                options: RunOptions::default(),
                data: None,
                state: RunnerState::Idle,
            });
        }
        tab
    }

    pub fn runner(&self, tab: TabId) -> Option<&RunnerTab> {
        self.tab(tab)?.runner.as_ref()
    }

    pub fn runner_mut(&mut self, tab: TabId) -> Option<&mut RunnerTab> {
        self.tab_mut(tab)?.runner.as_mut()
    }

    pub fn set_run_options(&mut self, tab: TabId, options: RunOptions) {
        if let Some(r) = self.runner_mut(tab) {
            r.options = options;
        }
    }

    /// A runner tab's label: its folder's name, or the collection's for the root.
    fn runner_name(&self, c: CollectionId, folder: &RelPath) -> String {
        if folder.is_root() {
            self.collection(c)
                .map(|o| o.collection.meta.name.clone())
                .unwrap_or_default()
        } else {
            folder_name(folder)
        }
    }

    /// Open the saved send `id` in a read-only tab (reusing the one already
    /// showing it) and make it active. The tab shows the as-written request
    /// renamed `History: <name>`, counts as clean, and holds the stored result.
    /// The collection is `c` when it is open, else the first open one;
    /// `None` when no collection is open. A request that no longer parses is
    /// titled from the method and URL sent.
    pub fn open_history_entry(
        &mut self,
        c: Option<CollectionId>,
        id: i64,
        send: Arc<StoredSend>,
    ) -> Option<TabId> {
        if let Some(t) = self
            .tabs
            .iter()
            .find(|t| t.history_entry.as_ref().is_some_and(|(i, _)| *i == id))
        {
            let tab = t.id;
            self.active_tab = Some(tab);
            return Some(tab);
        }
        let collection = c
            .filter(|c| self.collection(*c).is_some())
            .or_else(|| self.collections.first().map(|o| o.id))?;
        let mut draft = parse_request(&send.written).unwrap_or_else(|_| Request {
            name: format!("{} {}", send.meta.method, send.meta.url),
            ..Request::default()
        });
        draft.name = format!("History: {}", draft.name);
        let run = RunState::Done(Arc::new(send.result.clone()));
        let tab = self.push_tab(collection, None, Some(draft.clone()), draft);
        if let Some(t) = self.tab_mut(tab) {
            t.draft_id = None;
            t.run = run;
            t.history_entry = Some((id, send));
        }
        Some(tab)
    }

    /// Turn a history tab's as-written request into an unsaved draft in the
    /// collection open at the send's root. The draft keeps the original
    /// request's folder when it is still in the tree; otherwise it sits at
    /// the root. Fails when that collection isn't open.
    pub fn open_as_draft(
        &mut self,
        entry_tab: TabId,
    ) -> Result<(TabId, DraftFolder), WorkspaceError> {
        let t = self.tab(entry_tab).ok_or_else(|| no_tab(entry_tab))?;
        let Some((_, send)) = t.history_entry.clone() else {
            return Err(io::Error::other("not a history tab").into());
        };
        let root = &send.meta.collection_root;
        let c = self.find_open(root).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("collection {} is not open", root.display()),
            )
        })?;
        let draft = parse_request(&send.written).map_err(|e| {
            io::Error::new(io::ErrorKind::InvalidData, format!("saved request: {e}"))
        })?;
        let parent = parent_of(&RelPath::from(send.meta.location.as_str()));
        let col = &self
            .collection(c)
            .ok_or_else(|| no_collection(c))?
            .collection;
        let probe = parent.join("untitled.toml");
        let in_tree = col.folder_chain(&probe).len() == parent.components().count() + 1;
        let (folder, how) = match (parent.is_root(), in_tree) {
            (true, _) => (None, DraftFolder::Original),
            (false, true) => (Some(parent), DraftFolder::Original),
            (false, false) => (None, DraftFolder::Root),
        };
        let tab = self.push_tab(c, None, None, draft);
        if let Some(t) = self.tab_mut(tab) {
            t.folder = folder;
        }
        Ok((tab, how))
    }

    /// A new unsaved request named "Untitled".
    pub fn new_draft(&mut self, c: CollectionId) -> TabId {
        let draft = Request {
            name: "Untitled".to_string(),
            ..Request::default()
        };
        self.push_tab(c, None, None, draft)
    }

    pub fn update_draft(&mut self, tab: TabId, f: impl FnOnce(&mut Request)) {
        if let Some(t) = self.tab_mut(tab) {
            f(&mut t.draft);
        }
    }

    /// Set the draft's URL and re-sync its path param list with it: values
    /// follow a renamed `:name`, rows for names no longer in the URL are
    /// dropped. The only place that rewrites the list. A no-op when `url` is
    /// the current URL, so reloading or switching tabs never touches a list
    /// the file holds.
    pub fn set_draft_url(&mut self, tab: TabId, url: String) {
        if let Some(t) = self.tab_mut(tab) {
            if t.draft.url == url {
                return;
            }
            t.draft.path_params = sync_path_params(&t.draft.url, &url, &t.draft.path_params);
            // Typing `ws://`, or `grpc://` below, says what the request is. Only the moment it is
            // typed: another method picked after that stays.
            // GraphQL goes over one with any method.
            if t.draft.method == Method::Get
                && !matches!(t.draft.body, Body::GraphQl(_))
                && is_ws_url(&url)
                && !is_ws_url(&t.draft.url)
            {
                t.draft.method = Method::WebSocket;
            }
            if t.draft.method == Method::Get && is_grpc_url(&url) && !is_grpc_url(&t.draft.url) {
                t.draft.method = Method::Grpc;
            }
            t.draft.url = url;
        }
    }

    /// Write the tab's draft to its file, refusing if the file changed on disk
    /// since it was loaded, last saved or last reloaded. Never overwrites
    /// unconditionally, not even after "Keep mine". Touches the disk on the
    /// calling thread: the app runs the same three steps split,
    /// [`Workspace::begin_save`], [`SaveJob::run`] off-thread, then
    /// [`Workspace::finish_save`].
    pub fn save_tab(&mut self, tab: TabId) -> Result<(), WorkspaceError> {
        let done = self.begin_save(tab)?.run();
        self.finish_save(done)
    }

    /// Snapshot what saving the tab's draft needs, recording the write so an
    /// in-flight reload is recognised as stale. Refuses a tab with a pending
    /// conflict or without a file. Touches no files.
    pub fn begin_save(&mut self, tab: TabId) -> Result<SaveJob, WorkspaceError> {
        let t = self.tab(tab).ok_or_else(|| no_tab(tab))?;
        if t.runner.is_some() {
            return Err(io::Error::other("a runner tab has nothing to save").into());
        }
        if t.conflict.is_some() {
            return Err(WorkspaceError::ConflictPending);
        }
        let path = t.location.clone().ok_or(WorkspaceError::NeedsLocation)?;
        let (c, request) = (t.collection, t.draft.clone());
        if self.collection(c).is_none() {
            return Err(no_collection(c));
        }
        Ok(self.save_job(tab, c, Some(path.clone()), path, request, false))
    }

    /// Record the write and snapshot what a [`SaveJob`] needs. `c` must exist.
    fn save_job(
        &mut self,
        tab: TabId,
        c: CollectionId,
        from: Option<RelPath>,
        path: RelPath,
        request: Request,
        create: bool,
    ) -> SaveJob {
        self.note_write(c);
        let open = self.collection(c).expect("checked by the caller");
        SaveJob {
            tab,
            c,
            generation: open.write_generation,
            collection: Arc::clone(&open.collection),
            from,
            path,
            request,
            create,
        }
    }

    /// Install the collection a [`SaveJob`] wrote through and record the
    /// written request as the tab's saved version, at the written file (edits
    /// made meanwhile stay unsaved). Touches no files.
    ///
    /// Refused with [`WorkspaceError::StaleSave`] when the workspace wrote
    /// files of the collection since the job began: the job's collection
    /// predates that write, so it is not installed and the app reloads the
    /// collection. A write that did land is still recorded on the tab, so the
    /// reload finds the tab matching the disk; a failed write reports its own
    /// error instead. Either way the write generation moves, so a reload that
    /// loaded while the job ran is recognised as stale.
    pub fn finish_save(&mut self, done: SaveDone) -> Result<(), WorkspaceError> {
        let open = self
            .collection_mut(done.c)
            .ok_or_else(|| no_collection(done.c))?;
        let stale = open.write_generation != done.generation;
        if !stale {
            // Installed even on failure, as the in-place save did.
            open.collection = Arc::new(done.collection);
        }
        // A reload that read the disk while the job ran must not apply.
        open.write_generation += 1;
        // A tab moved meanwhile (renamed, saved elsewhere) keeps its place.
        let mut moved_draft = None;
        if done.result.is_ok()
            && let Some(t) = self.tab_mut(done.tab)
            && t.location == done.from
        {
            if done.from.is_none() {
                moved_draft = t.draft_id;
            }
            t.location = Some(done.path.clone());
            t.saved = Some(done.request);
        }
        // A draft that now has a file brings its sends along (R6: a send
        // still in flight lands on the file through the disk alias).
        if let Some(id) = moved_draft {
            let from = HistoryKey {
                collection: done.c,
                owner: Owner::Draft(id),
            };
            let to = HistoryKey {
                collection: done.c,
                owner: Owner::Request(done.path.as_str().to_string()),
            };
            if let Some((h, root)) = self.history_root(done.c) {
                h.rekey(root, from.owner.clone(), to.owner.clone());
            }
            self.session.rekey(&from, to);
            self.inflight_draft_saved(done.c, id, &done.path);
        }
        match done.result {
            Ok(()) if stale => Err(WorkspaceError::StaleSave),
            // A failed write changed nothing on disk, so there is nothing to reload.
            result => result,
        }
    }

    /// Write the tab's draft to a new file at `path` (never over an existing
    /// file); the tab then lives at `path`. The old file, if any, stays.
    /// Touches the disk on the calling thread: the app runs the same three
    /// steps split, [`Workspace::begin_save_as`], [`SaveJob::run`] off-thread,
    /// then [`Workspace::finish_save`].
    pub fn save_tab_as(&mut self, tab: TabId, path: RelPath) -> Result<(), WorkspaceError> {
        let done = self.begin_save_as(tab, path)?.run();
        self.finish_save(done)
    }

    /// [`Workspace::begin_save`] for a new file at `path`: refuses a tab with
    /// a pending conflict and a path that is not a valid request path. The
    /// job refuses to overwrite an existing file. Saving as the tab's own
    /// file is a plain save. Touches no files.
    pub fn begin_save_as(&mut self, tab: TabId, path: RelPath) -> Result<SaveJob, WorkspaceError> {
        let t = self.tab(tab).ok_or_else(|| no_tab(tab))?;
        if t.history_entry.is_some() {
            return Err(io::Error::other("a history tab is read-only").into());
        }
        if t.runner.is_some() {
            return Err(io::Error::other("a runner tab has nothing to save").into());
        }
        if t.conflict.is_some() {
            return Err(WorkspaceError::ConflictPending);
        }
        if t.location.as_ref() == Some(&path) {
            return self.begin_save(tab);
        }
        path.validate_request_path()?;
        let (c, from, request) = (t.collection, t.location.clone(), t.draft.clone());
        if self.collection(c).is_none() {
            return Err(no_collection(c));
        }
        Ok(self.save_job(tab, c, from, path, request, true))
    }

    pub fn close_tab(&mut self, tab: TabId) -> CloseOutcome {
        if self.tab(tab).is_some_and(Tab::is_dirty) {
            return CloseOutcome::NeedsConfirm;
        }
        self.force_close_tab(tab);
        CloseOutcome::Closed
    }

    /// Close the tab without asking, cancelling its run if one is in flight.
    /// The next tab (or the previous one at the end) becomes active.
    pub fn force_close_tab(&mut self, tab: TabId) {
        let Some(idx) = self.tabs.iter().position(|t| t.id == tab) else {
            return;
        };
        let closed = self.tabs.remove(idx);
        // A draft's session list goes with it; its saved sends stay.
        if let (None, Some(id)) = (&closed.location, closed.draft_id) {
            self.session.clear(&HistoryKey {
                collection: closed.collection,
                owner: Owner::Draft(id),
            });
        }
        if let RunState::Running { cancel, .. } = &closed.run {
            cancel.cancel();
        }
        if let Some(RunnerTab {
            state: RunnerState::Running { cancel, .. },
            ..
        }) = &closed.runner
        {
            cancel.cancel();
        }
        if self.active_tab == Some(tab) {
            self.active_tab = self
                .tabs
                .get(idx)
                .or_else(|| self.tabs.last())
                .map(|t| t.id);
        }
    }

    pub fn dirty_tabs(&self) -> Vec<TabId> {
        self.tabs
            .iter()
            .filter(|t| t.is_dirty())
            .map(|t| t.id)
            .collect()
    }

    /// Make `env` the active environment of `c` (`None`: no environment)
    /// and remember it for the next open. Returns the snapshot to write to
    /// `.local/state.toml` when the remembered environment changed.
    pub fn set_active_env(&mut self, c: CollectionId, env: Option<String>) -> Option<RuntimeSave> {
        let open = self.collection_mut(c)?;
        let pref = match &env {
            Some(name) => ActiveEnvPref::Named(name.clone()),
            None => ActiveEnvPref::NoEnvironment,
        };
        open.active_env = env;
        if open.runtime.active_env.as_ref() == Some(&pref) {
            return None;
        }
        open.runtime.active_env = Some(pref);
        Some(RuntimeSave {
            root: open.collection.root.clone(),
            runtime: open.runtime.clone(),
        })
    }

    /// Run a file operation on collection `c`. Returns the resulting path for
    /// create, rename, move, duplicate and new-request; `None` otherwise.
    /// Touches the disk on the calling thread: the app runs the same three
    /// steps split, [`Workspace::begin_file_op`], [`FileOpJob::run`] off-thread,
    /// then [`Workspace::finish_file_op`].
    pub fn file_op(
        &mut self,
        c: CollectionId,
        op: FileOp,
    ) -> Result<Option<RelPath>, WorkspaceError> {
        let done = self.begin_file_op(c, op)?.run();
        self.finish_file_op(done)
    }

    /// Snapshot what `op` on collection `c` needs, recording the write so an
    /// in-flight reload is recognised as stale. Touches no files.
    pub fn begin_file_op(
        &mut self,
        c: CollectionId,
        op: FileOp,
    ) -> Result<FileOpJob, WorkspaceError> {
        self.note_write(c);
        let open = self.collection(c).ok_or_else(|| no_collection(c))?;
        Ok(FileOpJob {
            c,
            generation: open.write_generation,
            collection: Arc::clone(&open.collection),
            op,
        })
    }

    /// Install the collection a [`FileOpJob`] produced and bring the tabs in
    /// line: retarget renamed or moved ones, close deleted ones, open a new
    /// request. Touches no files.
    ///
    /// Refused with [`WorkspaceError::StaleFileOp`] when the workspace wrote
    /// files of the collection since the job began: the job's collection
    /// predates that write, so it is not installed and the app reloads the
    /// collection. The disk work did happen, though, so the tabs still follow
    /// it (renamed, retargeted, closed); only opening a new request is left
    /// to the caller ([`FileOpDone::opens`]), once the reload has it.
    ///
    /// Either way the write generation moves, so a reload that loaded while
    /// the job ran is recognised as stale.
    pub fn finish_file_op(&mut self, done: FileOpDone) -> Result<Option<RelPath>, WorkspaceError> {
        let c = done.c;
        let open = self.collection_mut(c).ok_or_else(|| no_collection(c))?;
        let stale = open.write_generation != done.generation;
        if !stale {
            // Installed even on failure: an operation can fail after writing.
            open.collection = Arc::new(done.collection);
        }
        // A reload that read the disk while the job ran must not apply.
        open.write_generation += 1;
        for effect in done.effects {
            match effect {
                TabEffect::Renamed { path, name } => {
                    for t in self
                        .tabs
                        .iter_mut()
                        .filter(|t| t.collection == c && t.location.as_ref() == Some(&path))
                    {
                        if let Some(saved) = &mut t.saved {
                            saved.name = name.clone();
                        }
                        t.draft.name = name.clone();
                    }
                }
                TabEffect::Retarget { old, new } => {
                    self.retarget(c, &old, &new);
                    self.session.rekey_under(c, &old, &new);
                    self.inflight_retarget(c, &old, &new);
                    if let Some((h, root)) = self.history_root(c) {
                        h.rekey_under(root, old.as_str().to_string(), new.as_str().to_string());
                    }
                }
                TabEffect::CloseUnder(path) => {
                    self.session.drop_under(c, &path);
                    self.inflight_delete(c, &path);
                    if let Some((h, root)) = self.history_root(c) {
                        h.detach_under(root, path.as_str().to_string());
                    }
                    // A draft in a deleted folder falls back to the root.
                    for t in self.tabs.iter_mut().filter(|t| t.collection == c) {
                        if t.folder.as_ref().is_some_and(|f| is_within(f, &path)) {
                            t.folder = None;
                        }
                    }
                    let doomed: Vec<TabId> = self
                        .tabs
                        .iter()
                        .filter(|t| {
                            t.collection == c
                                && (t.location.as_ref().is_some_and(|l| is_within(l, &path))
                                    || t.runner
                                        .as_ref()
                                        .is_some_and(|r| is_within(&r.folder, &path)))
                        })
                        .map(|t| t.id)
                        .collect();
                    for tab in doomed {
                        self.force_close_tab(tab);
                    }
                }
                TabEffect::Open(_) if stale => {}
                TabEffect::Open(path) => {
                    self.open_request(c, &path);
                }
            }
        }
        if stale {
            return Err(WorkspaceError::StaleFileOp);
        }
        done.result
    }

    /// The tabs of collection `c` whose file is `path` or lies below it.
    pub fn tabs_under<'a>(
        &'a self,
        c: CollectionId,
        path: &'a RelPath,
    ) -> impl Iterator<Item = &'a Tab> + 'a {
        self.tabs.iter().filter(move |t| {
            t.collection == c && t.location.as_ref().is_some_and(|l| is_within(l, path))
        })
    }

    /// Point tabs of collection `c` at or under `old` to the same place under `new`.
    fn retarget(&mut self, c: CollectionId, old: &RelPath, new: &RelPath) {
        for t in self.tabs.iter_mut().filter(|t| t.collection == c) {
            if let Some(r) = &mut t.runner
                && is_within(&r.folder, old)
            {
                r.folder = reroot(&r.folder, old, new);
                t.draft.name = folder_name(&r.folder);
                t.saved = Some(t.draft.clone());
            }
            if let Some(loc) = &mut t.location
                && is_within(loc, old)
            {
                *loc = reroot(loc, old, new);
            }
            if let Some(folder) = &mut t.folder
                && is_within(folder, old)
            {
                *folder = reroot(folder, old, new);
            }
        }
    }
}

/// A tab's save snapshotted by [`Workspace::begin_save`], ready to run off
/// the UI thread.
pub struct SaveJob {
    tab: TabId,
    c: CollectionId,
    generation: u64,
    collection: Arc<Collection>,
    /// The tab's file when the save began.
    from: Option<RelPath>,
    path: RelPath,
    request: Request,
    /// A new file (save as): never written over an existing one.
    create: bool,
}

/// What [`SaveJob::run`] did, for [`Workspace::finish_save`] to apply.
pub struct SaveDone {
    tab: TabId,
    c: CollectionId,
    generation: u64,
    collection: Collection,
    from: Option<RelPath>,
    path: RelPath,
    request: Request,
    result: Result<(), WorkspaceError>,
}

impl SaveJob {
    /// Write the request through an owned copy of the collection (copied
    /// here, off the UI thread), refusing if the file changed on disk, or for
    /// a save as, if the file exists.
    pub fn run(self) -> SaveDone {
        let mut collection = Arc::unwrap_or_clone(self.collection);
        let exists = self.create
            && self
                .path
                .to_path(&collection.root)
                .symlink_metadata()
                .is_ok();
        let result = if exists {
            Err(already_exists(&self.path).into())
        } else {
            collection
                .save_request_if_unchanged(&self.path, &self.request)
                .map_err(WorkspaceError::from)
        };
        SaveDone {
            tab: self.tab,
            c: self.c,
            generation: self.generation,
            collection,
            from: self.from,
            path: self.path,
            request: self.request,
            result,
        }
    }
}

impl SaveDone {
    pub fn tab(&self) -> TabId {
        self.tab
    }

    pub fn collection_id(&self) -> CollectionId {
        self.c
    }
}

/// A file operation snapshotted by [`Workspace::begin_file_op`], ready to run
/// off the UI thread.
pub struct FileOpJob {
    c: CollectionId,
    generation: u64,
    collection: Arc<Collection>,
    op: FileOp,
}

/// What [`FileOpJob::run`] did, for [`Workspace::finish_file_op`] to apply.
pub struct FileOpDone {
    c: CollectionId,
    generation: u64,
    collection: Collection,
    effects: Vec<TabEffect>,
    result: Result<Option<RelPath>, WorkspaceError>,
}

/// Tab bookkeeping an operation calls for, applied in order.
enum TabEffect {
    /// A request's display name changed on disk.
    Renamed {
        path: RelPath,
        name: String,
    },
    Retarget {
        old: RelPath,
        new: RelPath,
    },
    CloseUnder(RelPath),
    Open(RelPath),
}

impl FileOpJob {
    /// Perform the operation on the disk and on an owned copy of the
    /// collection (copied here, off the UI thread).
    pub fn run(self) -> FileOpDone {
        let mut collection = Arc::unwrap_or_clone(self.collection);
        let mut effects = Vec::new();
        let result = perform(&mut collection, self.op, &mut effects);
        FileOpDone {
            c: self.c,
            generation: self.generation,
            collection,
            effects,
            result,
        }
    }
}

impl FileOpDone {
    pub fn collection_id(&self) -> CollectionId {
        self.c
    }

    /// The request the operation created and wants opened in a tab.
    pub fn opens(&self) -> Option<&RelPath> {
        self.effects.iter().find_map(|e| match e {
            TabEffect::Open(path) => Some(path),
            _ => None,
        })
    }
}

fn perform(
    col: &mut Collection,
    op: FileOp,
    effects: &mut Vec<TabEffect>,
) -> Result<Option<RelPath>, WorkspaceError> {
    match op {
        FileOp::CreateFolder { parent, name } => Ok(Some(col.create_folder(&parent, &name)?)),
        FileOp::Rename { path, new_name } => {
            let new_path = match col.request(&path).cloned() {
                Some(mut req) => {
                    let parent = parent_of(&path);
                    let new_path = parent.join(&format!("{}.toml", slugify(&new_name)));
                    if new_path != path && new_path.to_path(&col.root).symlink_metadata().is_ok() {
                        return Err(already_exists(&new_path).into());
                    }
                    // Write the request as it is on disk, never a tab's unsaved edits.
                    req.name = new_name.clone();
                    col.save_request_if_unchanged(&path, &req)?;
                    effects.push(TabEffect::Renamed {
                        path: path.clone(),
                        name: new_name.clone(),
                    });
                    if new_path == path {
                        path.clone()
                    } else {
                        col.rename(&path, &slugify(&new_name))?
                    }
                }
                None => col.rename(&path, &new_name)?,
            };
            effects.push(TabEffect::Retarget {
                old: path,
                new: new_path.clone(),
            });
            Ok(Some(new_path))
        }
        FileOp::Move { path, dest } => {
            let new_path = col.move_to(&path, &dest)?;
            effects.push(TabEffect::Retarget {
                old: path,
                new: new_path.clone(),
            });
            Ok(Some(new_path))
        }
        FileOp::Duplicate { path } => Ok(Some(col.duplicate_request(&path)?)),
        FileOp::Delete { path } => {
            col.delete(&path)?;
            effects.push(TabEffect::CloseUnder(path));
            Ok(None)
        }
        FileOp::Reorder { folder, order } => {
            col.reorder(&folder, order)?;
            Ok(None)
        }
        FileOp::NewRequest { folder, name } => {
            let path = folder.join(&format!("{}.toml", slugify(&name)));
            path.validate_request_path()?;
            // The folder must already be in the tree: its chain covers every component.
            if col.folder_chain(&path).len() != folder.components().count() + 1 {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("no folder `{}` in the collection", folder.as_str()),
                )
                .into());
            }
            if path.to_path(&col.root).symlink_metadata().is_ok() {
                return Err(already_exists(&path).into());
            }
            let req = Request {
                name,
                ..Request::default()
            };
            col.save_request_if_unchanged(&path, &req)?;
            effects.push(TabEffect::Open(path.clone()));
            Ok(Some(path))
        }
    }
}

pub(crate) fn no_tab(tab: TabId) -> WorkspaceError {
    io::Error::new(io::ErrorKind::NotFound, format!("no tab {tab:?}")).into()
}

pub(crate) fn no_collection(c: CollectionId) -> WorkspaceError {
    io::Error::new(io::ErrorKind::NotFound, format!("no open collection {c:?}")).into()
}
