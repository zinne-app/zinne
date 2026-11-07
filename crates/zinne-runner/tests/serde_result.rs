//! Run results serialize to JSON; the raw secret fields never do.

use std::time::Duration;

use bytes::Bytes;
use serde_json::json;
use zinne_core::model::AssertOp;
use zinne_core::runtime::{RuntimeOp, RuntimeScope};
use zinne_http::{HttpError, HttpResponse, PreparedBody, PreparedRequest, RedirectHop};
use zinne_runner::{
    AssertResult, CaptureResult, ExchangeStatus, RunError, RunResult, ScriptExchange,
};
use zinne_script::{
    ConsoleEntry, ConsoleLevel, FailureKind, Phase, ScriptFailure, ScriptReport, TestOutcome,
    TestResult,
};

fn sent() -> PreparedRequest {
    PreparedRequest {
        method: "POST".into(),
        url: "http://x.test/a".into(),
        headers: vec![("content-type".into(), "application/octet-stream".into())],
        body: PreparedBody::Bytes(vec![0, 255, 1]),
        timeout: Some(Duration::from_secs(3)),
        follow_redirects: true,
        skip_tls_verify: false,
    }
}

fn full_result() -> RunResult {
    RunResult {
        unresolved: vec!["missing".into()],
        sent: Some(sent()),
        response: Ok(HttpResponse {
            status: 201,
            reason: "Created".into(),
            headers: vec![("a".into(), "1".into()), ("b".into(), "2".into())],
            body: Bytes::from_static(b"\x00\xffhello"),
            elapsed: Duration::from_millis(42),
            final_url: "http://x.test/b".into(),
            redirects: vec![RedirectHop {
                status: 302,
                url: "http://x.test/a".into(),
            }],
        }),
        asserts: vec![AssertResult {
            expr: "status".into(),
            op: AssertOp::Eq,
            expected: Some(json!(1)),
            actual: Some(json!(201)),
            passed: false,
            message: "nope".into(),
        }],
        captures: vec![CaptureResult {
            var: "id".into(),
            value: Some("7".into()),
            error: None,
        }],
        scripts: ScriptReport {
            tests: vec![TestResult {
                phase: Phase::Post,
                origin: "request".into(),
                name: "t".into(),
                outcome: TestOutcome::Failed("boom".into()),
            }],
            failures: vec![ScriptFailure {
                phase: Phase::Pre,
                origin: "request".into(),
                kind: FailureKind::Timeout,
                message: "slow".into(),
            }],
            console: vec![ConsoleEntry {
                phase: Phase::Pre,
                origin: "request".into(),
                level: ConsoleLevel::Log,
                text: "hi".into(),
            }],
            console_dropped: 0,
            requests: vec![
                ScriptExchange {
                    phase: Phase::Pre,
                    origin: "collection".into(),
                    method: "POST".into(),
                    url: "http://x.test/token".into(),
                    headers: vec![("Authorization".into(), zinne_runner::REDACTED.into())],
                    outcome: Ok(ExchangeStatus {
                        status: 200,
                        reason: "OK".into(),
                        elapsed: Duration::from_millis(5),
                    }),
                },
                ScriptExchange {
                    phase: Phase::Pre,
                    origin: "request".into(),
                    method: "GET".into(),
                    url: "http://x.test/b".into(),
                    headers: vec![],
                    outcome: Err("connect refused".into()),
                },
            ],
        },
        runtime_ops: vec![],
        secret_values: vec![],
        next_request: None,
    }
}

#[test]
fn run_result_round_trips_through_json() {
    let r = full_result();
    let json = serde_json::to_string(&r).unwrap();
    assert!(json.contains("AP9oZWxsbw=="), "body is standard base64");
    assert_eq!(serde_json::from_str::<RunResult>(&json).unwrap(), r);
}

#[test]
fn secret_fields_never_serialized() {
    let mut r = full_result();
    r.secret_values = vec!["tok-SECRET".into()];
    r.runtime_ops = vec![RuntimeOp {
        scope: RuntimeScope::Collection,
        name: "token".into(),
        value: Some("tok-SECRET".into()),
    }];
    let json = serde_json::to_string(&r).unwrap();
    assert!(!json.contains("tok-SECRET"));
    assert!(!json.contains("secret_values"));
    assert!(!json.contains("runtime_ops"));
    let back: RunResult = serde_json::from_str(&json).unwrap();
    assert!(back.secret_values.is_empty() && back.runtime_ops.is_empty());
}

#[test]
fn error_result_round_trips() {
    let mut r = full_result();
    r.response = Err(RunError::Http(HttpError::Cancelled));
    let json = serde_json::to_string(&r).unwrap();
    assert_eq!(serde_json::from_str::<RunResult>(&json).unwrap(), r);
}

#[test]
fn json_without_script_requests_still_deserializes() {
    let mut v = serde_json::to_value(full_result()).unwrap();
    v["scripts"].as_object_mut().unwrap().remove("requests");
    let back: RunResult = serde_json::from_value(v).unwrap();
    assert!(back.scripts.requests.is_empty());
}

#[test]
fn json_without_next_request_still_deserializes() {
    let mut v = serde_json::to_value(full_result()).unwrap();
    v.as_object_mut().unwrap().remove("next_request");
    let back: RunResult = serde_json::from_value(v).unwrap();
    assert_eq!(back.next_request, None);
}
