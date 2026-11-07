//! `zinne_script::analyze` and `SUPPORTED` (Task 6).

use std::sync::Arc;

use zinne_core::model::Request;
use zinne_script::{
    CRYPTO_SUPPORTED, Iteration, Limits, Phase, PhaseInput, SUPPORTED, Script, ScriptResponse,
    TestOutcome, Vars, analyze, run_phase,
};

fn calls(code: &str) -> Vec<String> {
    analyze(code)
        .into_iter()
        .map(|u| format!("{}@{}", u.call, u.line))
        .collect()
}

#[test]
fn analyze_table() {
    let rows: &[(&str, &[&str])] = &[
        ("pm.sendRequest(r, cb)", &[]),
        ("CryptoJS.enc.Base64.stringify(x)", &[]),
        ("CryptoJS.SHA256(x).toString()", &[]),
        ("CryptoJS.AES.encrypt(a, b)", &["CryptoJS.AES.encrypt@1"]),
        ("const C = CryptoJS", &[]),
        ("pm.cookies.get('a')", &["pm.cookies.get@1"]),
        ("pm.environment.get('a')", &[]),
        ("pm.iterationData.get('x')", &[]),
        ("data.x", &[]),
        ("pm.response.to.have.status(200)", &[]),
        ("pm.expect(1).to.equal(1)", &[]),
        ("pm.test.skip('x')", &[]),
        ("const e = pm.environment; e.get('a')", &[]),
        ("pm.environment.clear()", &["pm.environment.clear@1"]),
        ("pm.unknown.thing()", &["pm.unknown.thing@1"]),
        ("// pm.sendRequest", &[]),
        (
            "/* pm.sendRequest\n*/ pm.vault.get('x')",
            &["pm.vault.get@2"],
        ),
        ("\"pm.sendRequest\"", &[]),
        ("'a\\'pm.sendRequest'", &[]),
        ("`pm.sendRequest ${pm.cookies.get('a')}`", &[]),
        ("`a\nb`; require('x')", &["require@2"]),
        ("const _ = require('lodash')", &["require@1"]),
        ("postman.setNextRequest('x')", &[]),
        ("pm.setNextRequest('x')", &[]),
        ("postman.setEnvironmentVariable('a', 'b')", &[]),
        ("setTimeout(() => {}, 1)", &["setTimeout@1"]),
        ("setInterval (f, 1)", &["setInterval@1"]),
        ("const setTimeout = 1", &[]),
        ("x.require('a'); obj.pm.cookies.get()", &[]),
        (
            "xml2Json(r); cheerio.load(r); CryptoJS.MD5('a')",
            &["xml2Json@1", "cheerio@1"],
        ),
        ("pm?.vault.get('a')", &["pm.vault.get@1"]),
        // Unterminated strings end at the line; later lines stay right.
        (
            "var r = /\"/.test(x);\nvar y = 1;\npm.cookies.get('a')",
            &["pm.cookies.get@3"],
        ),
        ("a = 'x\ny\npm.vault.get()", &["pm.vault.get@3"]),
        // A backslash-newline (also CRLF) continues a string.
        ("'a\\\r\nb'; pm.vault.get()", &["pm.vault.get@2"]),
        ("'a\\\nb'; pm.vault.get()", &["pm.vault.get@2"]),
        // A spread before a chain is not member access.
        ("f(...pm.cookies.get())", &["pm.cookies.get@1"]),
        // Accepted misses (R20, report-only) and a documented false positive.
        ("pm['sendRequest']()", &[]),
        ("pm\n .cookies.get()", &[]),
        ("const {sendRequest} = pm", &[]),
        ("window.setTimeout(f, 1)", &[]),
        (
            "pm.environment.get.call(null, 'a')",
            &["pm.environment.get.call@1"],
        ),
        (
            "pm.cookies.get('a');\npm.cookies.get('a');",
            &["pm.cookies.get@1"],
        ),
        (
            "pm.test('a', () => {});\npm.vault.get('x');\n\npm.require('y')",
            &["pm.vault.get@2", "pm.require@4"],
        ),
    ];
    let mut bad = vec![];
    for (code, want) in rows {
        let got = calls(code);
        if got != *want {
            bad.push(format!("{code:?}\n  want {want:?}\n  got  {got:?}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn supported_paths_exist() {
    let paths: Vec<&str> = SUPPORTED
        .iter()
        .copied()
        .filter(|p| !p.ends_with(".*"))
        .collect();
    assert!(paths.len() > 10);
    for phase in [Phase::Pre, Phase::Post] {
        let mut code = String::new();
        for p in &paths {
            code.push_str(&format!(
                "pm.test('{p}', () => {{ if (typeof {p} === 'undefined') throw new Error('undefined'); }});\n"
            ));
        }
        let out = run_phase(PhaseInput {
            phase,
            scripts: vec![Script {
                origin: "request".into(),
                code,
            }],
            request: Request::default(),
            response: (phase == Phase::Post).then(|| ScriptResponse {
                status: 200,
                reason: "OK".into(),
                headers: vec![],
                body: bytes::Bytes::from_static(b"{}"),
                elapsed: std::time::Duration::from_millis(1),
            }),
            vars: Vars {
                env_name: Some("dev".into()),
                ..Vars::default()
            },
            limits: Limits::default(),
            cancelled: Arc::new(|| false),
            iteration: Iteration::default(),
            sender: None,
        });
        assert!(out.failures.is_empty(), "{:?}", out.failures);
        assert_eq!(out.tests.len(), paths.len());
        for t in &out.tests {
            assert_eq!(t.outcome, TestOutcome::Passed, "{} ({phase:?})", t.name);
        }
    }
}

/// Every member a real `pm` and its variable namespaces expose is in
/// `SUPPORTED`, except those deliberately flagged.
#[test]
fn supported_covers_the_bootstrap() {
    // Members the bootstrap defines on purpose but the importer flags.
    let flagged: [&str; 0] = [];
    let code = "const out = [];\n\
        const keys = (n, o) => Object.keys(o).forEach((k) => out.push(n + '.' + k));\n\
        keys('pm', pm);\n\
        for (const n of ['environment', 'collectionVariables', 'globals', 'variables']) keys('pm.' + n, pm[n]);\n\
        pm.test(JSON.stringify(out), () => {});";
    let out = run_phase(PhaseInput {
        phase: Phase::Post,
        scripts: vec![Script {
            origin: "request".into(),
            code: code.into(),
        }],
        request: Request::default(),
        response: Some(ScriptResponse {
            status: 200,
            reason: "OK".into(),
            headers: vec![],
            body: bytes::Bytes::new(),
            elapsed: std::time::Duration::from_millis(1),
        }),
        vars: Vars {
            env_name: Some("dev".into()),
            ..Vars::default()
        },
        limits: Limits::default(),
        cancelled: Arc::new(|| false),
        iteration: Iteration::default(),
        sender: None,
    });
    assert!(out.failures.is_empty(), "{:?}", out.failures);
    let paths: Vec<String> = serde_json::from_str(&out.tests[0].name).unwrap();
    assert!(paths.len() > 20, "{paths:?}");
    let missing: Vec<&String> = paths
        .iter()
        .filter(|p| !flagged.contains(&p.as_str()))
        .filter(|p| {
            !SUPPORTED.iter().any(|e| match e.strip_suffix(".*") {
                Some(base) => p.as_str() == base || p.starts_with(&format!("{base}.")),
                None => e == p || e.starts_with(&format!("{p}.")),
            })
        })
        .collect();
    assert!(missing.is_empty(), "not in SUPPORTED: {missing:?}");
}

#[test]
fn crypto_supported_exists() {
    let mut code = String::new();
    for p in CRYPTO_SUPPORTED {
        code.push_str(&format!(
            "pm.test('{p}', () => {{ if (typeof {p} !== 'function') throw new Error(typeof {p}); }});\n"
        ));
    }
    let out = run_phase(PhaseInput {
        phase: Phase::Pre,
        scripts: vec![Script {
            origin: "request".into(),
            code,
        }],
        request: Request::default(),
        response: None,
        vars: Vars::default(),
        limits: Limits::default(),
        cancelled: Arc::new(|| false),
        iteration: Iteration::default(),
        sender: None,
    });
    assert!(out.failures.is_empty(), "{:?}", out.failures);
    assert_eq!(out.tests.len(), CRYPTO_SUPPORTED.len());
    for t in &out.tests {
        assert_eq!(t.outcome, TestOutcome::Passed, "{}", t.name);
    }
}
