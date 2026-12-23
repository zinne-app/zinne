//! End-to-end single request: resolve, pre scripts, prepare, send, post
//! scripts, assert, capture (R5).

use std::borrow::Cow;
use std::sync::Arc;

use indexmap::IndexMap;
use tokio_util::sync::CancellationToken;
use zinne_core::collection::{Collection, RelPath};
use zinne_core::data_file::DataRow;
use zinne_core::inherit::{inherited_scripts, resolve_effective};
use zinne_core::model::{Auth, Method, Request, Scripts};
use zinne_core::runtime::{RuntimeOp, RuntimeScope, RuntimeVars};
use zinne_core::vars::VarContext;
use zinne_grpc::Schema;
use zinne_http::{
    AuthSent, HttpEngine, HttpError, HttpResponse, HttpSettings, Live, PreparedRequest,
};
use zinne_script::{
    CancelCheck, FailureKind, Iteration, Limits, NextRequest, Phase, PhaseInput, PhaseOutput,
    Script, ScriptFailure, ScriptReport, ScriptResponse, TestOutcome, VarOp, VarTarget, Vars,
    run_phase,
};

use crate::assert::{AssertResult, check};
use crate::capture::{CaptureResult, capture};
use crate::grpc::{self, GrpcOutbox, Watch};
use crate::oauth;
use crate::prepare::{PrepareError, prepare};
use crate::response_view::ResponseView;
use crate::script_send::run_phase_serving;
use crate::subscription::OpenSocket;

/// gRPC's status for what HTTP calls 401.
const UNAUTHENTICATED: u16 = 16;

pub struct RunInput<'a> {
    pub collection: &'a Collection,
    pub location: &'a RelPath,
    pub request: &'a Request,
    pub env: Option<&'a str>,
    pub limits: Limits,
    /// The iteration's row; None for a normal Send.
    pub data: Option<&'a DataRow>,
    pub iteration: Iteration,
    /// Opens the browser for an OAuth 2.0 authorization code sign-in; `None`
    /// where nobody can sign in (`zinne-cli`).
    pub browser: Option<oauth::BrowserOpener>,
}

/// A cancelled pre phase ends the run as a cancelled send does (R4): nothing
/// is sent and its writes are dropped. A cancelled post phase keeps the
/// response, asserts and captures, and drops only its own writes.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RunResult {
    /// Unresolved variable names. Empty when preparing failed.
    pub unresolved: Vec<String>,
    /// The request as sent; `None` when preparing failed.
    pub sent: Option<PreparedRequest>,
    pub response: Result<HttpResponse, RunError>,
    /// Empty unless a response arrived.
    pub asserts: Vec<AssertResult>,
    pub captures: Vec<CaptureResult>,
    pub scripts: ScriptReport,
    /// Runtime writes of both phases, in order, with `VarTarget::Env` mapped (R6); locals are not here.
    /// Holds raw, unmasked values (secrets included): apply them, never render them.
    #[serde(skip)]
    pub runtime_ops: Vec<RuntimeOp>,
    /// R7: values bound to declared-secret names during the run, including
    /// those a cancelled phase set, plus an OAuth 2.0 token and client
    /// secret. Otherwise empty for a run without scripts, which `SentMask`
    /// already covers. These are the raw, unmasked secrets: build
    /// a mask from them, never render them.
    #[serde(skip)]
    pub secret_values: Vec<String>,
    /// The last `setNextRequest` call of the step, across both phases; a
    /// cancelled phase drops its call like its other writes.
    #[serde(default)]
    pub next_request: Option<NextRequest>,
}

/// A step passes when it got a response, every test passed or was skipped,
/// every assert passed, and no script failed (§5.2).
pub fn step_passed(r: &RunResult) -> bool {
    r.response.is_ok()
        && r.scripts.failures.is_empty()
        && r.scripts
            .tests
            .iter()
            .all(|t| !matches!(t.outcome, TestOutcome::Failed(_)))
        && r.asserts.iter().all(|a| a.passed)
}

