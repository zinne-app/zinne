//! The data a phase takes in and hands back.

use std::sync::Arc;
use std::time::Duration;

use indexmap::IndexMap;
use zinne_core::collection::Collection;
use zinne_core::model::Request;
use zinne_core::runtime::RuntimeVars;

/// Per-script timeout (D1).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
/// QuickJS heap limit per phase (D1).
pub const DEFAULT_MEMORY_BYTES: usize = 64 * 1024 * 1024;
/// JS stack limit, well under a tokio blocking thread's stack (R4).
pub const MAX_STACK_BYTES: usize = 512 * 1024;
/// Console capture limits per run (R8): `ScriptReport::absorb` enforces them
/// across both phases. `run_phase` also applies them to its own phase, as a
/// bound on work.
pub const MAX_CONSOLE_ENTRIES: usize = 5_000;
pub const MAX_ENTRY_BYTES: usize = 64 * 1024;
pub const MAX_CONSOLE_BYTES: usize = 1024 * 1024;
/// `pm.sendRequest` calls per phase; later calls get `err` and aren't sent.
pub const MAX_SEND_REQUESTS: usize = 20;
/// What a `ScriptExchange` shows for `Authorization`, `Proxy-Authorization`
/// and `Cookie` values; equals `zinne_workspace::sent_mask::MASK`.
pub const REDACTED: &str = "••••••";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub timeout: Duration,
    pub memory_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            timeout: DEFAULT_TIMEOUT,
            memory_bytes: DEFAULT_MEMORY_BYTES,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Phase {
    Pre,
    Post,
}

