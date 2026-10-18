//! End-to-end single request: resolve, prepare, send, assert, capture.

use rc_core::collection::{Collection, RelPath};
use rc_core::inherit::resolve_effective;
use rc_core::model::Request;
use rc_core::runtime::RuntimeVars;
use rc_core::vars::VarContext;
use rc_http::{HttpEngine, HttpError, HttpResponse, HttpSettings, PreparedRequest};
use tokio_util::sync::CancellationToken;

use crate::assert::{AssertResult, check};
use crate::capture::{CaptureResult, capture};
use crate::prepare::{PrepareError, prepare};
use crate::response_view::ResponseView;

pub struct RunInput<'a> {
    pub collection: &'a Collection,
    pub location: &'a RelPath,
    pub request: &'a Request,
    pub env: Option<&'a str>,
}

#[derive(Debug, Clone)]
pub struct RunResult {
    /// Unresolved variable names. Empty when preparing failed.
    pub unresolved: Vec<String>,
    /// The request as sent; `None` when preparing failed.
    pub sent: Option<PreparedRequest>,
    pub response: Result<HttpResponse, RunError>,
    /// Empty unless a response arrived.
    pub asserts: Vec<AssertResult>,
    pub captures: Vec<CaptureResult>,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum RunError {
    #[error(transparent)]
    Prepare(#[from] PrepareError),
    #[error(transparent)]
    Http(#[from] HttpError),
}

/// Runs one request. `runtime` is only read; the caller writes the returned
/// captures with [`apply_captures`] and saves.
pub async fn run(
    input: RunInput<'_>,
    runtime: &RuntimeVars,
    engine: &HttpEngine,
    defaults: &HttpSettings,
    cancel: CancellationToken,
) -> RunResult {
    let eff = resolve_effective(input.collection, input.location, input.request);
    let vars = VarContext::new(input.collection, input.env, runtime);
    let prepared = match prepare(&eff, &vars, &input.collection.root, defaults) {
        Ok(p) => p,
        Err(e) => {
            return RunResult {
                unresolved: Vec::new(),
                sent: None,
                response: Err(RunError::Prepare(e)),
                asserts: Vec::new(),
                captures: Vec::new(),
            };
        }
    };
    let unresolved = prepared.unresolved;
    let sent = Some(prepared.request.clone());

    // Plan 4 inserts pre-scripts before `send` and post-scripts after it.
    let (response, asserts, captures) = match engine.send(prepared.request, cancel).await {
        Ok(resp) => {
            let view = ResponseView::new(&resp);
            let asserts = input
                .request
                .asserts
                .iter()
                .filter(|a| a.enabled)
                .map(|a| check(a, &view, &vars))
                .collect();
            let captures = input
                .request
                .captures
                .iter()
                .filter(|c| c.enabled)
                .map(|c| capture(c, &view))
                .collect();
            (Ok(resp), asserts, captures)
        }
        Err(e) => (Err(RunError::Http(e)), Vec::new(), Vec::new()),
    };
    RunResult {
        unresolved,
        sent,
        response,
        asserts,
        captures,
    }
}

/// Writes every successful capture: the active env's runtime set if `env` is
/// `Some`, else the collection set. Returns how many values were written.
pub fn apply_captures(
    runtime: &mut RuntimeVars,
    env: Option<&str>,
    captures: &[CaptureResult],
) -> usize {
    let mut applied = 0;
    for c in captures.iter().filter(|c| c.error.is_none()) {
        let Some(value) = c.value.clone() else {
            continue;
        };
        match env {
            Some(env) => runtime.set_env(env, &c.var, value),
            None => runtime.set_collection(&c.var, value),
        }
        applied += 1;
    }
    applied
}
