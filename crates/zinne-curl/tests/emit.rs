use std::path::PathBuf;

use zinne_core::model::*;
use zinne_curl::{CurlNotice, notice_summary, parse_curl, substitute_base_url, to_curl};

fn kv(n: &str, v: &str) -> KeyValue {
    KeyValue {
        name: n.into(),
        value: v.into(),
        enabled: true,
    }
}

fn req(method: Method, url: &str) -> Request {
    Request {
        method,
        url: url.into(),
        ..Default::default()
    }
}

fn part(n: &str, v: PartValue) -> Part {
    Part {
        name: n.into(),
        value: v,
        enabled: true,
    }
}

fn round_trip_rows() -> Vec<(&'static str, Request)> {
    let mut rows = Vec::new();
    let mut r = req(Method::Get, "https://api.x.com/items");
    r.params = vec![kv("q", "a b&c"), kv("q", "2"), kv("empty", "")];
    r.headers = vec![kv("Accept", "application/json"), kv("X-Empty", "")];
    rows.push(("get params", r));

    let mut r = req(Method::Post, "https://api.x.com/items");
    r.headers = vec![kv("Content-Type", "application/json")];
    r.body = Body::Json("{\"a\": \"it's\",\n \"b\": [1, 2]}".into());
    rows.push(("post json", r));

    let mut r = req(Method::Put, "https://api.x.com/items/1");
    r.headers = vec![kv("Content-Type", "text/plain")];
    r.body = Body::Text("hello world\nsecond line".into());
    rows.push(("put text", r));

    let mut r = req(Method::Patch, "https://api.x.com/items/1");
    r.headers = vec![kv("Content-Type", "application/xml")];
    r.body = Body::Xml("<a x='1'><b/></a>".into());
    rows.push(("patch xml", r));

    let mut r = req(Method::Post, "https://api.x.com/login");
    r.body = Body::FormUrlEncoded(vec![
        kv("user", "a b"),
        kv("pass", "x&y=z'\"{{pw}}"),
        kv("empty", ""),
    ]);
    rows.push(("form", r));

    let mut r = req(Method::Post, "https://api.x.com/login");
    r.body = Body::FormUrlEncoded(vec![kv("a b&c=d", "1"), kv("é", "2")]);
    rows.push(("form odd names", r));

    let mut r = req(Method::Get, "https://api.x.com/a[0]");
    r.params = vec![kv("f[]", "{x}")];
    rows.push(("url glob chars", r));

    let mut r = req(Method::Post, "https://api.x.com/upload");
    r.body = Body::Multipart(vec![
        part("title", PartValue::Text("hello world".into())),
        part("doc", PartValue::File(PathBuf::from("/tmp/a b/file.txt"))),
        part("semi", PartValue::Text("a;b".into())),
        part("at", PartValue::Text("@notfile".into())),
        part("lt", PartValue::Text("<notfile".into())),
        part("quote", PartValue::Text("it's".into())),
    ]);
    rows.push(("multipart", r));

    let mut r = req(Method::Post, "https://api.x.com/raw");
    r.headers = vec![kv("Content-Type", "application/octet-stream")];
    r.body = Body::File(PathBuf::from("/data/blob.bin"));
    rows.push(("file", r));

    let mut r = req(Method::Get, "https://api.x.com/me");
    r.auth = Auth::Basic {
        username: "alice".into(),
        password: "p:w 'd".into(),
    };
    rows.push(("basic", r));

    let mut r = req(Method::Get, "https://api.x.com/me");
    r.auth = Auth::Bearer {
        token: "tok.en-123".into(),
    };
    rows.push(("bearer", r));

    let mut r = req(Method::Get, "https://api.x.com/me");
    r.auth = Auth::Digest {
        username: "alice".into(),
        password: "p:w 'd".into(),
    };
    rows.push(("digest", r));

    let mut r = req(Method::Get, "https://b.s3.eu-west-1.amazonaws.com/k");
    r.auth = Auth::AwsSigV4(AwsSigV4 {
        access_key: "AK".into(),
        secret_key: "s/k+1".into(),
        session_token: "tok==".into(),
        region: "eu-west-1".into(),
        service: "s3".into(),
    });
    rows.push(("aws signature", r));

    rows.push(("head", req(Method::Head, "https://api.x.com/")));
    rows.push(("options", req(Method::Options, "https://api.x.com/")));
    rows.push((
        "custom method",
        req(Method::Custom("PURGE".into()), "https://api.x.com/c"),
    ));

    let mut r = req(Method::Delete, "https://api.x.com/items/1");
    r.settings = RequestSettings {
        skip_tls_verify: Some(true),
        follow_redirects: Some(true),
        timeout_ms: Some(1500),
    };
    rows.push(("settings", r));

    let mut r = req(Method::Get, "https://api.x.com/t");
    r.settings.timeout_ms = Some(30000);
    rows.push(("whole-second timeout", r));

    let mut r = req(Method::Get, "{{baseUrl}}/users/{{id}}/café");
    r.params = vec![kv("name", "Zoë {{who}}"), kv("k{{n}}", "it's")];
    r.headers = vec![
        kv("X-Token", "{{token}}"),
        kv("Content-Type", "application/json"),
    ];
    r.body = Body::Json("{\"name\": \"{{name}}\", \"emoji\": \"é'\"}".into());
    rows.push(("vars unicode quote", r));

    let mut r = req(Method::Get, "https://api.x.com/body");
    r.headers = vec![kv("Content-Type", "application/json")];
    r.body = Body::Json("{\"a\":1}".into());
    rows.push(("get with body", r));

    let mut r = req(Method::Delete, "https://api.x.com/body");
    r.headers = vec![kv("Content-Type", "application/json")];
    r.body = Body::Json("[1]".into());
    rows.push(("delete with body", r));

    let mut r = req(Method::Post, "https://api.x.com/{{path}}");
    r.body = Body::Multipart(vec![
        part("{{f}}", PartValue::File(PathBuf::from("{{dir}}/x.bin"))),
        part("t", PartValue::Text("{{v}}".into())),
    ]);
    rows.push(("multipart vars", r));

    let mut r = req(Method::WebSocket, "wss://chat.x.com/v1");
    r.headers = vec![kv("Sec-WebSocket-Protocol", "chat")];
    rows.push(("websocket", r));
    rows
}

