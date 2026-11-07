use serde_json::json;
use zinne_core::format::{parse_request, write_request};
use zinne_core::model::*;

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

#[test]
fn path_params_round_trip() {
    let text = "name = \"Get\"\nurl = \"/u/:id/p/:postId\"\n\n[path_params]\nid = \"{{userId}}\"\npostId = \"\"\n";
    let r = parse_request(text).unwrap();
    assert_eq!(
        r.path_params,
        [kv("id", "{{userId}}", true), kv("postId", "", true)]
    );
    assert_eq!(write_request(&r, Some(text)), text);
    assert!(
        write_request(&r, None).contains("[path_params]\nid = \"{{userId}}\"\npostId = \"\"\n")
    );
}

#[test]
fn file_without_path_params_is_unchanged() {
    let r = parse_request(SPEC).unwrap();
    assert!(r.path_params.is_empty());
    assert_eq!(write_request(&r, Some(SPEC)), SPEC);
}

#[test]
fn mismatched_path_params_load_and_save_unchanged() {
    // `extra` isn't in the URL; `id` has no entry.
    let text = "url = \"/u/:id\"\n\n[path_params]\nextra = \"x\" # kept\n";
    let r = parse_request(text).unwrap();
    assert_eq!(r.path_params, [kv("extra", "x", true)]);
    assert_eq!(write_request(&r, Some(text)), text);
}

#[test]
fn clearing_path_params_removes_the_table() {
    let text = "url = \"/u\"\n\n[path_params]\nid = \"1\"\n";
    let mut r = parse_request(text).unwrap();
    r.path_params.clear();
    assert!(!write_request(&r, Some(text)).contains("path_params"));
}

#[test]
fn oauth2_client_credentials_parses() {
    let r = parse_request(
        "[auth]\ntype = \"oauth2\"\ngrant = \"client_credentials\"\n\
         token_url = \"{{baseUrl}}/token\"\nclient_id = \"{{clientId}}\"\n\
         client_secret = \"{{clientSecret}}\"\nscope = \"read write\"\nclient_auth = \"body\"\n",
    )
    .unwrap();
    assert_eq!(
        r.auth,
        Auth::OAuth2(OAuth2 {
            token_url: "{{baseUrl}}/token".into(),
            client_id: "{{clientId}}".into(),
            client_secret: "{{clientSecret}}".into(),
            scope: "read write".into(),
            client_auth: ClientAuth::Body,
        })
    );
}

#[test]
fn oauth2_defaults_to_client_credentials_and_basic() {
    let r = parse_request("[auth]\ntype = \"oauth2\"\ntoken_url = \"http://a/token\"\n").unwrap();
    let Auth::OAuth2(o) = r.auth else {
        panic!("not oauth2: {:?}", r.auth)
    };
    assert_eq!(o.client_auth, ClientAuth::Basic);
    assert_eq!(o.token_url, "http://a/token");
}

#[test]
fn oauth2_unknown_grant_or_client_auth_is_error() {
    let e = parse_request("[auth]\ntype = \"oauth2\"\ngrant = \"password\"\n").unwrap_err();
    assert!(e.message.contains("password"), "{e}");
    let e = parse_request("[auth]\ntype = \"oauth2\"\nclient_auth = \"jwt\"\n").unwrap_err();
    assert!(e.message.contains("jwt"), "{e}");
}

#[test]
fn oauth2_round_trips_and_writes_canonically() {
    let mut req = parse_request("name = \"x\"\nurl = \"http://a\"\n").unwrap();
    req.auth = Auth::OAuth2(OAuth2 {
        token_url: "{{tokenUrl}}".into(),
        client_id: "{{clientId}}".into(),
        client_secret: "{{clientSecret}}".into(),
        scope: String::new(),
        client_auth: ClientAuth::Basic,
    });
    let text = write_request(&req, None);
    assert!(text.contains("type = \"oauth2\""), "{text}");
    assert!(text.contains("grant = \"client_credentials\""), "{text}");
    // Defaults stay out of the file.
    assert!(!text.contains("client_auth"), "{text}");
    assert!(!text.contains("scope"), "{text}");
    assert_eq!(parse_request(&text).unwrap(), req);

    // Switching to bearer drops the oauth2 keys from an existing file.
    let mut bearer = req.clone();
    bearer.auth = Auth::Bearer {
        token: "{{t}}".into(),
    };
    let rewritten = write_request(&bearer, Some(&text));
    assert!(!rewritten.contains("token_url"), "{rewritten}");
    assert_eq!(parse_request(&rewritten).unwrap(), bearer);
}
