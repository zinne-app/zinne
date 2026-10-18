//! Running a tab's request on a tokio runtime. `start_run` snapshots what the
//! run needs and spawns it; the caller awaits the ticket and hands the result
//! back through `finish_run`, which drops results that are no longer current.

use std::io;
use std::sync::Arc;

use rc_core::collection::RelPath;
use rc_runner::{RunInput, RunResult, apply_captures, run};
use tokio::runtime::{Handle, Runtime};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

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

impl Workspace {
    /// Send the tab's draft (unsaved edits included) under the active
    /// environment, cancelling any run of the tab still in flight. `None`
    /// when the tab or its collection is missing.
    pub fn start_run(&mut self, tab: TabId, rt: &Handle) -> Option<RunTicket> {
        let t = self.tab(tab)?;
        let request = t.draft.clone();
        // Unsaved drafts sit at the collection root so they inherit its settings.
        let location = t
            .location
            .clone()
            .unwrap_or_else(|| RelPath::root().join("untitled.toml"));
        let open = self.collection(t.collection)?;
        let collection = Arc::clone(&open.collection);
        let runtime = open.runtime.clone();
        let engine = Arc::clone(&open.engine);
        let env_at_send = open.active_env.clone();
        let defaults = self.settings().http_settings();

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
            };
            run(input, &runtime, &engine, &defaults, token).await
        });
        self.tab_mut(tab).expect("checked above").run = RunState::Running { run_id, cancel };
        Some(RunTicket {
            tab,
            run_id,
            env_at_send,
            join,
        })
    }

    /// Land a run's result in its tab and write its captures to the runtime
    /// values of `env_at_send`, saving them to disk. A result for a closed tab
    /// or a superseded run is `Stale` and ignored.
    pub fn finish_run(
        &mut self,
        tab: TabId,
        run_id: u64,
        env_at_send: Option<String>,
        result: RunResult,
    ) -> FinishEffect {
        let Some(t) = self.tab(tab) else {
            return FinishEffect::Stale;
        };
        if !matches!(t.run, RunState::Running { run_id: current, .. } if current == run_id) {
            return FinishEffect::Stale;
        }
        let Some(open) = self.collection_mut(t.collection) else {
            return FinishEffect::Stale;
        };
        let mut effect = FinishEffect::Applied;
        // Only touch the state file when a capture produced a value.
        if result
            .captures
            .iter()
            .any(|c| c.error.is_none() && c.value.is_some())
        {
            apply_captures(&mut open.runtime, env_at_send.as_deref(), &result.captures);
            if let Err(e) = open.runtime.save(&open.collection.root) {
                effect = FinishEffect::RuntimeSaveFailed(e.to_string());
            }
        }
        self.tab_mut(tab).expect("checked above").run = RunState::Done(Arc::new(result));
        effect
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
