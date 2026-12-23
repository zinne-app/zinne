use std::path::PathBuf;

use serde_json::json;
use zinne_core::format::{parse_request, write_request};
use zinne_core::model::*;

const HANDWRITTEN: &str = include_str!("fixtures/handwritten.toml");
const SPEC: &str = include_str!("fixtures/spec-example.toml");

fn kv(name: &str, value: &str, enabled: bool) -> KeyValue {
    KeyValue {
        name: name.into(),
        value: value.into(),
        enabled,
    }
}

fn comment_lines(src: &str) -> Vec<&str> {
    src.lines()
        .filter(|l| l.trim_start().starts_with('#'))
        .collect()
}

#[test]
fn roundtrip_handwritten_is_byte_identical() {
    let r = parse_request(HANDWRITTEN).unwrap();
    assert_eq!(write_request(&r, Some(HANDWRITTEN)), HANDWRITTEN);
}

#[test]
fn roundtrip_spec_example_is_byte_identical() {
    let r = parse_request(SPEC).unwrap();
    assert_eq!(write_request(&r, Some(SPEC)), SPEC);
}

#[test]
fn edit_one_header_touches_one_line() {
    let mut r = parse_request(HANDWRITTEN).unwrap();
    r.headers
        .iter_mut()
        .find(|h| h.name == "Content-Type")
        .unwrap()
        .value = "text/plain".into();
    let out = write_request(&r, Some(HANDWRITTEN));

    let before: Vec<&str> = HANDWRITTEN.lines().collect();
    let after: Vec<&str> = out.lines().collect();
    assert_eq!(before.len(), after.len(), "{out}");
    let diffs: Vec<usize> = (0..before.len())
        .filter(|&i| before[i] != after[i])
        .collect();
    assert_eq!(diffs.len(), 1, "{out}");
    let i = diffs[0];
    assert!(before[i].starts_with("Content-Type"), "{}", before[i]);
    assert_eq!(
        after[i],
        r#"Content-Type = "text/plain"   # sent with the body"#
    );
    assert_eq!(parse_request(&out).unwrap(), r);
}

#[test]
fn unknown_keys_preserved() {
    let edits: Vec<fn(&mut Request)> = vec![
        |r| r.headers[0].value = "text/html".into(),
        |r| r.method = Method::Put,
        |r| {
            r.auth = Auth::Basic {
                username: "u".into(),
                password: "p".into(),
            }
        },
        |r| r.auth = Auth::Inherit,
        |r| r.body = Body::Text("hello\nworld\n".into()),
        |r| r.params.push(kv("page", "2", true)),
        |r| r.asserts[0].value = Some(json!(200)),
        |r| {
            r.captures.push(Capture {
                var: "name".into(),
                from: "res.body.name".into(),
                enabled: false,
            })
        },
        |r| r.settings.timeout_ms = None,
        |r| {
            r.messages.push(Message {
                content: "hi".into(),
                ..Message::default()
            })
        },
        |r| r.scripts.post = "console.log(1);\n".into(),
    ];
    for (n, edit) in edits.iter().enumerate() {
        let mut r = parse_request(HANDWRITTEN).unwrap();
        edit(&mut r);
        let out = write_request(&r, Some(HANDWRITTEN));
        assert!(out.contains("x-team = \"core\""), "edit {n}:\n{out}");
        for c in comment_lines(HANDWRITTEN) {
            assert!(out.lines().any(|l| l == c), "edit {n} lost {c:?}:\n{out}");
        }
        assert_eq!(parse_request(&out).unwrap(), r, "edit {n}:\n{out}");
    }
}

