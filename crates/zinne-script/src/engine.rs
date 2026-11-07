//! The QuickJS sandbox: one runtime and context per phase (R3), limits and
//! failure mapping (R4), console capture (R8).

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use rquickjs::context::EvalOptions;
use rquickjs::convert::Coerced;
use rquickjs::function::Opt;
use rquickjs::{Context, Ctx, Exception, Function, Persistent, Runtime, Value};

use zinne_core::model::Request;

use crate::bridge::{self, Bridge};
use crate::crypto;
use crate::send::{self, Next};
use crate::types::*;

const BOOTSTRAP: &str = include_str!("../js/bootstrap.js");
const EXPECT: &str = include_str!("../js/expect.js");
const CRYPTO: &str = include_str!("../js/crypto.js");

/// Why the interrupt handler stopped the script.
const RUNNING: u8 = 0;
const TIMED_OUT: u8 = 1;
const CANCELLED: u8 = 2;

/// Shared with the interrupt handler, which QuickJS calls periodically
/// while JS runs, including inside `try` blocks (interrupts are uncatchable).
struct Guard {
    start: Instant,
    /// Nanoseconds after `start`.
    deadline: AtomicU64,
    stop: AtomicU8,
    cancelled: CancelCheck,
}

impl Guard {
    fn new(cancelled: CancelCheck) -> Self {
        Guard {
            start: Instant::now(),
            deadline: AtomicU64::new(u64::MAX),
            stop: AtomicU8::new(RUNNING),
            cancelled,
        }
    }

    /// Start a fresh deadline `timeout` from now.
    fn arm(&self, timeout: Duration) {
        let at = self.start.elapsed().saturating_add(timeout);
        let nanos = u64::try_from(at.as_nanos()).unwrap_or(u64::MAX);
        self.deadline.store(nanos, Ordering::Relaxed);
    }

    /// Move the current deadline `by` later (saturating), so time spent
    /// outside JS, such as a network wait, isn't script time.
    fn extend(&self, by: Duration) {
        let by = u64::try_from(by.as_nanos()).unwrap_or(u64::MAX);
        // Only the host thread writes the deadline; the handler just reads it.
        let at = self.deadline.load(Ordering::Relaxed).saturating_add(by);
        self.deadline.store(at, Ordering::Relaxed);
    }

    /// True once the script must stop; records why.
    fn should_stop(&self) -> bool {
        if self.stop.load(Ordering::Relaxed) != RUNNING {
            return true;
        }
        let reason = if (self.cancelled)() {
            CANCELLED
        } else if self.start.elapsed().as_nanos()
            > u128::from(self.deadline.load(Ordering::Relaxed))
        {
            TIMED_OUT
        } else {
            return false;
        };
        self.stop.store(reason, Ordering::Relaxed);
        true
    }

    fn reason(&self) -> u8 {
        self.stop.load(Ordering::Relaxed)
    }
}

/// Console capture with the R8 limits.
struct Console {
    phase: Phase,
    origin: String,
    entries: Vec<ConsoleEntry>,
    bytes: usize,
    dropped: usize,
}

impl Console {
    fn new(phase: Phase) -> Self {
        Console {
            phase,
            origin: String::new(),
            entries: Vec::new(),
            bytes: 0,
            dropped: 0,
        }
    }

    fn push(&mut self, level: ConsoleLevel, text: String) {
        let text = truncate_entry(text);
        if self.dropped > 0
            || self.entries.len() >= MAX_CONSOLE_ENTRIES
            || self.bytes + text.len() > MAX_CONSOLE_BYTES
        {
            self.dropped += 1;
            return;
        }
        self.bytes += text.len();
        self.entries.push(ConsoleEntry {
            phase: self.phase,
            origin: self.origin.clone(),
            level,
            text,
        });
    }

    /// The entries, ending with a `Warn` when messages were dropped, and the dropped count.
    fn finish(&mut self) -> (Vec<ConsoleEntry>, usize) {
        let mut entries = std::mem::take(&mut self.entries);
        if self.dropped > 0 {
            entries.push(ConsoleEntry {
                phase: self.phase,
                origin: self.origin.clone(),
                level: ConsoleLevel::Warn,
                text: dropped_text(self.dropped),
            });
        }
        (entries, self.dropped)
    }
}

const TRUNCATED: &str = "… (truncated)";

