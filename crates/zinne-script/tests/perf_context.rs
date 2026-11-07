//! Context creation cost (Task 19). Run in release:
//! `cargo test --release -p zinne-script --test perf_context -- --ignored --nocapture`

use std::sync::Arc;
use std::time::Instant;

use zinne_core::model::Request;
use zinne_script::{Iteration, Limits, Phase, PhaseInput, Script, Vars, run_phase};

#[test]
#[ignore = "perf job: run with --release"]
fn context_creation_perf() {
    let phase = || PhaseInput {
        phase: Phase::Pre,
        scripts: vec![Script {
            origin: "request".into(),
            code: ";".into(),
        }],
        request: Request::default(),
        response: None,
        vars: Vars::default(),
        limits: Limits::default(),
        cancelled: Arc::new(|| false),
        iteration: Iteration::default(),
        sender: None,
    };
    // Warm up: first runtime in the process.
    for _ in 0..5 {
        run_phase(phase());
    }
    let mut times = Vec::new();
    for _ in 0..200 {
        let input = phase();
        let start = Instant::now();
        let out = run_phase(input);
        times.push(start.elapsed());
        assert!(out.failures.is_empty(), "{:?}", out.failures);
    }
    times.sort();
    let median = times[times.len() / 2];
    println!("phase_us={}", median.as_micros());
    assert!(median.as_millis() < 10, "median {median:?}");
}
