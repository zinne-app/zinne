//! Running a tab's request on a tokio runtime. `start_run` snapshots what the
//! run needs and spawns it; the caller awaits the ticket and hands the result
//! back through `finish_run`, which drops results that are no longer current.

use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use indexmap::IndexMap;
use serde_json::Value;
use tokio::runtime::{Handle, Runtime};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use zinne_core::collection::{Collection, RelPath};
use zinne_core::model::{Method, Request};
use zinne_core::runtime::RuntimeVars;
use zinne_core::vars::VarContext;
use zinne_runner::{
    Interactive, Iteration, REDACTED, RunInput, RunResult, TestOutcome, apply_captures,
    run_interactive,
};

use zinne_history::{Owner, SendMeta};

use crate::history::{HistoryKey, SessionSend, collection_secrets, stored_send};
use crate::sent_mask::SentMask;
use crate::websocket::{WsLink, link, stays_open};
use crate::workspace::{OwnerCell, RunOwner, RunState, TabId, Workspace};

/// Owns the multi-thread tokio runtime that HTTP runs on.
pub struct Runner {
    runtime: Runtime,
}

impl Runner {
    pub fn new() -> io::Result<Runner> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("zinne-runner")
            .build()?;
        Ok(Runner { runtime })
    }

    pub fn handle(&self) -> Handle {
        self.runtime.handle().clone()
    }
}

/// A run in flight; pass its fields and the joined result to `finish_run`.
pub struct RunTicket {
    pub tab: TabId,
    pub run_id: u64,
    /// The environment active when the request was sent; captures go there.
    pub env_at_send: Option<String>,
    /// Whose history the run belongs to, fixed when it started; `None` for a
    /// tab with no history identity.
    pub key: Option<HistoryKey>,
    pub join: JoinHandle<FinishedRun>,
}

/// A run's result, already masked, with the mask the tab keeps for it.
pub struct FinishedRun {
    /// Shared with the history worker, which builds its row from it.
    pub result: Arc<RunResult>,
    /// What to mask in the request as sent: the draft's secrets under the
    /// runtime values at send time, plus every secret value the run's
    /// scripts saw (R7).
    pub mask: Arc<SentMask>,
    /// When the run finished.
    pub at: SystemTime,
    /// The WebSocket the run opened. Dropping it closes the connection.
    pub socket: Option<WsLink>,
    /// It was to open one.
    pub websocket: bool,
}

/// What a run's task needs to record its send.
pub(crate) struct Recording {
    pub(crate) handle: zinne_history::HistoryHandle,
    pub(crate) root: PathBuf,
    pub(crate) owner: RecordOwner,
    /// The collection's name.
    pub(crate) name: String,
}

/// Whose send a recording is.
pub(crate) enum RecordOwner {
    /// Read when the row is built, from a cell the workspace keeps current
    /// while the run is out (a Send).
    Cell(OwnerCell),
    /// Fixed when the send was made (a runner step).
    Fixed(Owner),
}

/// The snapshot a send ran from, which masking and recording read.
pub(crate) struct SendSnapshot {
    pub(crate) collection: Arc<Collection>,
    pub(crate) location: RelPath,
    pub(crate) request: Request,
    pub(crate) env: Option<String>,
    /// The runtime values the send started from.
    pub(crate) before: RuntimeVars,
    pub(crate) started: Instant,
    /// The iteration's data row as `{{name}}` text; `None` for a Send.
    pub(crate) data: Option<IndexMap<String, String>>,
}