#[derive(Debug, Clone, PartialEq, thiserror::Error, serde::Serialize, serde::Deserialize)]
pub enum RunError {
    #[error(transparent)]
    Prepare(#[from] PrepareError),
    #[error(transparent)]
    Http(#[from] HttpError),
    /// The auth couldn't be obtained, so the request wasn't sent (an OAuth
    /// 2.0 token request failed, say).
    #[error("{0}")]
    Auth(String),
    /// A WebSocket request got an ordinary response.
    #[error("the server didn't open a WebSocket: {status} {reason}")]
    NoWebSocket { status: u16, reason: String },
    /// A gRPC call wasn't made, or its answer couldn't be read.
    #[error("{0}")]
    Grpc(String),
}

/// What the scripts of a run have done so far.
struct ScriptState<'r> {
    /// The run's working copy of the runtime values: borrowed until a script writes.
    working: Cow<'r, RuntimeVars>,
    /// `pm.variables.set` values: this run only, never persisted (R6).
    locals: IndexMap<String, String>,
    /// The iteration row's `{{name}}` texts: read-only, no data layer when `None`.
    data: Option<IndexMap<String, String>>,
    report: ScriptReport,
    runtime_ops: Vec<RuntimeOp>,
    secret_values: Vec<String>,
    next: Option<NextRequest>,
}

impl ScriptState<'_> {
    fn vars<'c>(&'c self, c: &'c Collection, env: Option<&str>) -> VarContext<'c> {
        let v = VarContext::new(c, env, &self.working).with_locals(&self.locals);
        match &self.data {
            Some(d) => v.with_data(d),
            None => v,
        }
    }

    /// R7: adds the values now bound to declared-secret names.
    fn note_secrets(&mut self, c: &Collection, env: Option<&str>) {
        for v in self.vars(c, env).secret_values() {
            if !self.secret_values.contains(&v) {
                self.secret_values.push(v);
            }
        }
    }

    /// R7 for a cancelled phase: its writes are dropped, but the secret
    /// values they bound may already be in its console and test output.
    fn note_dropped_secrets(&mut self, c: &Collection, env: Option<&str>, ops: Vec<VarOp>) {
        if ops.is_empty() {
            return;
        }
        let mut scratch = ScriptState {
            working: Cow::Owned(self.working.as_ref().clone()),
            locals: self.locals.clone(),
            data: self.data.clone(),
            report: ScriptReport::default(),
            runtime_ops: Vec::new(),
            secret_values: std::mem::take(&mut self.secret_values),
            next: None,
        };
        scratch.apply(ops, env);
        scratch.note_secrets(c, env);
        self.secret_values = scratch.secret_values;
    }

    /// Maps a phase's writes (R6) and applies them to the working copy and
    /// the locals.
    fn apply(&mut self, ops: Vec<VarOp>, env: Option<&str>) {
        let mut mapped = Vec::new();
        for op in ops {
            let scope = match op.target {
                VarTarget::Local => {
                    match op.value {
                        Some(v) => self.locals.insert(op.name, v),
                        None => self.locals.shift_remove(&op.name),
                    };
                    continue;
                }
                VarTarget::Env => match env {
                    Some(e) => RuntimeScope::Env(e.to_owned()),
                    None => RuntimeScope::Collection,
                },
                VarTarget::Collection => RuntimeScope::Collection,
            };
            mapped.push(RuntimeOp {
                scope,
                name: op.name,
                value: op.value,
            });
        }
        if !mapped.is_empty() {
            self.working.to_mut().apply(&mapped);
            self.runtime_ops.extend(mapped);
        }
    }

    fn finish(
        self,
        unresolved: Vec<String>,
        sent: Option<PreparedRequest>,
        response: Result<HttpResponse, RunError>,
        asserts: Vec<AssertResult>,
        captures: Vec<CaptureResult>,
    ) -> RunResult {
        RunResult {
            unresolved,
            sent,
            response,
            asserts,
            captures,
            scripts: self.report,
            runtime_ops: self.runtime_ops,
            secret_values: self.secret_values,
            next_request: self.next,
        }
    }
}

/// The scripts of one phase, outermost first: `collection`, each folder by
/// name, then `request`. Blank scripts are dropped, as `resolve_effective` does.
fn phase_scripts(
    levels: &[(String, &Scripts)],
    request: &Request,
    pick: fn(&Scripts) -> &String,
) -> Vec<Script> {
    levels
        .iter()
        .map(|(origin, s)| (origin.as_str(), pick(s)))
        .chain(std::iter::once(("request", pick(&request.scripts))))
        .filter(|(_, code)| !code.trim().is_empty())
        .map(|(origin, code)| Script {
            origin: origin.to_owned(),
            code: code.clone(),
        })
        .collect()
}

