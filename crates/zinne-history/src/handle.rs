use crate::record::{HistoryError, Owner, SendSummary, StoredSend};
use crate::store::HistoryStore;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

/// Produces a row on the worker thread; `None` records nothing.
pub type Builder = Box<dyn FnOnce() -> Option<StoredSend> + Send>;

type Reply<T> = Sender<Result<T, String>>;

enum Cmd {
    Insert(Box<StoredSend>),
    InsertWith(Builder),
    Rekey(PathBuf, Owner, Owner),
    RekeyUnder(PathBuf, String, String),
    DetachUnder(PathBuf, String),
    ClearOwner(PathBuf, Owner),
    ClearAll(Reply<()>),
    List(usize, Reply<Vec<SendSummary>>),
    Load(i64, Reply<Option<StoredSend>>),
    Flush(Sender<()>),
}

#[derive(Default)]
struct ErrorState {
    first: Option<String>,
    reported: bool,
}

struct Inner {
    path: PathBuf,
    tx: Mutex<Option<Sender<Cmd>>>,
    started: AtomicBool,
    errors: Arc<Mutex<ErrorState>>,
}

/// A handle to the history worker thread. The thread and the file start on the first command.
/// Every method returns immediately; writes are applied in submission order.
#[derive(Clone)]
pub struct HistoryHandle {
    inner: Arc<Inner>,
}

impl HistoryHandle {
    pub fn new(path: PathBuf) -> HistoryHandle {
        HistoryHandle {
            inner: Arc::new(Inner {
                path,
                tx: Mutex::new(None),
                started: AtomicBool::new(false),
                errors: Arc::new(Mutex::new(ErrorState::default())),
            }),
        }
    }

    fn send(&self, cmd: Cmd) {
        let mut guard = self.inner.tx.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            let (tx, rx) = mpsc::channel();
            let path = self.inner.path.clone();
            let errors = self.inner.errors.clone();
            let spawned = std::thread::Builder::new()
                .name("zinne-history".into())
                .spawn(move || worker(path, rx, errors));
            match spawned {
                Ok(_) => {
                    *guard = Some(tx);
                    self.inner.started.store(true, Ordering::SeqCst);
                }
                // No worker: this command is dropped (its reply, if any,
                // fails) and the next command tries again.
                Err(e) => record(
                    &self.inner.errors,
                    HistoryError::Io(format!("can't start the history thread: {e}")),
                ),
            }
        }
        if let Some(tx) = guard.as_ref() {
            // A dead worker drops the command, and with it any reply sender.
            let _ = tx.send(cmd);
        }
    }

    pub fn insert(&self, send: StoredSend) {
        self.send(Cmd::Insert(Box::new(send)));
    }

    /// Queue an insert whose row is built on the worker thread, in queue
    /// order, when its turn comes. Lets the caller skip the cost of building
    /// (masking a large body, say) and read state as late as that turn.
    pub fn insert_with(&self, build: impl FnOnce() -> Option<StoredSend> + Send + 'static) {
        self.send(Cmd::InsertWith(Box::new(build)));
    }

    pub fn rekey(&self, root: PathBuf, from: Owner, to: Owner) {
        self.send(Cmd::Rekey(root, from, to));
    }

    pub fn rekey_under(&self, root: PathBuf, old: String, new: String) {
        self.send(Cmd::RekeyUnder(root, old, new));
    }

    pub fn detach_under(&self, root: PathBuf, path: String) {
        self.send(Cmd::DetachUnder(root, path));
    }

    pub fn clear_owner(&self, root: PathBuf, owner: Owner) {
        self.send(Cmd::ClearOwner(root, owner));
    }

    /// On a file that can't be opened or decoded, deletes it (and its `-wal`/`-shm`) and starts fresh.
    pub fn clear_all(&self) -> Receiver<Result<(), String>> {
        let (tx, rx) = mpsc::channel();
        self.send(Cmd::ClearAll(tx));
        rx
    }

    pub fn list(&self, limit: usize) -> Receiver<Result<Vec<SendSummary>, String>> {
        let (tx, rx) = mpsc::channel();
        self.send(Cmd::List(limit, tx));
        rx
    }

    pub fn load(&self, id: i64) -> Receiver<Result<Option<StoredSend>, String>> {
        let (tx, rx) = mpsc::channel();
        self.send(Cmd::Load(id, tx));
        rx
    }

    /// The first write error of the session, once; later errors are not reported.
    pub fn take_error(&self) -> Option<String> {
        let mut e = self.inner.errors.lock().unwrap_or_else(|e| e.into_inner());
        let first = e.first.take();
        if first.is_some() {
            e.reported = true;
        }
        first
    }

    /// Resolves once every earlier command has been applied.
    pub fn flush(&self) -> Receiver<()> {
        let (tx, rx) = mpsc::channel();
        self.send(Cmd::Flush(tx));
        rx
    }

    /// Whether the worker has started.
    pub fn opened(&self) -> bool {
        self.inner.started.load(Ordering::SeqCst)
    }
}