#[test]
fn round_trip_table() {
    for (name, r) in round_trip_rows() {
        let cmd = to_curl(&r);
        let back = parse_curl(&cmd).unwrap_or_else(|e| panic!("{name}: {e}\n{cmd}"));
        assert_eq!(back.request, r, "{name}\n{cmd}");
        assert!(back.notices.is_empty(), "{name}: {:?}", back.notices);
    }
}

#[test]
fn disabled_items_are_not_emitted() {
    let mut r = req(Method::Post, "https://api.x.com/x");
    r.params = vec![
        kv("a", "1"),
        KeyValue {
            enabled: false,
            ..kv("off", "1")
        },
    ];
    r.headers = vec![KeyValue {
        enabled: false,
        ..kv("X-Off", "1")
    }];
    r.body = Body::FormUrlEncoded(vec![
        kv("f", "1"),
        KeyValue {
            enabled: false,
            ..kv("g", "2")
        },
    ]);
    let cmd = to_curl(&r);
    assert!(!cmd.contains("off") && !cmd.contains("X-Off") && !cmd.contains("g="));
    let back = parse_curl(&cmd).unwrap().request;
    assert_eq!(back.params, vec![kv("a", "1")]);
    assert_eq!(back.body, Body::FormUrlEncoded(vec![kv("f", "1")]));
}