/// Runs a non-empty phase on a blocking thread. A panic there comes back
/// as one `Error` failure naming the phase, with no other output.
pub(crate) async fn run_blocking(input: PhaseInput) -> Result<PhaseOutput, ScriptFailure> {
    let phase = input.phase;
    let origin = input
        .scripts
        .first()
        .map(|s| s.origin.clone())
        .unwrap_or_default();
    tokio::task::spawn_blocking(move || run_phase(input))
        .await
        .map_err(|e| {
            let text = match e.try_into_panic() {
                Ok(p) => p
                    .downcast_ref::<&str>()
                    .map(|s| (*s).to_owned())
                    .or_else(|| p.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "unknown panic".into()),
                Err(e) => e.to_string(),
            };
            ScriptFailure {
                phase,
                origin,
                kind: FailureKind::Error,
                message: format!("{}: {text}", crash_text(phase)),
            }
        })
}

fn crash_text(phase: Phase) -> &'static str {
    match phase {
        Phase::Pre => "script engine crashed in the pre-request phase",
        Phase::Post => "script engine crashed in the post-response phase",
    }
}

/// Runs one request. `runtime` is only read: the scripts write to a working
/// copy, and the caller applies the returned `runtime_ops` with
/// [`RuntimeVars::apply`], then the captures with [`apply_captures`], and saves.
pub async fn run(
    input: RunInput<'_>,
    runtime: &RuntimeVars,
    engine: &HttpEngine,
    defaults: &HttpSettings,
    cancel: CancellationToken,
) -> RunResult {
    run_phases(input, runtime, engine, defaults, cancel, Goal::Run(None)).await
}

/// Where a run someone watches puts what outlasts an ordinary response.
pub struct Interactive<'a> {
    /// Gets the WebSocket the request opened.
    pub socket: &'a mut Option<OpenSocket>,
    /// Told of server-sent events and streamed gRPC messages as they arrive.
    pub live: &'a Live,
    /// Takes the messages of a gRPC call whose caller streams.
    pub outbox: &'a GrpcOutbox,
}

/// As [`run`], for a request that may open a WebSocket or an event stream.
/// The open WebSocket is left to the caller, and a response that refuses to
/// open one is a response like any other; the other ways of running close it
/// as soon as it opened, and take a refusal as a [`RunError::NoWebSocket`].
/// An event stream runs until it ends or is stopped, without a time limit;
/// then the post scripts, asserts and captures see all of it. The other ways
/// of running read it as any body, in the time a request has.
///
/// A streaming gRPC call is watched the same way, though a time limit of the
/// request's own ends it. If the caller streams, its messages are those put
/// in [`Interactive::outbox`]; the other ways of running send the request's.
pub async fn run_interactive(
    input: RunInput<'_>,
    runtime: &RuntimeVars,
    engine: &HttpEngine,
    defaults: &HttpSettings,
    cancel: CancellationToken,
    to: Interactive<'_>,
) -> RunResult {
    let goal = Goal::Run(Some(to));
    run_phases(input, runtime, engine, defaults, cancel, goal).await
}

/// As [`run`], but no post-response script runs, inherited ones included:
/// for a send whose response isn't the one they expect.
pub async fn run_without_post(
    input: RunInput<'_>,
    runtime: &RuntimeVars,
    engine: &HttpEngine,
    defaults: &HttpSettings,
    cancel: CancellationToken,
) -> RunResult {
    run_phases(input, runtime, engine, defaults, cancel, Goal::NoPost).await
}

/// Ask the server of a gRPC request for its services, or compile its
/// `.proto` files, whichever it uses. Its headers, auth and pre scripts
/// apply, but the call isn't made and no post script runs. The result's
/// response is an empty one.
pub async fn fetch_grpc_schema(
    input: RunInput<'_>,
    runtime: &RuntimeVars,
    engine: &HttpEngine,
    defaults: &HttpSettings,
    cancel: CancellationToken,
) -> (RunResult, Option<Arc<Schema>>) {
    let mut schema = None;
    let goal = Goal::Schema(&mut schema);
    let result = run_phases(input, runtime, engine, defaults, cancel, goal).await;
    (result, schema)
}

