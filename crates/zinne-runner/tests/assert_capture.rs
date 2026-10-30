use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use bytes::Bytes;
use indexmap::IndexMap;
use serde_json::{Value, json};
use zinne_core::collection::{Collection, Folder};
use zinne_core::format::meta::{CollectionMeta, FolderMeta};
use zinne_core::model::*;
use zinne_core::runtime::RuntimeVars;
use zinne_core::vars::VarContext;
use zinne_http::HttpResponse;
use zinne_runner::{AssertResult, ResponseView, capture, check};

fn collection(vars: &[(&str, &str)]) -> Collection {
    let meta = CollectionMeta {
        version: 1,
        environments: Vec::new(),
        name: "t".into(),
        vars: vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<IndexMap<_, _>>(),
        headers: vec![],
        auth: Auth::None,
        scripts: Scripts::default(),
        openapi: Vec::new(),
    };
    Collection {
        root: PathBuf::new(),
        meta,
        tree: Folder {
            path: "".into(),
            name: "".into(),
            meta: FolderMeta::default(),
            children: vec![],
        },
        environments: vec![],
        secrets: HashMap::new(),
        problems: vec![],
        fingerprints: HashMap::new(),
    }
}

fn resp(body: &[u8], headers: &[(&str, &str)]) -> HttpResponse {
    HttpResponse {
        status: 200,
        reason: "OK".into(),
        headers: headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        body: Bytes::copy_from_slice(body),
        elapsed: Duration::from_millis(42),
        final_url: "http://h/".into(),
        redirects: vec![],
    }
}

fn run_assert(r: &HttpResponse, expr: &str, op: AssertOp, value: Option<Value>) -> AssertResult {
    run_assert_vars(r, expr, op, value, &[])
}

fn run_assert_vars(
    r: &HttpResponse,
    expr: &str,
    op: AssertOp,
    value: Option<Value>,
    vars: &[(&str, &str)],
) -> AssertResult {
    let c = collection(vars);
    let rt = RuntimeVars::default();
    let ctx = VarContext::new(&c, None, &rt);
    let a = Assert {
        expr: expr.into(),
        op,
        value,
        enabled: true,
    };
    check(&a, &ResponseView::new(r), &ctx)
}

#[test]
fn status_eq_200_passes() {
    let r = resp(b"", &[]);
    assert!(run_assert(&r, "res.status", AssertOp::Eq, Some(json!(200))).passed);
}

#[test]
fn status_eq_string_200_passes() {
    let r = resp(b"", &[]);
    assert!(run_assert(&r, "res.status", AssertOp::Eq, Some(json!("200"))).passed);
    assert!(run_assert(&r, "res.status", AssertOp::Neq, Some(json!("201"))).passed);
}

#[test]
fn time_is_millis_number() {
    let r = resp(b"", &[]);
    assert_eq!(ResponseView::new(&r).eval("res.time"), Ok(json!(42)));
}

#[test]
fn header_case_insensitive() {
    let r = resp(b"", &[("Content-Type", "application/json")]);
    let res = run_assert(
        &r,
        "res.headers.content-type",
        AssertOp::Contains,
        Some(json!("json")),
    );
    assert!(res.passed, "{}", res.message);
}

#[test]
fn repeated_headers_joined_and_missing_is_err() {
    let r = resp(b"", &[("X-A", "1"), ("x-a", "2")]);
    let v = ResponseView::new(&r);
    assert_eq!(v.eval("res.headers.X-a"), Ok(json!("1, 2")));
    assert!(v.eval("res.headers.nope").is_err());
}

