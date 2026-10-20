//! Running a tab's request on a tokio runtime. `start_run` snapshots what the
//! run needs and spawns it; the caller awaits the ticket and hands the result
//! back through `finish_run`, which drops results that are no longer current.

use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use rc_core::runtime::RuntimeVars;
use rc_runner::{RunInput, RunResult, apply_captures, run};
use tokio::runtime::{Handle, Runtime};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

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
            .thread_name("rc-runner")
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
    /// What to mask in the request as sent; also kept on the tab.
    pub mask: Arc<SentMask>,
    pub join: JoinHandle<RunResult>,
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
        // From the same snapshot the run uses, so later edits don't change it.
        let mask = Arc::new(SentMask::compute(
            &collection,
            &location,
            &request,
            env_at_send.as_deref(),
            &runtime,
        ));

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
                // Task 8 passes the settings' limits.
                limits: rc_runner::Limits::default(),
            };
            run(input, &runtime, &engine, &defaults, token).await
        });
        let t = self.tab_mut(tab).expect("checked above");
        t.run = RunState::Running { run_id, cancel };
        t.sent_mask = Arc::clone(&mask);
        Some(RunTicket {
            tab,
            run_id,
            env_at_send,
            mask,
            join,
        })
    }

    /// Land a run's result in its tab and write its captures to the runtime
    /// values of `env_at_send`, saving them to disk. A result for a closed tab
    /// or a superseded run is `Stale` and ignored. This writes to disk on the
    /// calling thread; UI callers use [`Workspace::apply_run_result`] and run
    /// the returned save off-thread.
    pub fn finish_run(
        &mut self,
        tab: TabId,
        run_id: u64,
        env_at_send: Option<String>,
        result: RunResult,
    ) -> FinishEffect {
        match self.apply_run_result(tab, run_id, env_at_send, result) {
            (effect, None) => effect,
            (effect, Some(save)) => match save.run() {
                Ok(()) => effect,
                Err(e) => FinishEffect::RuntimeSaveFailed(e.to_string()),
            },
        }
    }

    /// Everything `finish_run` does except the disk write: lands the result
    /// and applies its captures in memory. Returns `Applied` with the save to
    /// run when a capture wrote a value, `Applied` with `None` when nothing
    /// changed, and `Stale` with `None` for a closed tab or superseded run.
    pub fn apply_run_result(
        &mut self,
        tab: TabId,
        run_id: u64,
        env_at_send: Option<String>,
        result: RunResult,
    ) -> (FinishEffect, Option<RuntimeSave>) {
        let Some(t) = self.tab(tab) else {
            return (FinishEffect::Stale, None);
        };
        if !matches!(t.run, RunState::Running { run_id: current, .. } if current == run_id) {
            return (FinishEffect::Stale, None);
        }
        let Some(open) = self.collection_mut(t.collection) else {
            return (FinishEffect::Stale, None);
        };
        let applied = apply_captures(&mut open.runtime, env_at_send.as_deref(), &result.captures);
        // Only touch the state file when a capture wrote a value.
        let save = (applied > 0).then(|| RuntimeSave {
            root: open.collection.root.clone(),
            runtime: open.runtime.clone(),
        });
        self.tab_mut(tab).expect("checked above").run = RunState::Done(Arc::new(result));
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
