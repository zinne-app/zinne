use rc_core::format::parse_request;
use rc_core::model::*;
use serde_json::json;

const SPEC: &str = include_str!("fixtures/spec-example.toml");

fn kv(name: &str, value: &str, enabled: bool) -> KeyValue {
    KeyValue {
        name: name.into(),
        value: value.into(),
        enabled,
    }
}

#[test]
fn parses_spec_example() {
    let r = parse_request(SPEC).unwrap();
    assert_eq!(r.method, Method::Post);
    assert_eq!(r.url, "{{baseUrl}}/auth/login");
    assert!(
        r.headers
            .contains(&kv("Content-Type", "application/json", true))
    );
    match &r.body {
        Body::Json(s) => assert!(s.contains(r#""email": "{{email}}""#)),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        r.asserts[0],
        Assert {
            expr: "res.status".into(),
            op: AssertOp::Eq,
            value: Some(json!(200)),
            enabled: true
        }
    );
    assert_eq!(r.captures[0].var, "token");
    assert!(r.scripts.post.contains("pm.test"));
}

#[test]
fn minimal_file_defaults() {
    let r = parse_request("name=\"x\"\nmethod=\"GET\"\nurl=\"http://a\"").unwrap();
    assert_eq!(r.auth, Auth::Inherit);
    assert_eq!(r.body, Body::None);
    assert!(r.params.is_empty() && r.headers.is_empty() && r.asserts.is_empty());
}

#[test]
fn repeated_param_and_disabled() {
    let r = parse_request("[params]\nids=[\"1\",\"2\"]\n[params_disabled]\npage=\"3\"").unwrap();
    assert_eq!(
        r.params,
        vec![
            kv("ids", "1", true),
            kv("ids", "2", true),
            kv("page", "3", false)
        ]
    );
}

#[test]
fn custom_method() {
    let r = parse_request("method = \"PURGE\"").unwrap();
    assert_eq!(r.method, Method::Custom("PURGE".into()));
}

#[test]
fn syntax_error_has_line() {
    let e = parse_request("name = \"x\"\nmethod = \"GET\"\nurl = = \n").unwrap_err();
    assert_eq!(e.line, Some(3));
    assert!(e.to_string().starts_with("line 3: "));
}

#[test]
fn bad_body_type_is_error() {
    let e = parse_request("[body]\ntype=\"yaml\"").unwrap_err();
    assert!(e.message.contains("yaml"));
}

#[test]
fn method_from_name_maps_known_and_custom() {
    for m in Method::KNOWN {
        assert_eq!(Method::from_name(m.as_str()), m);
    }
    assert_eq!(Method::from_name("PURGE"), Method::Custom("PURGE".into()));
    // Wire names are case-sensitive.
    assert_eq!(Method::from_name("get"), Method::Custom("get".into()));
}
