use std::collections::HashMap;
use std::path::PathBuf;

use indexmap::IndexMap;
use zinne_core::collection::{Collection, Folder};
use zinne_core::format::meta::{CollectionMeta, FolderMeta};
use zinne_core::inherit::EffectiveRequest;
use zinne_core::model::*;
use zinne_core::runtime::RuntimeVars;
use zinne_core::vars::VarContext;
use zinne_http::{HttpSettings, PreparedBody, PreparedPartKind};
use zinne_runner::{PrepareError, Prepared, prepare};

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

fn kv(n: &str, v: &str, enabled: bool) -> KeyValue {
    KeyValue {
        name: n.into(),
        value: v.into(),
        enabled,
    }
}

fn req(url: &str) -> Request {
    Request {
        name: "r".into(),
        method: Method::Get,
        url: url.into(),
        params: vec![],
        path_params: vec![],
        headers: vec![],
        auth: Auth::None,
        body: Body::None,
        asserts: vec![],
        captures: vec![],
        scripts: Scripts::default(),
        settings: RequestSettings::default(),
        source: None,
    }
}

fn run_in(
    r: Request,
    vars: &[(&str, &str)],
    root: &std::path::Path,
) -> Result<Prepared, PrepareError> {
    let c = collection(vars);
    let rt = RuntimeVars::default();
    let ctx = VarContext::new(&c, None, &rt);
    let eff = EffectiveRequest {
        request: r,
        pre_scripts: vec![],
        post_scripts: vec![],
    };
    prepare(&eff, &ctx, root, &HttpSettings::default())
}

fn run(r: Request, vars: &[(&str, &str)]) -> Result<Prepared, PrepareError> {
    run_in(r, vars, std::path::Path::new("."))
}

fn header<'a>(p: &'a Prepared, name: &str) -> Vec<&'a str> {
    p.request
        .headers
        .iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
        .collect()
}

#[test]
fn params_appended_and_encoded() {
    let mut r = req("http://h/p?x=1");
    r.params = vec![kv("q", "a b&c", true)];
    let p = run(r, &[]).unwrap();
    assert_eq!(p.request.url, "http://h/p?x=1&q=a+b%26c");
}

#[test]
fn bearer_from_var() {
    let mut r = req("http://h/");
    r.auth = Auth::Bearer {
        token: "{{token}}".into(),
    };
    let p = run(r, &[("token", "T")]).unwrap();
    assert_eq!(header(&p, "Authorization"), ["Bearer T"]);
}

#[test]
fn basic_auth_encoded() {
    let mut r = req("http://h/");
    r.auth = Auth::Basic {
        username: "u".into(),
        password: "p".into(),
    };
    let p = run(r, &[]).unwrap();
    assert_eq!(header(&p, "Authorization"), ["Basic dTpw"]);
}

#[test]
fn apikey_header_and_query() {
    let mut r = req("http://h/");
    r.auth = Auth::ApiKey {
        key: "k".into(),
        value: "v w".into(),
        location: ApiKeyLocation::Query,
    };
    r.params = vec![kv("a", "1", true)];
    assert_eq!(
        run(r.clone(), &[]).unwrap().request.url,
        "http://h/?a=1&k=v+w"
    );
    r.params = vec![kv("k", "mine", true)];
    assert_eq!(run(r.clone(), &[]).unwrap().request.url, "http://h/?k=mine");
    r.params = vec![];
    r.auth = Auth::ApiKey {
        key: "X-Key".into(),
        value: "v".into(),
        location: ApiKeyLocation::Header,
    };
    assert_eq!(header(&run(r.clone(), &[]).unwrap(), "x-key"), ["v"]);
    r.headers = vec![kv("x-key", "mine", true)];
    assert_eq!(header(&run(r, &[]).unwrap(), "X-Key"), ["mine"]);
}

#[test]
fn explicit_authorization_header_wins() {
    let mut r = req("http://h/");
    r.auth = Auth::Bearer { token: "T".into() };
    r.headers = vec![kv("authorization", "Custom z", true)];
    let p = run(r, &[]).unwrap();
    assert_eq!(header(&p, "Authorization"), ["Custom z"]);
}