fn truncate_entry(mut text: String) -> String {
    if text.len() > MAX_ENTRY_BYTES {
        let mut cut = MAX_ENTRY_BYTES;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
        text.push_str(TRUNCATED);
    }
    text
}

fn console_level(name: &str) -> ConsoleLevel {
    match name {
        "info" => ConsoleLevel::Info,
        "warn" => ConsoleLevel::Warn,
        "error" => ConsoleLevel::Error,
        "debug" => ConsoleLevel::Debug,
        _ => ConsoleLevel::Log,
    }
}

/// State the host functions share with `run_phase`.
struct Host {
    console: RefCell<Console>,
    /// Rejected promises with no handler yet, from the rejection tracker.
    /// Must be empty before the runtime drops (`Sandbox`'s `Drop`).
    rejections: RefCell<Vec<Rejection>>,
}

struct Rejection {
    promise: Persistent<Value<'static>>,
    reason: Persistent<Value<'static>>,
}

/// Track unhandled rejections: an error thrown in an `async` function or a
/// `then` callback fails its script like a synchronous throw (D1).
fn track_rejections(runtime: &Runtime, host: &Rc<Host>) {
    let h = host.clone();
    runtime.set_host_promise_rejection_tracker(Some(Box::new(
        move |ctx, promise, reason, is_handled| {
            let promise = Persistent::save(&ctx, promise);
            let mut list = h.rejections.borrow_mut();
            if is_handled {
                list.retain(|r| r.promise != promise);
            } else {
                let reason = Persistent::save(&ctx, reason);
                list.push(Rejection { promise, reason });
            }
        },
    )));
}

/// Every `__rc_*` host function the bootstrap uses, installed in one place.
fn install_host<'js>(ctx: &Ctx<'js>, host: &Rc<Host>) -> rquickjs::Result<()> {
    let globals = ctx.globals();
    let h = host.clone();
    globals.set(
        "__rc_console",
        Function::new(ctx.clone(), move |level: String, text: String| {
            h.console.borrow_mut().push(console_level(&level), text);
        })?,
    )?;
    globals.set(
        "__rc_hash",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>,
             alg: String,
             msg_hex: String,
             key_hex: Opt<String>|
             -> rquickjs::Result<String> {
                let bad = |what: &str| Exception::throw_type(&ctx, what);
                let msg = crypto::hex_decode(&msg_hex).ok_or_else(|| bad("invalid hex message"))?;
                let key = match key_hex.0 {
                    Some(k) => Some(crypto::hex_decode(&k).ok_or_else(|| bad("invalid hex key"))?),
                    None => None,
                };
                crypto::digest(&alg, &msg, key.as_deref())
                    .map(|d| crypto::hex_encode(&d))
                    .ok_or_else(|| bad(&format!("unsupported algorithm {alg}")))
            },
        )?,
    )?;
    Ok(())
}

/// Each script runs as `WRAP_START + code + WRAP_END` (R3): on the same first
/// line, so error lines match the editor; in a function, so `const` names in
/// two scripts don't clash and a top-level `return` works.
const WRAP_START: &str = "(function () {";
const WRAP_END: &str = "\n})();";

/// Hide the wrapper from a QuickJS stack: drop its call frame
/// (`at <eval> (request.js:4:1)`), show its own frame as `at request.js:3:1`,
/// and shift first-line columns back by the wrapper's prefix.
fn clean_stack(stack: &str, file: &str) -> String {
    let mut lines: Vec<String> = stack
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| shift_first_line_column(l, file))
        .collect();
    let wrapper_call = format!("at <eval> ({file}:");
    if lines
        .last()
        .is_some_and(|l| l.trim_start().starts_with(&wrapper_call))
    {
        lines.pop();
        let wrapper_frame = format!("at <anonymous> ({file}:");
        if let Some(last) = lines.last_mut()
            && let Some(at) = last.find(&wrapper_frame)
        {
            let location = last[at + "at <anonymous> (".len()..].trim_end_matches(')');
            *last = format!("{}at {location}", &last[..at]);
        }
    }
    lines.join("\n")
}

