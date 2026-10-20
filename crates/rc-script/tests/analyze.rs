//! `rc_script::analyze` and `SUPPORTED` (Task 6).

use std::sync::Arc;

use rc_core::model::Request;
use rc_script::{
    Limits, Phase, PhaseInput, SUPPORTED, Script, ScriptResponse, TestOutcome, Vars, analyze,
    run_phase,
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
        ("pm.sendRequest({}, () => {})", &["pm.sendRequest@1"]),
        ("pm.cookies.get('a')", &["pm.cookies.get@1"]),
        ("pm.environment.get('a')", &[]),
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
        ("postman.setNextRequest('x')", &["postman.setNextRequest@1"]),
        ("postman.setEnvironmentVariable('a', 'b')", &[]),
        ("setTimeout(() => {}, 1)", &["setTimeout@1"]),
        ("setInterval (f, 1)", &["setInterval@1"]),
        ("const setTimeout = 1", &[]),
        ("x.require('a'); obj.pm.cookies.get()", &[]),
        (
            "xml2Json(r); cheerio.load(r); CryptoJS.MD5('a')",
            &["xml2Json@1", "cheerio@1", "CryptoJS@1"],
        ),
        ("pm?.iterationData.get('a')", &["pm.iterationData.get@1"]),
        (
            "pm.cookies.get('a');\npm.cookies.get('a');",
            &["pm.cookies.get@1"],
        ),
        (
            "pm.test('a', () => {});\npm.iterationData.get('x');\n\npm.require('y')",
            &["pm.iterationData.get@2", "pm.require@4"],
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
        });
        assert!(out.failures.is_empty(), "{:?}", out.failures);
        assert_eq!(out.tests.len(), paths.len());
        for t in &out.tests {
            assert_eq!(t.outcome, TestOutcome::Passed, "{} ({phase:?})", t.name);
        }
    }
}
