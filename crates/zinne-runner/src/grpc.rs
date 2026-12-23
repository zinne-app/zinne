//! Calling a gRPC method: finding out what its messages look like, turning
//! JSON into them and back, and following the call to its end.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use bytes::Bytes;
use serde_json::json;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use zinne_grpc::{
    GrpcMethod, REFLECTION_METHODS, Reflection, Schema, SchemaError, code_name, error_details,
};
use zinne_http::{
    GrpcAnswer, GrpcBody, GrpcSender, GrpcStatus, HttpEngine, HttpError, HttpResponse, Live,
    LiveEvent, MAX_STREAM_BODY, PreparedBody, PreparedRequest,
};

use crate::message::MessageError;
use crate::run::RunError;

/// How much longer than its own limit a call is waited for, so that it is
/// the server that says the time is up.
const GRACE: Duration = Duration::from_secs(1);

const UNIMPLEMENTED: u16 = 12;

/// A call as a request asks for it, variables filled in.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct GrpcCall {
    /// `package.Service/Method`.
    pub method: String,
    /// The request's URL without the method.
    pub base: String,
    /// JSON.
    pub messages: Vec<String>,
    /// None to ask the server.
    pub protos: Vec<PathBuf>,
    pub import_paths: Vec<PathBuf>,
    pub root: PathBuf,
}

/// The schemas servers gave by reflection, by the URL they were asked at.
static KNOWN: LazyLock<Mutex<HashMap<String, Arc<Schema>>>> = LazyLock::new(Mutex::default);
static GENERATION: AtomicU64 = AtomicU64::new(0);

fn known() -> MutexGuard<'static, HashMap<String, Arc<Schema>>> {
    KNOWN.lock().unwrap_or_else(|e| e.into_inner())
}

/// What the server at `base` (see [`crate::Prepared::grpc_base`]) said it
/// offers, when it was asked by this process.
pub fn known_grpc_schema(base: &str) -> Option<Arc<Schema>> {
    known().get(base).cloned()
}

/// Use `schema` for the server at `base` from now on.
pub fn keep_grpc_schema(base: &str, schema: Arc<Schema>) {
    known().insert(base.to_owned(), schema);
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// Changes whenever [`known_grpc_schema`] may have something new.
pub fn grpc_schema_generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

/// Where someone writes the messages of a call that takes many.
#[derive(Debug, Default)]
pub struct GrpcOutbox {
    method: Mutex<Option<GrpcMethod>>,
    sender: GrpcSender,
}

impl GrpcOutbox {
    /// Whether the call is under way and takes messages.
    pub fn is_open(&self) -> bool {
        self.sender.is_open()
    }

    /// Send a JSON message. `Ok(false)` when the call takes none.
    pub fn send(&self, json: &str) -> Result<bool, MessageError> {
        let method = self.method.lock().unwrap_or_else(|e| e.into_inner());
        let Some(method) = method.as_ref().filter(|_| self.is_open()) else {
            return Ok(false);
        };
        let bytes = method.encode(json).map_err(MessageError::Grpc)?;
        Ok(self.sender.send(bytes.into()))
    }

    /// Say there are no more messages; the server may still answer.
    pub fn finish(&self) -> bool {
        self.sender.finish()
    }
}

/// Follows a call that streams.
#[derive(Clone, Copy)]
pub(crate) struct Watch<'a> {
    pub live: &'a Live,
    pub outbox: &'a GrpcOutbox,
}

/// How to end a call early.
struct Limits<'a> {
    cancel: &'a CancellationToken,
    timeout: Duration,
}

impl Limits<'_> {
    /// `f`, unless the call is cancelled or the time runs out.
    async fn hold<T>(&self, f: impl Future<Output = Result<T, RunError>>) -> Result<T, RunError> {
        tokio::select! {
            () = self.cancel.cancelled() => Err(HttpError::Cancelled.into()),
            r = tokio::time::timeout(self.timeout, f) => {
                r.unwrap_or(Err(HttpError::Timeout.into()))
            }
        }
    }
}

