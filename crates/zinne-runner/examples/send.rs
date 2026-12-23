//! Manual-test driver:
//! `cargo run -p zinne-runner --example send -- <collection_dir> <request_relpath> [--env NAME]`

use std::path::PathBuf;
use std::process::ExitCode;

use tokio_util::sync::CancellationToken;
use zinne_core::collection::{Collection, RelPath};
use zinne_core::runtime::RuntimeVars;
use zinne_http::{HttpEngine, HttpSettings};
use zinne_runner::{Iteration, Limits, RunError, RunInput, TestOutcome, apply_captures, run};

fn usage() -> ExitCode {
    eprintln!("usage: send <collection_dir> <request_relpath> [--env NAME]");
    ExitCode::from(2)
}

fn human_size(n: usize) -> String {
    if n < 1024 {
        format!("{n} B")
    } else {
        format!("{:.1} KB", n as f64 / 1024.0)
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let (Some(dir), Some(rel)) = (args.next(), args.next()) else {
        return usage();
    };
    let mut env = None;
    while let Some(a) = args.next() {
        match (a.as_str(), args.next()) {
            ("--env", Some(name)) => env = Some(name),
            _ => return usage(),
        }
    }

    let root = PathBuf::from(dir);
    let collection = match Collection::load(&root) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("cannot load collection: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut runtime = match RuntimeVars::load(&root) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("cannot load runtime vars: {e}");
            return ExitCode::FAILURE;
        }
    };
    let location = RelPath::from(rel.as_str());
    let Some(request) = collection.request(&location) else {
        eprintln!("no such request: {rel}");
        for p in &collection.problems {
            eprintln!("  problem: {p:?}");
        }
        return ExitCode::FAILURE;
    };

    let settings = HttpSettings::default();
    let engine = match HttpEngine::new(settings.clone()) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("cannot create HTTP engine: {e}");
            return ExitCode::FAILURE;
        }
    };
    let result = run(
        RunInput {
            collection: &collection,
            location: &location,
            request,
            env: env.as_deref(),
            limits: Limits::default(),
            data: None,
            iteration: Iteration::default(),
            browser: None,
        },
        &runtime,
        &engine,
        &settings,
        CancellationToken::new(),
    )
    .await;

    if !result.unresolved.is_empty() {
        eprintln!(
            "warning: unresolved variables: {}",
            result.unresolved.join(", ")
        );
    }

    let mut failed = false;
    match &result.response {
        Ok(resp) => {
            println!(
                "{} {} · {} ms · {}",
                resp.status,
                resp.reason,
                resp.elapsed.as_millis(),
                human_size(resp.body.len())
            );
            match serde_json::from_slice::<serde_json::Value>(&resp.body) {
                Ok(json) => println!(
                    "{}",
                    serde_json::to_string_pretty(&json).unwrap_or_default()
                ),
                Err(_) => println!("{}", String::from_utf8_lossy(&resp.body)),
            }
        }
        Err(e) => {
            failed = true;
            match e {
                RunError::Prepare(e) => eprintln!("prepare error: {e}"),
                RunError::Http(e) => eprintln!("http error: {e}"),
                RunError::Auth(e) => eprintln!("auth error: {e}"),
                RunError::NoWebSocket { .. } => eprintln!("websocket error: {e}"),
                RunError::Grpc(e) => eprintln!("grpc error: {e}"),
            }
        }
    }
    for f in &result.scripts.failures {
        failed = true;
        eprintln!(
            "{:?} script ({}) {:?}: {}",
            f.phase, f.origin, f.kind, f.message
        );
    }
    for e in &result.scripts.console {
        println!("[{:?} {}] {}", e.phase, e.origin, e.text);
    }
    for t in &result.scripts.tests {
        match &t.outcome {
            TestOutcome::Passed => println!("✓ {}", t.name),
            TestOutcome::Failed(m) => {
                failed = true;
                println!("✗ {} — {m}", t.name);
            }
            TestOutcome::Skipped => println!("○ {} (skipped)", t.name),
        }
    }
    for a in &result.asserts {
        if a.passed {
            println!("✓ {}", a.message);
        } else {
            failed = true;
            println!("✗ {}", a.message);
        }
    }
    for c in &result.captures {
        if let Some(err) = &c.error {
            eprintln!("capture {} failed: {err}", c.var);
        }
    }

    // Script writes first, so a capture of the same name wins (R5).
    runtime.apply(&result.runtime_ops);
    apply_captures(&mut runtime, env.as_deref(), &result.captures);
    if let Err(e) = runtime.save(&root) {
        eprintln!("cannot save runtime vars: {e}");
        failed = true;
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
