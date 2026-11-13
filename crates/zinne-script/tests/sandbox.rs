use std::sync::Arc;
use std::time::{Duration, Instant};

use zinne_core::model::Request;
use zinne_script::{
    CancelCheck, ConsoleEntry, ConsoleLevel, FailureKind, Iteration, Limits, Phase, PhaseInput,
    PhaseOutput, Script, ScriptReport, Vars, run_phase,
};

fn script(origin: &str, code: &str) -> Script {
    Script {
        origin: origin.into(),
        code: code.into(),
    }
}

fn never() -> CancelCheck {
    Arc::new(|| false)
}

fn input(scripts: Vec<Script>) -> PhaseInput {
    PhaseInput {
        phase: Phase::Pre,
        scripts,
        request: Request::default(),
        response: None,
        vars: Vars::default(),
        limits: Limits::default(),
        cancelled: never(),
        iteration: Iteration::default(),
        sender: None,
    }
}

fn run(code: &str) -> PhaseOutput {
    run_phase(input(vec![script("request", code)]))
}

fn texts(out: &PhaseOutput) -> Vec<&str> {
    out.console.iter().map(|e| e.text.as_str()).collect()
}

#[test]
fn empty_phase_creates_nothing() {
    let req = Request {
        url: "https://example.com".into(),
        ..Request::default()
    };
    let mut inp = input(vec![]);
    inp.request = req.clone();
    let start = Instant::now();
    let out = run_phase(inp);
    assert!(start.elapsed() < Duration::from_millis(50));
    assert_eq!(out.request, req);
    assert!(out.ops.is_empty());
    assert!(out.tests.is_empty());
    assert!(out.failures.is_empty());
    assert!(out.console.is_empty());
    assert!(!out.cancelled);
}