/// Make the call. The second value is what it sent, as JSON, for showing.
///
/// A method that takes one message gets the first of the call's, or an empty
/// one. One that takes many gets all of them, unless someone watches: they
/// send them through [`Watch::outbox`].
pub(crate) async fn call(
    engine: &HttpEngine,
    request: &PreparedRequest,
    call: &GrpcCall,
    watch: Option<Watch<'_>>,
    cancel: &CancellationToken,
) -> (Result<HttpResponse, RunError>, PreparedBody) {
    let start = Instant::now();
    let limits = Limits {
        cancel,
        timeout: engine.timeout(request),
    };
    let method = match limits.hold(find_method(engine, request, call)).await {
        Ok(found) => found,
        Err(e) => return (Err(e), PreparedBody::None),
    };
    let (schema, method) = method;
    let kind = method.kind();
    let by_hand = watch.filter(|_| kind.client_streams());
    let messages: Vec<&str> = match (by_hand, kind.client_streams()) {
        (Some(_), _) => Vec::new(),
        (None, true) => call.messages.iter().map(String::as_str).collect(),
        (None, false) => vec![call.messages.first().map_or("", String::as_str)],
    };
    let sent = PreparedBody::Bytes(messages.join("\n").into_bytes());
    let mut encoded = Vec::new();
    for (ix, json) in messages.iter().enumerate() {
        match method.encode(json) {
            Ok(bytes) => encoded.push(Bytes::from(bytes)),
            Err(e) if messages.len() > 1 => {
                let e = RunError::Grpc(format!("message {}: {e}", ix + 1));
                return (Err(e), sent);
            }
            Err(e) => return (Err(e.into()), sent),
        }
    }
    let streams = kind.client_streams() || kind.server_streams();
    let watch = watch.filter(|_| streams);
    let own = GrpcSender::default();
    let messages = match by_hand {
        Some(w) => {
            let mut to = w.outbox.method.lock().unwrap_or_else(|e| e.into_inner());
            *to = Some(method.clone());
            w.outbox.sender.open()
        }
        None => own.open(),
    };
    for bytes in encoded {
        own.send(bytes);
    }
    own.finish();
    let (begun, told) = oneshot::channel();
    let body = GrpcBody::Many { messages, begun };
    let running = Running {
        request,
        schema: &schema,
        method: &method,
        watch,
        start,
    };
    let result = running.run(engine, body, told, &limits).await;
    if let Some(w) = by_hand {
        w.outbox.finish();
    }
    (result, sent)
}

struct Running<'a> {
    request: &'a PreparedRequest,
    schema: &'a Schema,
    method: &'a GrpcMethod,
    watch: Option<Watch<'a>>,
    start: Instant,
}

