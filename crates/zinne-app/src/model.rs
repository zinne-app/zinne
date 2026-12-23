//! The app-wide workspace entity and the global tokio runner.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use gpui_kit::{
    AnyWeakEntity, AppContext as _, AsyncApp, Context, EventEmitter, Global, Task, WeakEntity,
};
use tokio::sync::mpsc;
use zinne_core::collection::{Collection, Folder, LoadError, Node, RelPath};
use zinne_history::Owner;
use zinne_openapi::{ApplySummary, Choices, SyncPlan};
use zinne_postman::{EnvImport, EnvImportSummary};
use zinne_workspace::disk::DiskSnapshot;
use zinne_workspace::env_edit::EnvEdit;
use zinne_workspace::history::HistoryKey;
use zinne_workspace::runner::{CollectionRunTicket, RunnerEvent};
use zinne_workspace::runs::{RunTicket, Runner, RuntimeSave};
use zinne_workspace::settings::Settings;
use zinne_workspace::workspace::{
    CollectionId, DraftFolder, FileOp, LoadedCollection, SaveJob, TabId, Workspace, WorkspaceError,
};

use crate::watch::Watch;

/// The headless workspace plus where its settings are saved. `settings_path`
/// is `None` when there is nowhere to save, or the settings file was
/// unreadable at startup (it is never written over).
pub struct WorkspaceModel {
    pub ws: Workspace,
    pub settings_path: Option<PathBuf>,
    saves: Arc<SaveOrder>,
    runtime_saves: Arc<SaveOrder>,
    /// File operations, saves, variable edits, OpenAPI Applies, Postman
    /// environment imports and reloads wait here and run one at a time,
    /// so each starts from the collection the previous one left, and a
    /// reload never reads the disk while a write is under way.
    disk_ops: VecDeque<DiskOp>,
    disk_op_running: bool,
    /// What the disk watcher knows per open collection (see `watch.rs`).
    pub(crate) watches: HashMap<CollectionId, Watch>,
    /// The last reload failure reported per collection, so a load that keeps
    /// failing at every poll is reported once.
    reload_failures: HashMap<CollectionId, String>,
    /// Runtime saves started and not yet landed.
    runtime_saves_running: usize,
    quitting: bool,
    exit: Exit,
    /// "Copy as cURL" was allowed to copy secret values. Session-only, so
    /// the prompt comes back at the next launch (R19).
    pub secret_copy_confirmed: bool,
    /// A send queued a history insert not yet waited for.
    history_pending: bool,
    /// The one task waiting for queued history inserts to land is running,
    /// so sends in flight share it instead of each holding a thread.
    history_waiting: bool,
    /// The Environments dialogs opened, by collection; one is open while
    /// its view is alive.
    env_dialogs: Vec<(CollectionId, AnyWeakEntity)>,
}

/// How far quitting got.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Exit {
    Running,
    /// Waiting for the settings save and the disk work in flight.
    Waiting {
        settings_saved: bool,
    },
    Exited,
}

/// How many WebSocket events are taken in at once.
const EVENT_BATCH: usize = 512;

/// After a batch larger than this the next one waits [`BUSY_PAUSE`], so a
/// busy server costs a few redraws a second, not one per message.
const BUSY_BATCH: usize = 16;

const BUSY_PAUSE: Duration = Duration::from_millis(50);

/// How long quitting waits for disk work in flight before exiting anyway.
const QUIT_TIMEOUT: Duration = Duration::from_secs(5);

