//! `zinne-cli`: run a Zinne collection headless, for CI.
//!
//! `zinne-cli run <collection> --env dev` runs the collection (or a folder of
//! it) the way the app's runner does, prints a line per step, writes JUnit or
//! JSON reports and exits non-zero when anything failed (see
//! `docs/superpowers/specs/2026-11-07-cli-design.md`).

mod args;
mod record;
mod report;

use std::ffi::OsString;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::Parser as _;
use tokio_util::sync::CancellationToken;
use zinne_core::collection::{Collection, Folder, Node, RelPath};
use zinne_core::data_file::{self, DataFile};
use zinne_core::run_plan::plan;
use zinne_core::runtime::RuntimeVars;
use zinne_http::{HttpEngine, HttpSettings};
use zinne_runner::{CollectionRunInput, RunEndReason, run_collection};
use zinne_workspace::settings::Settings;

use crate::args::{Cli, Cmd, Reporter, RunArgs, split_pair};
use crate::record::{RunRecord, Skipped, StepRecord};

/// Every step passed and no file was skipped.
pub const EXIT_PASSED: i32 = 0;
/// A step failed, a file was skipped, or `setNextRequest` named an unknown request.
pub const EXIT_FAILED: i32 = 1;
/// Bad arguments, or something could not be loaded or written.
pub const EXIT_USAGE: i32 = 2;
/// Cancelled (Ctrl-C).
pub const EXIT_CANCELLED: i32 = 130;

/// Where the CLI talks to and reads from, so tests can capture it.
pub struct Io<'a> {
    pub out: &'a mut dyn Write,
    pub err: &'a mut dyn Write,
    /// Reads an environment variable (for `--secret NAME`).
    pub getenv: &'a dyn Fn(&str) -> Option<String>,
    /// ANSI colours in `out`.
    pub color: bool,
}

/// Runs the CLI with `args` (the program name first) and returns the exit code.
pub async fn run_cli(args: Vec<OsString>, io: Io<'_>, cancel: CancellationToken) -> i32 {
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(e) => {
            let text = e.render().to_string();
            let code = e.exit_code();
            let to = if code == 0 { io.out } else { io.err };
            let _ = write!(to, "{text}");
            return if code == 0 { EXIT_PASSED } else { EXIT_USAGE };
        }
    };
    match cli.cmd {
        Cmd::Run(args) => run(args, io, cancel).await,
    }
}

/// A usage or load error: the message for stderr.
struct Usage(String);

impl<T: std::fmt::Display> From<T> for Usage {
    fn from(e: T) -> Self {
        Usage(e.to_string())
    }
}

/// Everything a run needs, checked before anything is sent.
struct Ready {
    collection: Arc<Collection>,
    folder: RelPath,
    env: Option<String>,
    start: RuntimeVars,
    data: Option<DataFile>,
    iterations: usize,
    engine: HttpEngine,
    defaults: HttpSettings,
    reports: Vec<(Reporter, std::path::PathBuf)>,
}

async fn run(args: RunArgs, io: Io<'_>, cancel: CancellationToken) -> i32 {
    let ready = match prepare(&args, io.getenv) {
        Ok(r) => r,
        Err(Usage(message)) => {
            let _ = writeln!(io.err, "zinne-cli: {message}");
            return EXIT_USAGE;
        }
    };
    let Ready {
        collection,
        folder,
        env,
        start,
        data,
        iterations,
        engine,
        defaults,
        reports,
    } = ready;

    let run_plan = plan(&collection, &folder);
    let skipped: Vec<Skipped> = run_plan.skipped.iter().map(Skipped::from).collect();
    if run_plan.requests.is_empty() && skipped.is_empty() {
        let _ = writeln!(
            io.err,
            "zinne-cli: nothing to run: no requests in {}",
            where_(&collection, &folder)
        );
        return EXIT_USAGE;
    }

    let mut term = Term {
        out: io.out,
        color: io.color,
        verbose: args.verbose,
        iterations,
        last_iteration: 0,
        name_width: run_plan
            .requests
            .iter()
            .filter_map(|p| collection.request(p))
            .map(|r| r.name.chars().count())
            .max()
            .unwrap_or(0)
            .min(40),
    };
    term.header(&collection.meta.name, &folder, env.as_deref(), iterations);
    for s in &skipped {
        term.skipped(s);
    }

    let started = Instant::now();
    let mut steps: Vec<StepRecord> = Vec::new();
    let end = {
        let input = CollectionRunInput {
            collection: &collection,
            order: &run_plan.requests,
            env: env.as_deref(),
            limits: Settings::default().script_limits(),
            stop_on_failure: args.bail,
            data: data.as_ref(),
            iterations,
            delay: Duration::from_millis(args.delay),
            browser: None,
        };
        let on_step = |step: zinne_runner::StepDone| {
            let row = data
                .as_ref()
                .and_then(|d| d.row_for(step.iteration))
                .map(|r| r.texts());
            let record = StepRecord::from_step(&collection, env.as_deref(), row.as_ref(), step);
            term.step(&record);
            steps.push(record);
            std::future::ready(())
        };
        run_collection(input, start, &engine, &defaults, cancel, on_step).await
    };

    let run = RunRecord {
        collection: collection.meta.name.clone(),
        folder: folder.as_str().to_string(),
        env,
        iterations,
        steps,
        skipped,
        end: end.reason,
        duration: started.elapsed(),
    };
    term.summary(&run);

    let mut code = if run.cancelled() {
        EXIT_CANCELLED
    } else if run.passed() {
        EXIT_PASSED
    } else {
        EXIT_FAILED
    };
    for (reporter, path) in &reports {
        let text = match reporter {
            Reporter::Junit => report::junit(&run),
            Reporter::Json => {
                serde_json::to_string_pretty(&report::json(&run)).unwrap_or_default() + "\n"
            }
        };
        if let Err(e) = write_report(path, &text) {
            let _ = writeln!(io.err, "zinne-cli: cannot write {}: {e}", path.display());
            if code == EXIT_PASSED {
                code = EXIT_USAGE;
            }
        }
    }
    code
}

