use std::path::{Path, PathBuf};

use pretty_assertions::assert_eq;
use zinne_core::collection::RelPath;
use zinne_core::model::{
    ApiKeyLocation, Auth, Body, KeyValue, Method, Part, PartValue, Request, Source,
};
use zinne_openapi::{
    DEFAULT_BASE_URL, GenEnvironment, GenOperation, Generated, ReportKind, Spec, generate,
    load_spec,
};

fn load(name: &str) -> Spec {
    let path: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/specs")
        .join(name);
    load_spec(&path).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn gen_from(name: &str) -> Generated {
    generate(&load(name), "api")
}

fn op<'a>(g: &'a Generated, key: &str) -> &'a GenOperation {
    g.operations
        .iter()
        .find(|o| o.key == key)
        .unwrap_or_else(|| panic!("no operation {key}"))
}

fn kv(name: &str, value: &str, enabled: bool) -> KeyValue {
    KeyValue {
        name: name.to_string(),
        value: value.to_string(),
        enabled,
    }
}

fn source(operation: &str) -> Option<Source> {
    Some(Source {
        openapi: "api".to_string(),
        operation: operation.to_string(),
    })
}

fn kinds(g: &Generated) -> Vec<(ReportKind, Option<&str>)> {
    g.report
        .iter()
        .map(|i| (i.kind, i.operation.as_deref()))
        .collect()
}

#[test]
fn petstore_shapes() {
    let g = gen_from("petstore-3.0.yaml");
    assert_eq!(g.title, "Swagger Petstore");
    assert_eq!(g.base_url, "http://petstore.swagger.io/v1");
    assert_eq!(g.auth, Auth::None);
    assert!(g.secret_vars.is_empty());
    assert!(g.report.is_empty(), "{:?}", g.report);
    let keys: Vec<&str> = g.operations.iter().map(|o| o.key.as_str()).collect();
    assert_eq!(keys, ["listPets", "createPets", "showPetById", "deletePet"]);

    let list = op(&g, "listPets");
    assert_eq!(list.folder, RelPath::from("pets"));
    assert_eq!(list.tag.as_deref(), Some("pets"));
    assert_eq!(list.stem, "listpets");
    assert_eq!(list.path(), RelPath::from("pets/listpets.toml"));
    assert_eq!(
        list.request,
        Request {
            name: "List all pets".to_string(),
            method: Method::Get,
            url: "{{baseUrl}}/pets".to_string(),
            params: vec![kv("limit", "", false)],
            source: source("listPets"),
            ..Request::default()
        }
    );

    let create = op(&g, "createPets");
    assert_eq!(create.path(), RelPath::from("pets/createpets.toml"));
    assert_eq!(
        create.request,
        Request {
            name: "Create a pet".to_string(),
            method: Method::Post,
            url: "{{baseUrl}}/pets".to_string(),
            body: Body::Json("{\n  \"id\": 0,\n  \"name\": \"string\"\n}".to_string()),
            source: source("createPets"),
            ..Request::default()
        }
    );

    let delete = op(&g, "deletePet");
    assert_eq!(delete.folder, RelPath::from("pets"));
    assert_eq!(delete.stem, "deletepet");
    assert_eq!(
        delete.request,
        Request {
            name: "Delete a pet".to_string(),
            method: Method::Delete,
            url: "{{baseUrl}}/pets/:petId".to_string(),
            path_params: vec![kv("petId", "", true)],
            source: source("deletePet"),
            ..Request::default()
        }
    );
}