fn shift_first_line_column(line: &str, file: &str) -> String {
    // Anchored on `(`, so `p.js` doesn't match inside `bootstrap.js`.
    let marker = format!("({file}:1:");
    let Some(at) = line.find(&marker) else {
        return line.to_owned();
    };
    let start = at + marker.len();
    let digits = line[start..].bytes().take_while(u8::is_ascii_digit).count();
    let Ok(col) = line[start..start + digits].parse::<usize>() else {
        return line.to_owned();
    };
    let col = col.saturating_sub(WRAP_START.len()).max(1);
    format!("{}{col}{}", &line[..start], &line[start + digits..])
}

/// What ended a whole phase (R4).
#[derive(Clone, Copy)]
enum Stop {
    Timeout,
    OutOfMemory,
    Cancelled,
}

impl Stop {
    fn skip_message(self) -> &'static str {
        match self {
            Stop::Timeout => "skipped: an earlier script timed out",
            Stop::OutOfMemory => "skipped: an earlier script ran out of memory",
            Stop::Cancelled => "skipped: an earlier script was cancelled",
        }
    }
}

fn duration_text(d: Duration) -> String {
    if d < Duration::from_secs(1) {
        format!("{} ms", d.as_millis())
    } else {
        format!("{} s", d.as_secs_f64())
    }
}

/// One phase's sandbox. Field order matters: the context drops before the runtime.
struct Sandbox {
    context: Context,
    runtime: Runtime,
    host: Rc<Host>,
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        // Persistent values must not outlive the runtime.
        self.host.rejections.borrow_mut().clear();
    }
}