enum DiskOp {
    File(CollectionId, FileOp),
    /// Move `path` one place up (-1) or down (+1) among its siblings,
    /// resolved against the tree when the operation starts.
    Step {
        c: CollectionId,
        path: RelPath,
        delta: isize,
    },
    Save(TabId),
    /// Save the tab's draft to a new file.
    SaveAs(TabId, RelPath),
    Env(CollectionId, EnvEdit),
    /// Apply an OpenAPI sync plan with the user's picks (D1).
    OpenApiApply(CollectionId, Arc<SyncPlan>, Choices),
    /// Import Postman environments and globals into the collection (D3, R21).
    PostmanEnvImport(CollectionId, Arc<EnvImport>),
    /// Load the collection again and apply it, then open `open` in tabs.
    Reload {
        c: CollectionId,
        open: Vec<RelPath>,
        retries: u32,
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
    /// A queued save finished. On failure the tab keeps its unsaved edits.
    SaveFinished {
        tab: TabId,
        result: Result<(), WorkspaceError>,
    },
    /// A queued edit of variables finished. On failure nothing changed in
    /// the workspace.
    EnvEditFinished {
        collection: CollectionId,
        /// The edit as queued, so whoever queued it can tell its result.
        edit: EnvEdit,
        result: Result<(), WorkspaceError>,
    },
    /// A run could not start (no HTTP runtime), or its task died without a
    /// result; the tab is idle.
    RunFailed { tab: TabId, message: String },
    /// A WebSocket message wasn't sent.
    MessageNotSent { tab: TabId, message: String },
    /// A collection run could not start (no HTTP runtime), or its task died
    /// without ending; the runner tab is Done as Cancelled, or still idle.
    RunnerFailed { tab: TabId, message: String },
    /// A queued OpenAPI Apply finished. Every result but `Ok` reloads the
    /// collection (T15a); `Err(StaleApply)` carries the summary of writes
    /// that did land (R14).
    OpenApiApplied {
        collection: CollectionId,
        result: Result<ApplySummary, WorkspaceError>,
    },
    /// A queued Postman environment import finished. Every result but `Ok`
    /// reloads the collection; `Err(StaleEnvImport)` carries the summary of
    /// writes that did land.
    PostmanEnvImported {
        collection: CollectionId,
        result: Result<EnvImportSummary, WorkspaceError>,
    },
    /// Runtime values changed (a run's captures, an edit dropping
    /// overrides), but `.local/state.toml` could not be written.
    RuntimeSaveFailed {
        collection: CollectionId,
        error: String,
    },
    /// The settings changed (a collection opened), but could not be saved.
    SettingsSaveFailed { error: String },
    /// A send could not be written to the history file; reported once per
    /// session. The send itself landed.
    HistorySaveFailed { error: String },
    /// Opening a saved send, or turning it into a draft, hit something the
    /// user should read; `error` picks the notification's kind.
    HistoryNote { message: String, error: bool },
    /// The saved history changed (a send was recorded, something was
    /// cleared, rows were re-keyed or detached): panels showing it list it
    /// again.
    HistoryChanged,
}

impl EventEmitter<ModelEvent> for WorkspaceModel {}

/// The HTTP runtime, shared by every view.
pub struct RunnerGlobal(pub Arc<Runner>);

impl Global for RunnerGlobal {}

/// Background saves of a file finish in any order; the gate makes sure an
/// older snapshot never lands after a newer one of the same file.
#[derive(Default)]
struct SaveOrder {
    next: AtomicU64,
    /// The newest save started per file. Held only briefly.
    latest: Mutex<HashMap<PathBuf, u64>>,
    /// Held while writing, off the UI thread only.
    write: Mutex<()>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl SaveOrder {
    /// Record a new save of `file`; pass the result to [`SaveOrder::write_if_latest`].
    fn begin(&self, file: &Path) -> u64 {
        let generation = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        lock(&self.latest).insert(file.to_path_buf(), generation);
        generation
    }

    /// Run `write` unless a newer save of `file` began; blocks on other
    /// writes, so call it off the UI thread.
    fn write_if_latest(
        &self,
        file: &Path,
        generation: u64,
        write: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        let _guard = lock(&self.write);
        if lock(&self.latest).get(file) != Some(&generation) {
            return Ok(());
        }
        write()
    }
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

/// Bring `events` into the model as they arrive, until they end or `take`
/// has no use for them any more.
async fn pump<E: 'static>(
    this: &WeakEntity<WorkspaceModel>,
    cx: &mut AsyncApp,
    mut events: mpsc::Receiver<E>,
    take: impl Fn(&mut WorkspaceModel, E) -> bool,
) {
    let mut batch = Vec::new();
    while events.recv_many(&mut batch, EVENT_BATCH).await > 0 {
        let busy = batch.len() > BUSY_BATCH;
        let kept = this.update(cx, |m, cx| {
            let kept = batch.drain(..).all(|e| take(m, e));
            cx.notify();
            kept
        });
        if !matches!(kept, Ok(true)) {
            return;
        }
        if busy {
            cx.background_executor().timer(BUSY_PAUSE).await;
        }
    }
}

impl WorkspaceModel {
    pub fn new(ws: Workspace, settings_path: Option<PathBuf>) -> WorkspaceModel {
        WorkspaceModel {
            ws,
            settings_path,
            saves: Arc::default(),
            runtime_saves: Arc::default(),
            disk_ops: VecDeque::new(),
            disk_op_running: false,
            watches: HashMap::new(),
            reload_failures: HashMap::new(),
            runtime_saves_running: 0,
            quitting: false,
            exit: Exit::Running,
            secret_copy_confirmed: false,
            history_pending: false,
            history_waiting: false,
            env_dialogs: Vec::new(),
        }
    }

    /// The app decided to quit: the settings are being saved, then it exits.
    pub fn quitting(&self) -> bool {
        self.quitting
    }

    /// The app asked the platform to exit (see [`WorkspaceModel::quit_when_idle`]).
    pub fn exited(&self) -> bool {
        self.exit == Exit::Exited
    }