/// What a run is for.
enum Goal<'a> {
    /// All of it, for someone who watches or not.
    Run(Option<Interactive<'a>>),
    NoPost,
    /// Only the schema of a gRPC request.
    Schema(&'a mut Option<Arc<Schema>>),
}

async fn run_phases(
    input: RunInput<'_>,
    runtime: &RuntimeVars,
    engine: &HttpEngine,
    defaults: &HttpSettings,
    cancel: CancellationToken,
    goal: Goal<'_>,
) -> RunResult {
    let (with_post, to, schema) = match goal {
        Goal::Run(to) => (true, to, None),
        Goal::NoPost => (false, None, None),
        Goal::Schema(schema) => (false, None, Some(schema)),
    };
    let watch = to.as_ref().map(|t| Watch {
        live: t.live,
        outbox: t.outbox,
    });
    let (keep, live) = to.map(|t| (t.socket, t.live)).unzip();
    let c = input.collection;
    let env = input.env;
    let mut eff = resolve_effective(c, input.location, input.request);
    let (pre, mut post) = if eff.pre_scripts.is_empty() && eff.post_scripts.is_empty() {
        (Vec::new(), Vec::new())
    } else {
        let inherited = inherited_scripts(c, input.location);
        let levels: Vec<(String, &Scripts)> = inherited
            .iter()
            .map(|l| (l.level.label().to_owned(), &l.scripts))
            .collect();
        (
            phase_scripts(&levels, input.request, |s| &s.pre),
            phase_scripts(&levels, input.request, |s| &s.post),
        )
    };
    if !with_post {
        post.clear();
    }
    let cancelled: CancelCheck = {
        let t = cancel.clone();
        Arc::new(move || t.is_cancelled())
    };
    let mut st = ScriptState {
        working: Cow::Borrowed(runtime),
        locals: IndexMap::new(),
        data: input.data.map(DataRow::texts),
        report: ScriptReport::default(),
        runtime_ops: Vec::new(),
        secret_values: Vec::new(),
        next: None,
    };
    // T7a: a run without scripts is covered by `SentMask` alone.
    if !pre.is_empty() || !post.is_empty() {
        st.note_secrets(c, env);
    }

    if !pre.is_empty() {
        let out = run_phase_serving(
            PhaseInput {
                phase: Phase::Pre,
                scripts: pre,
                request: eff.request.clone(),
                response: None,
                vars: Vars::from_layers(c, env, &st.working, &st.locals).with_data(input.data),
                limits: input.limits,
                cancelled: Arc::clone(&cancelled),
                iteration: input.iteration,
                // `run_phase_serving` sets it.
                sender: None,
            },
            engine,
            defaults,
            &cancel,
        )
        .await;
        match out {
            Ok(out) => {
                st.report.absorb(&out);
                if out.cancelled || cancel.is_cancelled() {
                    // R4: nothing is sent and the phase's writes are dropped.
                    st.note_dropped_secrets(c, env, out.ops);
                    let err = Err(RunError::Http(HttpError::Cancelled));
                    return st.finish(Vec::new(), None, err, Vec::new(), Vec::new());
                }
                eff.request = out.request;
                st.next = out.next_request.or(st.next);
                st.apply(out.ops, env);
                st.note_secrets(c, env);
            }
            // The request stays as it was.
            Err(crash) => st.report.failures.push(crash),
        }
    }

    let prepared = match prepare(&eff, &st.vars(c, env), &c.root, defaults) {
        Ok(p) => p,
        Err(e) => {
            let err = Err(RunError::Prepare(e));
            return st.finish(Vec::new(), None, err, Vec::new(), Vec::new());
        }
    };
    let mut unresolved = prepared.unresolved;
    let mut request = prepared.request;

    // OAuth 2.0: fetch (or reuse) a token, unless an explicit enabled
    // `Authorization` header is already there, as other auth types do.
    let mut oauth_key = None;
    if let Auth::OAuth2(o) = &eff.request.auth
        && !request
            .headers
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case("authorization"))
    {
        let key = oauth::Resolved::new(o, &st.vars(c, env), &mut unresolved);
        // The client secret and password are masked like any secret.
        for s in key.secrets() {
            if !st.secret_values.iter().any(|v| v == s) {
                st.secret_values.push(s.to_string());
            }
        }
        let via = oauth::Fetch {
            engine,
            timeout: request.timeout,
            skip_tls_verify: request.skip_tls_verify,
            browser: input.browser.as_ref(),
            cancel: &cancel,
        };
        let fetched = oauth::token(&key, &via, false).await;
        match fetched {
            Ok(f) => {
                st.report.requests.extend(f.exchanges);
                request
                    .headers
                    .push(("Authorization".into(), format!("Bearer {}", f.token)));
                // The tokens, code and verifier are secrets: masked by
                // value everywhere.
                for s in std::iter::once(f.token).chain(f.secrets) {
                    if !st.secret_values.contains(&s) {
                        st.secret_values.push(s);
                    }
                }
                oauth_key = Some(key);
            }
            Err(failed) => {
                st.report.requests.extend(failed.exchanges);
                for s in failed.secrets {
                    if !st.secret_values.contains(&s) {
                        st.secret_values.push(s);
                    }
                }
                return st.finish(unresolved, None, Err(failed.error), Vec::new(), Vec::new());
            }
        }
    }
    let mut sent = Some(request.clone());

    let websocket = request.method == Method::WebSocket.as_str();
    let done = if let Some(call) = &prepared.grpc {
        if let Some(schema) = schema {
            let fetched = grpc::fetch_schema(engine, &request, call, &cancel).await;
            let response = fetched.map(|got| {
                *schema = Some(got);
                HttpResponse {
                    status: 0,
                    reason: String::new(),
                    headers: Vec::new(),
                    body: Default::default(),
                    elapsed: Default::default(),
                    final_url: request.url,
                    redirects: Vec::new(),
                }
            });
            return st.finish(unresolved, sent, response, Vec::new(), Vec::new());
        }
        let (response, body) = grpc::call(engine, &request, call, watch, &cancel).await;
        if let Some(sent) = &mut sent {
            sent.body = body;
        }
        response.map(|r| (r, None, Vec::new(), None))
    } else if websocket {
        engine
            .open_websocket(request, prepared.auth, cancel.clone())
            .await
            .map(|w| (w.response, w.auth, w.headers, w.socket))
            .map_err(RunError::Http)
    } else {
        engine
            .send_live(request, prepared.auth, cancel.clone(), live)
            .await
            .map(|s| (s.response, s.auth, Vec::new(), None))
            .map_err(RunError::Http)
    };
    let resp = match done {
        Ok((response, auth, handshake, socket)) => {
            // The request as sent includes what its auth and the WebSocket
            // handshake added.
            if let Some(sent) = &mut sent {
                sent.headers
                    .retain(|(n, _)| !handshake.iter().any(|(h, _)| h.eq_ignore_ascii_case(n)));
                sent.headers.extend(handshake);
                if let Some(AuthSent { url, headers }) = auth {
                    sent.url = url;
                    sent.headers.extend(headers);
                }
            }
            match (keep, socket) {
                (Some(keep), socket) => {
                    *keep = socket
                        .map(|s| OpenSocket::new(s, prepared.subscription, &response.headers));
                }
                (None, Some(socket)) => socket.close_now().await,
                (None, None) if websocket => {
                    let err = Err(RunError::NoWebSocket {
                        status: response.status,
                        reason: response.reason,
                    });
                    return st.finish(unresolved, sent, err, Vec::new(), Vec::new());
                }
                (None, None) => {}
            }
            response
        }
        Err(e) => return st.finish(unresolved, sent, Err(e), Vec::new(), Vec::new()),
    };

    // A refused access token is dropped, so the next send refreshes it or
    // fetches a fresh one.
    let refused = match &prepared.grpc {
        Some(_) => resp.status == UNAUTHENTICATED || resp.status == 401,
        None => resp.status == 401,
    };
    if refused && let Some(key) = &oauth_key {
        oauth::forget(key);
    }

    if !post.is_empty() {
        let out = run_phase_serving(
            PhaseInput {
                phase: Phase::Post,
                scripts: post,
                request: eff.request,
                response: Some(ScriptResponse {
                    status: resp.status,
                    reason: resp.reason.clone(),
                    headers: resp.headers.clone(),
                    // `Bytes`: shared, not copied.
                    body: resp.body.clone(),
                    elapsed: resp.elapsed,
                }),
                vars: Vars::from_layers(c, env, &st.working, &st.locals).with_data(input.data),
                limits: input.limits,
                cancelled,
                iteration: input.iteration,
                // `run_phase_serving` sets it.
                sender: None,
            },
            engine,
            defaults,
            &cancel,
        )
        .await;
        match out {
            // T7b: a cancelled phase's writes never land; the response is kept.
            Ok(out) if out.cancelled => {
                st.report.absorb(&out);
                st.note_dropped_secrets(c, env, out.ops);
            }
            Ok(out) => {
                st.report.absorb(&out);
                st.next = out.next_request.or(st.next);
                st.apply(out.ops, env);
                st.note_secrets(c, env);
            }
            Err(crash) => st.report.failures.push(crash),
        }
    }

    // R5: asserts see the variables after the post scripts.
    let view = ResponseView::new(&resp);
    let vars = st.vars(c, env);
    let asserts = input
        .request
        .asserts
        .iter()
        .filter(|a| a.enabled)
        .map(|a| check(a, &view, &vars))
        .collect();
    drop(vars);
    let captures = input
        .request
        .captures
        .iter()
        .filter(|c| c.enabled)
        .map(|c| capture(c, &view))
        .collect();
    drop(view);
    st.finish(unresolved, sent, Ok(resp), asserts, captures)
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
