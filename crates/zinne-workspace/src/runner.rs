//! Runner tabs: the state a collection-runner tab holds in the workspace.

use tokio_util::sync::CancellationToken;
use zinne_core::collection::{LoadProblem, RelPath};

/// What a run does with the values it sets and when it stops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunOptions {
    /// Keep runtime values set by the run's scripts.
    pub keep_values: bool,
    /// Stop at the first failed step.
    pub stop_on_failure: bool,
}

impl Default for RunOptions {
    fn default() -> Self {
        RunOptions {
            keep_values: true,
            stop_on_failure: false,
        }
    }
}

/// The step results of a run.
#[derive(Debug, Default)]
pub struct RunSteps {}

/// How a finished run ended.
#[derive(Debug, Default)]
pub struct RunSummary {}

#[derive(Debug)]
pub struct RunnerTab {
    /// `RelPath::root()` for the whole collection.
    pub folder: RelPath,
    pub options: RunOptions,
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
    },
    Done {
        steps: RunSteps,
        skipped: Vec<LoadProblem>,
        end: RunSummary,
    },
}