#[test]
fn body_nested_path() {
    let r = resp(br#"{"items":[{"id":7}]}"#, &[]);
    let res = run_assert(&r, "res.body.items[0].id", AssertOp::Eq, Some(json!(7)));
    assert!(res.passed, "{}", res.message);
}

#[test]
fn bracket_key_path() {
    let r = resp(br#"{"a.b":5}"#, &[]);
    let res = run_assert(&r, r#"res.body["a.b"]"#, AssertOp::Eq, Some(json!(5)));
    assert!(res.passed, "{}", res.message);
}

#[test]
fn missing_path_is_err_and_null_does_not_exist() {
    let r = resp(br#"{"items":[1],"n":null}"#, &[]);
    let v = ResponseView::new(&r);
    let e = v.eval("res.body.items[3]").unwrap_err();
    assert!(e.contains("res.body.items[3]"), "{e}");
    assert_eq!(v.eval("res.body.n"), Ok(Value::Null));
    assert!(!run_assert(&r, "res.body.n", AssertOp::Exists, None).passed);
    assert!(!run_assert(&r, "res.body.zzz", AssertOp::Exists, None).passed);
    assert!(run_assert(&r, "res.body.items", AssertOp::Exists, None).passed);
}

#[test]
fn failure_message_is_readable() {
    let r = resp(b"", &[]);
    let res = run_assert(&r, "res.status", AssertOp::Eq, Some(json!(201)));
    assert!(!res.passed);
    assert!(res.message.contains("201"), "{}", res.message);
    assert!(res.message.contains("200"), "{}", res.message);
    assert_eq!(res.actual, Some(json!(200)));
}

#[test]
fn body_path_on_non_json_fails_cleanly() {
    let bodies: [&[u8]; 3] = [b"<html>", b"", &[0xff, 0xfe, 0x00]];
    for body in bodies {
        let r = resp(body, &[]);
        let res = run_assert(&r, "res.body.id", AssertOp::Exists, None);
        assert!(!res.passed);
        assert!(res.message.contains("not JSON"), "{}", res.message);
        assert!(res.actual.is_none());
    }
}

#[test]
fn plain_body_on_non_json_is_string() {
    let r = resp(b"<html>", &[]);
    assert_eq!(ResponseView::new(&r).eval("res.body"), Ok(json!("<html>")));
    let r = resp(br#"{"a":1}"#, &[]);
    assert_eq!(ResponseView::new(&r).eval("res.body"), Ok(json!({"a":1})));
}

#[test]
fn matches_regex() {
    let r = resp(br#"{"id":"abc-123"}"#, &[]);
    assert!(
        run_assert(
            &r,
            "res.body.id",
            AssertOp::Matches,
            Some(json!(r"^abc-\d+$"))
        )
        .passed
    );
    assert!(!run_assert(&r, "res.body.id", AssertOp::Matches, Some(json!(r"^\d+$"))).passed);
    let bad = run_assert(&r, "res.body.id", AssertOp::Matches, Some(json!("(")));
    assert!(!bad.passed);
    assert!(bad.message.contains("regex"), "{}", bad.message);
}

#[test]
fn contains_for_arrays_and_objects() {
    let r = resp(br#"{"a":[1,"x"],"o":{"k":1}}"#, &[]);
    assert!(run_assert(&r, "res.body.a", AssertOp::Contains, Some(json!("x"))).passed);
    assert!(!run_assert(&r, "res.body.a", AssertOp::Contains, Some(json!(2))).passed);
    assert!(run_assert(&r, "res.body.o", AssertOp::Contains, Some(json!("k"))).passed);
}

#[test]
fn is_type_array() {
    let r = resp(br#"{"a":[1]}"#, &[]);
    assert!(run_assert(&r, "res.body.a", AssertOp::IsType, Some(json!("array"))).passed);
    assert!(!run_assert(&r, "res.body.a", AssertOp::IsType, Some(json!("string"))).passed);
    let bad = run_assert(&r, "res.body.a", AssertOp::IsType, Some(json!("blob")));
    assert!(!bad.passed);
    assert!(bad.message.contains("blob"), "{}", bad.message);
}

#[test]
fn gt_on_string_fails_with_message() {
    let r = resp(br#"{"s":"abc","n":5}"#, &[]);
    let res = run_assert(&r, "res.body.s", AssertOp::Gt, Some(json!(1)));
    assert!(!res.passed);
    assert!(res.message.contains("string"), "{}", res.message);
    assert!(run_assert(&r, "res.body.n", AssertOp::Gt, Some(json!(4))).passed);
    assert!(run_assert(&r, "res.body.n", AssertOp::Lt, Some(json!(6))).passed);
    assert!(!run_assert(&r, "res.body.n", AssertOp::Lt, Some(json!("6"))).passed);
}

#[test]
fn expected_value_interpolated() {
    let r = resp(br#"{"user":"ana"}"#, &[]);
    let res = run_assert_vars(
        &r,
        "res.body.user",
        AssertOp::Eq,
        Some(json!("{{me}}")),
        &[("me", "ana")],
    );
    assert!(res.passed, "{}", res.message);
    assert_eq!(res.expected, Some(json!("ana")));
}

#[test]
fn unknown_expression_fails() {
    let r = resp(b"", &[]);
    let res = run_assert(&r, "foo.bar", AssertOp::Exists, None);
    assert!(!res.passed);
    assert!(
        res.message.contains("unknown expression"),
        "{}",
        res.message
    );
}

fn cap(from: &str) -> Capture {
    Capture {
        var: "v".into(),
        from: from.into(),
        enabled: true,
    }
}

#[test]
fn capture_string_and_object() {
    let r = resp(br#"{"token":"abc","user":{"id":1}}"#, &[]);
    let v = ResponseView::new(&r);
    assert_eq!(
        capture(&cap("res.body.token"), &v).value.as_deref(),
        Some("abc")
    );
    assert_eq!(
        capture(&cap("res.body.user"), &v).value.as_deref(),
        Some(r#"{"id":1}"#)
    );
    let bad = capture(&cap("res.body.zzz"), &v);
    assert!(bad.value.is_none() && bad.error.is_some());
    assert_eq!(bad.var, "v");
}

#[test]
fn capture_cookie() {
    let r = resp(
        b"",
        &[("Set-Cookie", "other=1"), ("set-cookie", "sid=xyz; Path=/")],
    );
    let v = ResponseView::new(&r);
    assert_eq!(
        capture(&cap("res.cookies.sid"), &v).value.as_deref(),
        Some("xyz")
    );
    assert!(capture(&cap("res.cookies.SID"), &v).error.is_some());
}

#[test]
fn pass_message_shows_expected_value() {
    let r = resp(b"{}", &[]);
    let res = run_assert(&r, "res.status", AssertOp::Eq, Some(json!(200)));
    assert!(res.passed);
    assert_eq!(res.message, "res.status eq 200");
    let res = run_assert(&r, "res.body", AssertOp::Exists, None);
    assert_eq!(res.message, "res.body exists");
    let res = run_assert(&r, "res.status", AssertOp::Eq, Some(json!("{{x}}")));
    assert!(!res.passed);
}
