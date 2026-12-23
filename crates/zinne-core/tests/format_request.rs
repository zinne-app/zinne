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
            grant: OAuth2Grant::ClientCredentials,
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
    let e = parse_request("[auth]\ntype = \"oauth2\"\ngrant = \"implicit\"\n").unwrap_err();
    assert!(
        e.message.contains("unsupported oauth2 grant `implicit`"),
        "{e}"
    );
    let e = parse_request("[auth]\ntype = \"oauth2\"\nclient_auth = \"jwt\"\n").unwrap_err();
    assert!(e.message.contains("jwt"), "{e}");
}

#[test]
fn oauth2_round_trips_and_writes_canonically() {
    let mut req = parse_request("name = \"x\"\nurl = \"http://a\"\n").unwrap();
    req.auth = Auth::OAuth2(OAuth2 {
        grant: OAuth2Grant::ClientCredentials,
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

const AUTH_CODE_TOML: &str = "name = \"x\"
url = \"http://a\"

[auth]
type = \"oauth2\"
grant = \"authorization_code\"
token_url = \"https://login.example.com/oauth/token\"
client_id = \"{{clientId}}\"
client_secret = \"\"
scope = \"openid profile orders:read\"
auth_url = \"https://login.example.com/authorize\"
redirect_uri = \"http://127.0.0.1:8765/callback\"
";

#[test]
fn oauth2_authorization_code_round_trips() {
    let r = parse_request(AUTH_CODE_TOML).unwrap();
    let Auth::OAuth2(o) = &r.auth else {
        panic!("not oauth2: {:?}", r.auth)
    };
    assert_eq!(
        o.grant,
        OAuth2Grant::AuthorizationCode {
            auth_url: "https://login.example.com/authorize".into(),
            redirect_uri: "http://127.0.0.1:8765/callback".into(),
            pkce: true,
        }
    );
    let text = write_request(&r, None);
    assert!(!text.contains("pkce"), "{text}");
    assert_eq!(parse_request(&text).unwrap(), r);
    assert_eq!(write_request(&r, Some(AUTH_CODE_TOML)), AUTH_CODE_TOML);
}

#[test]
fn oauth2_pkce_false_is_written_and_true_is_not() {
    let mut r = parse_request(AUTH_CODE_TOML).unwrap();
    let Auth::OAuth2(o) = &mut r.auth else {
        panic!()
    };
    let OAuth2Grant::AuthorizationCode { pkce, .. } = &mut o.grant else {
        panic!()
    };
    *pkce = false;
    let text = write_request(&r, None);
    assert!(text.contains("pkce = false"), "{text}");
    assert_eq!(parse_request(&text).unwrap(), r);
    let Auth::OAuth2(o) = &mut r.auth else {
        panic!()
    };
    let OAuth2Grant::AuthorizationCode { pkce, .. } = &mut o.grant else {
        panic!()
    };
    *pkce = true;
    let text = write_request(&r, Some(&text));
    assert!(!text.contains("pkce"), "{text}");
}

#[test]
fn oauth2_password_round_trips() {
    let src = "name = \"x\"
method = \"GET\"
url = \"http://a\"

[auth]
type = \"oauth2\"
username = \"alice\"
password = \"{{pw}}\"
grant = \"password\"
token_url = \"http://a/token\"
client_id = \"id\"
client_secret = \"\"
";
    let r = parse_request(src).unwrap();
    let Auth::OAuth2(o) = &r.auth else {
        panic!("not oauth2: {:?}", r.auth)
    };
    assert_eq!(
        o.grant,
        OAuth2Grant::Password {
            username: "alice".into(),
            password: "{{pw}}".into()
        }
    );
    assert_eq!(write_request(&r, None), src);
}

#[test]
fn oauth2_client_credentials_file_unchanged() {
    let src = "name = \"x\"
method = \"GET\"
url = \"http://a\"

[auth]
type = \"oauth2\"
grant = \"client_credentials\"
token_url = \"{{baseUrl}}/token\"
client_id = \"{{clientId}}\"
client_secret = \"{{clientSecret}}\"
scope = \"read write\"
client_auth = \"body\"
";
    let r = parse_request(src).unwrap();
    assert_eq!(write_request(&r, None), src);
    assert_eq!(write_request(&r, Some(src)), src);
}

#[test]
fn oauth2_grant_keys_are_checked() {
    // A key of another grant is ignored by the parser, kept while nothing
    // else changes, and dropped once the auth is rewritten.
    let src = "name = \"x\"
url = \"http://a\"

[auth]
type = \"oauth2\"
grant = \"password\"
token_url = \"http://a/token\"
client_id = \"id\"
client_secret = \"\"
username = \"alice\"
password = \"pw\"
auth_url = \"http://a/authorize\"
";
    let mut r = parse_request(src).unwrap();
    assert_eq!(write_request(&r, Some(src)), src);
    let Auth::OAuth2(o) = &mut r.auth else {
        panic!()
    };
    o.client_id = "other".into();
    let text = write_request(&r, Some(src));
    assert!(!text.contains("auth_url"), "{text}");
    assert!(text.contains("username = \"alice\""), "{text}");

    let e = parse_request("[auth]\ntype = \"oauth2\"\ngrant = \"implicit\"\n").unwrap_err();
    assert!(
        e.message.contains("unsupported oauth2 grant `implicit`"),
        "{e}"
    );
}

#[test]
fn digest_and_aws_signature_round_trip() {
    let base = parse_request("name = \"x\"\nurl = \"http://a\"\n").unwrap();
    let with = |auth: Auth| Request {
        auth,
        ..base.clone()
    };
    let digest = with(Auth::Digest {
        username: "me".into(),
        password: "{{password}}".into(),
    });
    let text = write_request(&digest, None);
    assert!(
        text.contains(
            "[auth]\ntype = \"digest\"\nusername = \"me\"\npassword = \"{{password}}\"\n"
        ),
        "{text}"
    );
    assert_eq!(parse_request(&text).unwrap(), digest);

    let mut keys = AwsSigV4 {
        access_key: "{{id}}".into(),
        secret_key: "{{secret}}".into(),
        session_token: String::new(),
        region: "eu-west-1".into(),
        service: "s3".into(),
    };
    let aws = with(Auth::AwsSigV4(keys.clone()));
    // Switching an existing file to it leaves nothing of the old type.
    let text = write_request(&aws, Some(&text));
    assert!(text.contains("type = \"aws-sigv4\""), "{text}");
    assert!(!text.contains("password"), "{text}");
    assert!(!text.contains("session_token"), "{text}");
    assert_eq!(parse_request(&text).unwrap(), aws);

    keys.session_token = "{{session}}".into();
    let aws = with(Auth::AwsSigV4(keys));
    let text = write_request(&aws, Some(&text));
    assert_eq!(parse_request(&text).unwrap(), aws);
    // And back.
    let text = write_request(&digest, Some(&text));
    assert!(!text.contains("secret_key"), "{text}");
    assert_eq!(parse_request(&text).unwrap(), digest);
}

#[test]
fn websocket_messages() {
    let text = r#"name = "Chat"
method = "WS"
url = "wss://chat.example.com"

# Said first.
[[message]]
content = "hello"

[[message]]
name = "Join"
type = "json"
content = '{"room": "{{room}}"}'
"#;
    let mut r = parse_request(text).unwrap();
    assert_eq!(r.method, Method::WebSocket);
    assert_eq!(r.messages[0].kind, MessageKind::Text);
    assert_eq!(r.messages[1].kind, MessageKind::Json);
    assert_eq!(r.messages[1].name, "Join");
    // Left alone, the file stays byte for byte; a change keeps the comment.
    assert_eq!(write_request(&r, Some(text)), text);
    r.messages[0].content = "bye".into();
    let out = write_request(&r, Some(text));
    assert_eq!(out, text.replace("\"hello\"", "\"bye\""));

    let e = parse_request("name = \"x\"\n[[message]]\ntype = \"video\"\n").unwrap_err();
    assert!(e.to_string().contains("video"), "{e}");
}

#[test]
fn graphql_connection_params() {
    let text = "name = \"S\"\nmethod = \"POST\"\nurl = \"u\"\n\n[body]\ntype = \"graphql\"\nquery = \"subscription { a }\"\nconnection = '{\"token\": \"{{token}}\"}'\n";
    let mut r = parse_request(text).unwrap();
    let Body::GraphQl(g) = &mut r.body else {
        panic!()
    };
    assert_eq!(g.connection, r#"{"token": "{{token}}"}"#);
    g.connection.clear();
    let out = write_request(&r, Some(text));
    assert!(!out.contains("connection"), "{out}");
    let Body::GraphQl(g) = &mut r.body else {
        panic!()
    };
    g.connection = r#"{"token": "{{token}}"}"#.into();
    assert_eq!(write_request(&r, Some(text)), text);
    assert_eq!(parse_request(&write_request(&r, None)).unwrap(), r);
}

#[test]
fn grpc() {
    let text = r#"name = "Say hello"
method = "GRPC"
url = "{{host}}"

# Reflection is off in production.
[grpc]
method = "demo.Greeter/SayHello"
protos = ["protos/greeter.proto"] # the only one

[[message]]
type = "json"
content = '{"name": "{{name}}"}'
"#;
    let mut r = parse_request(text).unwrap();
    assert_eq!(r.method, Method::Grpc);
    assert_eq!(r.grpc.method, "demo.Greeter/SayHello");
    assert_eq!(r.grpc.protos, ["protos/greeter.proto"]);
    assert!(r.grpc.import_paths.is_empty());
    assert_eq!(write_request(&r, Some(text)), text);
    assert_eq!(parse_request(&write_request(&r, None)).unwrap(), r);

    r.grpc.method = "demo.Greeter/SayBye".into();
    let out = write_request(&r, Some(text));
    assert_eq!(out, text.replace("SayHello", "SayBye"));

    // Back to reflection: the list goes, the comment above the table stays.
    r.grpc.protos.clear();
    r.grpc.import_paths = vec!["x".into()];
    let out = write_request(&r, Some(text));
    assert!(!out.contains("protos ="), "{out}");
    assert!(out.contains("import_paths = [\"x\"]"), "{out}");
    assert!(out.contains("# Reflection is off"), "{out}");
    assert_eq!(parse_request(&out).unwrap(), r);

    r.grpc = Grpc::default();
    let out = write_request(&r, Some(text));
    assert_eq!(parse_request(&out).unwrap(), r);
    assert!(!write_request(&r, None).contains("[grpc]"));
}