    /// Quit: save the settings off the UI thread, then exit once the queued
    /// disk operations and the runtime saves in flight have landed, so no
    /// write is cut off. After [`QUIT_TIMEOUT`] it exits anyway, noting what
    /// was left on stderr.
    pub(crate) fn quit_when_idle(&mut self, cx: &mut Context<Self>) {
        if self.exit != Exit::Running {
            return;
        }
        self.quitting = true;
        self.exit = Exit::Waiting {
            settings_saved: false,
        };
        let save = self.save_settings(cx);
        cx.spawn(async move |this, cx| {
            if let Err(e) = save.await {
                eprintln!("Couldn't save settings: {e}");
            }
            this.update(cx, |m, cx| {
                m.exit = Exit::Waiting {
                    settings_saved: true,
                };
                m.exit_if_idle(cx);
            })
            .ok();
        })
        .detach();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(QUIT_TIMEOUT).await;
            this.update(cx, |m, cx| {
                if matches!(m.exit, Exit::Waiting { .. }) {
                    eprintln!(
                        "Quitting after {}s with {} disk operation(s) and {} runtime save(s) unfinished",
                        QUIT_TIMEOUT.as_secs(),
                        m.disk_ops.len() + usize::from(m.disk_op_running),
                        m.runtime_saves_running,
                    );
                    m.exit(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Exit if quitting waits for nothing more.
    fn exit_if_idle(&mut self, cx: &mut Context<Self>) {
        let idle =
            !self.disk_op_running && self.disk_ops.is_empty() && self.runtime_saves_running == 0;
        if idle
            && self.exit
                == (Exit::Waiting {
                    settings_saved: true,
                })
        {
            self.exit(cx);
        }
    }

    fn exit(&mut self, cx: &mut Context<Self>) {
        self.exit = Exit::Exited;
        cx.notify();
        cx.quit();
    }

    /// Queue a file operation on collection `c`. Each runs its disk work off
    /// the UI thread, then applies to the workspace and emits
    /// [`ModelEvent::FileOpFinished`]. One refused because the collection
    /// changed meanwhile, or refused because a file it would write changed on
    /// disk, triggers a reload. Operations on a collection closed in the
    /// meantime are dropped silently.
    pub fn queue_file_op(&mut self, c: CollectionId, op: FileOp, cx: &mut Context<Self>) {
        self.disk_ops.push_back(DiskOp::File(c, op));
        self.next_disk_op(cx);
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
        self.disk_ops.push_back(DiskOp::Step { c, path, delta });
        self.next_disk_op(cx);
    }

    /// Queue saving the tab's draft to its file. The write runs off the UI
    /// thread, in turn with file operations; then [`ModelEvent::SaveFinished`]
    /// reports it. A save refused because the collection changed meanwhile
    /// triggers a reload. A tab closed before its save starts is skipped.
    pub fn queue_save(&mut self, tab: TabId, cx: &mut Context<Self>) {
        self.disk_ops.push_back(DiskOp::Save(tab));
        self.next_disk_op(cx);
    }

    /// Queue saving the tab's draft to a new file at `path` (never over an
    /// existing one), like [`WorkspaceModel::queue_save`]; on success the tab
    /// lives at `path`.
    pub fn queue_save_as(&mut self, tab: TabId, path: RelPath, cx: &mut Context<Self>) {
        self.disk_ops.push_back(DiskOp::SaveAs(tab, path));
        self.next_disk_op(cx);
    }

    /// An Environments dialog for collection `c` opened, showing `view`.
    pub fn env_dialog_opened(&mut self, c: CollectionId, view: AnyWeakEntity) {
        self.env_dialogs.retain(|(_, v)| v.upgrade().is_some());
        self.env_dialogs.push((c, view));
    }

    /// An Environments dialog for collection `c` is open, to report its
    /// operations' failures itself.
    pub fn env_dialog_open(&self, c: CollectionId) -> bool {
        self.env_dialogs
            .iter()
            .any(|(id, v)| *id == c && v.upgrade().is_some())
    }

    /// Queue an edit of collection `c`'s variables. Its files are written off
    /// the UI thread, in turn with the other disk operations; runtime values
    /// it drops are then saved in order with every other runtime save.
    /// [`ModelEvent::EnvEditFinished`] reports it. An edit refused because
    /// the collection changed meanwhile, or because a file it would write
    /// changed on disk, triggers a reload. Edits of a
    /// collection closed in the meantime are dropped silently.
    pub fn queue_env_edit(&mut self, c: CollectionId, edit: EnvEdit, cx: &mut Context<Self>) {
        self.disk_ops.push_back(DiskOp::Env(c, edit));
        self.next_disk_op(cx);
    }

    /// Make `env` the active environment of collection `c` (`None`: no
    /// environment), and remember the choice in `.local/state.toml` for
    /// the next open.
    pub fn set_active_env(&mut self, c: CollectionId, env: Option<String>, cx: &mut Context<Self>) {
        if let Some(save) = self.ws.set_active_env(c, env) {
            self.save_runtime(c, save, cx);
        }
        cx.notify();
    }

    /// Queue applying an OpenAPI sync `plan` to collection `c` with the
    /// user's `choices`. Its files are written off the UI thread, in turn
    /// with the other disk operations, after checking every target against
    /// the preview (D1); [`ModelEvent::OpenApiApplied`] reports it. Any
    /// result but success reloads the collection (T15a). An Apply on a
    /// collection closed in the meantime is dropped silently.
    pub fn queue_openapi_apply(
        &mut self,
        c: CollectionId,
        plan: Arc<SyncPlan>,
        choices: Choices,
        cx: &mut Context<Self>,
    ) {
        self.disk_ops
            .push_back(DiskOp::OpenApiApply(c, plan, choices));
        self.next_disk_op(cx);
    }

    /// Queue importing Postman environments and globals (`plan`) into
    /// collection `c`. Names are resolved and the files written off the UI
    /// thread, in turn with the other disk operations (R21);
    /// [`ModelEvent::PostmanEnvImported`] reports it. Any result but success
    /// reloads the collection. An import into a collection closed in the
    /// meantime is dropped silently.
    pub fn queue_postman_env_import(
        &mut self,
        c: CollectionId,
        plan: Arc<EnvImport>,
        cx: &mut Context<Self>,
    ) {
        self.disk_ops.push_back(DiskOp::PostmanEnvImport(c, plan));
        self.next_disk_op(cx);
    }

    fn next_disk_op(&mut self, cx: &mut Context<Self>) {
        if self.disk_op_running {
            return;
        }
        match self.disk_ops.pop_front() {
            None => self.exit_if_idle(cx),
            Some(DiskOp::File(c, op)) => self.start_file_op(c, Some(op), cx),
            Some(DiskOp::Step { c, path, delta }) => {
                let op = step_op(&self.ws, c, &path, delta);
                self.start_file_op(c, op, cx)
            }
            Some(DiskOp::Save(tab)) => {
                let job = self.ws.begin_save(tab);
                self.start_save(tab, job, cx)
            }
            Some(DiskOp::SaveAs(tab, path)) => {
                let job = self.ws.begin_save_as(tab, path);
                self.start_save(tab, job, cx)
            }
            Some(DiskOp::Env(c, edit)) => self.start_env_edit(c, edit, cx),
            Some(DiskOp::OpenApiApply(c, plan, choices)) => {
                self.start_openapi_apply(c, plan, choices, cx)
            }
            Some(DiskOp::PostmanEnvImport(c, plan)) => self.start_postman_env_import(c, plan, cx),
            Some(DiskOp::Reload { c, open, retries }) => self.start_reload(c, open, retries, cx),
        }
    }

    fn start_save(
        &mut self,
        tab: TabId,
        job: Result<SaveJob, WorkspaceError>,
        cx: &mut Context<Self>,
    ) {
        let job = match job {
            Ok(job) => job,
            Err(e) => {
                if self.ws.tab(tab).is_some() {
                    cx.emit(ModelEvent::SaveFinished {
                        tab,
                        result: Err(e),
                    });
                }
                return self.next_disk_op(cx);
            }
        };
        self.disk_op_running = true;
        let run = cx.background_spawn(async move { job.run() });
        cx.spawn(async move |this, cx| {
            let done = run.await;
            this.update(cx, |m, cx| {
                m.disk_op_running = false;
                let c = done.collection_id();
                if m.ws.collection(c).is_some() {
                    let result = m.ws.finish_save(done);
                    if matches!(result, Err(WorkspaceError::StaleSave)) {
                        m.reload_next(c, Vec::new());
                    }
                    cx.emit(ModelEvent::SaveFinished { tab, result });
                    m.history_changed(cx);
                    cx.notify();
                }
                m.next_disk_op(cx);
            })
            .ok();
        })
        .detach();
    }

    fn start_env_edit(&mut self, c: CollectionId, edit: EnvEdit, cx: &mut Context<Self>) {
        let job = match self.ws.begin_env_edit(c, edit.clone()) {
            Ok(job) => job,
            Err(e) => {
                if self.ws.collection(c).is_some() {
                    cx.emit(ModelEvent::EnvEditFinished {
                        collection: c,
                        edit,
                        result: Err(e),
                    });
                }
                return self.next_disk_op(cx);
            }
        };
        self.disk_op_running = true;
        let run = cx.background_spawn(async move { job.run() });
        cx.spawn(async move |this, cx| {
            let done = run.await;
            this.update(cx, |m, cx| {
                m.disk_op_running = false;
                if m.ws.collection(c).is_some() {
                    let (result, save) = m.ws.finish_env_edit(done);
                    if needs_reload(&result) {
                        m.reload_next(c, Vec::new());
                    }
                    if let Some(save) = save {
                        m.save_runtime(c, save, cx);
                    }
                    cx.emit(ModelEvent::EnvEditFinished {
                        collection: c,
                        edit,
                        result,
                    });
                    cx.notify();
                }
                m.next_disk_op(cx);
            })
            .ok();
        })
        .detach();
    }

    fn start_openapi_apply(
        &mut self,
        c: CollectionId,
        plan: Arc<SyncPlan>,
        choices: Choices,
        cx: &mut Context<Self>,
    ) {
        // Fails only when the collection was closed: nothing to report.
        let Ok(job) = self.ws.begin_openapi_apply(c, plan, choices) else {
            return self.next_disk_op(cx);
        };
        self.disk_op_running = true;
        let run = cx.background_spawn(async move { job.run() });
        cx.spawn(async move |this, cx| {
            let done = run.await;
            this.update(cx, |m, cx| {
                m.disk_op_running = false;
                if m.ws.collection(c).is_some() {
                    let result = m.ws.finish_openapi_apply(done);
                    // Nothing installed, a stale install skipped, or a
                    // partial write: the disk is the truth (T15a).
                    if result.is_err() {
                        m.reload_next(c, Vec::new());
                    }
                    cx.emit(ModelEvent::OpenApiApplied {
                        collection: c,
                        result,
                    });
                    cx.notify();
                }
                m.next_disk_op(cx);
            })
            .ok();
        })
        .detach();
    }

    fn start_postman_env_import(
        &mut self,
        c: CollectionId,
        plan: Arc<EnvImport>,
        cx: &mut Context<Self>,
    ) {
        // Fails only when the collection was closed: nothing to report.
        let Ok(job) = self.ws.begin_postman_env_import(c, plan) else {
            return self.next_disk_op(cx);
        };
        self.disk_op_running = true;
        let run = cx.background_spawn(async move { job.run() });
        cx.spawn(async move |this, cx| {
            let done = run.await;
            this.update(cx, |m, cx| {
                m.disk_op_running = false;
                if m.ws.collection(c).is_some() {
                    let result = m.ws.finish_postman_env_import(done);
                    // A refused pre-check, a partial write or a stale
                    // install: the disk is the truth.
                    if result.is_err() {
                        m.reload_next(c, Vec::new());
                    }
                    cx.emit(ModelEvent::PostmanEnvImported {
                        collection: c,
                        result,
                    });
                    cx.notify();
                }
                m.next_disk_op(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Write collection `c`'s runtime values to `.local/state.toml` off the
    /// UI thread. Call it right after taking the snapshot: the gate lets
    /// only the newest snapshot land, whatever order the writes finish in.
    /// A failed write emits [`ModelEvent::RuntimeSaveFailed`].
    fn save_runtime(&mut self, c: CollectionId, save: RuntimeSave, cx: &mut Context<Self>) {
        let order = Arc::clone(&self.runtime_saves);
        let generation = order.begin(&save.root);
        self.runtime_saves_running += 1;
        cx.spawn(async move |this, cx| {
            let written = cx
                .background_spawn(async move {
                    let root = save.root.clone();
                    order.write_if_latest(&root, generation, || save.run())
                })
                .await;
            this.update(cx, |m, cx| {
                m.runtime_saves_running -= 1;
                if let Err(e) = written {
                    cx.emit(ModelEvent::RuntimeSaveFailed {
                        collection: c,
                        error: e.to_string(),
                    });
                }
                m.exit_if_idle(cx);
            })
            .ok();
        })
        .detach();
    }

    fn start_file_op(&mut self, c: CollectionId, op: Option<FileOp>, cx: &mut Context<Self>) {
        // Fails only when the collection was closed: nothing to report.
        let Some(job) = op.and_then(|op| self.ws.begin_file_op(c, op).ok()) else {
            return self.next_disk_op(cx);
        };
        self.disk_op_running = true;
        let run = cx.background_spawn(async move { job.run() });
        cx.spawn(async move |this, cx| {
            let done = run.await;
            this.update(cx, |m, cx| {
                m.disk_op_running = false;
                if m.ws.collection(c).is_some() {
                    let opens = done.opens().cloned().into_iter().collect();
                    let result = m.ws.finish_file_op(done);
                    if needs_reload(&result) {
                        m.reload_next(c, opens);
                    }
                    cx.emit(ModelEvent::FileOpFinished {
                        collection: c,
                        result,
                    });
                    m.history_changed(cx);
                    cx.notify();
                }
                m.next_disk_op(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Queue loading collection `c` again off the UI thread and applying it,
    /// then opening the requests in `then_open` that it has. It runs in turn
    /// with file operations and saves, and is tried again when a write raced
    /// it anyway. A failure emits [`ModelEvent::ReloadFailed`]; a collection
    /// closed meanwhile is skipped.
    pub fn queue_reload(
        &mut self,
        c: CollectionId,
        then_open: Vec<RelPath>,
        cx: &mut Context<Self>,
    ) {
        self.disk_ops.push_back(DiskOp::Reload {
            c,
            open: then_open,
            retries: RELOAD_RETRIES,
        });
        self.next_disk_op(cx);
    }

    /// Put a reload at the front of the queue, to run right after the
    /// current operation (one that finished stale).
    fn reload_next(&mut self, c: CollectionId, open: Vec<RelPath>) {
        self.disk_ops.push_front(DiskOp::Reload {
            c,
            open,
            retries: RELOAD_RETRIES,
        });
    }

    fn start_reload(
        &mut self,
        c: CollectionId,
        open: Vec<RelPath>,
        retries: u32,
        cx: &mut Context<Self>,
    ) {
        let Some(collection) = self.ws.collection(c) else {
            return self.next_disk_op(cx);
        };
        let root = collection.collection.root.clone();
        let generation = self.ws.write_generation(c);
        self.disk_op_running = true;
        // Scanned first: a change made while loading shows up in the next poll.
        let load = cx.background_spawn(async move {
            let snapshot = DiskSnapshot::scan(&root);
            (snapshot, Collection::load(&root))
        });
        cx.spawn(async move |this, cx| {
            let loaded = load.await;
            this.update(cx, |m, cx| {
                m.disk_op_running = false;
                m.apply_reload(c, loaded, generation, open, retries, cx);
                m.next_disk_op(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Apply a reload that scanned the disk as `snapshot` before loading.
    /// The watcher takes the snapshot as its baseline once the load is
    /// applied. A failed load keeps the old baseline, so the watcher tries
    /// again at its next poll; the same failure is reported once.
    fn apply_reload(
        &mut self,
        c: CollectionId,
        (snapshot, loaded): (DiskSnapshot, Result<Collection, LoadError>),
        generation: u64,
        open: Vec<RelPath>,
        retries: u32,
        cx: &mut Context<Self>,
    ) {
        let fresh = match loaded {
            Ok(fresh) => fresh,
            Err(e) => {
                self.reloaded(c, None);
                let message = e.to_string();
                let repeated = self.reload_failures.get(&c) == Some(&message);
                if self.ws.collection(c).is_some() && !repeated {
                    self.reload_failures.insert(c, message);
                    cx.emit(ModelEvent::ReloadFailed {
                        collection: c,
                        error: e.into(),
                    });
                }
                return;
            }
        };
        match self.ws.apply_reload_if_current(c, fresh, generation) {
            Ok(true) => {
                self.reloaded(c, Some(snapshot));
                self.reload_failures.remove(&c);
                for path in &open {
                    if self
                        .ws
                        .collection(c)
                        .is_some_and(|o| o.collection.request(path).is_some())
                    {
                        self.ws.open_request(c, path);
                    }
                }
                cx.notify();
            }
            // A write on the UI thread raced the load: load again next.
            Ok(false) if retries > 0 => self.disk_ops.push_front(DiskOp::Reload {
                c,
                open,
                retries: retries - 1,
            }),
            Ok(false) => {
                // The watcher tries again at its next poll.
                self.reloaded(c, None);
                cx.emit(ModelEvent::ReloadFailed {
                    collection: c,
                    error: io::Error::other("the collection kept changing while it was reloaded")
                        .into(),
                })
            }
            // The collection was closed meanwhile.
            Err(_) => {}
        }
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
        let generation = saves.begin(&path);
        cx.background_spawn(async move {
            saves.write_if_latest(&path, generation, || settings.save(&path))
        })
    }

    /// [`WorkspaceModel::save_settings`], emitting
    /// [`ModelEvent::SettingsSaveFailed`] when it fails.
    fn save_settings_reporting(&self, cx: &mut Context<Self>) {
        let save = self.save_settings(cx);
        cx.spawn(async move |this, cx| {
            if let Err(e) = save.await {
                this.update(cx, |_, cx| {
                    cx.emit(ModelEvent::SettingsSaveFailed {
                        error: e.to_string(),
                    })
                })
                .ok();
            }
        })
        .detach();
    }

    /// Close the tab's WebSocket or event stream.
    pub fn disconnect(&mut self, tab: TabId, cx: &mut Context<Self>) {
        self.ws.ws_disconnect(tab);
        cx.notify();
    }

    /// Tell the server of the tab's gRPC call that there are no more messages.
    pub fn finish_messages(&mut self, tab: TabId, cx: &mut Context<Self>) {
        self.ws.ws_finish(tab);
        cx.notify();
    }

    /// Empty the tab's message log.
    pub fn clear_messages(&mut self, tab: TabId, cx: &mut Context<Self>) {
        self.ws.ws_clear_log(tab);
        cx.notify();
    }

    /// Send the selected message over the tab's WebSocket. One that can't be
    /// sent emits [`ModelEvent::MessageNotSent`].
    pub fn send_message(&mut self, tab: TabId, cx: &mut Context<Self>) {
        if let Err(e) = self.ws.ws_send(tab) {
            cx.emit(ModelEvent::MessageNotSent {
                tab,
                message: e.to_string(),
            });
        }
        cx.notify();
    }

    /// Bring what arrives over the WebSocket the tab just opened, if it did,
    /// into its log, until the connection ends or is let go.
    fn pump_socket(&mut self, tab: TabId, cx: &mut Context<Self>) {
        let Some((conn, events)) = self.ws.ws_take_events(tab) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            pump(&this, cx, events, |m, e| m.ws.ws_event(tab, conn, e)).await;
        })
        .detach();
    }

    /// Send the tab's draft on the [`RunnerGlobal`] runtime; with an open
    /// WebSocket, its selected message instead. An open subscription or event
    /// stream starts over. The result lands in the tab on the UI thread; captured values are then written to
    /// `.local/state.toml` off it. A missing runtime or a run whose task dies
    /// emits [`ModelEvent::RunFailed`], a failed write
    /// [`ModelEvent::RuntimeSaveFailed`], and the first failed history write
    /// of the session [`ModelEvent::HistorySaveFailed`].
    pub fn send(&mut self, tab: TabId, cx: &mut Context<Self>) {
        if self.ws.tab(tab).is_some_and(|t| t.ws.takes_messages()) {
            return self.send_message(tab, cx);
        }
        let Some(rt) = cx.try_global::<RunnerGlobal>().map(|r| r.0.handle()) else {
            cx.emit(ModelEvent::RunFailed {
                tab,
                message: "the HTTP runtime is not running".to_string(),
            });
            return;
        };
        let Some(RunTicket {
            tab,
            run_id,
            env_at_send,
            key,
            join,
        }) = self.ws.start_run(tab, &rt)
        else {
            return;
        };
        let stream = self.ws.stream_take_events(tab);
        cx.notify();
        cx.spawn(async move |this, cx| {
            if let Some((run, events)) = stream {
                pump(&this, cx, events, |m, e| m.ws.stream_event(tab, run, e)).await;
            }
            let joined = join.await;
            this.update(cx, |m, cx| {
                cx.notify();
                // Only a send that reached the network queued an insert.
                let mut queued = false;
                match joined {
                    Ok(finished) => {
                        queued = finished.result.sent.is_some();
                        // Applied even when the tab is gone: the send
                        // still belongs to its request's session list.
                        let c = m.ws.tab(tab).map(|t| t.collection);
                        let (_, save) =
                            m.ws.apply_run_result(tab, run_id, env_at_send, key, finished);
                        if let (Some(save), Some(c)) = (save, c) {
                            m.save_runtime(c, save, cx);
                        }
                        m.pump_socket(tab, cx);
                    }
                    Err(e) => {
                        if m.ws.abandon_run(tab, run_id) {
                            cx.emit(ModelEvent::RunFailed {
                                tab,
                                message: e.to_string(),
                            });
                        }
                    }
                }
                if queued && m.ws.history().is_some() {
                    m.wait_for_history(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Focus the runner tab for `folder` of `c`, opening one when needed.
    pub fn open_runner(
        &mut self,
        c: CollectionId,
        folder: RelPath,
        cx: &mut Context<Self>,
    ) -> TabId {
        let tab = self.ws.open_runner(c, folder);
        cx.notify();
        tab
    }

    /// Choose (or with `None` clear) the runner tab's data file. It is read
    /// and parsed now, for the row count, the preview and any error line.
    pub fn set_run_data(&mut self, tab: TabId, path: Option<PathBuf>, cx: &mut Context<Self>) {
        self.ws.set_run_data(tab, path);
        cx.notify();
    }

    /// Run the runner tab's folder on the [`RunnerGlobal`] runtime. Each
    /// step lands in the tab on the UI thread as it arrives; at the end the
    /// kept values are written to `.local/state.toml` off it. A missing
    /// runtime, or a run task that dies without ending, emits
    /// [`ModelEvent::RunnerFailed`] (the latter leaves the tab Done as
    /// Cancelled, saving nothing).
    pub fn run_collection(&mut self, tab: TabId, cx: &mut Context<Self>) {
        let Some(rt) = cx.try_global::<RunnerGlobal>().map(|r| r.0.handle()) else {
            cx.emit(ModelEvent::RunnerFailed {
                tab,
                message: "the HTTP runtime is not running".to_string(),
            });
            return;
        };
        // Read before the start, so nothing can fail once the tab is Running.
        let Some(c) = self.ws.tab(tab).map(|t| t.collection) else {
            return;
        };
        let Some(CollectionRunTicket {
            tab,
            run_id,
            mut events,
            join,
        }) = self.ws.start_collection_run(tab, &rt)
        else {
            // A data file read again at Run may now be unusable: show why.
            cx.notify();
            return;
        };
        cx.notify();
        cx.spawn(async move |this, cx| {
            let mut ended = false;
            while let Some(event) = events.recv().await {
                let last = matches!(event, RunnerEvent::Ended(_));
                let alive = this.update(cx, |m, cx| {
                    match event {
                        RunnerEvent::Step(step) => {
                            m.ws.apply_runner_step(tab, run_id, step);
                            if m.ws.history().is_some() {
                                m.wait_for_history(cx);
                            }
                        }
                        RunnerEvent::Ended(end) => {
                            if let Some(save) = m.ws.finish_collection_run(tab, run_id, end) {
                                m.save_runtime(c, save, cx);
                            }
                        }
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
                if last {
                    ended = true;
                    break;
                }
            }
            let joined = join.await;
            if ended && joined.is_ok() {
                return;
            }
            let message = match joined {
                Err(e) => e.to_string(),
                Ok(()) => "the run stopped without finishing".to_string(),
            };
            this.update(cx, |m, cx| {
                if m.ws.abandon_collection_run(tab, run_id) {
                    cx.notify();
                    cx.emit(ModelEvent::RunnerFailed { tab, message });
                }
            })
            .ok();
        })
        .detach();
    }

    /// Cancel the runner tab's run; it still ends through its `Ended` event.
    pub fn cancel_collection_run(&mut self, tab: TabId, cx: &mut Context<Self>) {
        self.ws.cancel_collection_run(tab);
        cx.notify();
    }

    /// Note that a send queued a history insert, and start the waiter if it
    /// isn't running: it flushes the worker off the UI thread, reports the
    /// first write failure (once per session) and tells the panels, then
    /// goes again while more inserts were queued meanwhile. One waiter
    /// serves every send in flight.
    fn wait_for_history(&mut self, cx: &mut Context<Self>) {
        self.history_pending = true;
        if self.history_waiting {
            return;
        }
        self.history_waiting = true;
        cx.spawn(async move |this, cx| {
            loop {
                let next = this.update(cx, |m, _| {
                    let history = m.ws.history().filter(|_| m.history_pending).cloned();
                    m.history_pending = false;
                    m.history_waiting = history.is_some();
                    history
                });
                let Ok(Some(history)) = next else {
                    break;
                };
                // Every insert queued before this flush has landed when it answers.
                let applied = history.flush();
                cx.background_spawn(async move {
                    let _ = applied.recv();
                })
                .await;
                if let Some(error) = history.take_error() {
                    this.update(cx, |_, cx| cx.emit(ModelEvent::HistorySaveFailed { error }))
                        .ok();
                }
                this.update(cx, |_, cx| cx.emit(ModelEvent::HistoryChanged))
                    .ok();
            }
        })
        .detach();
    }

    /// Tell panels showing the saved history that it changed (when there is
    /// one).
    pub(crate) fn history_changed(&self, cx: &mut Context<Self>) {
        if self.ws.history().is_some() {
            cx.emit(ModelEvent::HistoryChanged);
        }
    }

    /// Forget all history: every session list now, the saved file on its
    /// worker. A failure to clear the file is reported as a
    /// [`ModelEvent::HistoryNote`]; the file is cleared or recreated even when
    /// it could not be read.
    pub fn clear_all_history(&mut self, cx: &mut Context<Self>) {
        let rx = self.ws.clear_all_history();
        cx.notify();
        let Some(rx) = rx else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let done = cx.background_spawn(async move { rx.recv() }).await;
            this.update(cx, |_, cx| {
                match done {
                    Ok(Err(e)) => cx.emit(ModelEvent::HistoryNote {
                        message: format!("Couldn't clear history: {e}"),
                        error: true,
                    }),
                    Err(_) => cx.emit(ModelEvent::HistoryNote {
                        message: "Couldn't clear history: the history worker stopped.".to_string(),
                        error: true,
                    }),
                    Ok(Ok(())) => {}
                }
                cx.emit(ModelEvent::HistoryChanged);
            })
            .ok();
        })
        .detach();
    }

    /// Forget every saved send of the request at `root` / `owner`, and its
    /// session list when the collection is open.
    pub fn clear_history_of(&mut self, root: PathBuf, owner: Owner, cx: &mut Context<Self>) {
        match self.ws.collection_at(&root) {
            Some(collection) => self
                .ws
                .clear_request_history(&HistoryKey { collection, owner }),
            None => {
                if let Some(h) = self.ws.history() {
                    h.clear_owner(root, owner);
                }
            }
        }
        cx.notify();
        self.history_changed(cx);
    }

    /// Open saved send `id` in a read-only tab. It is read on the history
    /// worker (the UI thread never touches the file). With no collection
    /// open, the send's own collection is opened first; a send of a
    /// collection that is not open lands in the first open one. A send
    /// that is already open just becomes active.
    pub fn open_history_entry(&mut self, id: i64, cx: &mut Context<Self>) {
        if let Some(tab) = self.ws.history_tab(id) {
            self.ws.activate_tab(tab);
            cx.notify();
            return;
        }
        let Some(history) = self.ws.history().cloned() else {
            return;
        };
        let rx = history.load(id);
        cx.spawn(async move |this, cx| {
            let loaded = cx.background_spawn(async move { rx.recv() }).await;
            let send = match loaded {
                Ok(Ok(Some(send))) => Arc::new(send),
                Ok(Ok(None)) => {
                    return note(&this, "That send is no longer in history.", cx);
                }
                Ok(Err(e)) => return note(&this, format!("Couldn't read history: {e}"), cx),
                Err(_) => {
                    return note(
                        &this,
                        "Couldn't read history: the history worker stopped.",
                        cx,
                    );
                }
            };
            let root = send.meta.collection_root.clone();
            let none_open = this
                .update(cx, |m, _| m.ws.collections().is_empty())
                .unwrap_or(false);
            let opened = if none_open {
                match open_root(&this, &root, cx).await {
                    Some(c) => Some(c),
                    None => return,
                }
            } else {
                None
            };
            let unreadable = zinne_core::format::parse_request(&send.written).is_err();
            let shown = this
                .update(cx, |m, cx| {
                    let c = opened.or_else(|| m.ws.collection_at(&root));
                    let tab = m.ws.open_history_entry(c, id, send);
                    cx.notify();
                    tab.is_some()
                })
                .unwrap_or(true);
            if !shown {
                note(&this, "No collection is open to show this send in.", cx);
            } else if unreadable {
                note(
                    &this,
                    "The saved request could not be read; showing the request as sent.",
                    cx,
                );
            }
        })
        .detach();
    }

    /// Turn the history tab `entry` into an unsaved draft in its original
    /// collection (opened first, off the UI thread, when it is closed). A
    /// draft whose folder is gone sits at the collection root, and says so.
    pub fn open_as_draft(&mut self, entry: TabId, cx: &mut Context<Self>) {
        let Some(root) = self
            .ws
            .tab(entry)
            .and_then(|t| t.history_entry.as_ref())
            .map(|(_, s)| s.meta.collection_root.clone())
        else {
            return;
        };
        if self.ws.collection_at(&root).is_some() {
            return self.finish_open_as_draft(entry, cx);
        }
        cx.spawn(async move |this, cx| {
            if open_root(&this, &root, cx).await.is_some() {
                this.update(cx, |m, cx| m.finish_open_as_draft(entry, cx))
                    .ok();
            }
        })
        .detach();
    }

    fn finish_open_as_draft(&mut self, entry: TabId, cx: &mut Context<Self>) {
        match self.ws.open_as_draft(entry) {
            Ok((_, DraftFolder::Root)) => cx.emit(ModelEvent::HistoryNote {
                message: "The original folder is gone; the draft uses the collection root."
                    .to_string(),
                error: false,
            }),
            Ok(_) => {}
            Err(e) => cx.emit(ModelEvent::HistoryNote {
                message: format!("Couldn't open as a draft: {e}"),
                error: true,
            }),
        }
        cx.notify();
    }

    /// Load the collection at `root` off the UI thread, then open it, watch
    /// it for changes on disk and save the settings with it first in the
    /// recent list (a failed save emits [`ModelEvent::SettingsSaveFailed`]).
    /// Resolves to `None` when `root` is no longer a directory, and fails for
    /// a directory without `collection.toml`.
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
            if !root.join("collection.toml").is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "Not a collection (no collection.toml)",
                )
                .into());
            }
            // Scanned first: the watcher's baseline, so a change made while
            // loading, or before the first poll, is reloaded.
            let snapshot = DiskSnapshot::scan(&root);
            LoadedCollection::load(&root, http).map(|loaded| Some((snapshot, loaded)))
        });
        cx.spawn(async move |this, cx| {
            let Some((snapshot, loaded)) = load.await? else {
                return Ok(None);
            };
            let id = this
                .update(cx, |m, cx| {
                    let (id, save) = m.ws.open_loaded(loaded);
                    if let Some(save) = save {
                        m.save_runtime(id, save, cx);
                    }
                    m.watch_loaded(id, snapshot, cx);
                    m.save_settings_reporting(cx);
                    cx.notify();
                    id
                })
                .map_err(|e| io::Error::other(e.to_string()))?;
            Ok(Some(id))
        })
    }
}

/// Whether a finished file operation, variable edit, OpenAPI Apply or Postman
/// environment import leaves the collection behind the disk: it was raced by
/// another write, or refused because a file it would write changed on disk.
/// (An Apply or an environment import reloads after any failure, these
/// included.)
fn needs_reload<T>(result: &Result<T, WorkspaceError>) -> bool {
    matches!(
        result,
        Err(WorkspaceError::StaleFileOp
            | WorkspaceError::StaleEnvEdit
            | WorkspaceError::ChangedOnDisk(_)
            | WorkspaceError::ApplyConflict(_)
            | WorkspaceError::ApplyUnreadable(_)
            | WorkspaceError::StaleApply(_)
            | WorkspaceError::StaleEnvImport(_))
    )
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

fn note(this: &WeakEntity<WorkspaceModel>, message: impl Into<String>, cx: &mut AsyncApp) {
    let message = message.into();
    this.update(cx, |_, cx| {
        cx.emit(ModelEvent::HistoryNote {
            message,
            error: true,
        })
    })
    .ok();
}

/// Open the collection at `root` in the background. `false` when it could
/// not be opened; the reason is then reported as a note.
async fn open_root(
    this: &WeakEntity<WorkspaceModel>,
    root: &Path,
    cx: &mut AsyncApp,
) -> Option<CollectionId> {
    let Ok(task) = this.update(cx, |m, cx| m.open_in_background(root.to_path_buf(), cx)) else {
        return None;
    };
    match task.await {
        Ok(Some(c)) => Some(c),
        Ok(None) => {
            note(
                this,
                format!("The collection folder {} no longer exists.", root.display()),
                cx,
            );
            None
        }
        Err(e) => {
            note(this, format!("Couldn't open the collection: {e}"), cx);
            None
        }
    }
}
