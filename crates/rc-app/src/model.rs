//! The app-wide workspace entity and the global tokio runner.

use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use gpui_kit::{AppContext as _, Context, EventEmitter, Global, Task};
use rc_core::collection::{Collection, Folder, Node, RelPath};
use rc_workspace::runs::Runner;
use rc_workspace::settings::Settings;
use rc_workspace::workspace::{CollectionId, FileOp, LoadedCollection, Workspace, WorkspaceError};

/// The headless workspace plus where its settings are saved. `settings_path`
/// is `None` when there is nowhere to save, or the settings file was
/// unreadable at startup (it is never written over).
pub struct WorkspaceModel {
    pub ws: Workspace,
    pub settings_path: Option<PathBuf>,
    saves: Arc<SaveOrder>,
    /// File operations wait here and run one at a time, so each starts from
    /// the collection the previous one left.
    file_ops: VecDeque<(CollectionId, QueuedOp)>,
    file_op_running: bool,
}

enum QueuedOp {
    Op(FileOp),
    /// Move `path` one place up (-1) or down (+1) among its siblings,
    /// resolved against the tree when the operation starts.
    Step {
        path: RelPath,
        delta: isize,
    },
}

/// How many times a reload raced by a write is tried again.
const RELOAD_RETRIES: u32 = 2;

pub enum ModelEvent {
    /// A queued file operation finished: the resulting path, or why it failed.
    FileOpFinished {
        collection: CollectionId,
        result: Result<Option<RelPath>, WorkspaceError>,
    },
    /// Reloading a collection from disk failed; what is shown may be behind.
    ReloadFailed {
        collection: CollectionId,
        error: WorkspaceError,
    },
}

impl EventEmitter<ModelEvent> for WorkspaceModel {}

/// The HTTP runtime, shared by every view.
pub struct RunnerGlobal(pub Arc<Runner>);

impl Global for RunnerGlobal {}

/// Background settings saves finish in any order; the gate makes sure an
/// older snapshot never lands after a newer one.
#[derive(Default)]
struct SaveOrder {
    latest: AtomicU64,
    lock: Mutex<()>,
}

/// The settings to start with, from [`load_settings`].
pub struct StartupSettings {
    pub settings: Settings,
    pub path: Option<PathBuf>,
    /// The notification to show once the window exists.
    pub error: Option<String>,
}

/// Load settings from `path`. An unreadable or invalid file gives the
/// defaults, no save path, and an error message.
pub fn load_settings(path: Option<PathBuf>) -> StartupSettings {
    let Some(path) = path else {
        return StartupSettings {
            settings: Settings::default(),
            path: None,
            error: None,
        };
    };
    match Settings::load(&path) {
        Ok(settings) => StartupSettings {
            settings,
            path: Some(path),
            error: None,
        },
        Err(e) => StartupSettings {
            settings: Settings::default(),
            path: None,
            error: Some(format!(
                "Settings file is invalid: {e}; changes won't be saved"
            )),
        },
    }
}

impl WorkspaceModel {
    pub fn new(ws: Workspace, settings_path: Option<PathBuf>) -> WorkspaceModel {
        WorkspaceModel {
            ws,
            settings_path,
            saves: Arc::default(),
            file_ops: VecDeque::new(),
            file_op_running: false,
        }
    }

    /// Queue a file operation on collection `c`. Each runs its disk work off
    /// the UI thread, then applies to the workspace and emits
    /// [`ModelEvent::FileOpFinished`]. One refused because the collection
    /// changed meanwhile triggers a reload. Operations on a collection closed
    /// in the meantime are dropped silently.
    pub fn queue_file_op(&mut self, c: CollectionId, op: FileOp, cx: &mut Context<Self>) {
        self.file_ops.push_back((c, QueuedOp::Op(op)));
        self.next_file_op(cx);
    }

    /// Queue moving `path` one place up (`delta` -1) or down (+1) within its
    /// folder. The new order is worked out when the operation starts, so
    /// repeated moves each take effect. Nothing happens at either end.
    pub fn queue_move_step(
        &mut self,
        c: CollectionId,
        path: RelPath,
        delta: isize,
        cx: &mut Context<Self>,
    ) {
        self.file_ops.push_back((c, QueuedOp::Step { path, delta }));
        self.next_file_op(cx);
    }

