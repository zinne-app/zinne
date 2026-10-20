//! Running a tab's request on a tokio runtime. `start_run` snapshots what the
//! run needs and spawns it; the caller awaits the ticket and hands the result
//! back through `finish_run`, which drops results that are no longer current.

use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;
use tokio::runtime::{Handle, Runtime};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use zinne_core::runtime::RuntimeVars;
use zinne_core::vars::VarContext;
use zinne_runner::{RunInput, RunResult, TestOutcome, apply_captures, run};

use crate::sent_mask::SentMask;
use crate::workspace::{RunState, TabId, Workspace};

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
    pub join: JoinHandle<FinishedRun>,
}

/// A run's result, already masked, with the mask the tab keeps for it.
pub struct FinishedRun {
    pub result: RunResult,
    /// What to mask in the request as sent: the draft's secrets under the
    /// runtime values at send time, plus every secret value the run's
    /// scripts saw (R7).
    pub mask: Arc<SentMask>,
}

/// Mask in place everything a script or assert reports: console texts,
/// test names and failure messages, script failure messages, and assert
/// messages and their expected and actual values.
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
        let request = t.draft.clone();
        let location = t.effective_location();
        let open = self.collection(t.collection)?;
        let collection = Arc::clone(&open.collection);
        let runtime = open.runtime.clone();
        let engine = Arc::clone(&open.engine);
        let env_at_send = open.active_env.clone();
        let defaults = self.settings().http_settings();
        let limits = self.settings().script_limits();

        self.cancel_run(tab);
        let run_id = self.next_run_id();
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let env = env_at_send.clone();
        let join = rt.spawn(async move {
            let input = RunInput {
                collection: &collection,
                location: &location,
                request: &request,
                env: env.as_deref(),
                limits,
            };
            let mut result = run(input, &runtime, &engine, &defaults, token).await;
            // Masking runs here, off the UI thread, from the same snapshot
            // the run used, so later edits don't change it (R7).
            let ctx = VarContext::new(&collection, env.as_deref(), &runtime);
            let captured = result.captures.iter().map(|c| c.var.as_str());
            let mask =
                SentMask::compute(&collection, &location, &request, env.as_deref(), &runtime)
                    .with_values(&result.secret_values)
                    .with_secret_captures(&ctx, captured);
            mask_result(&mut result, &mask);
            FinishedRun {
                result,
                mask: Arc::new(mask),
            }
        });
        self.tab_mut(tab).expect("checked above").run = RunState::Running { run_id, cancel };
        Some(RunTicket {
            tab,
            run_id,
            env_at_send,
            join,
        })
    }

    /// Land a run's result and mask in its tab, apply its scripts' runtime
    /// writes, then write its captures to the runtime values of
    /// `env_at_send`, saving them to disk. A result for a closed tab
    /// or a superseded run is `Stale` and ignored. This writes to disk on the
    /// calling thread; UI callers use [`Workspace::apply_run_result`] and run
    /// the returned save off-thread.
    pub fn finish_run(
        &mut self,
        tab: TabId,
        run_id: u64,
        env_at_send: Option<String>,
        finished: FinishedRun,
    ) -> FinishEffect {
        match self.apply_run_result(tab, run_id, env_at_send, finished) {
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
        finished: FinishedRun,
    ) -> (FinishEffect, Option<RuntimeSave>) {
        let FinishedRun { result, mask } = finished;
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
        t.run = RunState::Done(Arc::new(result));
        t.sent_mask = mask;
        (FinishEffect::Applied, save)
    }

    /// Give up on run `run_id` of the tab without a result (its task died),
    /// so the tab goes back to idle. `false` when that run is not the tab's
    /// current one.
    pub fn abandon_run(&mut self, tab: TabId, run_id: u64) -> bool {
        match self.tab_mut(tab) {
            Some(t) if matches!(t.run, RunState::Running { run_id: current, .. } if current == run_id) =>
            {
                t.run = RunState::Idle;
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