#[test]
fn url_with_query_plus_params_is_normalized() {
    let mut r = req(Method::Get, "https://api.x.com/s?a=1&b=2");
    r.params = vec![kv("c", "3")];
    let cmd = to_curl(&r);
    assert!(cmd.contains("'https://api.x.com/s?a=1&b=2&c=3'"), "{cmd}");
    let back = parse_curl(&cmd).unwrap().request;
    assert_eq!(back.url, "https://api.x.com/s");
    assert_eq!(back.params, vec![kv("a", "1"), kv("b", "2"), kv("c", "3")]);
}

#[test]
fn api_key_goes_to_header_or_query() {
    let mut r = req(Method::Get, "https://api.x.com/k");
    r.auth = Auth::ApiKey {
        key: "X-Api-Key".into(),
        value: "s3".into(),
        location: ApiKeyLocation::Header,
    };
    assert!(to_curl(&r).contains("-H 'X-Api-Key: s3'"));
    r.auth = Auth::ApiKey {
        key: "api_key".into(),
        value: "s 3".into(),
        location: ApiKeyLocation::Query,
    };
    assert!(to_curl(&r).contains("'https://api.x.com/k?api_key=s+3'"));
    r.auth = Auth::None;
    assert_eq!(to_curl(&r), "curl \\\n  'https://api.x.com/k'");
}

#[test]
fn json_body_without_ct_gets_header() {
    let mut r = req(Method::Post, "https://api.x.com/j");
    r.body = Body::Json("{\"a\":1}".into());
    let back = parse_curl(&to_curl(&r)).unwrap().request;
    let mut expected = r.clone();
    expected
        .headers
        .push(kv("Content-Type", "application/json"));
    assert_eq!(back, expected);
}

#[test]
fn text_and_xml_bodies_get_their_content_type() {
    let mut r = req(Method::Post, "https://api.x.com/j");
    r.body = Body::Text("plain".into());
    assert!(to_curl(&r).contains("-H 'Content-Type: text/plain'"));
    r.body = Body::Xml("<a/>".into());
    assert!(to_curl(&r).contains("-H 'Content-Type: application/xml'"));
}

#[test]
fn emit_format_exact() {
    let mut r = req(Method::Post, "https://api.x.com/items");
    r.params = vec![kv("v", "1")];
    r.headers = vec![kv("Accept", "application/json")];
    r.body = Body::Json("{\"a\":\"it's\"}".into());
    let want = "curl \\\n  'https://api.x.com/items?v=1' \\\n  -H 'Accept: application/json' \\\n  -H 'Content-Type: application/json' \\\n  --data-raw '{\"a\":\"it'\\''s\"}'";
    assert_eq!(to_curl(&r), want);
}

#[test]
fn head_and_method_flags() {
    assert!(to_curl(&req(Method::Head, "http://h/")).contains(" -I"));
    assert!(!to_curl(&req(Method::Get, "http://h/")).contains("-X"));
    let mut r = req(Method::Get, "http://h/");
    r.body = Body::Text("x".into());
    assert!(to_curl(&r).contains("-X 'GET'"));
    r.method = Method::Post;
    assert!(!to_curl(&r).contains("-X"));
}

#[test]
fn substitute_base_url_cases() {
    let mut r = req(Method::Get, "https://api.x.com/users");
    let n = substitute_base_url(&mut r, "https://api.x.com");
    assert_eq!(r.url, "{{baseUrl}}/users");
    assert_eq!(
        n,
        Some(CurlNotice::ReplacedBaseUrl {
            from: "https://api.x.com".into()
        })
    );

    let mut r = req(Method::Get, "https://api.x.com2/u");
    assert_eq!(substitute_base_url(&mut r, "https://api.x.com"), None);
    assert_eq!(r.url, "https://api.x.com2/u");

    let mut r = req(Method::Get, "https://api.x.com/u");
    assert!(substitute_base_url(&mut r, "https://api.x.com/").is_some());
    assert_eq!(r.url, "{{baseUrl}}/u");

    let mut r = req(Method::Get, "https://api.x.com/u");
    assert_eq!(substitute_base_url(&mut r, ""), None);
    assert_eq!(substitute_base_url(&mut r, "/"), None);
    assert_eq!(r.url, "https://api.x.com/u");

    let mut r = req(Method::Get, "https://api.x.com");
    assert!(substitute_base_url(&mut r, "https://api.x.com").is_some());
    assert_eq!(r.url, "{{baseUrl}}");

    let mut r = req(Method::Get, "https://api.x.com?a=1");
    assert!(substitute_base_url(&mut r, "https://api.x.com").is_some());
    assert_eq!(r.url, "{{baseUrl}}?a=1");
}