fn write_report(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, text)
}

fn where_(c: &Collection, folder: &RelPath) -> String {
    if folder.is_root() {
        format!("collection \"{}\"", c.meta.name)
    } else {
        format!("folder \"{}\"", folder.as_str())
    }
}

/// Loads and checks everything; nothing is sent yet.
fn prepare(args: &RunArgs, getenv: &dyn Fn(&str) -> Option<String>) -> Result<Ready, Usage> {
    if args.reporters.len() != args.outs.len() {
        return Err(Usage(format!(
            "each --reporter needs its own --out ({} reporters, {} outs)",
            args.reporters.len(),
            args.outs.len()
        )));
    }
    let reports = args
        .reporters
        .iter()
        .copied()
        .zip(args.outs.iter().cloned())
        .collect();

    let mut collection = Collection::load(&args.collection)
        .map_err(|e| Usage(format!("cannot open {}: {e}", args.collection.display())))?;

    let folder = match args.folder.as_deref().map(|f| f.trim_matches('/')) {
        None | Some("") => RelPath::root(),
        Some(f) => {
            let folder = RelPath::from(f);
            if !has_folder(&collection.tree, &folder) {
                return Err(Usage(format!(
                    "no folder \"{f}\" in collection \"{}\"",
                    collection.meta.name
                )));
            }
            folder
        }
    };

    if let Some(env) = &args.env
        && !collection.environments.iter().any(|e| e.name == *env)
    {
        let known = collection
            .environments
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>();
        let known = if known.is_empty() {
            "the collection has none".to_string()
        } else {
            format!("available: {}", known.join(", "))
        };
        return Err(Usage(format!("unknown environment \"{env}\" ({known})")));
    }

    if !args.secrets.is_empty() {
        let Some(env) = &args.env else {
            return Err(Usage(
                "--secret needs --env: secrets belong to an environment".into(),
            ));
        };
        for spec in &args.secrets {
            let (name, value) = match spec.split_once('=') {
                Some((name, value)) => (name, value.to_string()),
                None => {
                    let value = getenv(spec).ok_or_else(|| {
                        Usage(format!(
                            "--secret {spec}: the environment variable {spec} is not set"
                        ))
                    })?;
                    (spec.as_str(), value)
                }
            };
            if name.is_empty() {
                return Err(Usage(format!("--secret {spec}: the name is empty")));
            }
            collection
                .secrets
                .entry(env.clone())
                .or_default()
                .insert(name.to_string(), value);
        }
    }

    let mut start = RuntimeVars::default();
    for spec in &args.vars {
        let (name, value) =
            split_pair(spec).ok_or_else(|| Usage(format!("--var {spec}: expected NAME=VALUE")))?;
        start.set_collection(name, value.to_string());
    }

    let data = match &args.data {
        None => None,
        Some(path) => Some(
            data_file::load(path)
                .map_err(|e| Usage(format!("cannot use data file {}: {e}", path.display())))?,
        ),
    };
    let iterations = match (args.iterations, &data) {
        (Some(n), _) => n as usize,
        (None, Some(d)) => d.rows.len().max(1),
        (None, None) => 1,
    };

    let defaults = HttpSettings {
        default_timeout: Duration::from_millis(args.timeout),
        ca_file: args.ca_file.clone(),
        skip_tls_verify: args.insecure,
        ..HttpSettings::default()
    };
    let engine =
        HttpEngine::new(defaults.clone()).map_err(|e| Usage(format!("cannot set up HTTP: {e}")))?;

    Ok(Ready {
        collection: Arc::new(collection),
        folder,
        env: args.env.clone(),
        start,
        data,
        iterations,
        engine,
        defaults,
        reports,
    })
}