fn full_request() -> Request {
    Request {
        name: "Everything".into(),
        method: Method::Custom("PURGE".into()),
        url: "{{baseUrl}}/things/{{id}}".into(),
        params: vec![
            kv("page", "1", true),
            kv("tag", "a", true),
            kv("tag", "b", true),
            kv("debug", "true", false),
        ],
        path_params: vec![],
        headers: vec![
            kv("Accept", "application/json", true),
            kv("X-Trace", "on", false),
        ],
        auth: Auth::Inherit,
        body: Body::None,
        grpc: Grpc {
            method: "demo.Greeter/SayHello".into(),
            protos: vec!["protos/greeter.proto".into(), "b.proto".into()],
            import_paths: vec!["protos".into()],
        },
        messages: vec![
            Message {
                name: "Subscribe".into(),
                kind: MessageKind::Json,
                content: "{\n  \"id\": \"{{id}}\"\n}\n".into(),
            },
            Message::default(),
            Message {
                name: String::new(),
                kind: MessageKind::Binary,
                content: "AAEC".into(),
            },
        ],
        asserts: vec![
            Assert {
                expr: "res.status".into(),
                op: AssertOp::Eq,
                value: Some(json!(200)),
                enabled: true,
            },
            Assert {
                expr: "res.body.items".into(),
                op: AssertOp::Exists,
                value: None,
                enabled: false,
            },
            Assert {
                expr: "res.body.user".into(),
                op: AssertOp::Eq,
                value: Some(json!({"name": "x", "tags": ["a", "b"], "n": 1.5})),
                enabled: true,
            },
            Assert {
                expr: "res.body.kind".into(),
                op: AssertOp::IsType,
                value: Some(json!("string")),
                enabled: true,
            },
        ],
        captures: vec![
            Capture {
                var: "token".into(),
                from: "res.body.token".into(),
                enabled: true,
            },
            Capture {
                var: "old".into(),
                from: "res.headers.x-old".into(),
                enabled: false,
            },
        ],
        scripts: Scripts {
            pre: "pm.environment.set(\"a\", 1);\n".into(),
            post: "pm.test(\"ok\", () => {});\nconsole.log('done')".into(),
        },
        settings: RequestSettings {
            timeout_ms: Some(2500),
            follow_redirects: Some(false),
            skip_tls_verify: Some(true),
        },
        source: Some(Source {
            openapi: "openapi.yaml".into(),
            operation: "getThing".into(),
        }),
    }
}

#[test]
fn fresh_write_parses_back() {
    let bodies = vec![
        Body::None,
        Body::Json("{\n  \"a\": 1\n}\n".into()),
        Body::Text("no trailing newline\nsecond line".into()),
        Body::Text("single line".into()),
        Body::Xml("<a>\n  <b/>\n</a>\n".into()),
        Body::FormUrlEncoded(vec![
            kv("user", "bob", true),
            kv("role", "a", true),
            kv("role", "b", true),
            kv("secret", "x", false),
        ]),
        Body::Multipart(vec![
            Part {
                name: "meta".into(),
                value: PartValue::Text("{\"a\":1}".into()),
                enabled: true,
            },
            Part {
                name: "upload".into(),
                value: PartValue::File(PathBuf::from("files/a.png")),
                enabled: true,
            },
            Part {
                name: "old".into(),
                value: PartValue::Text("v".into()),
                enabled: false,
            },
        ]),
        Body::File(PathBuf::from("payloads/big.bin")),
    ];
    let auths = vec![
        Auth::Inherit,
        Auth::None,
        Auth::Bearer {
            token: "{{token}}".into(),
        },
        Auth::Basic {
            username: "u".into(),
            password: "p".into(),
        },
        Auth::ApiKey {
            key: "X-Api-Key".into(),
            value: "k".into(),
            location: ApiKeyLocation::Header,
        },
        Auth::ApiKey {
            key: "api_key".into(),
            value: "k".into(),
            location: ApiKeyLocation::Query,
        },
    ];
    for body in &bodies {
        for auth in &auths {
            let r = Request {
                body: body.clone(),
                auth: auth.clone(),
                ..full_request()
            };
            let out = write_request(&r, None);
            assert_eq!(parse_request(&out).unwrap(), r, "\n{out}");
        }
    }
    // Default request too: everything omitted except name/method/url.
    let r = Request::default();
    let out = write_request(&r, None);
    assert_eq!(parse_request(&out).unwrap(), r, "\n{out}");
}