/// Mask a finished send's result and record it to the global History when
/// it reached the network. Runs off the UI thread, from the same snapshot
/// the send used, so later edits don't change it (R7). Shared by Send and
/// the collection runner.
pub(crate) fn finish_send(
    sent: SendSnapshot,
    mut result: RunResult,
    record: Option<Recording>,
    socket: Option<WsLink>,
) -> FinishedRun {
    let SendSnapshot {
        collection,
        location,
        request,
        env,
        before: runtime,
        started,
        data,
    } = sent;
    // Preparing it settles which it is; before that, how it is written.
    let websocket = result.sent.as_ref().map_or_else(
        || stays_open(&request),
        |s| s.method == Method::WebSocket.as_str(),
    );
    let mut ctx = VarContext::new(&collection, env.as_deref(), &runtime);
    if let Some(data) = &data {
        ctx = ctx.with_data(data);
    }
    let captured = result.captures.iter().map(|c| c.var.as_str());
    let mask = SentMask::compute(
        &collection,
        &location,
        &request,
        env.as_deref(),
        &runtime,
        data.as_ref(),
    )
    .with_values(&result.secret_values)
    .with_secret_captures(&ctx, captured);
    mask_result(&mut result, &mask);
    let at = SystemTime::now();
    let result = Arc::new(result);
    let mask = Arc::new(mask);
    // Recorded when the request reached the network, whether or not
    // anything is still waiting for it. The row is built on the
    // history worker, from the shared result, so a large body costs
    // this task nothing and the owner is read when its turn comes.
    if let (Some(rec), Some(_)) = (record, &result.sent) {
        let (result, mask) = (Arc::clone(&result), Arc::clone(&mask));
        let duration_ms = started.elapsed().as_millis() as u64;
        rec.handle.clone().insert_with(move || {
            let owner = match rec.owner {
                RecordOwner::Cell(cell) => cell
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .key
                    .owner
                    .clone(),
                RecordOwner::Fixed(owner) => owner,
            };
            let location = match &owner {
                Owner::Request(p) => p.clone(),
                _ => location.as_str().to_string(),
            };
            let meta = SendMeta {
                at_ms: at
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as i64),
                collection_root: rec.root,
                collection_name: rec.name,
                owner,
                location,
                method: String::new(),
                url: String::new(),
                status: None,
                error: None,
                duration_ms,
                size: 0,
                env,
                truncated: false,
            };
            // Every environment's secrets from the run's snapshot,
            // so one typed literally or reflected is masked too (F1).
            let secrets = collection_secrets(&collection, meta.env.as_deref(), &runtime);
            Some(stored_send(meta, &request, &result, &mask, &secrets))
        });
    }
    FinishedRun {
        result,
        mask,
        at,
        socket,
        websocket,
    }
}

/// Mask in place everything a script or assert reports: console texts,
/// test names and failure messages, script failure messages, script calls
/// (URL, headers, error text, reason), and assert messages and their
/// expected and actual values.
pub fn mask_result(result: &mut RunResult, mask: &SentMask) {
    let masked = |s: &mut String| *s = mask.text(s);
    let scripts = &mut result.scripts;
    for entry in &mut scripts.console {
        masked(&mut entry.text);
    }
    for test in &mut scripts.tests {
        masked(&mut test.name);
        if let TestOutcome::Failed(message) = &mut test.outcome {
            masked(message);
        }
    }
    for failure in &mut scripts.failures {
        masked(&mut failure.message);
    }
    for call in &mut scripts.requests {
        masked(&mut call.url);
        for (name, value) in &mut call.headers {
            masked(name);
            // Already hidden at the source; leave it as the runner wrote it.
            if value != REDACTED {
                masked(value);
            }
        }
        match &mut call.outcome {
            Ok(status) => masked(&mut status.reason),
            Err(error) => masked(error),
        }
    }
    for assert in &mut result.asserts {
        masked(&mut assert.message);
        for value in [&mut assert.expected, &mut assert.actual]
            .into_iter()
            .flatten()
        {
            mask_value(value, mask);
        }
    }
}