#[test]
fn json_default_content_type_not_overriding() {
    let mut r = req("http://h/");
    r.body = Body::Json("{}".into());
    let p = run(r.clone(), &[]).unwrap();
    assert_eq!(header(&p, "content-type"), ["application/json"]);
    assert_eq!(p.request.body, PreparedBody::Bytes(b"{}".to_vec()));
    r.headers = vec![kv("Content-Type", "application/vnd.x+json", true)];
    let p = run(r, &[]).unwrap();
    assert_eq!(header(&p, "content-type"), ["application/vnd.x+json"]);
}

#[test]
fn form_urlencoded_body_encoded() {
    let mut r = req("http://h/");
    r.body = Body::FormUrlEncoded(vec![
        kv("a", "1", true),
        kv("b", "x y", true),
        kv("off", "z", false),
    ]);
    let p = run(r, &[]).unwrap();
    assert_eq!(p.request.body, PreparedBody::Bytes(b"a=1&b=x+y".to_vec()));
    assert_eq!(
        header(&p, "content-type"),
        ["application/x-www-form-urlencoded"]
    );
}

#[test]
fn missing_file_errors() {
    let mut r = req("http://h/");
    r.body = Body::File("nope.bin".into());
    let root = tempfile::tempdir().unwrap();
    let e = run_in(r, &[], root.path()).err().unwrap();
    assert_eq!(e, PrepareError::FileNotFound(root.path().join("nope.bin")));
}

#[test]
fn templated_file_path_outside_the_collection_is_refused() {
    let outside = tempfile::tempdir().unwrap();
    let secret = outside.path().join("id_rsa");
    std::fs::write(&secret, b"key").unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut r = req("http://h/");
    r.body = Body::File("{{p}}".into());
    let e = run_in(r, &[("p", secret.to_str().unwrap())], root.path())
        .err()
        .unwrap();
    assert_eq!(e, PrepareError::UnsafeFilePath(secret));
}

#[test]
fn templated_file_path_climbing_out_is_refused() {
    let parent = tempfile::tempdir().unwrap();
    std::fs::write(parent.path().join("id_rsa"), b"key").unwrap();
    let root = parent.path().join("col");
    std::fs::create_dir_all(root.join("sub")).unwrap();
    let mut r = req("http://h/");
    r.body = Body::Multipart(vec![Part {
        name: "f".into(),
        value: PartValue::File("{{dir}}/id_rsa".into()),
        enabled: true,
    }]);
    let e = run_in(r, &[("dir", "sub/../..")], &root).err().unwrap();
    assert_eq!(
        e,
        PrepareError::UnsafeFilePath(root.join("sub/../../id_rsa"))
    );
}

#[test]
fn templated_file_path_inside_the_collection_is_sent() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("data")).unwrap();
    std::fs::write(root.path().join("data/d.json"), b"[1]").unwrap();
    let mut r = req("http://h/");
    r.body = Body::File("{{dir}}/../data/d.json".into());
    let p = run_in(r, &[("dir", "data")], root.path()).unwrap();
    assert_eq!(p.request.body, PreparedBody::Bytes(b"[1]".to_vec()));
}

#[test]
fn literal_file_path_outside_the_collection_is_sent() {
    // A file the user picked outside the collection is stored absolute
    // (the app warns teammates won't have it); only templated paths are
    // confined.
    let outside = tempfile::tempdir().unwrap();
    let file = outside.path().join("d.json");
    std::fs::write(&file, b"[1]").unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut r = req("http://h/");
    r.body = Body::File(file);
    let p = run_in(r, &[], root.path()).unwrap();
    assert_eq!(p.request.body, PreparedBody::Bytes(b"[1]".to_vec()));
}

#[test]
fn file_body_read_with_guessed_type() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("d.json"), b"[1]").unwrap();
    let mut r = req("http://h/");
    r.body = Body::File("d.json".into());
    let p = run_in(r, &[], root.path()).unwrap();
    assert_eq!(p.request.body, PreparedBody::Bytes(b"[1]".to_vec()));
    assert_eq!(header(&p, "content-type"), ["application/json"]);
}