impl Sandbox {
    fn new(
        limits: Limits,
        guard: &Arc<Guard>,
        host: &Rc<Host>,
        bridge: &Rc<Bridge>,
        input_json: String,
    ) -> rquickjs::Result<Self> {
        let runtime = Runtime::new()?;
        runtime.set_memory_limit(limits.memory_bytes);
        runtime.set_max_stack_size(MAX_STACK_BYTES);
        let g = guard.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || g.should_stop())));
        track_rejections(&runtime, host);
        let context = Context::full(&runtime)?;
        context.with(|ctx| -> rquickjs::Result<()> {
            install_host(&ctx, host)?;
            bridge::install(&ctx, bridge)?;
            ctx.globals().set("__rc_input", input_json)?;
            let mut opts = EvalOptions::default();
            opts.filename = Some("bootstrap.js".into());
            ctx.eval_with_options::<(), _>(BOOTSTRAP, opts)?;
            let mut opts = EvalOptions::default();
            opts.filename = Some("expect.js".into());
            ctx.eval_with_options::<(), _>(EXPECT, opts)?;
            let mut opts = EvalOptions::default();
            opts.filename = Some("crypto.js".into());
            ctx.eval_with_options::<(), _>(CRYPTO, opts)
        })?;
        Ok(Sandbox {
            context,
            runtime,
            host: host.clone(),
        })
    }

    /// Run one script, then its promise jobs and its queued `pm.sendRequest`
    /// calls (§4.3). The top-level code gets its own `limits.timeout`; the
    /// jobs, callbacks and their jobs share a second one, which each call's
    /// network wait extends, so only JS time counts. Returns its failures:
    /// thrown errors, then unhandled rejections; or the one failure that
    /// ends the phase.
    fn run(
        &self,
        script: &Script,
        limits: Limits,
        guard: &Guard,
        sender: Option<&ScriptSender>,
        bridge: &Bridge,
    ) -> Vec<(FailureKind, String)> {
        guard.arm(limits.timeout);
        let evaluated = self.context.with(|ctx| {
            let source = format!("{WRAP_START}{}{WRAP_END}", script.code);
            let mut opts = EvalOptions::default();
            opts.strict = false;
            opts.filename = Some(format!("{}.js", script.origin));
            ctx.eval_with_options::<(), _>(source, opts)
                .map_err(|e| fault(&ctx, &script.origin, e, limits, guard))
        });
        let mut failures = Vec::new();
        match evaluated {
            Err(e) if e.0 != FailureKind::Error => return vec![e],
            Err(e) => failures.push(e),
            Ok(()) => {}
        }
        guard.arm(limits.timeout);
        if let Err(e) = self.run_jobs(&script.origin, limits, guard) {
            if e.0 != FailureKind::Error {
                return vec![e];
            }
            failures.push(e);
        }
        if let Some(sender) = sender
            && let Err(e) = self.drain(&script.origin, limits, guard, sender, bridge, &mut failures)
        {
            return vec![e];
        }
        let rejections = std::mem::take(&mut *self.host.rejections.borrow_mut());
        for r in rejections {
            let failure = self.context.with(|ctx| {
                let failure = match r.reason.restore(&ctx) {
                    Ok(reason) => thrown_fault(&ctx, &script.origin, reason),
                    Err(e) => (FailureKind::Error, e.to_string()),
                };
                // Reading the reason runs its getters, which the guard may
                // have interrupted: that is the failure, as in `fault`.
                stop_fault(limits, guard).unwrap_or(failure)
            });
            if failure.0 != FailureKind::Error {
                return vec![failure];
            }
            failures.push(failure);
        }
        failures
    }

    /// Send the script's queued calls in FIFO order, each followed by its
    /// callback and the promise jobs it started; calls queued meanwhile join
    /// the back of the queue. A throwing callback adds a failure to
    /// `failures` and the rest still run; `Err` ends the phase. The time
    /// spent in the sender moves the deadline forward, and a cancelled call
    /// ends the phase without calling its callback.
    fn drain(
        &self,
        origin: &str,
        limits: Limits,
        guard: &Guard,
        sender: &ScriptSender,
        bridge: &Bridge,
        failures: &mut Vec<(FailureKind, String)>,
    ) -> Result<(), (FailureKind, String)> {
        let mut keep = |e: (FailureKind, String)| {
            if e.0 != FailureKind::Error {
                return Err(e);
            }
            failures.push(e);
            Ok(())
        };
        loop {
            if guard.should_stop() {
                return Err(stop_fault(limits, guard).expect("stop reason is set"));
            }
            let next = self.context.with(|ctx| {
                ctx.globals()
                    .get::<_, Function>("__rc_send_next")
                    .and_then(|next| next.call::<_, Option<String>>(()))
                    .map_err(|e| fault(&ctx, origin, e, limits, guard))
            });
            let next = match next {
                // The bootstrap counts calls too, but a script can replace
                // `__rc_send_next`: the cap on what is sent holds here.
                Ok(Some(_)) if bridge.exchanges.borrow().len() >= MAX_SEND_REQUESTS => {
                    Next::Error(send::limit_text())
                }
                Ok(Some(text)) => send::parse_next(&text),
                Ok(None) => return Ok(()),
                // The queue can't be read: stop draining it.
                Err(e) => return keep(e),
            };
            let (request, result) = match next {
                Next::Request(request) => {
                    let started = Instant::now();
                    let sent = sender(request.clone());
                    guard.extend(started.elapsed());
                    let (result, cancelled) = match sent {
                        Ok(response) => (Ok(response), false),
                        Err(ScriptHttpError::Failed(e)) => (Err(e), false),
                        Err(ScriptHttpError::Cancelled) => (Err("cancelled".to_string()), true),
                    };
                    // The call happened, even if it was cut short.
                    bridge.exchanges.borrow_mut().push(send::exchange(
                        bridge.phase(),
                        origin,
                        &request,
                        &result,
                    ));
                    if cancelled {
                        return Err((FailureKind::Cancelled, "cancelled".into()));
                    }
                    (Some(request), result)
                }
                Next::Error(e) => (None, Err(e)),
            };
            if let Err(e) = &result {
                let text = send::failed_text(request.as_ref(), e);
                self.host
                    .console
                    .borrow_mut()
                    .push(ConsoleLevel::Warn, text);
            }
            let done = send::done_json(&result);
            drop(result);
            let called = self.context.with(|ctx| {
                ctx.globals()
                    .get::<_, Function>("__rc_send_done")
                    .and_then(|f| f.call::<_, ()>((done,)))
                    .map_err(|e| fault(&ctx, origin, e, limits, guard))
            });
            if let Err(e) = called {
                keep(e)?;
            }
            if let Err(e) = self.run_jobs(origin, limits, guard) {
                keep(e)?;
            }
        }
    }

    /// After a script: read back the request and the legacy tests through
    /// `__rc_take()`. In the pre phase, returns the request as it stands now.
    fn take(
        &self,
        bridge: &Bridge,
        origin: &str,
        limits: Limits,
        guard: &Guard,
    ) -> Result<Option<Request>, (FailureKind, String)> {
        guard.arm(limits.timeout);
        let taken = self.context.with(|ctx| {
            let taken = ctx
                .globals()
                .get::<_, Function>("__rc_take")
                .and_then(|take| take.call::<_, Value>(()))
                .and_then(|value| ctx.json_stringify(value))
                .and_then(|text| text.map(|t| t.to_string()).transpose());
            taken.map_err(|e| fault(&ctx, origin, e, limits, guard))
        })?;
        Ok(taken.and_then(|text| bridge.take(&text)))
    }

    fn run_jobs(
        &self,
        origin: &str,
        limits: Limits,
        guard: &Guard,
    ) -> Result<(), (FailureKind, String)> {
        loop {
            if guard.should_stop() {
                return Err(stop_fault(limits, guard).expect("stop reason is set"));
            }
            match self.runtime.execute_pending_job() {
                Ok(true) => {}
                Ok(false) => return Ok(()),
                Err(job) => {
                    return Err(job.0.with(|ctx| {
                        fault(&ctx, origin, rquickjs::Error::Exception, limits, guard)
                    }));
                }
            }
        }
    }
}