#[test]
fn fresh_write_is_canonical() {
    let r = Request {
        body: Body::Json("{\n  \"a\": 1\n}\n".into()),
        auth: Auth::Bearer { token: "t".into() },
        ..full_request()
    };
    let out = write_request(&r, None);
    let order = [
        "name = ",
        "method = ",
        "url = ",
        "[params]",
        "[params_disabled]",
        "[headers]",
        "[headers_disabled]",
        "[auth]",
        "[body]",
        "[[assert]]",
        "[[capture]]",
        "[script]",
        "[settings]",
        "[source]",
    ];
    let pos: Vec<usize> = order
        .iter()
        .map(|k| out.find(k).unwrap_or_else(|| panic!("{k} missing:\n{out}")))
        .collect();
    assert!(pos.windows(2).all(|w| w[0] < w[1]), "\n{out}");
    assert!(
        out.contains("content = '''\n{\n  \"a\": 1\n}\n'''"),
        "\n{out}"
    );

    // Empty sections are omitted.
    let out = write_request(&Request::default(), None);
    assert!(!out.contains('['), "\n{out}");
}

#[test]
fn script_with_triple_quote_survives() {
    let mut r = full_request();
    r.scripts.pre = "const s = '''x''';\nconsole.log(\"a\\tb \\\\ \"\"\" end\");\n".into();
    r.scripts.post = "let q = '''\n".into();
    let out = write_request(&r, None);
    assert_eq!(parse_request(&out).unwrap(), r, "\n{out}");

    let mut r = parse_request(HANDWRITTEN).unwrap();
    r.scripts.pre = "a = '''b'''\n\u{7}bell".into();
    let out = write_request(&r, Some(HANDWRITTEN));
    assert_eq!(parse_request(&out).unwrap(), r, "\n{out}");
}

#[test]
fn reordered_headers_and_new_capture_parse_back() {
    let mut r = parse_request(HANDWRITTEN).unwrap();
    r.headers.swap(0, 1);
    r.captures.push(Capture {
        var: "n".into(),
        from: "res.body.n".into(),
        enabled: false,
    });
    r.asserts.clear();
    r.params.clear();
    let out = write_request(&r, Some(HANDWRITTEN));
    assert_eq!(parse_request(&out).unwrap(), r, "\n{out}");
    assert!(
        !out.contains("[params]") && !out.contains("[[assert]]"),
        "\n{out}"
    );
}

#[test]
fn default_keys_absent_from_file_are_not_added() {
    let src = "# no method: GET\nurl = \"http://a\" # here\n\n[headers]\nA = \"1\"\n";
    let mut r = parse_request(src).unwrap();
    r.headers[0].value = "2".into();
    let out = write_request(&r, Some(src));
    assert_eq!(
        out,
        "# no method: GET\nurl = \"http://a\" # here\n\n[headers]\nA = \"2\"\n"
    );
}

#[test]
fn edits_into_implicit_dotted_and_inline_tables() {
    let src = "url = \"u\"\nbody.type = \"json\"\nauth = { type = \"bearer\", token = \"a\" }\n\n[[body.part]]\nname = \"p\"\n";
    let mut r = parse_request(src).unwrap();
    r.auth = Auth::Basic {
        username: "u".into(),
        password: "p".into(),
    };
    r.body = Body::Multipart(vec![Part {
        name: "p".into(),
        value: PartValue::Text("v".into()),
        enabled: false,
    }]);
    let out = write_request(&r, Some(src));
    assert_eq!(parse_request(&out).unwrap(), r, "\n{out}");

    let src = "url = \"u\"\n\n[[body.part]]\nname = \"p\"\nvalue = \"v\"\n";
    let mut r = parse_request(src).unwrap();
    assert_eq!(r.body, Body::None);
    r.body = Body::Multipart(vec![Part {
        name: "p".into(),
        value: PartValue::Text("v".into()),
        enabled: true,
    }]);
    let out = write_request(&r, Some(src));
    assert_eq!(parse_request(&out).unwrap(), r, "\n{out}");
}

