use std::path::{Path, PathBuf};

use pretty_assertions::assert_eq;
use serde_json::Value;
use zinne_core::collection::RelPath;
use zinne_core::model::{
    ApiKeyLocation, Auth, AwsSigV4, Body, GraphQl, KeyValue, Method, Part, PartValue, Request,
    RequestSettings, Scripts,
};
use zinne_postman::{
    FileKind, PmCollection, PmNode, PmRequest, PostmanFile, ReportKind, SchemaVersion,
    map_collection, read_file,
};

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/postman")
}

fn map_fixture(name: &str) -> PmCollection {
    let file = read_file(&fixture_dir().join(name)).unwrap();
    map_collection(&file)
}

fn map_json(json: Value) -> PmCollection {
    let file = PostmanFile {
        path: PathBuf::from("inline.json"),
        kind: FileKind::Collection(SchemaVersion::V2_1),
        json,
    };
    map_collection(&file)
}

fn kv(name: &str, value: &str, enabled: bool) -> KeyValue {
    KeyValue {
        name: name.into(),
        value: value.into(),
        enabled,
    }
}

fn request<'a>(c: &'a PmCollection, item_path: &str) -> &'a PmRequest {
    c.requests()
        .map(|(_, r)| r)
        .find(|r| r.item_path == item_path)
        .unwrap_or_else(|| panic!("no request {item_path}"))
}

fn kinds_for(c: &PmCollection, item: Option<&str>) -> Vec<ReportKind> {
    c.report
        .iter()
        .filter(|r| r.item.as_deref() == item)
        .map(|r| r.kind)
        .collect()
}