#[test]
fn multipart_parts() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("f.txt"), b"x").unwrap();
    let mut r = req("http://h/");
    r.body = Body::Multipart(vec![
        Part {
            name: "t".into(),
            value: PartValue::Text("{{v}}".into()),
            enabled: true,
        },
        Part {
            name: "f".into(),
            value: PartValue::File("f.txt".into()),
            enabled: true,
        },
        Part {
            name: "off".into(),
            value: PartValue::Text("no".into()),
            enabled: false,
        },
    ]);
    let p = run_in(r.clone(), &[("v", "V")], root.path()).unwrap();
    let PreparedBody::Multipart(parts) = &p.request.body else {
        panic!("not multipart")
    };
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0].kind, PreparedPartKind::Text("V".into()));
    assert_eq!(
        parts[1].kind,
        PreparedPartKind::File {
            path: root.path().join("f.txt")
        }
    );
    assert!(header(&p, "content-type").is_empty());
    std::fs::remove_file(root.path().join("f.txt")).unwrap();
    assert!(matches!(
        run_in(r, &[("v", "V")], root.path()),
        Err(PrepareError::FileNotFound(_))
    ));
}

#[test]
fn disabled_entries_skipped() {
    let mut r = req("http://h/");
    r.params = vec![kv("p", "1", false)];
    r.headers = vec![kv("X-H", "1", false)];
    r.body = Body::FormUrlEncoded(vec![kv("f", "1", false)]);
    let p = run(r, &[]).unwrap();
    assert_eq!(p.request.url, "http://h/");
    assert!(header(&p, "x-h").is_empty());
    assert_eq!(p.request.body, PreparedBody::Bytes(vec![]));
}

#[test]
fn no_scheme_gets_http() {
    let p = run(req("h:8080/x"), &[]).unwrap();
    assert_eq!(p.request.url, "http://h:8080/x");
    let p = run(req("example.com/x"), &[]).unwrap();
    assert_eq!(p.request.url, "http://example.com/x");
}

#[test]
fn invalid_url_errors() {
    let e = run(req("http://"), &[]).err().unwrap();
    assert_eq!(e, PrepareError::InvalidUrl("http://".into()));
}

#[test]
fn literal_unresolved_in_query_still_sends() {
    let p = run(
        req("{{baseUrl}}/echo?x={{nope}}"),
        &[("baseUrl", "http://h")],
    )
    .unwrap();
    assert_eq!(p.request.url, "http://h/echo?x={{nope}}");
    assert_eq!(p.unresolved, ["nope"]);
}

#[test]
fn unresolved_collected_across_fields() {
    let mut r = req("{{a}}");
    r.headers = vec![kv("X", "{{b}}", true), kv("Y", "{{a}}", true)];
    let p = run(r, &[]).expect("unresolved vars must still prepare");
    assert_eq!(p.unresolved, ["a", "b"]);
}

#[test]
fn settings_map_to_request() {
    let mut r = req("http://h/");
    r.method = Method::Custom("PURGE".into());
    r.settings = RequestSettings {
        timeout_ms: Some(1500),
        follow_redirects: Some(false),
        skip_tls_verify: Some(true),
    };
    let p = run(r, &[]).unwrap().request;
    assert_eq!(p.method, "PURGE");
    assert_eq!(p.timeout, Some(std::time::Duration::from_millis(1500)));
    assert!(!p.follow_redirects && p.skip_tls_verify);
    let d = run(req("http://h/"), &[]).unwrap().request;
    assert_eq!(d.timeout, None);
    assert!(d.follow_redirects && !d.skip_tls_verify);
}

