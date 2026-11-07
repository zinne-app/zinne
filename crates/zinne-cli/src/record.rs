//! What a run produced, masked, in the shape the terminal and the reports
//! read.

use std::time::Duration;

use serde_json::{Value, json};
use zinne_core::collection::{Collection, LoadProblem};
use zinne_core::vars::VarContext;
use zinne_runner::{RunEndReason, StepDone, TestOutcome};
use zinne_workspace::runs::mask_result;
use zinne_workspace::sent_mask::SentMask;

#[derive(Clone, Debug)]
pub struct TestRow {
    pub name: String,
    /// `passed`, `failed` or `skipped`.
    pub outcome: &'static str,
    pub message: Option<String>,
}

#[derive(Clone, Debug)]
pub struct AssertRow {
    pub expr: String,
    pub op: String,
    pub expected: Option<Value>,
    pub actual: Option<Value>,
    pub passed: bool,
    pub message: String,
}

/// One finished step, every text masked.
#[derive(Clone, Debug)]
pub struct StepRecord {
    /// 1-based.
    pub iteration: usize,
    /// 0-based position in execution order.
    pub index: usize,
    pub name: String,
    pub path: String,
    pub method: String,
    pub url: Option<String>,
    pub status: Option<u16>,
    pub reason: Option<String>,
    pub duration: Duration,
    pub passed: bool,
    pub error: Option<String>,
    pub tests: Vec<TestRow>,
    pub asserts: Vec<AssertRow>,
    pub script_failures: Vec<String>,
    pub console: Vec<String>,
    /// `setNextRequest` named a request that is not in the run.
    pub unknown_next: Option<String>,
}

impl StepRecord {
    /// Masks `step` the way the app's runner does, then keeps what the
    /// outputs show. `data` is the iteration's row as `{{name}}` texts.
    pub fn from_step(
        collection: &Collection,
        env: Option<&str>,
        data: Option<&indexmap::IndexMap<String, String>>,
        step: StepDone,
    ) -> StepRecord {
        let duration = step.started.elapsed();
        let mut result = step.result;
        let mut ctx = VarContext::new(collection, env, &step.before);
        if let Some(data) = data {
            ctx = ctx.with_data(data);
        }
        let captured = result.captures.iter().map(|c| c.var.as_str());
        let mask = SentMask::compute(
            collection,
            &step.location,
            &step.request,
            env,
            &step.before,
            data,
        )
        .with_values(&result.secret_values)
        .with_secret_captures(&ctx, captured);
        mask_result(&mut result, &mask);

        let (status, reason, error) = match &result.response {
            Ok(r) => (Some(r.status), Some(r.reason.clone()), None),
            Err(e) => (None, None, Some(mask.text(&e.to_string()))),
        };
        let tests = result
            .scripts
            .tests
            .iter()
            .map(|t| {
                let (outcome, message) = match &t.outcome {
                    TestOutcome::Passed => ("passed", None),
                    TestOutcome::Failed(m) => ("failed", Some(m.clone())),
                    TestOutcome::Skipped => ("skipped", None),
                };
                TestRow {
                    name: t.name.clone(),
                    outcome,
                    message,
                }
            })
            .collect();
        let asserts = result
            .asserts
            .iter()
            .map(|a| AssertRow {
                expr: a.expr.clone(),
                op: zinne_runner::op_name(&a.op).to_string(),
                expected: a.expected.clone(),
                actual: a.actual.clone(),
                passed: a.passed,
                message: a.message.clone(),
            })
            .collect();
        let script_failures = result
            .scripts
            .failures
            .iter()
            .map(|f| format!("{} script ({}): {}", phase(f.phase), f.origin, f.message))
            .collect();
        let console = result
            .scripts
            .console
            .iter()
            .map(|c| c.text.clone())
            .collect();
        let unknown_next = match step.ended_iteration {
            Some(zinne_runner::IterationStop::UnknownNext(name)) => Some(mask.text(&name)),
            _ => None,
        };
        StepRecord {
            iteration: step.iteration + 1,
            index: step.index,
            name: mask.text(&step.request.name),
            path: step.location.as_str().to_string(),
            method: step.request.method.as_str().to_string(),
            url: result.sent.as_ref().map(|s| mask.text(&s.url)),
            status,
            reason,
            duration,
            // An unknown `setNextRequest` target fails the step, whichever
            // iteration it ends.
            passed: step.passed && unknown_next.is_none(),
            error,
            tests,
            asserts,
            script_failures,
            console,
            unknown_next,
        }
    }

