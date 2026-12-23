//! Runner tabs: the state a collection-runner tab holds in the workspace, and
//! running its folder: planning from the collection snapshot, masking and
//! recording each step as Send does, and keeping the run's values at the end.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use zinne_core::collection::{LoadProblem, RelPath};
use zinne_core::data_file::{self, DataFile};
use zinne_core::model::Method;
use zinne_core::run_plan::plan;
use zinne_core::runtime::{RuntimeScope, RuntimeVars};
use zinne_history::Owner;
use zinne_http::PreparedBody;
use zinne_runner::{
    CollectionRunEnd, CollectionRunInput, IterationStop, RunEndReason, RunResult, StepDone,
    run_collection,
};

use crate::runs::{FinishedRun, RecordOwner, Recording, RuntimeSave, SendSnapshot, finish_send};
use crate::sent_mask::SentMask;
use crate::workspace::{TabId, Workspace};

/// Most bytes of response bodies and console output a runner tab keeps
/// across its steps; separate from the session history's budget.
pub const RUNNER_BODY_BUDGET: usize = 200 * 1024 * 1024;

/// What a run does with the values it sets and when it stops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunOptions {
    /// Keep runtime values set by the run's scripts.
    pub keep_values: bool,
    /// Stop at the first failed step.
    pub stop_on_failure: bool,
    /// How many times the run goes through its requests; at least 1 where
    /// it is used.
    pub iterations: usize,
    /// Milliseconds waited before each step but the run's first.
    pub delay_ms: u64,
}

impl Default for RunOptions {
    fn default() -> Self {
        RunOptions {
            keep_values: true,
            stop_on_failure: false,
            iterations: 1,
            delay_ms: 0,
        }
    }
}

/// One finished step of a run, masked as Send masks.
#[derive(Clone, Debug)]
pub struct RunStep {
    /// 0-based position in execution order.
    pub index: usize,
    pub location: RelPath,
    pub name: String,
    pub method: Method,
    pub result: Arc<RunResult>,
    pub mask: Arc<SentMask>,
    pub passed: bool,
    /// The response body and console output were dropped to stay inside
    /// [`RUNNER_BODY_BUDGET`].
    pub body_dropped: bool,
    /// 0-based iteration the step ran in.
    pub iteration: usize,
    /// Set on the step whose `setNextRequest` ended its iteration.
    pub ended_iteration: Option<IterationStop>,
}

impl RunStep {
    /// Bytes of response body, console output and sent request body the step holds.
    fn held(&self) -> usize {
        let body = self.result.response.as_ref().map_or(0, |r| r.body.len());
        let console: usize = self
            .result
            .scripts
            .console
            .iter()
            .map(|e| e.text.len())
            .sum();
        let sent = match self.result.sent.as_ref().map(|s| &s.body) {
            Some(PreparedBody::Bytes(b)) => b.len(),
            _ => 0,
        };
        body + console + sent
    }

    fn drop_body(&mut self) {
        let mut result = (*self.result).clone();
        if let Ok(r) = &mut result.response {
            r.body = Default::default();
        }
        result.scripts.console.clear();
        if let Some(PreparedBody::Bytes(b)) = result.sent.as_mut().map(|s| &mut s.body) {
            *b = Vec::new();
        }
        self.result = Arc::new(result);
        self.body_dropped = true;
    }
}

/// The step results of a run, in execution order.
#[derive(Clone, Debug, Default)]
pub struct RunSteps {
    steps: Vec<RunStep>,
    /// Bytes of bodies and console output held across `steps`.
    held: usize,
    /// Steps before this index hold nothing: bodies go oldest first.
    oldest_held: usize,
}

impl RunSteps {
    /// Appends, then drops the oldest steps' response bodies and console
    /// entries (never the new step's) until the total is within
    /// [`RUNNER_BODY_BUDGET`].
    pub fn push(&mut self, step: RunStep) {
        self.held += step.held();
        self.steps.push(step);
        let newest = self.steps.len() - 1;
        while self.held > RUNNER_BODY_BUDGET && self.oldest_held < newest {
            let old = &mut self.steps[self.oldest_held];
            let bytes = old.held();
            if bytes > 0 {
                self.held -= bytes;
                old.drop_body();
            }
            self.oldest_held += 1;
        }
    }