/// The `exec` lines of an item's `test` event, joined as R20 says.
fn test_script(json: &Value, name: &str) -> String {
    let item = json["item"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["name"] == name)
        .unwrap();
    let event = item["event"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["listen"] == "test")
        .unwrap();
    event["script"]["exec"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn codegen_fixture_shapes() {
    let file = read_file(&fixture_dir().join("codegen-test-cases.v2.1.json")).unwrap();
    let c = map_collection(&file);
    let json = &file.json;
    assert_eq!(c.name, "Code-Gen Test Cases");
    assert_eq!(c.root.children.len(), 23);
    assert!(
        c.root
            .children
            .iter()
            .all(|n| matches!(n, PmNode::Request(_)))
    );
    assert_eq!(c.folder_count(), 0);
    assert_eq!(c.requests().count(), 23);

    let post = |name: &str| Scripts {
        pre: String::new(),
        post: test_script(json, name),
    };

    let name = "Request Headers with disabled headers";
    assert_eq!(
        request(&c, name).request,
        Request {
            name: name.into(),
            method: Method::Get,
            url: "https://postman-echo.com/headers".into(),
            headers: vec![
                kv("my-sample-header", "Lorem ipsum dolor sit amet", true),
                kv("not-disabled-header", "ENABLED", true),
                kv("disabled header", "DISABLED", false),
            ],
            auth: Auth::Inherit,
            body: Body::None,
            scripts: post(name),
            ..Request::default()
        }
    );

    let name = "GET Request with disabled query";
    assert_eq!(
        request(&c, name).request,
        Request {
            name: name.into(),
            method: Method::Get,
            url: "https://postman-echo.com/get".into(),
            params: vec![
                kv("test", "123", true),
                kv("anotherone", "232", true),
                kv("anotheroneone", "sdfsdf", false),
            ],
            scripts: post(name),
            ..Request::default()
        }
    );

    let name = "Resolve URL";
    let raw = json["item"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["name"] == name)
        .unwrap()["request"]["body"]["raw"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        request(&c, name).request,
        Request {
            name: name.into(),
            method: Method::Post,
            url: "https://postman-echo.com/:action".into(),
            path_params: vec![kv("action", "post", true)],
            headers: vec![kv(
                "Content-Type",
                "application/x-www-form-urlencoded",
                true
            )],
            body: Body::Text(raw),
            ..Request::default()
        }
    );

    let name = "POST json with raw";
    assert_eq!(
        request(&c, name).request,
        Request {
            name: name.into(),
            method: Method::Post,
            url: "https://postman-echo.com/post".into(),
            headers: vec![kv("Content-Type", "application/json", true)],
            body: Body::Json("{\n  \"json\": \"Test-Test\"\n}".into()),
            scripts: post(name),
            ..Request::default()
        }
    );

    let name = "POST urlencoded data with disabled entries";
    assert_eq!(
        request(&c, name).request,
        Request {
            name: name.into(),
            method: Method::Post,
            url: "https://postman-echo.com/post/".into(),
            params: vec![kv("hardik", "\"me\"", true)],
            headers: vec![kv(
                "Content-Type",
                "application/x-www-form-urlencoded",
                true
            )],
            body: Body::FormUrlEncoded(vec![
                kv("1", "a", true),
                kv("2", "b", true),
                kv("\"\"12\"\"", "\"23\"", true),
                kv("'1\"2\\\"\"3'", "'1\"23\"4'", true),
            ]),
            scripts: post(name),
            ..Request::default()
        }
    );

    let text = |name: &str, value: &str| Part {
        name: name.into(),
        value: PartValue::Text(value.into()),
        enabled: true,
    };
    let name = "POST form data with file";
    assert_eq!(
        request(&c, name).request,
        Request {
            name: name.into(),
            method: Method::Post,
            url: "https://postman-echo.com/post".into(),
            headers: vec![
                kv("Content-Type", "application/x-www-form-urlencoded", false),
                kv("content-type", "application/json", false),
            ],
            body: Body::Multipart(vec![
                text("fdjks", "dsf"),
                text("&^%", "helo"),
                text("12", "\"23\""),
                text("'123'", "'\"23\\\"4\\\"\"'"),
            ]),
            scripts: post(name),
            ..Request::default()
        }
    );

    let name = "LINK request";
    assert_eq!(
        request(&c, name).request,
        Request {
            name: name.into(),
            method: Method::Custom("LINK".into()),
            url: "https://postman-echo.com/request".into(),
            headers: vec![kv("Content-Type", "text/plain", true)],
            body: Body::Text(String::new()),
            ..Request::default()
        }
    );

    // R16: the enabled Content-Type steers a raw body without a language.
    let xml = &request(&c, "POST text/xml with raw").request;
    assert_eq!(xml.body, Body::Xml("<xml>\n  Test Test\n</xml>".into()));
    let js = &request(&c, "POST javascript with raw").request;
    assert_eq!(
        js.body,
        Body::Text("var val = 6;\nconsole.log(val);".into())
    );
    assert_eq!(
        js.headers,
        vec![kv("Content-Type", "application/javascript", true)]
    );

    // Stems are slugs, in item order; paths are at the root.
    let paths: Vec<String> = c.requests().map(|(p, _)| p.as_str().to_string()).collect();
    assert_eq!(paths[0], "request-headers-with-disabled-headers.toml");
    assert_eq!(paths[9], "resolve-url.toml");
    assert_eq!(paths[22], "copy-request.toml");
    // The codegen fixture's legacy `tests[...]`, `responseBody` and `_` are all
    // fine; only its three saved examples are reported.
    assert_eq!(
        c.report,
        [zinne_postman::ReportItem {
            kind: ReportKind::ExamplesDropped,
            item: None,
            message: "3 saved response examples were dropped".into(),
            request: None,
        }]
    );
}

#[test]
fn auth_shapes_v20_and_v21_equal() {
    let mut v20 = map_fixture("nested-entities.v2.0.json");
    let mut v21 = map_fixture("nested-entities.v2.1.json");
    let k20: Vec<ReportKind> = v20.report.iter().map(|r| r.kind).collect();
    let k21: Vec<ReportKind> = v21.report.iter().map(|r| r.kind).collect();
    assert_eq!(k20, k21);
    v20.report.clear();
    v21.report.clear();
    assert_eq!(v20, v21);
}

#[test]
fn auth_mapping_table() {
    let c = map_fixture("helpers.v2.1.json");
    let by_path = |p: &str| -> &PmRequest {
        c.requests()
            .find(|(rel, _)| rel.as_str() == p)
            .map(|(_, r)| r)
            .unwrap_or_else(|| panic!("no {p}"))
    };
    let stems: Vec<&str> = c.requests().map(|(_, r)| r.stem.as_str()).collect();
    assert_eq!(
        stems,
        [
            "oauth",
            "oauth-2",
            "basicauth",
            "test-bearer-auth-success",
            "digestauth"
        ]
    );

    assert_eq!(
        by_path("basicauth.toml").request.auth,
        Auth::Basic {
            username: "abhijit".into(),
            password: "kane".into()
        }
    );
    assert_eq!(
        kinds_for(&c, Some("basicAuth")),
        [ReportKind::LiteralCredential]
    );

    assert_eq!(
        by_path("test-bearer-auth-success.toml").request.auth,
        Auth::Bearer {
            token: "wkjehbxoqnunc2k3".into()
        }
    );
    assert_eq!(
        kinds_for(&c, Some("test bearer auth success")),
        [ReportKind::LiteralCredential]
    );

    for (path, ty) in [("oauth.toml", "oauth1"), ("oauth-2.toml", "oauth2")] {
        let r = by_path(path);
        assert_eq!(r.request.auth, Auth::None, "{path}");
        let unsupported: Vec<_> = c
            .report
            .iter()
            .filter(|i| {
                i.kind == ReportKind::UnsupportedAuth && i.item == Some(r.item_path.clone())
            })
            .collect();
        assert!(!unsupported.is_empty(), "{path}");
        assert!(
            unsupported.iter().any(|i| i.message.contains(ty)),
            "{path}: {unsupported:?}"
        );
    }
    // The two items named `OAuth` share an item path; two unsupported auths in all.
    assert_eq!(
        c.report
            .iter()
            .filter(|i| i.kind == ReportKind::UnsupportedAuth)
            .count(),
        2
    );
}

#[test]
fn inheritance_levels() {
    let c = map_fixture("nested-entities.v2.1.json");
    let basic = Auth::Basic {
        username: "{{username}}".into(),
        password: "{{token}}".into(),
    };
    let scripts = |level: &str| Scripts {
        pre: format!("console.log('{level} level pre request script');"),
        post: format!("console.log('{level} level test script');"),
    };
    assert_eq!(c.auth, basic);
    assert_eq!(c.scripts, scripts("Collection"));
    assert_eq!(c.root.auth, Auth::Inherit);
    assert_eq!(c.root.dir, "");
    assert_eq!(c.folder_count(), 1);

    let PmNode::Folder(f1) = &c.root.children[0] else {
        panic!("F1 is a folder")
    };
    assert_eq!(f1.name, "F1");
    assert_eq!(f1.dir, "f1");
    assert_eq!(f1.auth, basic);
    assert_eq!(f1.scripts, scripts("Folder"));

    let paths: Vec<(RelPath, String)> = c
        .requests()
        .map(|(p, r)| (p, r.item_path.clone()))
        .collect();
    assert_eq!(
        paths,
        [
            (RelPath::from("f1/basic.toml"), "F1 / Basic".to_string()),
            (RelPath::from("oauth1.toml"), "OAuth1".to_string()),
        ]
    );
    let inner = request(&c, "F1 / Basic");
    assert_eq!(inner.stem, "basic");
    assert_eq!(inner.request.auth, basic);
    assert_eq!(inner.request.scripts, scripts("Request"));
    assert_eq!(inner.request.url, "https://postman-echo.com/get");
    assert_eq!(inner.request.body, Body::None);

    let oauth = request(&c, "OAuth1");
    assert_eq!(oauth.request.auth, Auth::None);
    assert_eq!(oauth.request.scripts, scripts("Request"));
    assert_eq!(
        kinds_for(&c, Some("OAuth1")),
        [ReportKind::ScopedVariable, ReportKind::UnsupportedAuth]
    );
}

#[test]
fn scoped_variables_merged() {
    let c = map_fixture("nested-entities.v2.1.json");
    let vars: Vec<(&str, &str)> = c
        .vars
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    assert_eq!(
        vars,
        [
            ("collection", "variable"),
            ("folder", "variable"),
            ("request", "variable")
        ]
    );
    let scoped: Vec<Option<&str>> = c
        .report
        .iter()
        .filter(|r| r.kind == ReportKind::ScopedVariable)
        .map(|r| r.item.as_deref())
        .collect();
    assert_eq!(scoped, [Some("F1"), Some("F1 / Basic"), Some("OAuth1")]);
    assert!(
        !c.report
            .iter()
            .any(|r| r.kind == ReportKind::VariableConflict)
    );
}

#[test]
fn legacy_script_calls_flagged() {
    let c = map_fixture("helpers.v2.1.json");
    // `postman.setEnvironmentVariable`, `tests[...]`, `responseBody` are supported.
    let oauth2 = c.requests().find(|(_, r)| r.stem == "oauth-2").unwrap().1;
    assert!(
        oauth2
            .request
            .scripts
            .post
            .contains("postman.setEnvironmentVariable")
    );
    // Ruling T10a: three items use the legacy `events` key; all five carry their scripts.
    let starts: Vec<(&str, &str)> = c
        .requests()
        .map(|(_, r)| {
            (
                r.stem.as_str(),
                r.request.scripts.post.split('\n').next().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        starts,
        [
            ("oauth", "var data = JSON.parse(responseBody);"),
            ("oauth-2", "var data = JSON.parse(responseBody);"),
            ("basicauth", "var data = JSON.parse(responseBody);"),
            (
                "test-bearer-auth-success",
                "var response = JSON.parse(responseBody); tests['Bearer auth should pass'] = response.status === 'pass';"
            ),
            ("digestauth", "var data = JSON.parse(responseBody);"),
        ]
    );
    assert!(
        !c.report
            .iter()
            .any(|r| r.kind == ReportKind::UnsupportedScriptCall)
    );
    // Its `responses`/`response` lists are all empty.
    assert!(
        !c.report
            .iter()
            .any(|r| r.kind == ReportKind::ExamplesDropped)
    );
}

#[test]
fn legacy_event_and_response_aliases() {
    let c = map_json(serde_json::json!({
        "info": {"name": "aliases"},
        "item": [
            {"name": "Old", "request": "https://a.test",
             "events": [{"listen": "prerequest", "script": {"exec": ["old();"]}}],
             "responses": [{"name": "e1"}, {"name": "e2"}]},
            {"name": "Both", "request": "https://a.test",
             "event": [{"listen": "prerequest", "script": {"exec": ["new();"]}}],
             "events": [{"listen": "prerequest", "script": {"exec": ["ignored();"]}}],
             "response": [{"name": "e3"}],
             "responses": [{"name": "ignored"}]},
            {"name": "F", "events": [{"listen": "test", "script": {"exec": "folder();"}}], "item": []}
        ]
    }));
    assert_eq!(request(&c, "Old").request.scripts.pre, "old();");
    assert_eq!(request(&c, "Both").request.scripts.pre, "new();");
    let PmNode::Folder(f) = &c.root.children[2] else {
        panic!()
    };
    assert_eq!(f.scripts.post, "folder();");
    let examples = c
        .report
        .iter()
        .find(|i| i.kind == ReportKind::ExamplesDropped)
        .unwrap();
    assert_eq!(examples.message, "3 saved response examples were dropped");
}

#[test]
fn unknown_dynamic_in_folder_and_collection_auth() {
    let c = map_json(serde_json::json!({
        "info": {"name": "dyn"},
        "auth": {"type": "basic", "basic": [
            {"key": "username", "value": "{{$colUser}}"}, {"key": "password", "value": "{{pw}}"}
        ]},
        "item": [
            {"name": "F", "auth": {"type": "bearer", "bearer": [{"key": "token", "value": "{{$foo}} {{$guid}} {{$foo}}"}]},
             "item": []}
        ]
    }));
    let unknown = |item: Option<&str>| -> Vec<String> {
        c.report
            .iter()
            .filter(|r| r.kind == ReportKind::UnknownDynamicVariable && r.item.as_deref() == item)
            .map(|r| r.message.clone())
            .collect()
    };
    let col = unknown(None);
    assert_eq!(col.len(), 1, "{col:?}");
    assert!(col[0].contains("$colUser"), "{col:?}");
    let folder = unknown(Some("F"));
    assert_eq!(folder.len(), 1, "{folder:?}");
    assert!(folder[0].contains("$foo"), "{folder:?}");
}

/// Ruling F1: a relative `src` is resolved against the new collection's
/// folder when sending, and the import copies no files, so it is always
/// reported, whether or not it exists next to the export.
#[test]
fn file_body_missing_reported() {
    let c = map_fixture("binary-upload.v2.1.json");
    let (path, r) = c.requests().next().unwrap();
    assert_eq!(path.as_str(), "http-httpbin-org-post.toml");
    assert_eq!(r.request.body, Body::File(PathBuf::from("sample.txt")));
    assert_eq!(r.request.method, Method::Post);
    assert_eq!(
        kinds_for(&c, Some("http://httpbin.org/post")),
        [ReportKind::MissingFile]
    );
    let missing = |c: &PmCollection| -> Vec<String> {
        c.report
            .iter()
            .filter(|r| r.kind == ReportKind::MissingFile)
            .map(|r| r.message.clone())
            .collect()
    };
    let message = "`sample.txt` is resolved against the collection folder when sending; \
                   copy the file there";
    assert_eq!(missing(&c), [message]);

    // The same file next to the export is still reported: it isn't copied.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("sample.txt"), "x").unwrap();
    let file = read_file(&fixture_dir().join("binary-upload.v2.1.json")).unwrap();
    let c = map_collection(&file);
    assert_eq!(missing(&c), [message]);
}

/// Ruling F1: an absolute `src`, or one that climbs out of the collection,
/// is written empty and reported `UnsafeFilePath` with the original path.
#[test]
fn unsafe_file_paths_cleared() {
    let unsafe_srcs = [
        "/etc/passwd",
        "../secret.txt",
        "a/../../x.bin",
        "C:\\Users\\me\\key.pem",
        "c:relative.bin",
        "\\\\server\\share\\x",
        "//server/share/x",
        "\\rooted.bin",
        "a\\..\\..\\x.bin",
    ];
    let mut items: Vec<Value> = unsafe_srcs
        .iter()
        .enumerate()
        .map(|(i, src)| {
            serde_json::json!({"name": format!("F{i}"), "request": {
                "method": "POST", "url": "https://a.test/",
                "body": {"mode": "file", "file": {"src": src}}
            }})
        })
        .collect();
    items.push(serde_json::json!({"name": "Form", "request": {
        "method": "POST", "url": "https://a.test/",
        "body": {"mode": "formdata", "formdata": [
            {"key": "abs", "type": "file", "src": "/home/me/.ssh/id_rsa"},
            {"key": "inside", "type": "file", "src": "a/../b.bin"},
            {"key": "dot", "type": "file", "src": "./c.bin"}
        ]}
    }}));
    let c = map_json(serde_json::json!({"info": {"name": "files"}, "item": items}));
    for (i, src) in unsafe_srcs.iter().enumerate() {
        let item = format!("F{i}");
        assert_eq!(
            request(&c, &item).request.body,
            Body::File(PathBuf::new()),
            "{src}"
        );
        let entries: Vec<_> = c
            .report
            .iter()
            .filter(|r| r.item.as_deref() == Some(item.as_str()))
            .collect();
        assert_eq!(entries.len(), 1, "{src}: {entries:?}");
        assert_eq!(entries[0].kind, ReportKind::UnsafeFilePath);
        assert_eq!(
            entries[0].message,
            format!("`{src}` points outside the collection; pick the file again if you trust it")
        );
    }
    let file = |n: &str, p: &str| Part {
        name: n.into(),
        value: PartValue::File(PathBuf::from(p)),
        enabled: true,
    };
    assert_eq!(
        request(&c, "Form").request.body,
        Body::Multipart(vec![
            file("abs", ""),
            file("inside", "a/../b.bin"),
            file("dot", "./c.bin"),
        ])
    );
    assert_eq!(
        kinds_for(&c, Some("Form")),
        [
            ReportKind::UnsafeFilePath,
            ReportKind::MissingFile,
            ReportKind::MissingFile
        ]
    );
    assert_eq!(
        ReportKind::UnsafeFilePath.label(),
        "File outside the collection"
    );
}

/// I3: a conflict between scoped variables names the variable but never its
/// values, which may be secrets.
#[test]
fn variable_conflict_message_has_no_values() {
    let c = map_json(serde_json::json!({
        "info": {"name": "v"},
        "variable": [{"key": "apiToken", "value": "first-s3cr3t"}],
        "item": [{"name": "F", "variable": [{"key": "apiToken", "value": "second-s3cr3t"}], "item": []}]
    }));
    let conflicts: Vec<&str> = c
        .report
        .iter()
        .filter(|r| r.kind == ReportKind::VariableConflict)
        .map(|r| r.message.as_str())
        .collect();
    assert_eq!(conflicts.len(), 1, "{:?}", c.report);
    assert!(conflicts[0].contains("apiToken"), "{}", conflicts[0]);
    for r in &c.report {
        assert!(
            !r.message.contains("first-s3cr3t") && !r.message.contains("second-s3cr3t"),
            "{}",
            r.message
        );
    }
}

#[test]
fn slug_collisions_and_reserved() {
    let c = map_json(serde_json::json!({
        "info": {"name": "x"},
        "item": [
            {"name": "Get", "request": "https://a.test/1"},
            {"name": "Get", "request": "https://a.test/2"},
            {"name": "Collection", "request": "https://a.test/3"},
            {"name": "Environments", "item": []},
            {"name": "F", "item": [
                {"name": "Collection", "request": "https://a.test/4"},
                {"name": "Environments", "item": []}
            ]}
        ]
    }));
    let stems: Vec<&str> = c
        .root
        .children
        .iter()
        .map(|n| match n {
            PmNode::Request(r) => r.stem.as_str(),
            PmNode::Folder(f) => f.dir.as_str(),
        })
        .collect();
    assert_eq!(
        stems,
        ["get", "get-2", "collection-2", "environments-2", "f"]
    );
    // Reserved names apply at the root only.
    let paths: Vec<String> = c.requests().map(|(p, _)| p.as_str().to_string()).collect();
    assert_eq!(
        paths,
        [
            "get.toml",
            "get-2.toml",
            "collection-2.toml",
            "f/collection.toml"
        ]
    );
    let PmNode::Folder(f) = &c.root.children[4] else {
        panic!()
    };
    let PmNode::Folder(env) = &f.children[1] else {
        panic!()
    };
    assert_eq!(env.dir, "environments");
    assert_eq!(c.folder_count(), 3);
}

#[test]
fn mapping_is_deterministic() {
    let a = map_fixture("codegen-test-cases.v2.1.json");
    let b = map_fixture("codegen-test-cases.v2.1.json");
    assert_eq!(a, b);
    let a = map_fixture("helpers.v2.1.json");
    let b = map_fixture("helpers.v2.1.json");
    assert_eq!(a, b);
}

#[test]
fn item_and_request_shapes() {
    let c = map_json(serde_json::json!({
        "info": {"name": "shapes"},
        "item": [
            {"name": "Empty"},
            {"name": "As string", "request": "https://a.test/s?x=1&y=a%20b#frag"},
            {"request": {"url": "https://a.test/nameless"}},
            {"request": {}},
            {"name": "Header string", "request": {
                "method": "post",
                "url": {"protocol": "http", "host": ["a", "test"], "port": "8080",
                        "path": ["v1", ":id"], "variable": [{"id": "id", "value": 7}]},
                "header": "X-One: 1\nX-Two: two: parts\n"
            }}
        ]
    }));
    assert_eq!(c.name, "shapes");
    let PmNode::Folder(empty) = &c.root.children[0] else {
        panic!("an item without request or item is a folder")
    };
    assert_eq!((empty.dir.as_str(), empty.children.len()), ("empty", 0));
    assert_eq!(empty.auth, Auth::Inherit);

    let s = &request(&c, "As string").request;
    assert_eq!(s.method, Method::Get);
    assert_eq!(s.url, "https://a.test/s");
    assert_eq!(s.params, [kv("x", "1", true), kv("y", "a b", true)]);

    let n = c.requests().nth(1).unwrap().1;
    assert_eq!(n.request.name, "https://a.test/nameless");
    assert_eq!(n.stem, "https-a-test-nameless");
    let u = c.requests().nth(2).unwrap().1;
    assert_eq!(u.request.name, "Untitled request");
    assert_eq!(u.stem, "untitled-request");

    let h = &request(&c, "Header string").request;
    assert_eq!(h.method, Method::Post);
    assert_eq!(h.url, "http://a.test:8080/v1/:id");
    assert_eq!(h.path_params, [kv("id", "7", true)]);
    assert_eq!(
        h.headers,
        [kv("X-One", "1", true), kv("X-Two", "two: parts", true)]
    );
}

#[test]
fn auth_levels_and_kinds() {
    let c = map_json(serde_json::json!({
        "info": {"name": "auth"},
        "auth": {"type": "apikey", "apikey": [
            {"key": "key", "value": "X-Key"}, {"key": "value", "value": "{{apiKey}}"}
        ]},
        "item": [
            {"name": "F", "auth": {"type": "bearer", "bearer": {"token": "{{t}}"}}, "item": [
                {"name": "No auth", "request": {"url": "https://a.test", "auth": {"type": "noauth"}}},
                {"name": "Absent", "request": {"url": "https://a.test"}},
                {"name": "Null", "request": {"url": "https://a.test", "auth": null}},
                {"name": "Query key", "request": {"url": "https://a.test", "auth": {"type": "apikey",
                    "apikey": {"key": "k", "value": "lit", "in": "query"}}}},
                {"name": "Hawk", "request": {"url": "https://a.test", "auth": {"type": "hawk", "hawk": []}}}
            ]},
            {"name": "G", "auth": {"type": "ntlm", "ntlm": []}, "item": []}
        ]
    }));
    assert_eq!(
        c.auth,
        Auth::ApiKey {
            key: "X-Key".into(),
            value: "{{apiKey}}".into(),
            location: ApiKeyLocation::Header
        }
    );
    let PmNode::Folder(f) = &c.root.children[0] else {
        panic!()
    };
    assert_eq!(
        f.auth,
        Auth::Bearer {
            token: "{{t}}".into()
        }
    );
    assert_eq!(request(&c, "F / No auth").request.auth, Auth::None);
    assert_eq!(request(&c, "F / Absent").request.auth, Auth::Inherit);
    assert_eq!(request(&c, "F / Null").request.auth, Auth::Inherit);
    assert_eq!(
        request(&c, "F / Query key").request.auth,
        Auth::ApiKey {
            key: "k".into(),
            value: "lit".into(),
            location: ApiKeyLocation::Query
        }
    );
    assert_eq!(
        kinds_for(&c, Some("F / Query key")),
        [ReportKind::LiteralCredential]
    );
    assert_eq!(request(&c, "F / Hawk").request.auth, Auth::None);
    assert_eq!(
        kinds_for(&c, Some("F / Hawk")),
        [ReportKind::UnsupportedAuth]
    );
    let PmNode::Folder(g) = &c.root.children[1] else {
        panic!()
    };
    assert_eq!(g.auth, Auth::None);
    assert_eq!(kinds_for(&c, Some("G")), [ReportKind::UnsupportedAuth]);

    // A collection without auth sends none.
    let c = map_json(serde_json::json!({"info": {"name": "x"}, "item": []}));
    assert_eq!(c.auth, Auth::None);
    assert_eq!(c.root.auth, Auth::Inherit);
}

#[test]
fn bodies_table() {
    let c = map_json(serde_json::json!({
        "info": {"name": "bodies"},
        "item": [
            {"name": "Lang json", "request": {"method": "POST", "url": "https://a.test",
                "header": [{"key": "Content-Type", "value": "text/plain"}],
                "body": {"mode": "raw", "raw": "{}", "options": {"raw": {"language": "json"}}}}},
            {"name": "Disabled ct", "request": {"method": "POST", "url": "https://a.test",
                "header": [{"key": "Content-Type", "value": "application/json", "disabled": true}],
                "body": {"mode": "raw", "raw": "{}"}}},
            {"name": "Html", "request": {"method": "POST", "url": "https://a.test",
                "body": {"mode": "raw", "raw": "<p/>", "options": {"raw": {"language": "html"}}}}},
            {"name": "Js", "request": {"method": "POST", "url": "https://a.test",
                "header": [{"key": "Content-Type", "value": "x/y", "disabled": true}],
                "body": {"mode": "raw", "raw": "1", "options": {"raw": {"language": "javascript"}}}}},
            {"name": "Graphql", "request": {"method": "POST", "url": "https://a.test",
                "body": {"mode": "graphql", "graphql": {"query": "{ a }", "variables": "{\"x\": {{x}}}", "operationName": "A"}}}},
            {"name": "Graphql bad vars", "request": {"method": "POST", "url": "https://a.test",
                "body": {"mode": "graphql", "graphql": {"query": "{ b }", "variables": "nope"}}}},
            {"name": "Graphql object vars", "request": {"method": "POST", "url": "https://a.test",
                "body": {"mode": "graphql", "graphql": {"query": "{ c }", "variables": {"x": 1}}}}},
            {"name": "Form files", "request": {"method": "POST", "url": "https://a.test",
                "body": {"mode": "formdata", "formdata": [
                    {"key": "one", "type": "file", "src": "a.bin"},
                    {"key": "many", "type": "file", "src": ["b.bin", "c.bin"], "disabled": true},
                    {"key": "none", "type": "file", "src": null},
                    {"key": "", "value": ""}
                ]}}},
            {"name": "Url empty rows", "request": {"method": "POST", "url": "https://a.test",
                "body": {"mode": "urlencoded", "urlencoded": [
                    {"key": "", "value": ""}, {"key": "a", "value": "1", "disabled": true}, {"key": "b"}
                ]}}},
            {"name": "None mode", "request": {"url": "https://a.test", "body": {"mode": "none"}}}
        ]
    }));
    let body = |n: &str| request(&c, n).request.body.clone();
    assert_eq!(body("Lang json"), Body::Json("{}".into()));
    assert_eq!(body("Disabled ct"), Body::Text("{}".into()));
    assert_eq!(body("Html"), Body::Text("<p/>".into()));
    assert_eq!(
        request(&c, "Html").request.headers,
        [kv("Content-Type", "text/html", true)]
    );
    assert_eq!(
        request(&c, "Js").request.headers,
        [
            kv("Content-Type", "x/y", false),
            kv("Content-Type", "application/javascript", true)
        ]
    );
    let gql = |query: &str, variables: &str, operation: &str| {
        Body::GraphQl(Box::new(GraphQl {
            query: query.into(),
            variables: variables.into(),
            operation: operation.into(),
            connection: String::new(),
        }))
    };
    assert_eq!(body("Graphql"), gql("{ a }", "{\"x\": {{x}}}", "A"));
    assert_eq!(body("Graphql bad vars"), gql("{ b }", "nope", ""));
    assert_eq!(
        body("Graphql object vars"),
        gql("{ c }", "{\n  \"x\": 1\n}", "")
    );
    assert_eq!(kinds_for(&c, Some("Graphql")), []);
    let file = |n: &str, p: &str, enabled| Part {
        name: n.into(),
        value: PartValue::File(PathBuf::from(p)),
        enabled,
    };
    assert_eq!(
        body("Form files"),
        Body::Multipart(vec![
            file("one", "a.bin", true),
            file("many", "b.bin", false),
            file("none", "", true),
        ])
    );
    assert_eq!(
        kinds_for(&c, Some("Form files")),
        [
            ReportKind::MissingFile,
            ReportKind::MultipleFiles,
            ReportKind::MissingFile,
            ReportKind::MissingFile
        ]
    );
    assert_eq!(
        body("Url empty rows"),
        Body::FormUrlEncoded(vec![kv("a", "1", false), kv("b", "", true)])
    );
    assert_eq!(body("None mode"), Body::None);
}

#[test]
fn variables_scripts_settings_and_reports() {
    let c = map_json(serde_json::json!({
        "info": {"name": "misc"},
        "variable": [
            {"key": "a", "value": "1"},
            {"key": "off", "value": "x", "disabled": true},
            {"key": "off2", "value": "x", "enabled": false},
            {"key": "a", "value": "2"},
            {"key": "n", "value": 5},
            {"key": "b", "value": true}
        ],
        "event": [
            {"listen": "prerequest", "script": {"exec": ["one();"]}},
            {"listen": "prerequest", "script": {"exec": "two();"}},
            {"listen": "test", "disabled": true, "script": {"exec": ["skip();"]}}
        ],
        "protocolProfileBehavior": {"disableBodyPruning": true},
        "item": [
            {"name": "R", "variable": [{"key": "a", "value": "other"}, {"key": "new", "value": "v"}],
             "event": [{"listen": "test", "script": {"exec": [
                 "pm.cookies.get('x');", "pm.cookies.get('y');", "pm.environment.set('a', 1);"
             ]}}],
             "protocolProfileBehavior": {"followRedirects": false, "strictSSL": false, "maxRedirects": 3},
             "request": {"url": "https://a.test/{{$randomFirstName}}?q={{$guid}}",
                "header": [{"key": "X", "value": "{{$randomFirstName}} {{$fooBar}}"}],
                "body": {"mode": "raw", "raw": "{{$fooBar}}"}},
             "response": [{"name": "ex1"}, {"name": "ex2"}]},
            {"name": "S", "request": "https://a.test", "response": [{"name": "ex3"}]}
        ]
    }));
    let vars: Vec<(&str, &str)> = c
        .vars
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    assert_eq!(vars, [("a", "2"), ("n", "5"), ("b", "true"), ("new", "v")]);
    assert_eq!(
        c.scripts,
        Scripts {
            pre: "one();\n\ntwo();".into(),
            post: String::new()
        }
    );
    let r = request(&c, "R");
    assert_eq!(
        r.request.settings,
        RequestSettings {
            timeout_ms: None,
            follow_redirects: Some(false),
            skip_tls_verify: Some(true),
        }
    );
    assert_eq!(
        kinds_for(&c, None),
        [
            ReportKind::DisabledVariable,
            ReportKind::DisabledVariable,
            ReportKind::DuplicateVariable,
            ReportKind::UnsupportedSetting,
            ReportKind::DisabledScript,
            ReportKind::ExamplesDropped,
        ]
    );
    let examples = c
        .report
        .iter()
        .find(|i| i.kind == ReportKind::ExamplesDropped)
        .unwrap();
    assert!(examples.message.contains('3'), "{}", examples.message);
    assert_eq!(
        kinds_for(&c, Some("R")),
        [
            ReportKind::ScopedVariable,
            ReportKind::VariableConflict,
            ReportKind::ScopedVariable,
            ReportKind::UnsupportedSetting,
            ReportKind::UnknownDynamicVariable,
            ReportKind::UnknownDynamicVariable,
            ReportKind::UnsupportedScriptCall,
        ]
    );
    let unknown: Vec<&str> = c
        .report
        .iter()
        .filter(|i| i.kind == ReportKind::UnknownDynamicVariable)
        .map(|i| i.message.as_str())
        .collect();
    assert!(unknown[0].contains("$randomFirstName"), "{unknown:?}");
    assert!(unknown[1].contains("$fooBar"), "{unknown:?}");
    let call = c
        .report
        .iter()
        .find(|i| i.kind == ReportKind::UnsupportedScriptCall)
        .unwrap();
    assert!(call.message.contains("pm.cookies.get"), "{}", call.message);
    // The URL keeps the unknown variable as written.
    assert_eq!(r.request.url, "https://a.test/{{$randomFirstName}}");
}

#[test]
fn set_next_request_not_reported() {
    let c = map_json(serde_json::json!({
        "info": {"name": "next"},
        "item": [
            {"name": "A", "request": "https://a.test",
             "event": [{"listen": "test", "script": {"exec": ["pm.setNextRequest(\"x\");"]}}]}
        ]
    }));
    assert!(
        c.report
            .iter()
            .all(|i| !i.message.contains("setNextRequest")),
        "{:?}",
        c.report
    );
}

#[test]
fn iteration_data_not_reported() {
    let c = map_json(serde_json::json!({
        "info": {"name": "iter", "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
        "item": [
            {"name": "A", "request": "https://a.test",
             "event": [{"listen": "test", "script": {"exec": [
                 "pm.test('t', () => { pm.expect(pm.iterationData.get(\"u\")).to.eql(data.u); });"
             ]}}]}
        ]
    }));
    assert!(
        c.report
            .iter()
            .all(|i| !i.message.contains("iterationData") && !i.message.contains("data.")),
        "{:?}",
        c.report
    );
}

#[test]
fn oauth2_client_credentials_is_mapped() {
    let oauth = |grant: &str, place: &str| {
        serde_json::json!({"type": "oauth2", "oauth2": [
            {"key": "grant_type", "value": grant},
            {"key": "accessTokenUrl", "value": "{{authUrl}}/token"},
            {"key": "clientId", "value": "{{clientId}}"},
            {"key": "clientSecret", "value": "{{clientSecret}}"},
            {"key": "scope", "value": "read"},
            {"key": "client_authentication", "value": place}
        ]})
    };
    let c = map_json(serde_json::json!({
        "info": {"name": "oauth"},
        "item": [
            {"name": "CC", "request": {"url": "https://a.test", "auth": oauth("client_credentials", "body")}},
            {"name": "Code", "request": {"url": "https://a.test", "auth": oauth("implicit", "header")}}
        ]
    }));
    assert_eq!(
        request(&c, "CC").request.auth,
        Auth::OAuth2(zinne_core::model::OAuth2 {
            grant: zinne_core::model::OAuth2Grant::ClientCredentials,
            token_url: "{{authUrl}}/token".into(),
            client_id: "{{clientId}}".into(),
            client_secret: "{{clientSecret}}".into(),
            scope: "read".into(),
            client_auth: zinne_core::model::ClientAuth::Body,
        })
    );
    assert_eq!(request(&c, "Code").request.auth, Auth::None);
    let unsupported: Vec<_> = c
        .report
        .iter()
        .filter(|i| i.kind == ReportKind::UnsupportedAuth)
        .collect();
    assert_eq!(unsupported.len(), 1, "{unsupported:?}");
    assert!(unsupported[0].message.contains("implicit"));
}

fn oauth_params(pairs: &[(&str, &str)]) -> Value {
    let list: Vec<Value> = pairs
        .iter()
        .map(|(k, v)| serde_json::json!({"key": k, "value": v}))
        .collect();
    serde_json::json!({"type": "oauth2", "oauth2": list})
}

fn map_oauth(pairs: &[(&str, &str)]) -> PmCollection {
    map_json(serde_json::json!({
        "info": {"name": "oauth"},
        "item": [{"name": "R", "request": {"url": "https://a.test", "auth": oauth_params(pairs)}}]
    }))
}

fn code_pairs<'a>(grant: &'a str, callback: &'a str) -> Vec<(&'a str, &'a str)> {
    vec![
        ("grant_type", grant),
        ("authUrl", "https://idp.test/authorize"),
        ("accessTokenUrl", "https://idp.test/token"),
        ("clientId", "{{clientId}}"),
        ("clientSecret", "{{clientSecret}}"),
        ("scope", "read"),
        ("redirect_uri", callback),
    ]
}

fn code_grant(c: &PmCollection) -> (String, bool, zinne_core::model::OAuth2) {
    match request(c, "R").request.auth.clone() {
        Auth::OAuth2(o) => match o.grant.clone() {
            zinne_core::model::OAuth2Grant::AuthorizationCode {
                redirect_uri, pkce, ..
            } => (redirect_uri, pkce, o),
            g => panic!("{g:?}"),
        },
        a => panic!("{a:?}"),
    }
}

#[test]
fn maps_authorization_code_with_pkce() {
    let c = map_oauth(&code_pairs(
        "authorization_code_with_pkce",
        "http://127.0.0.1:9000/callback",
    ));
    let (redirect, pkce, o) = code_grant(&c);
    assert!(pkce);
    assert_eq!(redirect, "http://127.0.0.1:9000/callback");
    assert_eq!(o.token_url, "https://idp.test/token");
    assert_eq!(o.client_id, "{{clientId}}");
    assert_eq!(o.scope, "read");
    assert_eq!(
        request(&c, "R").request.auth,
        Auth::OAuth2(zinne_core::model::OAuth2 {
            grant: zinne_core::model::OAuth2Grant::AuthorizationCode {
                auth_url: "https://idp.test/authorize".into(),
                redirect_uri: "http://127.0.0.1:9000/callback".into(),
                pkce: true,
            },
            ..o
        })
    );
    assert!(c.report.is_empty(), "{:?}", c.report);
}

#[test]
fn maps_plain_authorization_code_with_pkce_on() {
    let c = map_oauth(&code_pairs("authorization_code", "http://[::1]:9000/cb"));
    let (redirect, pkce, _) = code_grant(&c);
    assert!(pkce);
    assert_eq!(redirect, "http://[::1]:9000/cb");
}

#[test]
fn keeps_loopback_callback() {
    let mut pairs = code_pairs("authorization_code", "");
    pairs.retain(|(k, _)| *k != "redirect_uri");
    pairs.push(("callbackUrl", "http://localhost:8765/cb"));
    let c = map_oauth(&pairs);
    assert_eq!(code_grant(&c).0, "http://localhost:8765/cb");
    assert!(c.report.is_empty(), "{:?}", c.report);
}

#[test]
fn drops_postman_callback_with_note() {
    let c = map_oauth(&code_pairs(
        "authorization_code",
        "https://oauth.pstmn.io/v1/callback",
    ));
    assert_eq!(code_grant(&c).0, "");
    let notes: Vec<_> = c
        .report
        .iter()
        .filter(|i| i.kind == ReportKind::UnsupportedAuth)
        .collect();
    assert_eq!(notes.len(), 1, "{:?}", c.report);
    assert_eq!(
        notes[0].message,
        "oauth2 callback https://oauth.pstmn.io/v1/callback isn't a loopback address; using http://127.0.0.1:0/callback \u{2014} register a loopback redirect URI with the provider"
    );
}

#[test]
fn maps_password_credentials() {
    let c = map_oauth(&[
        ("grant_type", "password_credentials"),
        ("accessTokenUrl", "https://idp.test/token"),
        ("clientId", "id"),
        ("username", "me"),
        ("password", "hunter2"),
    ]);
    match &request(&c, "R").request.auth {
        Auth::OAuth2(o) => assert_eq!(
            o.grant,
            zinne_core::model::OAuth2Grant::Password {
                username: "me".into(),
                password: "hunter2".into()
            }
        ),
        a => panic!("{a:?}"),
    }
    assert_eq!(
        kinds_for(&c, Some("R")),
        [ReportKind::LiteralCredential],
        "{:?}",
        c.report
    );
    assert!(c.report[0].message.contains("password"));
}

#[test]
fn implicit_still_unsupported() {
    let c = map_oauth(&[("grant_type", "implicit")]);
    assert_eq!(request(&c, "R").request.auth, Auth::None);
    assert_eq!(kinds_for(&c, Some("R")), [ReportKind::UnsupportedAuth]);
}

#[test]
fn digest_and_aws_signature() {
    let c = map_json(serde_json::json!({
        "info": {"name": "C", "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
        "item": [
            {"name": "D", "request": {"url": "https://a.test", "auth": {"type": "digest", "digest": [
                {"key": "username", "value": "me"},
                {"key": "password", "value": "{{pw}}"},
                {"key": "realm", "value": "old"},
                {"key": "algorithm", "value": "MD5"}
            ]}}},
            {"name": "A", "request": {"url": "https://a.test", "auth": {"type": "awsv4", "awsv4": [
                {"key": "accessKey", "value": "{{id}}"},
                {"key": "secretKey", "value": "typed"},
                {"key": "region", "value": "eu-west-1"},
                {"key": "service", "value": "s3"},
                {"key": "sessionToken", "value": "{{tok}}"},
                {"key": "addAuthDataToQuery", "value": true}
            ]}}},
            {"name": "Empty", "request": {"url": "https://a.test", "auth": {"type": "awsv4", "awsv4": []}}}
        ]
    }));
    assert_eq!(
        request(&c, "D").request.auth,
        Auth::Digest {
            username: "me".into(),
            password: "{{pw}}".into()
        }
    );
    assert!(kinds_for(&c, Some("D")).is_empty());
    assert_eq!(
        request(&c, "A").request.auth,
        Auth::AwsSigV4(AwsSigV4 {
            access_key: "{{id}}".into(),
            secret_key: "typed".into(),
            session_token: "{{tok}}".into(),
            region: "eu-west-1".into(),
            service: "s3".into(),
        })
    );
    assert_eq!(
        kinds_for(&c, Some("A")),
        [ReportKind::LiteralCredential, ReportKind::UnsupportedAuth]
    );
    // Postman's own defaults.
    let Auth::AwsSigV4(a) = &request(&c, "Empty").request.auth else {
        panic!()
    };
    assert_eq!(
        (a.region.as_str(), a.service.as_str()),
        ("us-east-1", "execute-api")
    );
}