#[test]
fn names_and_stems_fallbacks() {
    let g = gen_from("params.yaml");
    let placed: Vec<(&str, &str, String, &str)> = g
        .operations
        .iter()
        .map(|o| {
            (
                o.key.as_str(),
                o.request.name.as_str(),
                o.path().as_str().to_string(),
                o.request.method.as_str(),
            )
        })
        .collect();
    assert_eq!(
        placed,
        [
            (
                "getItem",
                "Get an item",
                "items/getitem.toml".to_string(),
                "GET"
            ),
            // operationId, no summary
            (
                "listItems",
                "listItems",
                "items/listitems.toml".to_string(),
                "GET"
            ),
            // nothing: `METHOD /path`, untagged → root
            (
                "PUT /items",
                "PUT /items",
                "put-items.toml".to_string(),
                "PUT"
            ),
            // summary only: the stem comes from the name
            (
                "POST /items",
                "Create Item!",
                "create-item.toml".to_string(),
                "POST"
            ),
            // `ListItems` slugs like `listItems` in the same folder
            (
                "ListItems",
                "All items",
                "items/listitems-2.toml".to_string(),
                "GET"
            ),
            // T10e: a repeated operationId keys by method and path
            (
                "GET /items/copy",
                "Copy an item",
                "items/getitem-2.toml".to_string(),
                "GET"
            ),
            // names reserved at the collection root are suffixed too
            (
                "collection",
                "collection",
                "collection-2.toml".to_string(),
                "GET"
            ),
            (
                "makeEnv",
                "makeEnv",
                "environments-2/makeenv.toml".to_string(),
                "POST"
            ),
        ]
    );
    let root_op = op(&g, "PUT /items");
    assert!(root_op.folder.is_root());
    assert_eq!(root_op.tag, None);
    assert_eq!(root_op.request.source, source("PUT /items"));
}

