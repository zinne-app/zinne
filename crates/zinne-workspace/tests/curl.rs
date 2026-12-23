mod common;

use std::fs;
use std::path::PathBuf;

use tempfile::TempDir;
use zinne_core::model::{
    Assert, AssertOp, Auth, Body, Capture, GraphQl, KeyValue, Method, Part, PartValue, Request,
    Source,
};
use zinne_curl::CurlNotice;
use zinne_workspace::settings::Settings;
use zinne_workspace::workspace::Workspace;

fn setup() -> (TempDir, Workspace) {
    let dir = TempDir::new().unwrap();
    common::copy_fixture(dir.path());
    (dir, Workspace::new(Settings::default()))
}

fn kv(name: &str, value: &str) -> KeyValue {
    KeyValue {
        name: name.to_string(),
        value: value.to_string(),
        enabled: true,
    }
}

#[test]
fn new_draft_from_curl_substitutes_base_url() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    ws.set_active_env(c, None);
    let (tab, notices) = ws
        .new_draft_from_curl(c, "curl https://api.example.com/users/7")
        .unwrap();
    let t = ws.tab(tab).unwrap();
    assert_eq!(t.draft.url, "{{baseUrl}}/users/7");
    assert_eq!(t.draft.name, "GET /users/7");
    assert!(t.location.is_none() && t.saved.is_none());
    assert_eq!(ws.active_tab(), Some(tab));
    assert!(matches!(notices[..], [CurlNotice::ReplacedBaseUrl { .. }]));
}

#[test]
fn new_draft_from_curl_names_root_path_by_host_and_reports_errors() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let (tab, _) = ws
        .new_draft_from_curl(c, "curl -X POST https://other.test/")
        .unwrap();
    assert_eq!(ws.tab(tab).unwrap().draft.name, "POST other.test");
    assert!(ws.new_draft_from_curl(c, "wget x").is_err());
}

#[test]
fn paste_replaces_draft_keeps_name_source_and_tests() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let tab = ws.open_request(c, &"users/get-by-id.toml".into()).unwrap();
    let source = Source {
        openapi: "api.yaml".into(),
        operation: "getUser".into(),
    };
    let assert = Assert {
        expr: "status".into(),
        op: AssertOp::Eq,
        value: Some(serde_json::json!(200)),
        enabled: true,
    };
    let capture = Capture {
        var: "id".into(),
        from: "body.id".into(),
        enabled: true,
    };
    ws.update_draft(tab, |d| {
        d.asserts.push(assert.clone());
        d.captures.push(capture.clone());
        d.source = Some(source.clone());
    });
    let name = ws.tab(tab).unwrap().draft.name.clone();
    let location = ws.tab(tab).unwrap().location.clone();
    ws.replace_draft_from_curl(
        tab,
        "curl -X PUT https://x.test/a -H 'X-A: 1' -d '{\"a\":1}'",
    )
    .unwrap();
    let t = ws.tab(tab).unwrap();
    assert_eq!(t.draft.method, Method::Put);
    assert_eq!(t.draft.url, "https://x.test/a");
    assert_eq!(t.draft.headers, vec![kv("X-A", "1")]);
    assert!(matches!(t.draft.body, Body::Json(_) | Body::Text(_)));
    assert_eq!(t.draft.name, name);
    assert_eq!(t.draft.asserts, vec![assert]);
    assert_eq!(t.draft.captures, vec![capture]);
    assert_eq!(t.draft.source, Some(source));
    assert!(t.is_dirty());
    assert_eq!(t.location, location);
    // A missing tab is a no-op.
    assert_eq!(
        ws.replace_draft_from_curl(zinne_workspace::workspace::TabId(999), "curl x.test"),
        Ok(vec![])
    );
}

#[test]
fn paste_resyncs_path_params_with_the_new_url() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let tab = ws.new_draft(c);
    ws.update_draft(tab, |d| {
        d.url = "http://h/u/:id".into();
        d.path_params = vec![kv("id", "1")];
    });
    ws.replace_draft_from_curl(tab, "curl http://h/other")
        .unwrap();
    assert!(ws.tab(tab).unwrap().draft.path_params.is_empty());
}