#[test]
fn notice_summary_cases() {
    assert_eq!(notice_summary(&[]), None);
    let notices = vec![
        CurlNotice::IgnoredFlag("--http2".into()),
        CurlNotice::IgnoredFlag("--foo".into()),
        CurlNotice::ReplacedBaseUrl {
            from: "https://api.x.com".into(),
        },
    ];
    assert_eq!(
        notice_summary(&notices).as_deref(),
        Some("Ignored --http2, --foo. Replaced https://api.x.com with {{baseUrl}}.")
    );
    let one = [CurlNotice::ExtraArgument("x".into())];
    assert_eq!(
        notice_summary(&one).as_deref(),
        Some("Ignored extra argument x.")
    );
}

#[test]
fn empty_bodies_still_post() {
    let mut r = req(Method::Post, "https://api.x.com/x");
    r.body = Body::FormUrlEncoded(vec![KeyValue {
        enabled: false,
        ..kv("g", "2")
    }]);
    assert!(to_curl(&r).contains("-X 'POST'"));
    r.body = Body::Multipart(vec![]);
    assert!(to_curl(&r).contains("-X 'POST'"));
    r.method = Method::Get;
    assert!(!to_curl(&r).contains("-X"));
}

#[test]
fn glob_chars_get_dash_g() {
    assert!(to_curl(&req(Method::Get, "{{baseUrl}}/x")).contains("\n  -g"));
    assert!(!to_curl(&req(Method::Get, "http://h/x")).contains("-g"));
}

#[test]
fn graphql_body_survives_a_round_trip() {
    let mut r = req(Method::Post, "https://api.x.com/graphql");
    r.body = Body::GraphQl(Box::new(GraphQl {
        query: "query A($s: String) {\n  a(s: $s, t: \"it's\")\n}".into(),
        variables: "{\n  \"s\": \"x\"\n}".into(),
        operation: "A".into(),
        connection: String::new(),
    }));
    let back = parse_curl(&to_curl(&r)).unwrap().request;
    assert_eq!(back.body, r.body);
    assert_eq!(back.headers, [kv("Content-Type", "application/json")]);
    assert_eq!(back.method, Method::Post);
}

#[test]
fn a_search_query_stays_json() {
    let text = r#"{"query":"shoes"}"#;
    let back = parse_curl(&format!("curl https://h/search --json '{text}'")).unwrap();
    assert_eq!(back.request.body, Body::Json(text.into()));
}

/// cURL opens a WebSocket for a `ws` URL and can't send the messages.
#[test]
fn websocket_command() {
    let mut r = req(Method::WebSocket, "https://chat.x.com");
    r.body = Body::Json("{}".into());
    r.messages = vec![Message::default()];
    let cmd = to_curl(&r);
    assert!(cmd.contains("wss://chat.x.com"), "{cmd}");
    assert!(!cmd.contains("data") && !cmd.contains("-X"), "{cmd}");

    // As a browser copies it.
    let copied = parse_curl(
        "curl 'wss://chat.x.com/' -H 'Upgrade: websocket' -H 'Connection: Upgrade' \\\n  -H 'Sec-WebSocket-Key: abc==' -H 'Sec-WebSocket-Version: 13' -H 'Origin: https://x.com'",
    )
    .unwrap();
    assert_eq!(copied.request.method, Method::WebSocket);
    assert_eq!(copied.request.headers, [kv("Origin", "https://x.com")]);
}