    /// Everything that went wrong, one line each, first problem first.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(e) = &self.error {
            out.push(format!("error: {e}"));
        }
        out.extend(self.script_failures.iter().cloned());
        for t in self.tests.iter().filter(|t| t.outcome == "failed") {
            match &t.message {
                Some(m) if !m.is_empty() => out.push(format!("test \"{}\": {m}", t.name)),
                _ => out.push(format!("test \"{}\" failed", t.name)),
            }
        }
        for a in self.asserts.iter().filter(|a| !a.passed) {
            // The runner's message already names the expression and values.
            if a.message.is_empty() {
                out.push(format!("assert {} {} failed", a.expr, a.op));
            } else {
                out.push(format!("assert: {}", a.message));
            }
        }
        if let Some(name) = &self.unknown_next {
            out.push(format!(
                "setNextRequest(\"{name}\"): no such request in this run"
            ));
        }
        out
    }

    /// The folder the request is in; empty at the top level.
    pub fn folder(&self) -> &str {
        self.path.rsplit_once('/').map_or("", |(folder, _)| folder)
    }

    pub fn to_json(&self) -> Value {
        json!({
            "iteration": self.iteration,
            "index": self.index,
            "name": self.name,
            "path": self.path,
            "method": self.method,
            "url": self.url,
            "status": self.status,
            "reason": self.reason,
            "duration_ms": self.duration.as_millis() as u64,
            "passed": self.passed,
            "error": self.error,
            "tests": self.tests.iter().map(|t| json!({
                "name": t.name,
                "outcome": t.outcome,
                "message": t.message,
            })).collect::<Vec<_>>(),
            "asserts": self.asserts.iter().map(|a| json!({
                "expr": a.expr,
                "op": a.op,
                "expected": a.expected,
                "actual": a.actual,
                "passed": a.passed,
                "message": a.message,
            })).collect::<Vec<_>>(),
            "script_failures": self.script_failures,
            "console": self.console,
            "unknown_next": self.unknown_next,
        })
    }
}

fn phase(p: zinne_runner::Phase) -> &'static str {
    match p {
        zinne_runner::Phase::Pre => "pre-request",
        zinne_runner::Phase::Post => "post-response",
    }
}

/// A request file the run left out because it could not be loaded.
#[derive(Clone, Debug)]
pub struct Skipped {
    pub path: String,
    pub error: String,
}

impl From<&LoadProblem> for Skipped {
    fn from(p: &LoadProblem) -> Self {
        Skipped {
            path: p.path.as_str().to_string(),
            error: p.error.to_string(),
        }
    }
}

/// The whole run.
#[derive(Clone, Debug)]
pub struct RunRecord {
    pub collection: String,
    /// Empty for the whole collection.
    pub folder: String,
    pub env: Option<String>,
    pub iterations: usize,
    pub steps: Vec<StepRecord>,
    pub skipped: Vec<Skipped>,
    pub end: RunEndReason,
    pub duration: Duration,
}

impl RunRecord {
    pub fn failed_steps(&self) -> usize {
        self.steps.iter().filter(|s| !s.passed).count()
    }

    pub fn cancelled(&self) -> bool {
        self.end == RunEndReason::Cancelled
    }

    /// Whether CI should treat the run as passed.
    pub fn passed(&self) -> bool {
        self.failed_steps() == 0
            && self.skipped.is_empty()
            && !matches!(
                self.end,
                RunEndReason::Cancelled | RunEndReason::UnknownNext(_)
            )
    }

    /// `passed`, `failed` or `cancelled`.
    pub fn result(&self) -> &'static str {
        if self.cancelled() {
            "cancelled"
        } else if self.passed() {
            "passed"
        } else {
            "failed"
        }
    }

    /// `Name` or `Name › folder`.
    pub fn title(&self) -> String {
        if self.folder.is_empty() {
            self.collection.clone()
        } else {
            format!("{} › {}", self.collection, self.folder)
        }
    }
}