/// The failure an interrupt stands for, if the guard fired.
fn stop_fault(limits: Limits, guard: &Guard) -> Option<(FailureKind, String)> {
    match guard.reason() {
        TIMED_OUT => Some((
            FailureKind::Timeout,
            format!("timed out after {}", duration_text(limits.timeout)),
        )),
        CANCELLED => Some((FailureKind::Cancelled, "cancelled".into())),
        _ => None,
    }
}

/// Map an evaluation error to a failure (R4).
fn fault(
    ctx: &Ctx<'_>,
    origin: &str,
    err: rquickjs::Error,
    limits: Limits,
    guard: &Guard,
) -> (FailureKind, String) {
    let thrown = match err {
        rquickjs::Error::Exception => Some(ctx.catch()),
        _ => None,
    };
    if let Some(stop) = stop_fault(limits, guard) {
        return stop;
    }
    match thrown {
        None if matches!(err, rquickjs::Error::Allocation) => out_of_memory(),
        None => (FailureKind::Error, err.to_string()),
        Some(value) => thrown_fault(ctx, origin, value),
    }
}

/// QuickJS's own `InternalError: out of memory`.
fn is_out_of_memory(value: &Value<'_>) -> bool {
    let Some(obj) = value.as_object().filter(|o| o.is_error()) else {
        return false;
    };
    let field = |key: &str| obj.get::<_, String>(key).ok();
    field("message").as_deref() == Some("out of memory")
        && field("name").as_deref() == Some("InternalError")
}

fn out_of_memory() -> (FailureKind, String) {
    (FailureKind::OutOfMemory, "out of memory".to_string())
}

/// Map a thrown value (or rejection reason) to a failure.
fn thrown_fault(ctx: &Ctx<'_>, origin: &str, value: Value<'_>) -> (FailureKind, String) {
    let Some(thrown) = describe(ctx, &value) else {
        // The heap is too full to even read the error.
        return out_of_memory();
    };
    if thrown.message == "out of memory" && thrown.name.as_deref() == Some("InternalError") {
        return out_of_memory();
    }
    (FailureKind::Error, thrown.text(&format!("{origin}.js")))
}

struct Thrown {
    name: Option<String>,
    message: String,
    stack: String,
}

impl Thrown {
    /// `TypeError: x` plus the stack lines of the script `file`.
    fn text(&self, file: &str) -> String {
        let mut text = match (&self.name, self.message.is_empty()) {
            (Some(name), false) => format!("{name}: {}", self.message),
            (Some(name), true) => name.clone(),
            (None, _) => self.message.clone(),
        };
        let stack = clean_stack(&self.stack, file);
        if !stack.is_empty() {
            text.push('\n');
            text.push_str(&stack);
        }
        text
    }
}

/// `None` when the value can't be read for lack of memory.
fn describe(ctx: &Ctx<'_>, value: &Value<'_>) -> Option<Thrown> {
    if let Some(obj) = value.as_object().filter(|o| o.is_error()) {
        // A field that can't be read (a throwing getter) is left out; only
        // running out of memory makes the whole value unreadable.
        let get = |key: &str| match obj.get::<_, Option<Coerced<String>>>(key) {
            Ok(v) => Some(v.map(|c| c.0)),
            Err(rquickjs::Error::Allocation) => None,
            Err(_) => {
                let thrown = ctx.catch();
                (!is_out_of_memory(&thrown)).then_some(None)
            }
        };
        return Some(Thrown {
            name: get("name")?,
            message: get("message")?.unwrap_or_default(),
            stack: get("stack")?.unwrap_or_default(),
        });
    }
    let message = match value.get::<Coerced<String>>() {
        Ok(c) => c.0,
        Err(rquickjs::Error::Allocation) => return None,
        Err(_) => {
            ctx.catch();
            "an exception was thrown".into()
        }
    };
    Some(Thrown {
        name: None,
        message,
        stack: String::new(),
    })
}