#[test]
fn paste_into_untitled_draft_stays_draft() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let tab = ws.new_draft(c);
    ws.replace_draft_from_curl(tab, "curl https://x.test/a")
        .unwrap();
    let t = ws.tab(tab).unwrap();
    assert_eq!(t.draft.url, "https://x.test/a");
    assert_eq!(t.draft.name, "Untitled");
    assert!(t.location.is_none() && t.saved.is_none());
}

#[test]
fn copy_resolves_inherited_auth_and_headers() {
    let (dir, mut ws) = setup();
    let toml = dir.path().join("collection.toml");
    let text = fs::read_to_string(&toml)
        .unwrap()
        .replace(
            "type = \"none\"",
            "type = \"bearer\"\ntoken = \"{{token}}\"",
        )
        .replace("[vars]\n", "[vars]\ntoken = \"abc123\"\n");
    fs::write(&toml, text).unwrap();
    let c = ws.open_collection(dir.path()).unwrap();
    ws.set_active_env(c, None);
    let tab = ws.new_draft(c);
    ws.update_draft(tab, |d| d.url = "{{baseUrl}}/me".into());
    let copy = ws.copy_as_curl(tab).unwrap();
    assert!(
        copy.text.contains("https://api.example.com/me"),
        "{}",
        copy.text
    );
    assert!(
        copy.text.contains("Accept: application/json"),
        "{}",
        copy.text
    );
    assert!(copy.text.contains("Bearer abc123"), "{}", copy.text);
    assert!(!copy.has_secret);
    assert!(copy.unresolved.is_empty());
    assert!(
        ws.copy_as_curl(zinne_workspace::workspace::TabId(999))
            .is_none()
    );
}

#[test]
fn copy_flags_secret() {
    let (dir, mut ws) = setup();
    fs::write(
        dir.path().join(".local/secrets/local.toml"),
        "[vars]\npassword = \"hunter2\"\ntoken = \"s3cret-tok\"\n",
    )
    .unwrap();
    let env = dir.path().join("environments/local.toml");
    let text = fs::read_to_string(&env).unwrap().replace(
        r#"secrets = ["password"]"#,
        r#"secrets = ["password", "token"]"#,
    );
    fs::write(&env, text).unwrap();
    let c = ws.open_collection(dir.path()).unwrap();
    ws.set_active_env(c, Some("local".into()));
    let tab = ws.new_draft(c);
    ws.update_draft(tab, |d| {
        d.url = "{{baseUrl}}/me".into();
        d.auth = Auth::Bearer {
            token: "{{token}}".into(),
        };
    });
    let copy = ws.copy_as_curl(tab).unwrap();
    assert!(copy.has_secret);
    assert!(copy.text.contains("s3cret-tok"), "{}", copy.text);
    ws.update_draft(tab, |d| d.auth = Auth::None);
    assert!(!ws.copy_as_curl(tab).unwrap().has_secret);
}

#[test]
fn copy_reports_unresolved() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let tab = ws.new_draft(c);
    ws.update_draft(tab, |d| {
        d.url = "https://x.test/{{nope}}".into();
        d.headers.push(kv("X", "{{nope}}{{other}}"));
    });
    let copy = ws.copy_as_curl(tab).unwrap();
    assert_eq!(
        copy.unresolved,
        vec!["nope".to_string(), "other".to_string()]
    );
    assert!(copy.text.contains("{{nope}}"));
}

#[test]
fn copy_makes_file_paths_absolute() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let tab = ws.new_draft(c);
    ws.update_draft(tab, |d: &mut Request| {
        d.method = Method::Post;
        d.url = "https://x.test/up".into();
        d.body = Body::Multipart(vec![Part {
            name: "f".into(),
            value: PartValue::File(PathBuf::from("data/file.bin")),
            enabled: true,
        }]);
    });
    let copy = ws.copy_as_curl(tab).unwrap();
    let root = ws.collection(c).unwrap().collection.root.clone();
    let abs = root.join("data/file.bin");
    assert!(
        copy.text.contains(&abs.display().to_string()),
        "{}",
        copy.text
    );
}

