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

/// Runs one request. Successful captures are written to `runtime` (the
/// active environment's set, else the collection set); the caller saves it.
pub async fn run(
    input: RunInput<'_>,
    runtime: &mut RuntimeVars,
    engine: &HttpEngine,
    defaults: &HttpSettings,
    cancel: CancellationToken,
) -> RunResult {
    let eff = resolve_effective(input.collection, input.location, input.request);

    // The context borrows `runtime`; keep it inside this block so the borrow
    // ends before captured values are written.
    let (result, captured) = {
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
        let result = RunResult {
            unresolved,
            sent,
            response,
            asserts,
            captures,
        };
        let captured: Vec<(String, String)> = result
            .captures
            .iter()
            .filter(|c| c.error.is_none())
            .filter_map(|c| c.value.clone().map(|v| (c.var.clone(), v)))
            .collect();
        (result, captured)
    };

    for (name, value) in captured {
        match input.env {
            Some(env) => runtime.set_env(env, &name, value),
            None => runtime.set_collection(&name, value),
        }
    }
    result
}
