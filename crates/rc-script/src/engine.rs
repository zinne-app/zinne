//! The QuickJS sandbox: one runtime and context per phase (R3), limits and
//! failure mapping (R4), console capture (R8).

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use rquickjs::context::EvalOptions;
use rquickjs::{Context, Ctx, Function, Object, Runtime, Value};

use crate::types::*;

const BOOTSTRAP: &str = include_str!("../js/bootstrap.js");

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

    fn finish(&mut self) -> Vec<ConsoleEntry> {
        let mut entries = std::mem::take(&mut self.entries);
        if self.dropped > 0 {
            entries.push(ConsoleEntry {
                phase: self.phase,
                origin: self.origin.clone(),
                level: ConsoleLevel::Warn,
                text: format!("… {} more console messages dropped", self.dropped),
            });
        }
        entries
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
    let marker = format!("{file}:1:");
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
}

impl Sandbox {
    fn new(limits: Limits, guard: &Arc<Guard>, host: &Rc<Host>) -> rquickjs::Result<Self> {
        let runtime = Runtime::new()?;
        runtime.set_memory_limit(limits.memory_bytes);
        runtime.set_max_stack_size(MAX_STACK_BYTES);
        let g = guard.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || g.should_stop())));
        let context = Context::full(&runtime)?;
        context.with(|ctx| -> rquickjs::Result<()> {
            install_host(&ctx, host)?;
            let mut opts = EvalOptions::default();
            opts.filename = Some("bootstrap.js".into());
            ctx.eval_with_options::<(), _>(BOOTSTRAP, opts)
        })?;
        Ok(Sandbox { context, runtime })
    }

    /// Run one script, then its promise jobs, each under a fresh deadline.
    fn run(
        &self,
        script: &Script,
        limits: Limits,
        guard: &Guard,
    ) -> Result<(), (FailureKind, String)> {
        guard.arm(limits.timeout);
        let evaluated = self.context.with(|ctx| {
            let source = format!("{WRAP_START}{}{WRAP_END}", script.code);
            let mut opts = EvalOptions::default();
            opts.strict = false;
            opts.filename = Some(format!("{}.js", script.origin));
            ctx.eval_with_options::<(), _>(source, opts)
                .map_err(|e| fault(&ctx, &script.origin, e, limits, guard))
        });
        let stopped = matches!(&evaluated, Err((kind, _)) if *kind != FailureKind::Error);
        if stopped {
            return evaluated;
        }
        guard.arm(limits.timeout);
        let jobs = self.run_jobs(&script.origin, limits, guard);
        // A thrown error is reported over a clean job run; a phase stop wins.
        match (evaluated, jobs) {
            (_, Err(e)) if e.0 != FailureKind::Error => Err(e),
            (Err(e), _) => Err(e),
            (Ok(()), jobs) => jobs,
        }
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
    let out_of_memory = (FailureKind::OutOfMemory, "out of memory".to_string());
    match thrown {
        None if matches!(err, rquickjs::Error::Allocation) => out_of_memory,
        None => (FailureKind::Error, err.to_string()),
        Some(value) => {
            let thrown = describe(&value);
            if thrown.message == "out of memory" && thrown.name.as_deref() == Some("InternalError")
            {
                return out_of_memory;
            }
            let file = format!("{}.js", origin);
            (FailureKind::Error, thrown.text(&file))
        }
    }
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

fn describe(value: &Value<'_>) -> Thrown {
    if let Some(obj) = value.as_object().filter(|o| o.is_error()) {
        let get = |o: &Object<'_>, key: &str| o.get::<_, Option<String>>(key).ok().flatten();
        return Thrown {
            name: get(obj, "name"),
            message: get(obj, "message").unwrap_or_default(),
            stack: get(obj, "stack").unwrap_or_default(),
        };
    }
    let message = value
        .get::<rquickjs::convert::Coerced<String>>()
        .map(|c| c.0)
        .unwrap_or_else(|_| "an exception was thrown".into());
    Thrown {
        name: None,
        message,
        stack: String::new(),
    }
}

/// Blocking. Empty `scripts` returns at once with `request` unchanged and no runtime created.
pub fn run_phase(input: PhaseInput) -> PhaseOutput {
    let PhaseInput {
        phase,
        scripts,
        request,
        response: _,
        vars: _,
        limits,
        cancelled,
    } = input;
    let mut out = PhaseOutput {
        request,
        ops: Vec::new(),
        tests: Vec::new(),
        failures: Vec::new(),
        console: Vec::new(),
        cancelled: false,
    };
    if scripts.is_empty() {
        return out;
    }
    let failure = |origin: &str, kind, message: String| ScriptFailure {
        phase,
        origin: origin.to_owned(),
        kind,
        message,
    };
    let guard = Arc::new(Guard::new(cancelled.clone()));
    let host = Rc::new(Host {
        console: RefCell::new(Console::new(phase)),
    });
    // `None`: cancelled before or while the sandbox was set up.
    let sandbox = if cancelled() {
        Ok(None)
    } else {
        Sandbox::new(limits, &guard, &host).map(Some)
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
        let result = match &sandbox {
            Some(sandbox) if !cancelled() => sandbox.run(script, limits, &guard),
            _ => Err((FailureKind::Cancelled, "cancelled".to_string())),
        };
        if let Err((kind, message)) = result {
            stopped = match kind {
                FailureKind::Timeout => Some(Stop::Timeout),
                FailureKind::OutOfMemory => Some(Stop::OutOfMemory),
                FailureKind::Cancelled => Some(Stop::Cancelled),
                FailureKind::Error | FailureKind::Skipped => None,
            };
            out.failures.push(failure(&script.origin, kind, message));
        }
    }
    drop(sandbox);
    out.cancelled = matches!(stopped, Some(Stop::Cancelled));
    out.console = host.console.borrow_mut().finish();
    out
}