#[test]
fn console_levels_and_formatting() {
    let out = run(
        "console.log('a', 1, {b:[2]}, null, undefined); console.warn('w'); console.error(new Error('e'))",
    );
    assert!(out.failures.is_empty(), "{:?}", out.failures);
    let entry = |level, text: &str| ConsoleEntry {
        phase: Phase::Pre,
        origin: "request".into(),
        level,
        text: text.into(),
    };
    assert_eq!(
        out.console,
        vec![
            entry(ConsoleLevel::Log, r#"a 1 {"b":[2]} null undefined"#),
            entry(ConsoleLevel::Warn, "w"),
            entry(ConsoleLevel::Error, "Error: e"),
        ]
    );
}

#[test]
fn console_formats_functions_cycles_and_other_levels() {
    let out = run(
        "const o = {n: 1}; o.self = o; console.info(o); console.debug([function foo() {}], true)",
    );
    assert!(out.failures.is_empty(), "{:?}", out.failures);
    let levels: Vec<_> = out.console.iter().map(|e| e.level).collect();
    assert_eq!(levels, vec![ConsoleLevel::Info, ConsoleLevel::Debug]);
    assert_eq!(
        texts(&out),
        vec![r#"{"n":1,"self":[Circular]}"#, "[[Function: foo]] true"]
    );
}

#[test]
fn thrown_error_reported_next_script_runs() {
    let out = run_phase(input(vec![
        script("collection", "throw new TypeError('x')"),
        script("request", "console.log('ran')"),
    ]));
    assert_eq!(out.failures.len(), 1, "{:?}", out.failures);
    let f = &out.failures[0];
    assert_eq!(f.origin, "collection");
    assert_eq!(f.phase, Phase::Pre);
    assert_eq!(f.kind, FailureKind::Error);
    assert!(f.message.starts_with("TypeError: x"), "{}", f.message);
    assert_eq!(texts(&out), vec!["ran"]);
}

#[test]
fn error_line_numbers_match_source() {
    let out = run("\n\nfoo()");
    assert_eq!(out.failures.len(), 1);
    let msg = &out.failures[0].message;
    assert!(msg.starts_with("ReferenceError: "), "{msg}");
    assert!(msg.contains("request.js:3"), "{msg}");
    // The wrapper's own frames are hidden.
    assert_eq!(
        msg,
        "ReferenceError: foo is not defined\n    at request.js:3:1"
    );
}

#[test]
fn error_columns_on_first_line_match_source() {
    let out = run("function g(){ null.x }\ng()");
    let msg = &out.failures[0].message;
    assert!(msg.starts_with("TypeError: "), "{msg}");
    assert!(msg.contains("at g (request.js:1:"), "{msg}");
    assert!(!msg.contains("request.js:1:28"), "{msg}");
    assert!(msg.ends_with("\n    at request.js:2:1"), "{msg}");
}

#[test]
fn infinite_loop_times_out() {
    let mut inp = input(vec![
        script("request", "try { while(true){} } catch(e) {}"),
        script("next", "console.log('never')"),
    ]);
    inp.limits.timeout = Duration::from_millis(200);
    let start = Instant::now();
    let out = run_phase(inp);
    assert!(start.elapsed() < Duration::from_secs(1));
    assert_eq!(out.failures.len(), 2, "{:?}", out.failures);
    assert_eq!(out.failures[0].kind, FailureKind::Timeout);
    assert_eq!(out.failures[0].message, "timed out after 200 ms");
    assert_eq!(out.failures[1].kind, FailureKind::Skipped);
    assert_eq!(out.failures[1].origin, "next");
    assert_eq!(
        out.failures[1].message,
        "skipped: an earlier script timed out"
    );
    assert!(out.console.is_empty());
    assert!(!out.cancelled);
}

#[test]
fn huge_allocation_is_out_of_memory() {
    let mut inp = input(vec![
        script("request", "let a=[]; for(;;) a.push('x'.repeat(1<<20))"),
        script("next", "console.log('never')"),
    ]);
    inp.limits.memory_bytes = 16 * 1024 * 1024;
    let out = run_phase(inp);
    assert_eq!(out.failures.len(), 2, "{:?}", out.failures);
    assert_eq!(out.failures[0].kind, FailureKind::OutOfMemory);
    assert_eq!(
        out.failures[1].message,
        "skipped: an earlier script ran out of memory"
    );
    assert!(!out.cancelled);
}

#[test]
fn deep_recursion_is_reported() {
    let out = run("function f(){ f() } f()");
    assert_eq!(out.failures.len(), 1);
    assert_eq!(out.failures[0].kind, FailureKind::Error);
    assert!(
        out.failures[0].message.contains("RangeError"),
        "{}",
        out.failures[0].message
    );
}

#[test]
fn cancel_interrupts_a_loop() {
    let start = Instant::now();
    let mut inp = input(vec![
        script("request", "while(true){}"),
        script("next", "console.log('never')"),
    ]);
    inp.cancelled = Arc::new(move || start.elapsed() > Duration::from_millis(100));
    let out = run_phase(inp);
    assert!(start.elapsed() < Duration::from_secs(1));
    assert!(out.cancelled);
    assert_eq!(out.failures[0].kind, FailureKind::Cancelled);
    assert_eq!(
        out.failures[1].message,
        "skipped: an earlier script was cancelled"
    );
}

#[test]
fn fresh_runtime_per_phase() {
    let first = run("globalThis.leak = 1");
    assert!(first.failures.is_empty());
    let second = run("console.log(typeof leak)");
    assert_eq!(texts(&second), vec!["undefined"]);
}

#[test]
fn sandbox_has_no_io() {
    let out = run(
        "for (const v of [typeof require, typeof fetch, typeof setTimeout, typeof std, typeof os]) console.log(v); console.log(btoa('a:b'))",
    );
    assert!(out.failures.is_empty(), "{:?}", out.failures);
    assert_eq!(
        texts(&out),
        vec![
            "undefined",
            "undefined",
            "undefined",
            "undefined",
            "undefined",
            "YTpi"
        ]
    );
}

#[test]
fn const_names_do_not_clash_and_return_works() {
    let out = run_phase(input(vec![
        script(
            "collection",
            "const x = 1;\nreturn;\nthrow new Error('after return')",
        ),
        script("request", "const x = 1;"),
    ]));
    assert!(out.failures.is_empty(), "{:?}", out.failures);
}

#[test]
fn promise_jobs_run() {
    let out = run("Promise.resolve().then(() => console.log('then'))");
    assert!(out.failures.is_empty(), "{:?}", out.failures);
    assert_eq!(texts(&out), vec!["then"]);
}

#[test]
fn console_caps() {
    let out = run("for (let i = 0; i < 6000; i++) console.log('m' + i)");
    assert_eq!(out.console.len(), 5_001);
    let last = out.console.last().unwrap();
    assert_eq!(last.level, ConsoleLevel::Warn);
    assert_eq!(last.text, "… 1000 more console messages dropped");

    let out = run("console.log('é'.repeat(50 * 1024))");
    assert_eq!(out.console.len(), 1);
    let text = &out.console[0].text;
    let suffix = "… (truncated)";
    assert!(text.ends_with(suffix), "{}", &text[text.len() - 40..]);
    assert!(text.len() <= zinne_script::MAX_ENTRY_BYTES + suffix.len());
    assert!(text.len() > zinne_script::MAX_ENTRY_BYTES - 4);
}

#[test]
fn console_total_bytes_capped() {
    // 20 entries of 60 KiB = 1.2 MiB: the tail past 1 MiB is dropped.
    let out = run("const s = 'x'.repeat(60 * 1024); for (let i = 0; i < 20; i++) console.log(s)");
    let kept = out.console.len() - 1;
    assert_eq!(kept, 17);
    let total: usize = out.console[..kept].iter().map(|e| e.text.len()).sum();
    assert!(total <= zinne_script::MAX_CONSOLE_BYTES);
    assert_eq!(
        out.console.last().unwrap().text,
        "… 3 more console messages dropped"
    );
}

#[test]
fn report_absorbs_phases_in_order() {
    let mut report = ScriptReport::default();
    assert!(report.is_empty());
    let pre = run("console.log('pre'); throw new Error('boom')");
    let mut post_in = input(vec![script("request", "console.log('post')")]);
    post_in.phase = Phase::Post;
    let post = run_phase(post_in);
    report.absorb(&pre);
    report.absorb(&post);
    assert!(!report.is_empty());
    let console: Vec<_> = report
        .console
        .iter()
        .map(|e| (e.phase, e.text.as_str()))
        .collect();
    assert_eq!(console, vec![(Phase::Pre, "pre"), (Phase::Post, "post")]);
    assert_eq!(report.failures.len(), 1);
}

#[test]
fn limits_default_to_d1() {
    let l = Limits::default();
    assert_eq!(l.timeout, zinne_script::DEFAULT_TIMEOUT);
    assert_eq!(l.timeout, Duration::from_secs(5));
    assert_eq!(l.memory_bytes, 64 * 1024 * 1024);
}

#[test]
fn promise_jobs_are_under_the_deadline() {
    for code in [
        "Promise.resolve().then(() => { while(true){} })",
        "function f(){ Promise.resolve().then(f) } f()",
    ] {
        let mut inp = input(vec![script("request", code)]);
        inp.limits.timeout = Duration::from_millis(200);
        let start = Instant::now();
        let out = run_phase(inp);
        assert!(start.elapsed() < Duration::from_secs(1), "{code}");
        assert_eq!(out.failures.len(), 1, "{code}: {:?}", out.failures);
        assert_eq!(out.failures[0].kind, FailureKind::Timeout, "{code}");
    }
}

#[test]
fn cancelled_before_start_runs_nothing() {
    let mut inp = input(vec![
        script("collection", "console.log('never')"),
        script("request", "console.log('never')"),
    ]);
    inp.cancelled = Arc::new(|| true);
    let out = run_phase(inp);
    assert!(out.cancelled);
    assert!(out.console.is_empty());
    let kinds: Vec<_> = out.failures.iter().map(|f| f.kind).collect();
    assert_eq!(kinds, vec![FailureKind::Cancelled, FailureKind::Skipped]);
}

fn run_in(phase: Phase, code: &str) -> PhaseOutput {
    let mut inp = input(vec![script("request", code)]);
    inp.phase = phase;
    run_phase(inp)
}

fn warns(report: &ScriptReport) -> Vec<&str> {
    report
        .console
        .iter()
        .filter(|e| e.level == ConsoleLevel::Warn)
        .map(|e| e.text.as_str())
        .collect()
}

#[test]
fn report_caps_console_bytes_per_run() {
    // 13 × 60 KiB ≈ 0.8 MiB per phase; 17 entries fit in 1 MiB.
    let code = "const s = 'x'.repeat(60 * 1024); for (let i = 0; i < 13; i++) console.log(s)";
    let mut report = ScriptReport::default();
    report.absorb(&run_in(Phase::Pre, code));
    report.absorb(&run_in(Phase::Post, code));
    let last = report.console.last().unwrap();
    assert_eq!(last.level, ConsoleLevel::Warn);
    assert_eq!(last.text, "… 9 more console messages dropped");
    assert_eq!(warns(&report).len(), 1);
    let kept = &report.console[..report.console.len() - 1];
    assert_eq!(kept.len(), 17);
    let total: usize = kept.iter().map(|e| e.text.len()).sum();
    assert!(total <= zinne_script::MAX_CONSOLE_BYTES);
}

#[test]
fn report_caps_console_entries_per_run() {
    let code = "for (let i = 0; i < 3000; i++) console.log('m' + i)";
    let mut report = ScriptReport::default();
    report.absorb(&run_in(Phase::Pre, code));
    report.absorb(&run_in(Phase::Post, code));
    assert_eq!(report.console.len(), 5_001);
    assert_eq!(warns(&report), vec!["… 1000 more console messages dropped"]);
    assert_eq!(report.console.last().unwrap().level, ConsoleLevel::Warn);
}

#[test]
fn report_merges_phase_drops_into_one_warn() {
    let mut report = ScriptReport::default();
    report.absorb(&run_in(
        Phase::Pre,
        "for (let i = 0; i < 6000; i++) console.log('m' + i)",
    ));
    report.absorb(&run_in(
        Phase::Post,
        "for (let i = 0; i < 10; i++) console.log('p' + i)",
    ));
    assert_eq!(report.console.len(), 5_001);
    assert_eq!(warns(&report), vec!["… 1010 more console messages dropped"]);
    assert_eq!(report.console.last().unwrap().level, ConsoleLevel::Warn);
}

#[test]
fn async_errors_are_reported() {
    for (code, start) in [
        (
            "(async () => { foo() })()",
            "ReferenceError: foo is not defined",
        ),
        (
            "Promise.resolve().then(() => { throw new Error('x') })",
            "Error: x",
        ),
        ("Promise.reject(new Error('r'))", "Error: r"),
    ] {
        let out = run_phase(input(vec![
            script("request", code),
            script("next", "console.log('ran')"),
        ]));
        assert_eq!(out.failures.len(), 1, "{code}: {:?}", out.failures);
        let f = &out.failures[0];
        assert_eq!(f.kind, FailureKind::Error, "{code}");
        assert_eq!(f.origin, "request", "{code}");
        assert!(f.message.starts_with(start), "{code}: {}", f.message);
        assert_eq!(texts(&out), vec!["ran"], "{code}");
    }
}

#[test]
fn handled_rejections_are_not_failures() {
    for code in [
        "Promise.reject(new Error('r')).catch(e => console.log('caught ' + e.message))",
        "const p = Promise.reject(new Error('r')); Promise.resolve().then(() => p.catch(e => console.log('caught ' + e.message)))",
        "(async () => { try { await Promise.reject(new Error('r')) } catch (e) { console.log('caught ' + e.message) } })()",
    ] {
        let out = run(code);
        assert!(out.failures.is_empty(), "{code}: {:?}", out.failures);
        assert_eq!(texts(&out), vec!["caught r"], "{code}");
    }
}

#[test]
fn odd_error_objects_are_errors_not_out_of_memory() {
    for (code, start) in [
        ("const e = new Error('x'); e.name = 5; throw e", "5: x"),
        (
            "const e = new Error('m'); Object.defineProperty(e, 'stack', { get() { throw 1 } }); throw e",
            "Error: m",
        ),
        (
            "const e = new Error('m'); Object.defineProperty(e, 'name', { get() { throw 1 } }); throw e",
            "m",
        ),
    ] {
        let out = run_phase(input(vec![
            script("request", code),
            script("next", "console.log('ran')"),
        ]));
        assert_eq!(out.failures.len(), 1, "{code}: {:?}", out.failures);
        let f = &out.failures[0];
        assert_eq!(f.kind, FailureKind::Error, "{code}");
        assert!(f.message.starts_with(start), "{code}: {}", f.message);
        assert_eq!(texts(&out), vec!["ran"], "{code}");
    }
}

/// M1: a rejection reason whose getter loops is interrupted; that is the
/// phase's timeout, not an unreadable field, and the guard's stop isn't left
/// to fail the next script.
#[test]
fn looping_getter_on_a_rejection_times_out() {
    let code = "const e = new Error('m');\n\
                Object.defineProperty(e, 'stack', { get() { while(true){} } });\n\
                Promise.reject(e)";
    let mut inp = input(vec![
        script("request", code),
        script("next", "console.log('never')"),
    ]);
    inp.limits.timeout = Duration::from_millis(200);
    let start = Instant::now();
    let out = run_phase(inp);
    assert!(start.elapsed() < Duration::from_secs(1));
    assert_eq!(out.failures.len(), 2, "{:?}", out.failures);
    assert_eq!(out.failures[0].kind, FailureKind::Timeout);
    assert_eq!(out.failures[0].message, "timed out after 200 ms");
    assert_eq!(out.failures[1].kind, FailureKind::Skipped);
    assert!(out.console.is_empty());
}