/// Every string inside `value` (object keys included) with secrets masked.
fn mask_value(value: &mut Value, mask: &SentMask) {
    match value {
        Value::String(s) => *s = mask.text(s),
        Value::Array(items) => items.iter_mut().for_each(|v| mask_value(v, mask)),
        Value::Object(map) => {
            let entries = std::mem::take(map);
            for (key, mut v) in entries {
                mask_value(&mut v, mask);
                map.insert(mask.text(&key), v);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FinishEffect {
    Applied,
    /// The result and captures are applied in memory, but `.local/state.toml`
    /// could not be written.
    RuntimeSaveFailed(String),
    /// The tab is gone, or a newer run replaced this one; nothing changed.
    Stale,
}

/// A snapshot of a collection's runtime values to write to
/// `.local/state.toml`, so the write can happen off the UI thread.
pub struct RuntimeSave {
    pub root: PathBuf,
    pub runtime: RuntimeVars,
}

impl RuntimeSave {
    pub fn run(self) -> io::Result<()> {
        self.runtime.save(&self.root)
    }
}

impl Workspace {
    /// Send the tab's draft (unsaved edits included) under the active
    /// environment, cancelling any run of the tab still in flight. `None`
    /// when the tab or its collection is missing.
    pub fn start_run(&mut self, tab: TabId, rt: &Handle) -> Option<RunTicket> {
        let t = self.tab(tab)?;
        if t.history_entry.is_some() || t.runner.is_some() {
            return None;
        }
        let t_collection = t.collection;
        let request = t.draft.clone();
        let location = t.effective_location();
        let open = self.collection(t.collection)?;
        let collection = Arc::clone(&open.collection);
        let runtime = open.runtime.clone();
        let engine = Arc::clone(&open.engine);
        let env_at_send = open.active_env.clone();
        let defaults = self.settings().http_settings();
        let limits = self.settings().script_limits();
        let browser = self.browser.clone();

        self.cancel_run(tab);
        self.ws_drop(tab);
        let run_id = self.next_run_id();
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let env = env_at_send.clone();
        let key = self.history_key(tab);
        // The run's owner is a cell the workspace keeps current while the
        // run is out (rename, delete, save); recording reads it late.
        let cell: Option<OwnerCell> = key.clone().map(|key| {
            Arc::new(Mutex::new(RunOwner {
                key,
                deleted: false,
            }))
        });
        let record =
            cell.as_ref()
                .zip(self.history_root(t_collection))
                .map(|(cell, (handle, root))| Recording {
                    handle,
                    root,
                    owner: RecordOwner::Cell(Arc::clone(cell)),
                    name: collection.meta.name.clone(),
                });
        if let Some(cell) = &cell {
            self.register_inflight(run_id, Arc::clone(cell));
        }
        let (live, outbox) = self.tab_mut(tab)?.ws.watch(run_id);
        let join = rt.spawn(async move {
            let started = Instant::now();
            let input = RunInput {
                collection: &collection,
                location: &location,
                request: &request,
                env: env.as_deref(),
                limits,
                data: None,
                iteration: Iteration::default(),
                browser,
            };
            let mut socket = None;
            let to = Interactive {
                socket: &mut socket,
                live: &live,
                outbox: &outbox,
            };
            let result = run_interactive(input, &runtime, &engine, &defaults, token, to).await;
            // Whoever takes the events waits for the last one.
            drop(live);
            let socket = socket.map(link);
            let sent = SendSnapshot {
                collection,
                location,
                request,
                env,
                before: runtime,
                started,
                data: None,
            };
            finish_send(sent, result, record, socket)
        });
        self.tab_mut(tab).expect("checked above").run = RunState::Running { run_id, cancel };
        Some(RunTicket {
            tab,
            run_id,
            env_at_send,
            key,
            join,
        })
    }

    /// Land a run's result and mask in its tab, apply its scripts' runtime
    /// writes, then write its captures to the runtime values of
    /// `env_at_send`, saving them to disk. A result for a closed tab
    /// or a superseded run is `Stale` and ignored. This writes to disk on the
    /// calling thread; UI callers use [`Workspace::apply_run_result`] and run
    /// the returned save off-thread. The session record goes to the run's
    /// in-flight owner as the workspace kept it current (renames, deletes,
    /// draft saves), as in [`Workspace::apply_run_result`]; the tab's key at
    /// finish is only the fallback for a run the workspace doesn't know.
    pub fn finish_run(
        &mut self,
        tab: TabId,
        run_id: u64,
        env_at_send: Option<String>,
        finished: FinishedRun,
    ) -> FinishEffect {
        let key = self.history_key(tab);
        match self.apply_run_result(tab, run_id, env_at_send, key, finished) {
            (effect, None) => effect,
            (effect, Some(save)) => match save.run() {
                Ok(()) => effect,
                Err(e) => FinishEffect::RuntimeSaveFailed(e.to_string()),
            },
        }
    }

    /// Everything `finish_run` does except the disk write: lands the result
    /// and applies its scripts' runtime writes and then its captures (which
    /// win) in memory. Returns `Applied` with the save to run when either
    /// changed a value, `Applied` with `None` when nothing changed, and
    /// `Stale` with `None` for a closed tab or superseded run, which changes
    /// nothing at all.
    pub fn apply_run_result(
        &mut self,
        tab: TabId,
        run_id: u64,
        env_at_send: Option<String>,
        key: Option<HistoryKey>,
        finished: FinishedRun,
    ) -> (FinishEffect, Option<RuntimeSave>) {
        let FinishedRun {
            result,
            mask,
            at,
            socket,
            websocket,
        } = finished;
        // The run's owner as the workspace has kept it up to date while the
        // run was out; `key` is only the fallback for a run it doesn't know.
        let owner = self.take_inflight(run_id);
        if result.sent.is_some() {
            match (owner, key) {
                (Some(o), _) if o.deleted => {}
                (Some(o), _) => {
                    self.record_session(tab, o.key, env_at_send.clone(), at, &result, &mask)
                }
                (None, Some(key)) => {
                    self.record_session(tab, key, env_at_send.clone(), at, &result, &mask)
                }
                (None, None) => {}
            }
        }
        let Some(t) = self.tab(tab) else {
            return (FinishEffect::Stale, None);
        };
        if !matches!(t.run, RunState::Running { run_id: current, .. } if current == run_id) {
            return (FinishEffect::Stale, None);
        }
        let Some(open) = self.collection_mut(t.collection) else {
            return (FinishEffect::Stale, None);
        };
        let scripted = open.runtime.apply(&result.runtime_ops);
        let captured = apply_captures(&mut open.runtime, env_at_send.as_deref(), &result.captures);
        // Only touch the state file when a script or a capture wrote a value.
        let save = (scripted || captured > 0).then(|| RuntimeSave {
            root: open.collection.root.clone(),
            runtime: open.runtime.clone(),
        });
        let t = self.tab_mut(tab).expect("checked above");
        let cancelled = matches!(&t.run, RunState::Running { cancel, .. } if cancel.is_cancelled());
        if websocket {
            let link = socket.filter(|_| !cancelled);
            t.ws.landed(run_id, &result, &mask, link, at);
        }
        t.ws.stream_landed(run_id, &result, &mask, at);
        t.run = RunState::Done(result);
        t.sent_mask = mask;
        (FinishEffect::Applied, save)
    }

    /// Add a send to the session list of `key`, whether or not its tab is
    /// still open or its run is still current. A closed unsaved draft's sends
    /// aren't kept.
    fn record_session(
        &mut self,
        tab: TabId,
        key: HistoryKey,
        env: Option<String>,
        at: SystemTime,
        result: &Arc<RunResult>,
        mask: &Arc<SentMask>,
    ) {
        if self.collection(key.collection).is_none() {
            return;
        }
        if matches!(key.owner, Owner::Draft(_)) && self.tab(tab).is_none() {
            return;
        }
        let session = self.session_mut();
        let id = session.next_id();
        session.push(
            key,
            SessionSend {
                id,
                at,
                env,
                result: Arc::clone(result),
                mask: Arc::clone(mask),
                body_dropped: false,
                body_size: 0,
            },
        );
    }

    /// Give up on run `run_id` of the tab without a result (its task died),
    /// so the tab goes back to idle. `false` when that run is not the tab's
    /// current one.
    pub fn abandon_run(&mut self, tab: TabId, run_id: u64) -> bool {
        self.take_inflight(run_id);
        match self.tab_mut(tab) {
            Some(t) if matches!(t.run, RunState::Running { run_id: current, .. } if current == run_id) =>
            {
                self.ws_drop(tab);
                self.tab_mut(tab).expect("matched above").run = RunState::Idle;
                true
            }
            _ => false,
        }
    }

    /// Cancel the tab's run if one is in flight. Its cancelled result still
    /// arrives through `finish_run`.
    pub fn cancel_run(&mut self, tab: TabId) {
        if let Some(t) = self.tab(tab)
            && let RunState::Running { cancel, .. } = &t.run
        {
            cancel.cancel();
        }
    }
}