impl Running<'_> {
    async fn run(
        &self,
        engine: &HttpEngine,
        body: GrpcBody,
        told: oneshot::Receiver<()>,
        limits: &Limits<'_>,
    ) -> Result<HttpResponse, RunError> {
        let own_limit = self.request.timeout.is_some();
        let limits = Limits {
            timeout: limits.timeout + if own_limit { GRACE } else { Duration::ZERO },
            ..*limits
        };
        let answer = engine.open_grpc(self.request, body);
        let Some(watch) = self.watch else {
            return limits
                .hold(async { self.read(answer.await?, &mut Vec::new()).await })
                .await;
        };
        let tell = async |event| {
            let _ = watch.live.events.send(event).await;
        };
        let mut answer = Box::pin(answer);
        // Watched, a call lasts as long as it lasts, unless it has a limit of
        // its own; but it has to begin in time.
        let early = limits
            .hold(async {
                tokio::select! {
                    biased;
                    r = &mut answer => Ok(Some(r?)),
                    Ok(()) = told => Ok(None),
                }
            })
            .await?;
        tell(LiveEvent::Opened(Box::new(self.response(
            0,
            "",
            Vec::new(),
            Bytes::new(),
        ))))
        .await;
        let mut got = Vec::new();
        let rest = async {
            let answer = match early {
                Some(answer) => answer,
                None => answer.await?,
            };
            if answer.is_grpc {
                tell(LiveEvent::Headers(answer.headers.clone())).await;
            }
            self.read(answer, &mut got).await
        };
        let limited = async {
            if own_limit {
                return limits.hold(rest).await;
            }
            tokio::select! {
                () = limits.cancel.cancelled() => Err(HttpError::Cancelled.into()),
                r = rest => r,
            }
        };
        let ended = tokio::select! {
            r = limited => Some(r),
            () = watch.live.stop.cancelled() => None,
        };
        match ended {
            Some(r) => r,
            None => {
                tell(LiveEvent::Ended { by_server: false }).await;
                let status = GrpcStatus {
                    code: 1,
                    ..GrpcStatus::default()
                };
                Ok(self.finished(Vec::new(), status, got))
            }
        }
    }

    /// Read the answer to its end, its messages into `got`.
    async fn read(
        &self,
        mut answer: GrpcAnswer,
        got: &mut Vec<String>,
    ) -> Result<HttpResponse, RunError> {
        if !answer.is_grpc {
            let (status, reason) = (answer.http_status, answer.http_reason.clone());
            let headers = std::mem::take(&mut answer.headers);
            let body = answer.other_body().await?;
            return Ok(self.response(status, &reason, headers, body));
        }
        let mut size = 0;
        while let Some(bytes) = answer.message().await? {
            let json = self.method.decode(&bytes)?;
            if let Some(watch) = self.watch {
                let event = LiveEvent::Message(json.clone());
                let _ = watch.live.events.send(event).await;
            }
            size += json.len();
            // The start of a very long stream is kept, as of any other.
            if size <= MAX_STREAM_BODY || got.is_empty() {
                got.push(json);
            }
        }
        let headers = std::mem::take(&mut answer.headers);
        Ok(self.finished(headers, answer.status(), std::mem::take(got)))
    }

    /// The response of a call that ended with `status`.
    fn finished(
        &self,
        mut headers: Vec<(String, String)>,
        status: GrpcStatus,
        mut got: Vec<String>,
    ) -> HttpResponse {
        headers.extend(status.trailers);
        for (name, value) in &mut headers {
            // Sent percent-encoded.
            if name == "grpc-message" {
                value.clone_from(&status.message);
            }
        }
        let reason = code_name(status.code).unwrap_or("");
        let failed = status.code != 0;
        let body = if failed && got.is_empty() {
            let details = status.details.as_deref();
            let details = details.map(|d| error_details(self.schema, d));
            json!({
                "code": status.code,
                "status": reason,
                "message": status.message,
                "details": details.unwrap_or_default(),
            })
            .to_string()
        } else if self.method.kind().server_streams() {
            format!("[{}]", got.join(","))
        } else {
            got.pop().unwrap_or_default()
        };
        self.response(status.code, reason, headers, body.into())
    }

    fn response(
        &self,
        status: u16,
        reason: &str,
        headers: Vec<(String, String)>,
        body: Bytes,
    ) -> HttpResponse {
        HttpResponse {
            status,
            reason: reason.to_owned(),
            headers,
            body,
            elapsed: self.start.elapsed(),
            final_url: self.request.url.clone(),
            redirects: Vec::new(),
        }
    }
}

/// The method `call` names and the schema it is in.
async fn find_method(
    engine: &HttpEngine,
    request: &PreparedRequest,
    call: &GrpcCall,
) -> Result<(Arc<Schema>, GrpcMethod), RunError> {
    if !call.protos.is_empty() {
        let schema = compile(call).await?;
        let method = schema.method(&call.method)?;
        return Ok((schema, method));
    }
    if let Some(schema) = known_grpc_schema(&call.base)
        && let Ok(method) = schema.method(&call.method)
    {
        return Ok((schema, method));
    }
    // Not asked yet, or before the server got this method.
    let schema = reflect(engine, request, &call.base).await?;
    let method = schema.method(&call.method)?;
    Ok((schema, method))
}