/// Blocking. Empty `scripts` returns at once with `request` unchanged and no runtime created.
pub fn run_phase(input: PhaseInput) -> PhaseOutput {
    if input.scripts.is_empty() {
        return PhaseOutput {
            request: input.request,
            ops: Vec::new(),
            tests: Vec::new(),
            failures: Vec::new(),
            console: Vec::new(),
            console_dropped: 0,
            cancelled: false,
            next_request: None,
            exchanges: Vec::new(),
        };
    }
    let bridge = Rc::new(Bridge::new(&input));
    let input_json = bridge.input_json(&input);
    let PhaseInput {
        phase,
        scripts,
        request,
        limits,
        cancelled,
        sender,
        ..
    } = input;
    let mut out = PhaseOutput {
        request,
        ops: Vec::new(),
        tests: Vec::new(),
        failures: Vec::new(),
        console: Vec::new(),
        console_dropped: 0,
        cancelled: false,
        next_request: None,
        exchanges: Vec::new(),
    };
    let failure = |origin: &str, kind, message: String| ScriptFailure {
        phase,
        origin: origin.to_owned(),
        kind,
        message,
    };
    let guard = Arc::new(Guard::new(cancelled.clone()));
    let host = Rc::new(Host {
        console: RefCell::new(Console::new(phase)),
        rejections: RefCell::new(Vec::new()),
    });
    // `None`: cancelled before or while the sandbox was set up.
    let sandbox = if cancelled() {
        Ok(None)
    } else {
        Sandbox::new(limits, &guard, &host, &bridge, input_json).map(Some)
    };
    let sandbox = match sandbox {
        Ok(sandbox) => sandbox,
        Err(_) if guard.reason() == CANCELLED => None,
        Err(e) => {
            let message = format!("could not start the script engine: {e}");
            for s in &scripts {
                out.failures
                    .push(failure(&s.origin, FailureKind::Error, message.clone()));
            }
            return out;
        }
    };
    let mut stopped: Option<Stop> = None;
    for script in &scripts {
        if let Some(stop) = stopped {
            out.failures.push(failure(
                &script.origin,
                FailureKind::Skipped,
                stop.skip_message().into(),
            ));
            continue;
        }
        host.console.borrow_mut().origin.clone_from(&script.origin);
        bridge.origin.borrow_mut().clone_from(&script.origin);
        let results = match &sandbox {
            Some(sandbox) if !cancelled() => {
                let mut results = sandbox.run(script, limits, &guard, sender.as_ref(), &bridge);
                // Mutations and `tests[...]` count even when the script threw.
                if results.iter().all(|(kind, _)| *kind == FailureKind::Error) {
                    match sandbox.take(&bridge, &script.origin, limits, &guard) {
                        Ok(Some(request)) => out.request = request,
                        Ok(None) => {}
                        Err(e) => results.push(e),
                    }
                }
                results
            }
            _ => vec![(FailureKind::Cancelled, "cancelled".to_string())],
        };
        for (kind, message) in results {
            stopped = match kind {
                FailureKind::Timeout => Some(Stop::Timeout),
                FailureKind::OutOfMemory => Some(Stop::OutOfMemory),
                FailureKind::Cancelled => Some(Stop::Cancelled),
                FailureKind::Error | FailureKind::Skipped => stopped,
            };
            out.failures.push(failure(&script.origin, kind, message));
        }
    }
    drop(sandbox);
    out.cancelled = matches!(stopped, Some(Stop::Cancelled));
    (out.console, out.console_dropped) = host.console.borrow_mut().finish();
    (out.tests, out.ops, out.next_request, out.exchanges) = bridge.finish();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shift_only_matches_the_whole_file_name() {
        let line = "    at x (bootstrap.js:1:20)";
        assert_eq!(shift_first_line_column(line, "p.js"), line);
        assert_eq!(
            shift_first_line_column("    at x (p.js:1:20)", "p.js"),
            "    at x (p.js:1:6)"
        );
    }
}
