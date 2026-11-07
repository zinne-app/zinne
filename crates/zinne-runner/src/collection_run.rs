//! The collection run loop: runs a planned list of saved requests one after
//! another, carrying runtime values forward and honouring `setNextRequest`.
//! Headless: no UI and no workspace, so a CLI can reuse it.

use std::future::Future;
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;
use zinne_core::collection::{Collection, RelPath};
use zinne_core::data_file::DataFile;
use zinne_core::model::Request;
use zinne_core::runtime::RuntimeVars;
use zinne_http::{HttpEngine, HttpError, HttpSettings};
use zinne_script::{Iteration, Limits, NextRequest};

use crate::oauth::BrowserOpener;
use crate::run::{RunError, RunInput, RunResult, apply_captures, run, step_passed};

pub struct CollectionRunInput<'a> {
    pub collection: &'a Collection,
    /// The run order (`RunPlan::requests`). Requests missing from `collection`
    /// are skipped silently.
    pub order: &'a [RelPath],
    pub env: Option<&'a str>,
    pub limits: Limits,
    pub stop_on_failure: bool,
    /// Iteration `k` uses row `min(k, rows - 1)`; `None` means no data layer.
    pub data: Option<&'a DataFile>,
    /// At least 1; values below 1 are treated as 1.
    pub iterations: usize,
    /// Waited before every step except the very first of the run.
    pub delay: Duration,
    /// Handed to every step's [`RunInput::browser`].
    pub browser: Option<BrowserOpener>,
}

/// Why an iteration ended before its last request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IterationStop {
    /// `pm.setNextRequest(null)`.
    ByScript,
    /// `setNextRequest` named a request that is not in this run.
    UnknownNext(String),
}

/// One finished step, handed to `on_step`.
pub struct StepDone {
    /// 0-based position in execution order.
    pub index: usize,
    pub location: RelPath,
    /// The saved request as run.
    pub request: Request,
    /// Runtime values the step started from (what `SentMask` needs).
    pub before: RuntimeVars,
    pub result: RunResult,
    pub passed: bool,
    pub started: Instant,
    /// 0-based iteration.
    pub iteration: usize,
    /// Set on the step whose `setNextRequest` ended its iteration.
    pub ended_iteration: Option<IterationStop>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunEndReason {
    Finished,
    Cancelled,
    StoppedByScript,
    StoppedOnFailure,
    /// The name `setNextRequest` asked for, which is not in this run.
    UnknownNext(String),
}

pub struct CollectionRunEnd {
    pub reason: RunEndReason,
    pub steps: usize,
    pub end: RuntimeVars,
}

/// Runs `input.order` from `start`. `on_step` may be async (masking and
/// recording happen there); it is awaited before the next step starts.
pub async fn run_collection<F, Fut>(
    input: CollectionRunInput<'_>,
    start: RuntimeVars,
    engine: &HttpEngine,
    defaults: &HttpSettings,
    cancel: CancellationToken,
    mut on_step: F,
) -> CollectionRunEnd
where
    F: FnMut(StepDone) -> Fut,
    Fut: Future<Output = ()>,
{
    let mut working = start;
    let mut steps = 0;
    let mut first_step = true;
    let iterations = input.iterations.max(1);
    let finish = |reason, steps, end| CollectionRunEnd { reason, steps, end };

    for k in 0..iterations {
        let last_iteration = k + 1 == iterations;
        let row = input.data.and_then(|d| d.row_for(k));
        let mut i = 0;
        while i < input.order.len() {
            if cancel.is_cancelled() {
                return finish(RunEndReason::Cancelled, steps, working);
            }
            let location = &input.order[i];
            let Some(request) = input.collection.request(location) else {
                i += 1;
                continue;
            };
            if !first_step && !input.delay.is_zero() {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => {
                        return finish(RunEndReason::Cancelled, steps, working);
                    }
                    () = tokio::time::sleep(input.delay) => {}
                }
            }
            first_step = false;
            let before = working.clone();
            let started = Instant::now();
            let result = run(
                RunInput {
                    collection: input.collection,
                    location,
                    request,
                    env: input.env,
                    limits: input.limits,
                    data: row,
                    iteration: Iteration {
                        index: k,
                        count: iterations,
                    },
                    browser: input.browser.clone(),
                },
                &working,
                engine,
                defaults,
                cancel.clone(),
            )
            .await;
            working.apply(&result.runtime_ops);
            apply_captures(&mut working, input.env, &result.captures);

            let cancelled = matches!(result.response, Err(RunError::Http(HttpError::Cancelled)));
            let passed = step_passed(&result);
            let next = result.next_request.clone();
            // Where the next step goes: on in order, to a named request, or
            // out of this iteration.
            let mut jump = Some(i + 1);
            let mut ended_iteration = None;
            match &next {
                None => {}
                Some(NextRequest::Stop) => {
                    jump = None;
                    ended_iteration = Some(IterationStop::ByScript);
                }
                Some(NextRequest::Name(name)) => {
                    let found = input
                        .order
                        .iter()
                        .position(|p| input.collection.request(p).is_some_and(|r| r.name == *name));
                    jump = found;
                    if found.is_none() {
                        ended_iteration = Some(IterationStop::UnknownNext(name.clone()));
                    }
                }
            }
            on_step(StepDone {
                index: steps,
                location: location.clone(),
                request: request.clone(),
                before,
                result,
                passed,
                started,
                iteration: k,
                ended_iteration: ended_iteration.clone(),
            })
            .await;
            steps += 1;

            // A cancel during the post phase keeps the response `Ok`, so also
            // consult the token: a cancelled run takes no further step and its
            // reason is `Cancelled`, whatever `setNextRequest` asked for.
            if cancelled || cancel.is_cancelled() {
                return finish(RunEndReason::Cancelled, steps, working);
            }
            if !passed && input.stop_on_failure {
                return finish(RunEndReason::StoppedOnFailure, steps, working);
            }
            match jump {
                Some(ix) => i = ix,
                None => {
                    // Only the last iteration's script stop ends the run.
                    if last_iteration {
                        let reason = match ended_iteration {
                            Some(IterationStop::UnknownNext(name)) => {
                                RunEndReason::UnknownNext(name)
                            }
                            _ => RunEndReason::StoppedByScript,
                        };
                        return finish(reason, steps, working);
                    }
                    break;
                }
            }
        }
    }
    finish(RunEndReason::Finished, steps, working)
}