    pub fn steps(&self) -> &[RunStep] {
        &self.steps
    }

    pub fn passed(&self) -> usize {
        self.steps.iter().filter(|s| s.passed).count()
    }

    pub fn failed(&self) -> usize {
        self.steps.len() - self.passed()
    }

    /// Script tests plus asserts, across all steps.
    pub fn tests(&self) -> usize {
        self.steps
            .iter()
            .map(|s| s.result.scripts.tests.len() + s.result.asserts.len())
            .sum()
    }
}

/// How a finished run ended.
#[derive(Clone, Debug)]
pub struct RunSummary {
    pub reason: RunEndReason,
    pub elapsed: Duration,
    /// The run's environment, when it no longer existed at the end and its
    /// environment-scope changes were therefore not kept.
    pub env_dropped: Option<String>,
    /// The run's iteration count, from the options taken at Run (at least 1).
    pub iterations: usize,
}

/// What a run took when it started: later option toggles, runtime edits
/// and environment switches don't change it.
#[derive(Debug)]
pub struct RunSnapshot {
    options: RunOptions,
    start: RuntimeVars,
    env: Option<String>,
    started: Instant,
    data: Option<Arc<DataFile>>,
    /// The plan's last request: an iteration whose step there asks for no
    /// jump is over.
    last_request: Option<RelPath>,
}

impl RunSnapshot {
    pub fn new(options: RunOptions, start: RuntimeVars, env: Option<String>) -> RunSnapshot {
        RunSnapshot {
            options,
            start,
            env,
            started: Instant::now(),
            data: None,
            last_request: None,
        }
    }

    /// The data file the run reads its iterations' rows from.
    pub fn with_data(mut self, data: Option<Arc<DataFile>>) -> RunSnapshot {
        self.data = data;
        self
    }

    /// The data file as read when the run started.
    pub fn data(&self) -> Option<&Arc<DataFile>> {
        self.data.as_ref()
    }

    /// The plan's last request.
    pub fn with_last_request(mut self, last: Option<RelPath>) -> RunSnapshot {
        self.last_request = last;
        self
    }

    /// The plan's last request, as planned when the run started.
    pub fn last_request(&self) -> Option<&RelPath> {
        self.last_request.as_ref()
    }

    pub fn options(&self) -> RunOptions {
        self.options
    }

    /// The environment the run sends under.
    pub fn env(&self) -> Option<&str> {
        self.env.as_deref()
    }
}

/// The data file a runner tab was given.
#[derive(Clone, Debug)]
pub struct DataChoice {
    pub path: PathBuf,
    /// The parse at selection time (or at the last Run): the file, or the
    /// error text to show.
    pub loaded: Result<Arc<DataFile>, String>,
}

#[derive(Debug)]
pub struct RunnerTab {
    /// `RelPath::root()` for the whole collection.
    pub folder: RelPath,
    pub options: RunOptions,
    pub data: Option<DataChoice>,
    pub state: RunnerState,
}

#[derive(Debug)]
pub enum RunnerState {
    Idle,
    Running {
        run_id: u64,
        cancel: CancellationToken,
        steps: RunSteps,
        total: usize,
        skipped: Vec<LoadProblem>,
        snapshot: Box<RunSnapshot>,
    },
    Done {
        steps: RunSteps,
        skipped: Vec<LoadProblem>,
        end: RunSummary,
    },
}

/// What a run's task sends back, in order: its steps, then its end.
pub enum RunnerEvent {
    Step(RunStep),
    Ended(CollectionRunEnd),
}

/// A collection run in flight. Hand each `Step` to
/// [`Workspace::apply_runner_step`] and the `Ended` to
/// [`Workspace::finish_collection_run`].
pub struct CollectionRunTicket {
    pub tab: TabId,
    pub run_id: u64,
    pub events: UnboundedReceiver<RunnerEvent>,
    pub join: JoinHandle<()>,
}

impl Workspace {
    /// Loads and parses `path`; on success sets `options.iterations` to the
    /// row count. `None` clears the choice (iterations unchanged).
    pub fn set_run_data(&mut self, tab: TabId, path: Option<PathBuf>) {
        let Some(r) = self.runner_mut(tab) else {
            return;
        };
        r.data = path.map(|path| {
            let loaded = data_file::load(&path)
                .map(Arc::new)
                .map_err(|e| e.to_string());
            if let Ok(file) = &loaded {
                r.options.iterations = file.rows.len().max(1);
            }
            DataChoice { path, loaded }
        });
    }