#[test]
fn global_skip_verify_default() {
    let c = collection(&[]);
    let rt = RuntimeVars::default();
    let ctx = VarContext::new(&c, None, &rt);
    let defaults = HttpSettings {
        skip_tls_verify: true,
        ..HttpSettings::default()
    };
    let go = |skip: Option<bool>| {
        let mut r = req("http://h/");
        r.settings.skip_tls_verify = skip;
        let eff = EffectiveRequest {
            request: r,
            pre_scripts: vec![],
            post_scripts: vec![],
        };
        prepare(&eff, &ctx, std::path::Path::new("."), &defaults)
            .unwrap()
            .request
            .skip_tls_verify
    };
    assert!(go(None));
    assert!(!go(Some(false)));
    assert!(go(Some(true)));
}

#[test]
fn path_params_are_substituted_and_encoded() {
    let mut r = req("{{baseUrl}}/users/:id/files/:name.json");
    r.path_params = vec![kv("id", "{{userId}}", true), kv("name", "a b/c", true)];
    let p = run(r, &[("baseUrl", "http://h:8080"), ("userId", "7")]).unwrap();
    assert_eq!(p.request.url, "http://h:8080/users/7/files/a%20b%2Fc.json");
}

#[test]
fn backslash_in_path_param_stays_in_one_segment() {
    let mut r = req("http://h/u/:id");
    r.path_params = vec![kv("id", r"a\b", true)];
    let p = run(r, &[]).unwrap();
    assert_eq!(p.request.url, "http://h/u/a%5Cb");
}

#[test]
fn path_param_value_is_not_interpolated_twice() {
    let mut r = req("http://h/:a");
    r.path_params = vec![kv("a", "{{b}}", true)];
    // Variables expand recursively, so `{{b}}` gives `x`; an unresolved name stays
    // literal text, which is encoded into the segment and not interpolated again.
    let p = run(r.clone(), &[("b", "{{c}}"), ("c", "x")]).unwrap();
    assert_eq!(p.request.url, "http://h/x");
    let p = run(r, &[]).unwrap();
    assert_eq!(p.request.url, "http://h/%7B%7Bb%7D%7D");
}

#[test]
fn missing_or_empty_path_param_sends_empty_segment() {
    let mut r = req("http://h/u/:id/p");
    r.path_params = vec![kv("other", "1", true)];
    assert_eq!(run(r, &[]).unwrap().request.url, "http://h/u//p");
}

#[test]
fn unresolved_var_in_path_param_is_reported() {
    let mut r = req("http://h/:id");
    r.path_params = vec![kv("id", "{{nope}}", true)];
    assert_eq!(run(r, &[]).unwrap().unresolved, ["nope"]);
}

#[test]
fn port_colon_is_not_a_path_param() {
    let p = run(req("{{baseUrl}}/a"), &[("baseUrl", "http://h:8080")]).unwrap();
    assert_eq!(p.request.url, "http://h:8080/a");
}

#[test]
fn repeated_path_param_uses_one_value() {
    let mut r = req("http://h/:id/x/:id");
    r.path_params = vec![kv("id", "{{$guid}}", true)];
    let url = run(r, &[]).unwrap().request.url;
    let parts: Vec<&str> = url.split('/').collect();
    assert_eq!(parts[3], parts[5], "{url}");
    assert!(!parts[3].is_empty(), "{url}");
}

#[test]
fn path_param_values_that_look_like_structure_stay_one_segment() {
    let mut r = req("http://h/:a/:b/:c");
    r.path_params = vec![
        kv("a", "x?y", true),
        kv("b", "50%", true),
        kv("c", "{{other}}", true),
    ];
    let p = run(r, &[]).unwrap();
    assert_eq!(p.request.url, "http://h/x%3Fy/50%25/%7B%7Bother%7D%7D");
}

#[test]
fn default_user_agent_not_overriding() {
    let mut r = req("http://h/");
    let p = run(r.clone(), &[]).unwrap();
    assert_eq!(
        header(&p, "user-agent"),
        [format!("Zinne/{}", env!("CARGO_PKG_VERSION"))]
    );
    r.headers = vec![kv("user-agent", "mine/1", true)];
    let p = run(r, &[]).unwrap();
    assert_eq!(header(&p, "User-Agent"), ["mine/1"]);
}