    fn next_file_op(&mut self, cx: &mut Context<Self>) {
        if self.file_op_running {
            return;
        }
        let Some((c, queued)) = self.file_ops.pop_front() else {
            return;
        };
        let op = match queued {
            QueuedOp::Op(op) => Some(op),
            QueuedOp::Step { path, delta } => step_op(&self.ws, c, &path, delta),
        };
        // Fails only when the collection was closed: nothing to report.
        let Some(job) = op.and_then(|op| self.ws.begin_file_op(c, op).ok()) else {
            return self.next_file_op(cx);
        };
        self.file_op_running = true;
        let run = cx.background_spawn(async move { job.run() });
        cx.spawn(async move |this, cx| {
            let done = run.await;
            this.update(cx, |m, cx| {
                m.file_op_running = false;
                if m.ws.collection(c).is_some() {
                    let opens = done.opens().cloned();
                    let result = m.ws.finish_file_op(done);
                    if matches!(result, Err(WorkspaceError::StaleFileOp)) {
                        m.reload(c, opens, RELOAD_RETRIES, cx);
                    }
                    cx.emit(ModelEvent::FileOpFinished {
                        collection: c,
                        result,
                    });
                    cx.notify();
                }
                m.next_file_op(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Load collection `c` again off the UI thread and apply it, trying again
    /// when a write raced the load. A failure emits [`ModelEvent::ReloadFailed`].
    pub fn reload_in_background(&self, c: CollectionId, cx: &mut Context<Self>) {
        self.reload(c, None, RELOAD_RETRIES, cx);
    }

    /// [`Self::reload_in_background`], then open `open` in a tab if the
    /// reloaded collection has it (a request created by a stale file op).
    fn reload(&self, c: CollectionId, open: Option<RelPath>, retries: u32, cx: &mut Context<Self>) {
        let Some(collection) = self.ws.collection(c) else {
            return;
        };
        let root = collection.collection.root.clone();
        let generation = self.ws.write_generation(c);
        let load = cx.background_spawn(async move { Collection::load(&root) });
        cx.spawn(async move |this, cx| {
            let loaded = load.await;
            this.update(cx, |m, cx| {
                let fresh = match loaded {
                    Ok(fresh) => fresh,
                    Err(e) => {
                        if m.ws.collection(c).is_some() {
                            cx.emit(ModelEvent::ReloadFailed {
                                collection: c,
                                error: e.into(),
                            });
                        }
                        return;
                    }
                };
                match m.ws.apply_reload_if_current(c, fresh, generation) {
                    Ok(true) => {
                        if let Some(path) = open
                            && m.ws
                                .collection(c)
                                .is_some_and(|o| o.collection.request(&path).is_some())
                        {
                            m.ws.open_request(c, &path);
                        }
                        cx.notify();
                    }
                    Ok(false) if retries > 0 => m.reload(c, open, retries - 1, cx),
                    Ok(false) => cx.emit(ModelEvent::ReloadFailed {
                        collection: c,
                        error: io::Error::other(
                            "the collection kept changing while it was reloaded",
                        )
                        .into(),
                    }),
                    // The collection was closed meanwhile.
                    Err(_) => {}
                }
            })
            .ok();
        })
        .detach();
    }

    /// Write a snapshot of the settings off the UI thread. Resolves to `Ok`
    /// at once when there is no settings path, or when a newer save superseded
    /// this one.
    pub fn save_settings(&self, cx: &mut Context<Self>) -> Task<io::Result<()>> {
        let Some(path) = self.settings_path.clone() else {
            return Task::ready(Ok(()));
        };
        let settings = self.ws.settings().clone();
        let saves = Arc::clone(&self.saves);
        let generation = saves.latest.fetch_add(1, Ordering::SeqCst) + 1;
        cx.background_spawn(async move {
            let _guard = saves.lock.lock().unwrap_or_else(|e| e.into_inner());
            if saves.latest.load(Ordering::SeqCst) != generation {
                return Ok(());
            }
            settings.save(&path)
        })
    }

    /// Load the collection at `root` off the UI thread, then open it.
    /// Resolves to `None` when `root` is no longer a directory.
    pub fn open_in_background(
        &self,
        root: PathBuf,
        cx: &mut Context<Self>,
    ) -> Task<Result<Option<CollectionId>, WorkspaceError>> {
        let http = self.ws.settings().http_settings();
        let load = cx.background_spawn(async move {
            if !root.is_dir() {
                return Ok(None);
            }
            LoadedCollection::load(&root, http).map(Some)
        });
        cx.spawn(async move |this, cx| {
            let Some(loaded) = load.await? else {
                return Ok(None);
            };
            let id = this
                .update(cx, |m, cx| {
                    let id = m.ws.open_loaded(loaded);
                    cx.notify();
                    id
                })
                .map_err(|e| io::Error::other(e.to_string()))?;
            Ok(Some(id))
        })
    }
}

/// The reorder that moves `path` one place by `delta` among its siblings, or
/// `None` at either end (or when the path is gone).
fn step_op(ws: &Workspace, c: CollectionId, path: &RelPath, delta: isize) -> Option<FileOp> {
    let folder = parent_of(path);
    let mut order = sibling_keys(ws, c, &folder)?;
    let ix = order.iter().position(|k| *k == order_key(path))?;
    let other = ix.checked_add_signed(delta).filter(|&o| o < order.len())?;
    order.swap(ix, other);
    Some(FileOp::Reorder { folder, order })
}

/// The `order` keys of `folder`'s children as shown.
pub(crate) fn sibling_keys(
    ws: &Workspace,
    c: CollectionId,
    folder: &RelPath,
) -> Option<Vec<String>> {
    let col = &ws.collection(c)?.collection;
    let folder = folder_at(&col.tree, folder)?;
    Some(
        folder
            .children
            .iter()
            .map(|n| match n {
                Node::Folder(f) => order_key(&f.path),
                Node::Request(r) => order_key(&r.path),
            })
            .collect(),
    )
}

pub(crate) fn parent_of(path: &RelPath) -> RelPath {
    match path.as_str().rsplit_once('/') {
        Some((parent, _)) => RelPath::from(parent),
        None => RelPath::root(),
    }
}

/// A node's `order` key from its path: a folder's name, a request's file stem.
pub(crate) fn order_key(path: &RelPath) -> String {
    let name = path.components().last().unwrap_or_default();
    name.strip_suffix(".toml").unwrap_or(name).to_string()
}

fn folder_at<'a>(root: &'a Folder, path: &RelPath) -> Option<&'a Folder> {
    path.components().try_fold(root, |folder, name| {
        folder.children.iter().find_map(|n| match n {
            Node::Folder(f) if f.name == name => Some(f),
            _ => None,
        })
    })
}