fn has_folder(root: &Folder, path: &RelPath) -> bool {
    path.components()
        .try_fold(root, |folder, name| {
            folder.children.iter().find_map(|n| match n {
                Node::Folder(f) if f.name == name => Some(f),
                _ => None,
            })
        })
        .is_some()
}

/// The terminal output.
struct Term<'a> {
    out: &'a mut dyn Write,
    color: bool,
    verbose: bool,
    iterations: usize,
    last_iteration: usize,
    /// Names are padded to this many characters, so the outcomes line up.
    name_width: usize,
}

const GREEN: &str = "\x1b[32m";
const RED: &str = "\x1b[31m";
const YELLOW: &str = "\x1b[33m";
const DIM: &str = "\x1b[2m";
const BOLD: &str = "\x1b[1m";
const RESET: &str = "\x1b[0m";

impl Term<'_> {
    fn paint(&self, style: &str, text: &str) -> String {
        if self.color {
            format!("{style}{text}{RESET}")
        } else {
            text.to_string()
        }
    }

    fn header(&mut self, name: &str, folder: &RelPath, env: Option<&str>, iterations: usize) {
        let title = if folder.is_root() {
            name.to_string()
        } else {
            format!("{name} › {}", folder.as_str())
        };
        let mut notes = vec![format!("env: {}", env.unwrap_or("none"))];
        if iterations > 1 {
            notes.push(format!("{iterations} iterations"));
        }
        let line = format!(
            "Running {}  ({})\n",
            self.paint(BOLD, &title),
            notes.join(", ")
        );
        let _ = writeln!(self.out, "{line}");
    }

    fn skipped(&mut self, s: &Skipped) {
        let mark = self.paint(RED, "!");
        let _ = writeln!(self.out, "  {mark} not loaded: {}: {}", s.path, s.error);
    }

    fn step(&mut self, s: &StepRecord) {
        if self.iterations > 1 && s.iteration != self.last_iteration {
            if self.last_iteration != 0 {
                let _ = writeln!(self.out);
            }
            let _ = writeln!(self.out, "Iteration {}/{}", s.iteration, self.iterations);
        }
        self.last_iteration = s.iteration;
        let mark = if s.passed {
            self.paint(GREEN, "✓")
        } else {
            self.paint(RED, "✗")
        };
        let outcome = match (s.status, &s.reason) {
            (Some(code), Some(reason)) if !reason.is_empty() => format!("{code} {reason}"),
            (Some(code), _) => code.to_string(),
            (None, _) => "no response".to_string(),
        };
        let outcome = match s.status {
            Some(code) if code < 400 => outcome,
            _ => self.paint(YELLOW, &outcome),
        };
        let time = self.paint(DIM, &format!("{} ms", s.duration.as_millis()));
        let _ = writeln!(
            self.out,
            "  {mark} {:<6} {:<width$}  {outcome}  {time}",
            s.method,
            s.name,
            width = self.name_width
        );
        for p in s.problems() {
            let cross = self.paint(RED, "✗");
            let _ = writeln!(self.out, "      {cross} {}", indent(&p));
        }
        if self.verbose {
            for line in &s.console {
                let text = self.paint(DIM, &format!("console: {}", indent(line)));
                let _ = writeln!(self.out, "      {text}");
            }
        }
    }

    fn summary(&mut self, run: &RunRecord) {
        let failed = run.failed_steps();
        let mut line = format!(
            "{} steps, {} passed, {failed} failed",
            run.steps.len(),
            run.steps.len() - failed
        );
        if !run.skipped.is_empty() {
            line.push_str(&format!(", {} files not loaded", run.skipped.len()));
        }
        let line = format!("{line}  ({:.1} s)", run.duration.as_secs_f64());
        let style = if run.passed() { GREEN } else { RED };
        let _ = writeln!(self.out, "\n{}", self.paint(style, &line));
        let note = match &run.end {
            RunEndReason::Cancelled => Some("Cancelled.".to_string()),
            RunEndReason::StoppedOnFailure => Some("Stopped at the first failure (--bail).".into()),
            RunEndReason::StoppedByScript => Some("Stopped by setNextRequest(null).".into()),
            RunEndReason::UnknownNext(name) => Some(format!(
                "Stopped: setNextRequest(\"{name}\") names no request in this run."
            )),
            RunEndReason::Finished => None,
        };
        if let Some(note) = note {
            let _ = writeln!(self.out, "{note}");
        }
    }
}

/// Continuation lines of a multi-line message, lined up under the first.
fn indent(text: &str) -> String {
    text.replace('\n', "\n        ")
}