#[test]
fn copy_leaves_empty_file_paths_empty() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let root = ws.collection(c).unwrap().collection.root.clone();
    let tab = ws.new_draft(c);
    for body in [
        Body::File(PathBuf::new()),
        Body::Multipart(vec![Part {
            name: "f".into(),
            value: PartValue::File(PathBuf::new()),
            enabled: true,
        }]),
    ] {
        ws.update_draft(tab, |d: &mut Request| {
            d.method = Method::Post;
            d.url = "https://x.test/up".into();
            d.body = body.clone();
        });
        let copy = ws.copy_as_curl(tab).unwrap();
        assert!(
            !copy.text.contains(&root.display().to_string()),
            "{}",
            copy.text
        );
    }
}

#[test]
fn paste_substitutes_base_url() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    ws.set_active_env(c, None);
    let tab = ws.open_request(c, &"users/get-by-id.toml".into()).unwrap();
    let notices = ws
        .replace_draft_from_curl(tab, "curl https://api.example.com/users/7")
        .unwrap();
    assert_eq!(ws.tab(tab).unwrap().draft.url, "{{baseUrl}}/users/7");
    assert!(matches!(notices[..], [CurlNotice::ReplacedBaseUrl { .. }]));
}

#[test]
fn copy_flags_secret_from_runtime_override() {
    let (dir, mut ws) = setup();
    let env = dir.path().join("environments/local.toml");
    let text = fs::read_to_string(&env).unwrap().replace(
        r#"secrets = ["password"]"#,
        r#"secrets = ["password", "token"]"#,
    );
    fs::write(&env, text).unwrap();
    // `token` has no value in the secrets file; only a runtime value.
    let mut runtime = zinne_core::runtime::RuntimeVars::default();
    runtime.set_env("local", "token", "runtime-tok".into());
    runtime.save(dir.path()).unwrap();
    let c = ws.open_collection(dir.path()).unwrap();
    ws.set_active_env(c, Some("local".into()));
    let tab = ws.new_draft(c);
    ws.update_draft(tab, |d| {
        d.url = "https://x.test/me".into();
        d.auth = Auth::Bearer {
            token: "{{token}}".into(),
        };
    });
    let copy = ws.copy_as_curl(tab).unwrap();
    assert!(copy.has_secret);
    assert!(copy.text.contains("runtime-tok"), "{}", copy.text);
}

#[test]
fn copy_substitutes_path_params() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    ws.set_active_env(c, None);
    let request = Request {
        url: "{{baseUrl}}/u/:id".to_string(),
        path_params: vec![kv("id", "a b")],
        ..Request::default()
    };
    let collection = &ws.collection(c).unwrap().collection;
    let at = zinne_core::collection::RelPath::from("users/x.toml");
    let (r, unresolved) = zinne_workspace::curl::resolve_for_copy(
        collection,
        &at,
        &request,
        None,
        &zinne_core::runtime::RuntimeVars::default(),
        &zinne_http::HttpSettings::default(),
    );
    assert_eq!(r.url, "https://api.example.com/u/a%20b");
    assert!(r.path_params.is_empty());
    assert!(unresolved.is_empty());
}

#[test]
fn copy_resolves_graphql_fields() {
    let (dir, mut ws) = setup();
    let c = ws.open_collection(dir.path()).unwrap();
    let t = ws.new_draft(c);
    ws.update_draft(t, |r| {
        r.method = Method::Post;
        r.url = "http://h/graphql".into();
        r.body = Body::GraphQl(Box::new(GraphQl {
            query: "{ a(e: \"{{email}}\") }".into(),
            variables: "{\"e\": \"{{email}}\"}".into(),
            operation: "{{nope}}".into(),
            connection: String::new(),
        }));
    });
    let copy = ws.copy_as_curl(t).unwrap();
    assert!(!copy.text.contains("{{email}}"), "{}", copy.text);
    assert!(
        copy.text.contains("\"variables\":{\"e\": \""),
        "{}",
        copy.text
    );
    assert_eq!(copy.unresolved, ["nope"]);
}