    /// Plans from the current collection snapshot, sets the tab Running,
    /// spawns the loop. None for a non-runner tab, an empty plan, or a tab
    /// already running. A chosen data file is read again first; when it can
    /// no longer be used the error is kept in the tab and nothing starts.
    pub fn start_collection_run(&mut self, tab: TabId, rt: &Handle) -> Option<CollectionRunTicket> {
        let t = self.tab(tab)?;
        let runner = t.runner.as_ref()?;
        if matches!(runner.state, RunnerState::Running { .. }) {
            return None;
        }
        let data = match &runner.data {
            None => None,
            Some(DataChoice { loaded: Err(_), .. }) => return None,
            Some(choice) => {
                let loaded = data_file::load(&choice.path)
                    .map(Arc::new)
                    .map_err(|e| e.to_string());
                self.runner_mut(tab)?.data.as_mut()?.loaded = loaded.clone();
                Some(loaded.ok()?)
            }
        };
        let t = self.tab(tab)?;
        let runner = t.runner.as_ref()?;
        let c = t.collection;
        let options = runner.options;
        let open = self.collection(c)?;
        let collection = Arc::clone(&open.collection);
        let run_plan = plan(&collection, &runner.folder);
        if run_plan.requests.is_empty() {
            return None;
        }
        let start = open.runtime.clone();
        let env = open.active_env.clone();
        let engine = Arc::clone(&open.engine);
        let defaults = self.settings().http_settings();
        let limits = self.settings().script_limits();
        let browser = self.browser.clone();
        let history = self.history_root(c);

        let run_id = self.next_run_id();
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let (tx, events) = unbounded_channel();
        let total = run_plan.requests.len();
        let snapshot = Box::new(
            RunSnapshot::new(options, start.clone(), env.clone())
                .with_data(data.clone())
                .with_last_request(run_plan.requests.last().cloned()),
        );
        let order = run_plan.requests;
        let join = rt.spawn(async move {
            let input = CollectionRunInput {
                collection: &collection,
                order: &order,
                env: env.as_deref(),
                limits,
                stop_on_failure: options.stop_on_failure,
                data: data.as_deref(),
                iterations: options.iterations.max(1),
                delay: Duration::from_millis(options.delay_ms),
                browser,
            };
            let on_step = |step: StepDone| {
                // Steps record to the global History only, under their
                // request, never to the session lists (§5.5).
                let record = history.as_ref().map(|(handle, root)| Recording {
                    handle: handle.clone(),
                    root: root.clone(),
                    owner: RecordOwner::Fixed(Owner::Request(step.location.as_str().to_string())),
                    name: collection.meta.name.clone(),
                });
                let (index, passed) = (step.index, step.passed);
                let (iteration, ended_iteration) = (step.iteration, step.ended_iteration);
                let row = data
                    .as_ref()
                    .and_then(|d| d.row_for(iteration))
                    .map(|row| row.texts());
                let (name, method) = (step.request.name.clone(), step.request.method.clone());
                let sent = SendSnapshot {
                    collection: Arc::clone(&collection),
                    location: step.location.clone(),
                    request: step.request,
                    env: env.clone(),
                    before: step.before,
                    started: step.started,
                    data: row,
                };
                let FinishedRun { result, mask, .. } = finish_send(sent, step.result, record, None);
                // The receiver is gone once the app stops listening; the
                // run then just finishes unobserved.
                let _ = tx.send(RunnerEvent::Step(RunStep {
                    index,
                    location: step.location,
                    name,
                    method,
                    result,
                    mask,
                    passed,
                    body_dropped: false,
                    iteration,
                    ended_iteration,
                }));
                std::future::ready(())
            };
            let end = run_collection(input, start, &engine, &defaults, token, on_step).await;
            let _ = tx.send(RunnerEvent::Ended(end));
        });
        let r = self.runner_mut(tab).expect("checked above");
        r.state = RunnerState::Running {
            run_id,
            cancel,
            steps: RunSteps::default(),
            total,
            skipped: run_plan.skipped,
            snapshot,
        };
        Some(CollectionRunTicket {
            tab,
            run_id,
            events,
            join,
        })
    }