#[test]
fn editing_one_assert_leaves_sibling_inline_value_untouched() {
    let src = "url = \"u\"\n\n[[assert]]\nexpr = \"res.body\"\nop = \"eq\"\nvalue = { name = \"x\", age = 1 }\n\n[[assert]]\nexpr = \"res.status\"\nop = \"eq\"\nvalue = 200\n";
    let mut r = parse_request(src).unwrap();
    r.asserts[1].value = Some(json!(201));
    let out = write_request(&r, Some(src));
    assert_eq!(out, src.replace("value = 200", "value = 201"));
}

const STALE: &str = "url = \"u\"\n\n[auth]\ntype = \"bearer\"\ntoken = \"t\"\nusername = \"old\" # stale\n\n[body]\ntype = \"form-urlencoded\"\ncontent = \"old\" # stale\n\n[body.fields]\na = \"1\"\n";

#[test]
fn stale_ignored_keys_survive_an_unchanged_save() {
    let r = parse_request(STALE).unwrap();
    assert_eq!(write_request(&r, Some(STALE)), STALE);

    // An edit elsewhere leaves the stale keys' tables alone.
    let mut r = parse_request(STALE).unwrap();
    r.url = "v".into();
    let out = write_request(&r, Some(STALE));
    assert_eq!(out, STALE.replace("url = \"u\"", "url = \"v\""));
}

#[test]
fn stale_ignored_keys_go_when_their_table_changes() {
    // Editing a form field changes [body]: its stale `content` goes.
    let mut r = parse_request(STALE).unwrap();
    let Body::FormUrlEncoded(fields) = &mut r.body else {
        panic!("{:?}", r.body)
    };
    fields[0].value = "2".into();
    let out = write_request(&r, Some(STALE));
    assert!(!out.contains("content"), "\n{out}");
    assert!(out.contains("username = \"old\""), "\n{out}");
    assert_eq!(parse_request(&out).unwrap(), r);

    // Switching the body type drops the now-ignored fields; editing the token
    // drops the stale username.
    let mut r = parse_request(STALE).unwrap();
    r.body = Body::Json("{}".into());
    r.auth = Auth::Bearer { token: "t2".into() };
    let out = write_request(&r, Some(STALE));
    assert!(
        !out.contains("[body.fields]") && !out.contains("username"),
        "\n{out}"
    );
    assert_eq!(parse_request(&out).unwrap(), r);
}

fn graphql_body(query: &str, variables: &str, operation: &str) -> Request {
    Request {
        name: "g".into(),
        method: Method::Post,
        url: "http://h/graphql".into(),
        body: Body::GraphQl(Box::new(GraphQl {
            query: query.into(),
            variables: variables.into(),
            operation: operation.into(),
            connection: String::new(),
        })),
        ..Request::default()
    }
}

#[test]
fn graphql_body_round_trips() {
    let full = graphql_body(
        "query A($n: Int) {\n  a(n: $n)\n}",
        "{\n  \"n\": {{limit}}\n}",
        "A",
    );
    let text = write_request(&full, None);
    assert!(text.contains("type = \"graphql\""), "{text}");
    assert!(text.contains("  \"n\": {{limit}}\n"), "{text}");
    assert!(text.contains("operation = \"A\""), "{text}");
    assert_eq!(parse_request(&text).unwrap(), full);
    assert_eq!(write_request(&full, Some(&text)), text);

    let bare = graphql_body("{ a }", "", "");
    let text = write_request(&bare, None);
    assert!(!text.contains("variables"), "{text}");
    assert!(!text.contains("operation"), "{text}");
    assert_eq!(parse_request(&text).unwrap(), bare);
}

#[test]
fn switching_a_file_to_graphql_drops_the_old_content() {
    let old = "name = \"g\"\nmethod = \"POST\"\nurl = \"http://h/graphql\"\n\n# keep me\n[body]\ntype = \"json\"\ncontent = \"{}\"\n";
    let new = graphql_body("{ a }", "{}", "");
    let text = write_request(&new, Some(old));
    assert!(!text.contains("content"), "{text}");
    assert!(text.contains("# keep me"), "{text}");
    assert_eq!(parse_request(&text).unwrap(), new);
}