fn record(errors: &Mutex<ErrorState>, e: HistoryError) {
    let mut s = errors.lock().unwrap_or_else(|e| e.into_inner());
    if s.first.is_none() && !s.reported {
        s.first = Some(e.to_string());
    }
}

fn remove_files(path: &Path) {
    let _ = std::fs::remove_file(path);
    for suffix in ["-wal", "-shm"] {
        let mut s = path.as_os_str().to_owned();
        s.push(suffix);
        let _ = std::fs::remove_file(PathBuf::from(s));
    }
}

/// The message of a caught panic.
fn panic_text(p: Box<dyn std::any::Any + Send>) -> HistoryError {
    let msg = p
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| p.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".to_string());
    HistoryError::Io(format!("history worker panicked: {msg}"))
}

fn worker(path: PathBuf, rx: Receiver<Cmd>, errors: Arc<Mutex<ErrorState>>) {
    let mut store = catch_unwind(AssertUnwindSafe(|| HistoryStore::open(&path)))
        .unwrap_or_else(|p| Err(panic_text(p)));
    for cmd in rx {
        // A panic in a builder or in SQLite is recorded as an error and the
        // worker goes on; a reply sender in the command is dropped with it.
        if let Err(p) = catch_unwind(AssertUnwindSafe(|| apply(cmd, &mut store, &path, &errors))) {
            record(&errors, panic_text(p));
        }
    }
}

fn apply(
    cmd: Cmd,
    store: &mut Result<HistoryStore, HistoryError>,
    path: &Path,
    errors: &Mutex<ErrorState>,
) {
    // A write needs a store; a failed open is reported as that write's error.
    macro_rules! write {
        ($f:expr) => {
            match store.as_mut() {
                Ok(s) => {
                    if let Err(e) = $f(s) {
                        record(errors, e);
                    }
                }
                Err(e) => record(errors, e.clone()),
            }
        };
    }
    match cmd {
        Cmd::Insert(send) => write!(|s: &mut HistoryStore| s.insert(&send).map(|_| ())),
        Cmd::InsertWith(build) => {
            if let Some(send) = build() {
                write!(|s: &mut HistoryStore| s.insert(&send).map(|_| ()))
            }
        }
        Cmd::Rekey(r, f, t) => write!(|s: &mut HistoryStore| s.rekey(&r, &f, &t)),
        Cmd::RekeyUnder(r, o, n) => write!(|s: &mut HistoryStore| s.rekey_under(&r, &o, &n)),
        Cmd::DetachUnder(r, p) => write!(|s: &mut HistoryStore| s.detach_under(&r, &p)),
        Cmd::ClearOwner(r, o) => write!(|s: &mut HistoryStore| s.clear_owner(&r, &o)),
        Cmd::ClearAll(reply) => {
            let cleared = match store.as_mut() {
                Ok(s) => s.clear_all(),
                Err(e) => Err(e.clone()),
            };
            let done = if cleared.is_ok() {
                Ok(())
            } else {
                // Unreadable or failing file: drop the connection, delete the files, start fresh.
                *store = Err(HistoryError::Io("reopening".into()));
                remove_files(path);
                *store = HistoryStore::open(path);
                store.as_ref().map(|_| ()).map_err(|e| e.clone())
            };
            let _ = reply.send(done.map_err(|e| e.to_string()));
        }
        Cmd::List(limit, reply) => {
            let r = match &*store {
                Ok(s) => s.list(limit).map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            };
            let _ = reply.send(r);
        }
        Cmd::Load(id, reply) => {
            let r = match &*store {
                Ok(s) => s.load(id).map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            };
            let _ = reply.send(r);
        }
        Cmd::Flush(reply) => {
            let _ = reply.send(());
        }
    }
}