    /// Lands a Step into the tab's RunSteps; ignores a stale run_id.
    pub fn apply_runner_step(&mut self, tab: TabId, run_id: u64, step: RunStep) {
        if let Some(RunnerTab {
            state:
                RunnerState::Running {
                    run_id: current,
                    steps,
                    ..
                },
            ..
        }) = self.runner_mut(tab)
            && *current == run_id
        {
            steps.push(step);
        }
    }

    /// Moves the tab to Done; with keep_values applies net_changes(start, end, env)
    /// to the live runtime (dropping env-scope ops when that env no longer exists,
    /// reported in RunSummary::env_dropped). Returns the save to run off-thread.
    ///
    /// Only the names the run changed are written, so a value the user set
    /// elsewhere during the run survives unless the run changed that name
    /// too (§5.3). A closed tab or a stale `run_id` changes nothing and
    /// returns `None`. The save is `None` too when nothing changed.
    pub fn finish_collection_run(
        &mut self,
        tab: TabId,
        run_id: u64,
        end: CollectionRunEnd,
    ) -> Option<RuntimeSave> {
        let c = self.tab(tab)?.collection;
        let r = self.runner_mut(tab)?;
        if !matches!(r.state, RunnerState::Running { run_id: current, .. } if current == run_id) {
            return None;
        }
        let RunnerState::Running {
            steps,
            skipped,
            snapshot,
            ..
        } = std::mem::replace(&mut r.state, RunnerState::Idle)
        else {
            unreachable!("checked above");
        };
        let mut env_dropped = None;
        let mut save = None;
        if snapshot.options.keep_values
            && let Some(open) = self.collection_mut(c)
        {
            let mut ops = RuntimeVars::net_changes(&snapshot.start, &end.end, snapshot.env());
            if let Some(env) = snapshot.env()
                && !open.collection.environments.iter().any(|e| e.name == env)
            {
                let before = ops.len();
                ops.retain(|op| op.scope == RuntimeScope::Collection);
                if ops.len() < before {
                    env_dropped = Some(env.to_string());
                }
            }
            if open.runtime.apply(&ops) {
                save = Some(RuntimeSave {
                    root: open.collection.root.clone(),
                    runtime: open.runtime.clone(),
                });
            }
        }
        let summary = RunSummary {
            reason: end.reason,
            elapsed: snapshot.started.elapsed(),
            env_dropped,
            iterations: snapshot.options.iterations.max(1),
        };
        let r = self.runner_mut(tab).expect("checked above");
        r.state = RunnerState::Done {
            steps,
            skipped,
            end: summary,
        };
        save
    }

    /// Give up on run `run_id` of the tab (its task died without an `Ended`),
    /// so the tab is not left Running: it goes Done as Cancelled with the
    /// steps it has. Nothing is kept and no runtime save results. `false`
    /// when that run is not the tab's current one.
    pub fn abandon_collection_run(&mut self, tab: TabId, run_id: u64) -> bool {
        let Some(r) = self.runner_mut(tab) else {
            return false;
        };
        if !matches!(r.state, RunnerState::Running { run_id: current, .. } if current == run_id) {
            return false;
        }
        let RunnerState::Running {
            steps,
            skipped,
            snapshot,
            ..
        } = std::mem::replace(&mut r.state, RunnerState::Idle)
        else {
            unreachable!("checked above");
        };
        r.state = RunnerState::Done {
            steps,
            skipped,
            end: RunSummary {
                reason: RunEndReason::Cancelled,
                elapsed: snapshot.started.elapsed(),
                env_dropped: None,
                iterations: snapshot.options.iterations.max(1),
            },
        };
        true
    }

    /// Cancel the tab's run if one is in flight. The run still ends through
    /// its `Ended` event and [`Workspace::finish_collection_run`].
    pub fn cancel_collection_run(&mut self, tab: TabId) {
        if let Some(RunnerTab {
            state: RunnerState::Running { cancel, .. },
            ..
        }) = self.runner(tab)
        {
            cancel.cancel();
        }
    }
}