/// `origin`: "collection", a folder's name, or "request".
#[derive(Clone, Debug, PartialEq)]
pub struct Script {
    pub origin: String,
    pub code: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScriptResponse {
    pub status: u16,
    pub reason: String,
    pub headers: Vec<(String, String)>,
    pub body: bytes::Bytes,
    pub elapsed: Duration,
}

/// A `pm.sendRequest` call, normalised and with `{{var}}`s resolved.
#[derive(Clone, Debug, PartialEq)]
pub struct ScriptHttpRequest {
    /// Upper-case.
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: ScriptBody,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ScriptBody {
    None,
    Text(String),
    /// `application/x-www-form-urlencoded` fields.
    Form(Vec<(String, String)>),
    /// Text parts of a `multipart/form-data` body.
    Multipart(Vec<(String, String)>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScriptHttpResponse {
    pub status: u16,
    pub reason: String,
    pub headers: Vec<(String, String)>,
    pub body: bytes::Bytes,
    pub elapsed: Duration,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ScriptHttpError {
    Cancelled,
    /// The transport error's text, handed to the callback as `err.message`.
    Failed(String),
}

/// Sends one script call, blocking until it is answered or fails.
pub type ScriptSender =
    Arc<dyn Fn(ScriptHttpRequest) -> Result<ScriptHttpResponse, ScriptHttpError> + Send + Sync>;

/// One script call as the user sees it afterwards (Timeline, history).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ScriptExchange {
    pub phase: Phase,
    pub origin: String,
    pub method: String,
    pub url: String,
    /// Auth and cookie header values are `REDACTED`.
    pub headers: Vec<(String, String)>,
    pub outcome: Result<ExchangeStatus, String>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ExchangeStatus {
    pub status: u16,
    pub reason: String,
    pub elapsed: Duration,
}

/// The variable layers a phase starts from (R6).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Vars {
    pub env_name: Option<String>,
    pub local: IndexMap<String, String>,
    pub runtime_env: IndexMap<String, String>,
    pub runtime_collection: IndexMap<String, String>,
    pub secrets: IndexMap<String, String>,
    pub environment: IndexMap<String, String>,
    pub collection: IndexMap<String, String>,
    /// The current data row, typed. Sits between `local` and `runtime_env`.
    pub data: IndexMap<String, serde_json::Value>,
}

impl Vars {
    /// `self` plus the data row (typed); `from_layers` itself keeps `data` empty.
    pub fn with_data(mut self, row: Option<&zinne_core::data_file::DataRow>) -> Vars {
        self.data = row.map(|r| r.0.clone()).unwrap_or_default();
        self
    }

    /// The same layers `VarContext::new(c, env, runtime).with_locals(local)`
    /// reads, copied so a phase can run off-thread.
    pub fn from_layers(
        c: &Collection,
        env: Option<&str>,
        runtime: &RuntimeVars,
        local: &IndexMap<String, String>,
    ) -> Vars {
        let owned = |m: Option<&IndexMap<String, String>>| m.cloned().unwrap_or_default();
        Vars {
            env_name: env.map(str::to_owned),
            local: local.clone(),
            runtime_env: owned(env.and_then(|e| runtime.env_vars(e))),
            runtime_collection: runtime.collection.clone(),
            secrets: owned(env.and_then(|e| c.secrets.get(e))),
            environment: owned(
                env.and_then(|e| c.environments.iter().find(|x| x.name == e))
                    .map(|x| &x.vars),
            ),
            collection: c.meta.vars.clone(),
            data: IndexMap::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VarTarget {
    Env,
    Collection,
    Local,
}

/// `value: None` unsets. `Env` means the active environment's runtime set (the caller maps it, R6).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VarOp {
    pub target: VarTarget,
    pub name: String,
    pub value: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ConsoleLevel {
    Log,
    Info,
    Warn,
    Error,
    Debug,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ConsoleEntry {
    pub phase: Phase,
    pub origin: String,
    pub level: ConsoleLevel,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum TestOutcome {
    Passed,
    Failed(String),
    Skipped,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TestResult {
    pub phase: Phase,
    pub origin: String,
    pub name: String,
    pub outcome: TestOutcome,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FailureKind {
    Error,
    Timeout,
    OutOfMemory,
    Cancelled,
    Skipped,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ScriptFailure {
    pub phase: Phase,
    pub origin: String,
    pub kind: FailureKind,
    pub message: String,
}

pub type CancelCheck = Arc<dyn Fn() -> bool + Send + Sync>;

/// Which iteration of a run a phase belongs to; a plain Send is `{0, 1}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Iteration {
    pub index: usize,
    pub count: usize,
}

impl Default for Iteration {
    fn default() -> Self {
        Iteration { index: 0, count: 1 }
    }
}

pub struct PhaseInput {
    pub phase: Phase,
    pub scripts: Vec<Script>,
    pub request: Request,
    pub response: Option<ScriptResponse>,
    pub vars: Vars,
    pub limits: Limits,
    pub cancelled: CancelCheck,
    pub iteration: Iteration,
    /// How `pm.sendRequest` reaches the network; `None` makes it throw.
    pub sender: Option<ScriptSender>,
}

/// What `pm.setNextRequest` asked for: a request by name, or `null` to stop.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum NextRequest {
    Name(String),
    Stop,
}

#[derive(Clone, Debug)]
pub struct PhaseOutput {
    pub request: Request,
    pub ops: Vec<VarOp>,
    pub tests: Vec<TestResult>,
    pub failures: Vec<ScriptFailure>,
    pub console: Vec<ConsoleEntry>,
    /// Console messages this phase dropped past the limits. When non-zero,
    /// the last `console` entry is the `Warn` that says so.
    pub console_dropped: usize,
    pub cancelled: bool,
    /// The last `pm.setNextRequest` call this phase; `None` when not called.
    pub next_request: Option<NextRequest>,
    /// This phase's `pm.sendRequest` calls that reached the sender, in order.
    pub exchanges: Vec<ScriptExchange>,
}

/// The `Warn` entry text after `n` console messages were dropped (R8).
pub(crate) fn dropped_text(n: usize) -> String {
    format!("… {n} more console messages dropped")
}

/// The result lists of a run, concatenated phase after phase.
/// The console keeps the R8 limits for the whole run.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ScriptReport {
    pub tests: Vec<TestResult>,
    pub failures: Vec<ScriptFailure>,
    pub console: Vec<ConsoleEntry>,
    /// Console messages dropped so far in the run. When non-zero, the last
    /// `console` entry is the one `Warn` that says so.
    pub console_dropped: usize,
    /// The `pm.sendRequest` calls of both phases.
    #[serde(default)]
    pub requests: Vec<ScriptExchange>,
}

impl ScriptReport {
    pub fn absorb(&mut self, out: &PhaseOutput) {
        self.tests.extend_from_slice(&out.tests);
        self.failures.extend_from_slice(&out.failures);
        self.requests.extend_from_slice(&out.exchanges);

        // Both the phase's and our own trailing Warn are rebuilt as one.
        let mut entries = out.console.as_slice();
        let mut warn_at = None;
        if out.console_dropped > 0
            && let Some((last, rest)) = entries.split_last()
        {
            warn_at = Some(last);
            entries = rest;
        }
        let previous = (self.console_dropped > 0)
            .then(|| self.console.pop())
            .flatten();
        let mut bytes: usize = self.console.iter().map(|e| e.text.len()).sum();
        for entry in entries {
            if self.console_dropped > 0
                || self.console.len() >= MAX_CONSOLE_ENTRIES
                || bytes + entry.text.len() > MAX_CONSOLE_BYTES
            {
                self.console_dropped += 1;
                continue;
            }
            bytes += entry.text.len();
            self.console.push(entry.clone());
        }
        self.console_dropped += out.console_dropped;
        if self.console_dropped > 0 {
            let at = warn_at.or(out.console.last()).or(previous.as_ref());
            if let Some(at) = at {
                self.console.push(ConsoleEntry {
                    phase: at.phase,
                    origin: at.origin.clone(),
                    level: ConsoleLevel::Warn,
                    text: dropped_text(self.console_dropped),
                });
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.tests.is_empty() && self.failures.is_empty() && self.console.is_empty()
    }
}