#[test]
fn optional_params_disabled_required_enabled() {
    let g = gen_from("params.yaml");
    let get = &op(&g, "getItem").request;
    assert_eq!(get.url, "{{baseUrl}}/items/:itemId");
    assert_eq!(get.path_params, [kv("itemId", "", true)]);
    assert_eq!(
        get.params,
        [
            // the operation's `verbose` overrides the path-level one
            kv("verbose", "true", true),
            kv("fields", "id,name", false),
            kv("filter", r#"{"a":1,"b":"x"}"#, false),
            kv("limit", "20", false),
            kv("page", "", true),
            // an `externalValue` example falls through to the schema
            kv("ext", "d", false),
        ]
    );
    assert_eq!(
        get.headers,
        [
            // a `$ref` path-level parameter, value from `schema.example`
            kv("X-Trace-Id", "abc-123", false),
            // the first `examples` entry is itself a `$ref`
            kv("X-Mode", "fast", true),
            // Accept, Content-Type and Authorization params are ignored
        ]
    );
    assert_eq!(
        kinds(&g),
        [
            (ReportKind::ExternalExample, Some("getItem")),
            (ReportKind::CookieParam, Some("getItem")),
        ],
        "{:?}",
        g.report
    );
}

#[test]
fn body_media_types_table() {
    let g = gen_from("bodies.yaml");
    let ct = |v: &str| vec![kv("Content-Type", v, true)];
    let none: Vec<KeyValue> = Vec::new();
    let table: Vec<(&str, Body, Vec<KeyValue>)> = vec![
        (
            "json",
            Body::Json("{\n  \"name\": \"Rex\",\n  \"tags\": [\n    \"a\"\n  ]\n}".to_string()),
            none.clone(),
        ),
        (
            "vendor",
            Body::Json("{\n  \"id\": 0\n}".to_string()),
            ct("application/vnd.api+json"),
        ),
        (
            "form",
            Body::FormUrlEncoded(vec![
                kv("user", "alice", true),
                kv("role", "admin", false),
                kv("age", "30", false),
                kv("note", "", false),
            ]),
            none.clone(),
        ),
        (
            "multipart",
            Body::Multipart(vec![
                Part {
                    name: "file".to_string(),
                    value: PartValue::File(PathBuf::new()),
                    enabled: true,
                },
                Part {
                    name: "caption".to_string(),
                    value: PartValue::Text("holiday".to_string()),
                    enabled: false,
                },
            ]),
            none.clone(),
        ),
        (
            "xml",
            Body::Xml("<pet><name>Rex</name></pet>".to_string()),
            none.clone(),
        ),
        ("textXml", Body::Xml(String::new()), ct("text/xml")),
        ("text", Body::Text("hello".to_string()), none.clone()),
        ("csv", Body::Text(String::new()), ct("text/csv")),
        (
            "octet",
            Body::File(PathBuf::new()),
            ct("application/octet-stream"),
        ),
        // parameters on a form/multipart type don't add a header (boundary)
        (
            "multipartCharset",
            Body::Multipart(vec![
                Part {
                    name: "file".to_string(),
                    value: PartValue::File(PathBuf::new()),
                    enabled: true,
                },
                Part {
                    name: "caption".to_string(),
                    value: PartValue::Text("holiday".to_string()),
                    enabled: false,
                },
            ]),
            none.clone(),
        ),
        // a wildcard is no type to send
        ("wildcard", Body::File(PathBuf::new()), none.clone()),
        // JSON text in a string example is pretty-printed as JSON
        (
            "jsonString",
            Body::Json("{\n  \"a\": [\n    1,\n    2\n  ]\n}".to_string()),
            none.clone(),
        ),
        (
            "jsonPlainString",
            Body::Json("\"just text\"".to_string()),
            none.clone(),
        ),
        // a `$ref` requestBody whose first `examples` entry is a `$ref`
        (
            "refBody",
            Body::Json("{\n  \"name\": \"Tom\"\n}".to_string()),
            none.clone(),
        ),
    ];
    for (key, body, headers) in table {
        let r = &op(&g, key).request;
        assert_eq!(r.body, body, "{key}");
        assert_eq!(r.headers, headers, "{key}");
    }
    assert!(g.report.is_empty(), "{:?}", g.report);
}

#[test]
fn security_mapping_table() {
    let g = gen_from("security.yaml");
    // the first supported scheme of the first top-level requirement (oauth2 skipped)
    assert_eq!(
        g.auth,
        Auth::Bearer {
            token: "{{token}}".to_string()
        }
    );
    let basic = Auth::Basic {
        username: "{{username}}".to_string(),
        password: "{{password}}".to_string(),
    };
    let table = [
        ("inherits", Auth::Inherit),
        ("same", Auth::Inherit),
        ("public", Auth::None),
        ("basic", basic),
        (
            "digest",
            Auth::Digest {
                username: "{{username}}".to_string(),
                password: "{{password}}".to_string(),
            },
        ),
        (
            "queryKey",
            Auth::ApiKey {
                key: "api_key".to_string(),
                value: "{{apiKeyQuery}}".to_string(),
                location: ApiKeyLocation::Query,
            },
        ),
        (
            "headerKey",
            Auth::ApiKey {
                key: "X-API-Key".to_string(),
                value: "{{apiKeyHeader}}".to_string(),
                location: ApiKeyLocation::Header,
            },
        ),
        (
            "bearerAgain",
            Auth::Bearer {
                token: "{{token}}".to_string(),
            },
        ),
        ("cookieOnly", Auth::None),
        ("oauthOnly", Auth::None),
    ];
    for (key, auth) in table {
        assert_eq!(op(&g, key).request.auth, auth, "{key}");
    }
    assert_eq!(
        g.secret_vars,
        [
            "token",
            "username",
            "password",
            "apiKeyQuery",
            "apiKeyHeader"
        ]
    );
    assert_eq!(
        kinds(&g),
        [
            (ReportKind::ApiKeyInCookie, None),
            (ReportKind::OAuth2, None),
            (ReportKind::OpenIdConnect, None),
        ]
    );
}

#[test]
fn servers_become_environments() {
    let g = gen_from("servers.yaml");
    let env = |name: &str, base_url: &str| GenEnvironment {
        name: name.to_string(),
        base_url: base_url.to_string(),
    };
    // variable defaults, not the first `enum` value; one trailing `/` dropped (T10d)
    assert_eq!(g.base_url, "https://eu.example.com:8443/v1");
    assert_eq!(
        g.environments,
        [
            env("production", "https://eu.example.com:8443/v1"),
            env("localhost-8080", "http://localhost:8080"),
            env("relative-v1", "/relative/v1"),
            env("production-2", "https://backup.example.com"),
            env("x-example-com", "https://x.example.com"),
            env("api-example-com", "https://api.example.com/v2"),
            // host-less and symbol-only: relative, kept as written
            env("server", "/"),
        ]
    );
    assert_eq!(
        kinds(&g),
        [
            (ReportKind::RelativeServer, None),
            (ReportKind::RelativeServer, None),
        ]
    );
    assert!(g.report[0].message.contains("/relative/v1"));
}

#[test]
fn no_servers_default_env() {
    let g = gen_from("no-servers.yaml");
    assert_eq!(g.title, "api");
    assert_eq!(g.base_url, DEFAULT_BASE_URL);
    assert_eq!(
        g.environments,
        [GenEnvironment {
            name: "default".to_string(),
            base_url: "http://localhost".to_string(),
        }]
    );
    assert_eq!(kinds(&g), [(ReportKind::NoServers, None)]);
}

#[test]
fn report_lists_unsupported_features() {
    let g = gen_from("unsupported-3.1.yaml");
    assert_eq!(g.auth, Auth::None);
    assert!(g.secret_vars.is_empty());
    assert_eq!(
        kinds(&g),
        [
            (ReportKind::RemoteRef, None),
            (ReportKind::OAuth2, None),
            (ReportKind::OpenIdConnect, None),
            (ReportKind::CookieParam, Some("subscribe")),
            (ReportKind::ExternalExample, Some("subscribe")),
            (ReportKind::Callbacks, Some("subscribe")),
            (ReportKind::NoSample, Some("remote")),
            (ReportKind::Webhooks, None),
        ],
        "{:#?}",
        g.report
    );
    // the external example is skipped for the schema sample
    assert_eq!(
        op(&g, "subscribe").request.body,
        Body::Json("{\n  \"url\": \"string\"\n}".to_string())
    );
    let no_sample = g
        .report
        .iter()
        .find(|i| i.kind == ReportKind::NoSample)
        .unwrap();
    assert!(
        no_sample
            .message
            .contains("https://example.com/schemas/pet.json"),
        "{}",
        no_sample.message
    );
}

#[test]
fn generation_is_deterministic() {
    let yaml = load("petstore-3.0.yaml");
    let json = load("petstore-3.0.json");
    let first = generate(&yaml, "petstore");
    assert_eq!(first, generate(&yaml, "petstore"));
    assert_eq!(first, generate(&json, "petstore"));
    assert_eq!(first, generate(&load("petstore-3.0.json"), "petstore"));
    for name in [
        "params.yaml",
        "bodies.yaml",
        "security.yaml",
        "servers.yaml",
        "unsupported-3.1.yaml",
        "no-servers.yaml",
    ] {
        assert_eq!(gen_from(name), gen_from(name), "{name}");
    }
}

#[test]
fn path_template_table() {
    let g = gen_from("path-templates.yaml");
    let cases = [
        ("getItem", "/items/:itemId", vec![kv("itemId", "abc", true)]),
        ("getFile", "/files/:name.json", vec![kv("name", "", true)]),
        ("getPetDash", "/pets-{{id}}", vec![]),
        ("getX", "/x/{{pet-id}}", vec![]),
        ("batch", "/v1/:name:batch", vec![kv("name", "", true)]),
    ];
    for (key, suffix, rows) in cases {
        let r = &op(&g, key).request;
        assert_eq!(r.url, format!("{{{{baseUrl}}}}{suffix}"), "{key}");
        assert_eq!(r.path_params, rows, "{key}");
    }
}