/// The schema `call`'s method is looked for in, read or asked for anew.
pub(crate) async fn fetch_schema(
    engine: &HttpEngine,
    request: &PreparedRequest,
    call: &GrpcCall,
    cancel: &CancellationToken,
) -> Result<Arc<Schema>, RunError> {
    let limits = Limits {
        cancel,
        timeout: engine.timeout(request),
    };
    let fetch = async {
        if call.protos.is_empty() {
            reflect(engine, request, &call.base).await
        } else {
            compile(call).await
        }
    };
    limits.hold(fetch).await
}

async fn compile(call: &GrpcCall) -> Result<Arc<Schema>, RunError> {
    let call = call.clone();
    let work =
        move || Schema::from_files(&call.protos, &call.import_paths, &call.root).map(Arc::new);
    match tokio::task::spawn_blocking(work).await {
        Ok(schema) => Ok(schema?),
        Err(e) => Err(RunError::Grpc(e.to_string())),
    }
}

/// Ask the server for its services, with the metadata of `request`.
async fn reflect(
    engine: &HttpEngine,
    request: &PreparedRequest,
    base: &str,
) -> Result<Arc<Schema>, RunError> {
    let mut refusal = None;
    for method in REFLECTION_METHODS {
        let request = PreparedRequest {
            url: format!("{base}/{method}"),
            ..request.clone()
        };
        match reflect_with(engine, &request).await? {
            Ok(schema) => {
                let schema = Arc::new(schema);
                keep_grpc_schema(base, Arc::clone(&schema));
                return Ok(schema);
            }
            // The first refusal is of the version servers have by now.
            Err(why) => refusal = refusal.or(why),
        }
    }
    Err(RunError::Grpc(refusal.unwrap_or_else(|| {
        "the server doesn't offer reflection: add the .proto files that describe it".into()
    })))
}

/// Ask by one version of the protocol. The inner error is for one the server
/// doesn't have, with what it said when it didn't say just that.
async fn reflect_with(
    engine: &HttpEngine,
    request: &PreparedRequest,
) -> Result<Result<Schema, Option<String>>, RunError> {
    let mut session = Reflection::default();
    let sender = GrpcSender::default();
    let messages = sender.open();
    let (begun, _) = oneshot::channel();
    // The first question goes along: a server may answer nothing before it.
    if let Some(ask) = session.next() {
        sender.send(ask.into());
    }
    let mut answer = engine
        .open_grpc(request, GrpcBody::Many { messages, begun })
        .await?;
    if !answer.is_grpc {
        let status = format!("{} {}", answer.http_status, answer.http_reason);
        let status = status.trim_end();
        return Ok(Err(Some(format!(
            "the server didn't answer in gRPC: {status}. If it has no reflection, \
             add the .proto files that describe it"
        ))));
    }
    loop {
        let Some(bytes) = answer.message().await? else {
            let status = answer.status();
            return match status.code {
                UNIMPLEMENTED => Ok(Err(None)),
                _ => Err(RunError::Grpc(format!(
                    "the server refused reflection: {}",
                    status_text(status.code, &status.message)
                ))),
            };
        };
        session.answer(&bytes)?;
        match session.next() {
            Some(ask) => {
                sender.send(ask.into());
            }
            None => {
                sender.finish();
                // To the end, so that the connection can be used again.
                while let Ok(Some(_)) = answer.message().await {}
                return Ok(Ok(session.finish()?));
            }
        }
    }
}

/// `5 NOT_FOUND · no such thing`.
pub fn status_text(code: u16, message: &str) -> String {
    let mut text = code.to_string();
    if let Some(name) = code_name(code) {
        text.push_str(&format!(" {name}"));
    }
    if !message.is_empty() {
        text.push_str(&format!(" · {message}"));
    }
    text
}

impl From<SchemaError> for RunError {
    fn from(e: SchemaError) -> RunError {
        RunError::Grpc(e.to_string())
    }
}
