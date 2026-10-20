use std::path::{Path, PathBuf};

use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use zinne_openapi::{DocId, OpenApiError, ReportKind, Resolved, Spec, SpecVersion, load_spec};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/specs")
        .join(name)
}

fn load(name: &str) -> Spec {
    load_spec(&fixture(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn r(target: &str) -> Value {
    json!({ "$ref": target })
}

/// The value `target` resolves to from the root document.
fn found(spec: &Spec, target: &str) -> Value {
    let v = r(target);
    match spec.resolve(DocId(0), &v) {
        Resolved::Found(_, v) => v.clone(),
        other => panic!("{target}: {other:?}"),
    }
}

/// Inline every `$ref` (to a bounded depth) so specs with differently
/// spelled refs can be compared by what they resolve to.
fn deref(spec: &Spec, doc: DocId, v: &Value, depth: usize) -> Value {
    if depth == 0 {
        return json!("<depth>");
    }
    if v.get("$ref").is_some_and(Value::is_string) {
        return match spec.resolve(doc, v) {
            Resolved::Found(d, t) => deref(spec, d, t, depth - 1),
            Resolved::Remote(u) => json!({ "<remote>": u }),
            Resolved::Broken(m) => json!({ "<broken>": m }),
        };
    }
    match v {
        Value::Object(m) => Value::Object(
            m.iter()
                .map(|(k, x)| (k.clone(), deref(spec, doc, x, depth)))
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(|x| deref(spec, doc, x, depth)).collect()),
        other => other.clone(),
    }
}

#[test]
fn loads_yaml_and_json_alike() {
    let yaml = load("petstore-3.0.yaml");
    let json = load("petstore-3.0.json");
    assert_eq!(yaml.version(), SpecVersion::V3_0);
    assert_eq!(json.version(), SpecVersion::V3_0);
    assert_eq!(yaml.root(), json.root());
    assert!(yaml.problems().is_empty());
}

#[test]
fn yaml_integer_and_bool_like_keys_stay_strings() {
    let spec = load("yaml-keys.yaml");
    let root = spec.root();
    let response = root.pointer("/paths/~1switch/get/responses/200");
    assert!(response.is_some(), "200 key: {root:#}");
    let props = root
        .pointer("/paths/~1switch/get/responses/200/content/application~1json/schema/properties")
        .unwrap();
    assert_eq!(props["on"]["example"], json!("yes"));
    assert_eq!(props["yes"]["type"], json!("string"));
}

#[test]
fn resolves_local_and_cross_file_refs() {
    let spec = load("multi-file/main.yaml");
    assert_eq!(spec.version(), SpecVersion::V3_1);
    assert_eq!(spec.problems(), &[]);

    // A whole external file, and a chain of refs ending in it.
    let pet = found(&spec, "schemas/pet.yaml");
    assert_eq!(pet["properties"]["name"], json!({ "type": "string" }));
    assert_eq!(found(&spec, "#/components/schemas/Pet"), pet);
    assert_eq!(found(&spec, "#/components/schemas/Alias"), pet);

    // JSON-pointer escapes.
    assert_eq!(
        found(&spec, "#/components/schemas/a~1b~0c"),
        json!({ "type": "string", "enum": ["odd"] })
    );

    // A pointer into another file; the same file spelled two ways loads once.
    let petstore_param = found(&spec, "./params.yaml#/PetId");
    assert_eq!(petstore_param["name"], json!("petId"));
    let limit = found(&spec, "schemas/../params.yaml#/Limit");
    assert_eq!(limit["name"], json!("limit"));

    // Refs inside an external document resolve relative to that document.
    let pet_ref = r("schemas/pet.yaml");
    let Resolved::Found(pet_doc, pet_value) = spec.resolve(DocId(0), &pet_ref) else {
        panic!("pet.yaml");
    };
    assert_ne!(pet_doc, DocId(0));
    let props = &pet_value["properties"];
    match spec.resolve(pet_doc, &props["tag"]) {
        Resolved::Found(d, v) => {
            assert_eq!(d, pet_doc);
            assert_eq!(v, &json!({ "type": "string", "maxLength": 20 }));
        }
        other => panic!("tag: {other:?}"),
    }
    match spec.resolve(pet_doc, &props["owner"]) {
        Resolved::Found(d, v) => {
            assert_eq!(d, DocId(0), "`../main.yaml` is the root document");
            assert_eq!(v["properties"]["name"]["type"], json!("string"));
        }
        other => panic!("owner: {other:?}"),
    }
    let limit_schema = match spec.resolve(pet_doc, &props["limit"]) {
        Resolved::Found(d, v) => (d, v.clone()),
        other => panic!("limit: {other:?}"),
    };
    // The limit parameter's own local ref lands in the same params document.
    let limit_ref = r("params.yaml#/Limit");
    let Resolved::Found(params_doc, limit_param) = spec.resolve(DocId(0), &limit_ref) else {
        panic!("params.yaml");
    };
    assert_eq!(limit_schema.0, params_doc);
    match spec.resolve(params_doc, &limit_param["schema"]) {
        Resolved::Found(d, v) => {
            assert_eq!(d, params_doc);
            assert_eq!(v, &limit_schema.1);
        }
        other => panic!("limit schema: {other:?}"),
    }

    // Non-ref values resolve to themselves.
    let plain = json!({ "type": "string" });
    assert!(matches!(spec.resolve(DocId(0), &plain), Resolved::Found(DocId(0), v) if v == &plain));
}

#[test]
fn remote_ref_reported_not_fatal() {
    let spec = load("remote-ref.yaml");
    let url = "https://example.com/schemas/pet.json#/Pet";
    assert_eq!(spec.problems().len(), 1, "{:?}", spec.problems());
    let item = &spec.problems()[0];
    assert_eq!(item.kind, ReportKind::RemoteRef);
    assert_eq!(item.operation, None);
    assert!(item.message.contains(url), "{}", item.message);

    let schema = spec
        .root()
        .pointer("/paths/~1pets/get/responses/200/content/application~1json/schema")
        .unwrap();
    assert_eq!(
        spec.resolve(DocId(0), schema),
        Resolved::Remote(url.to_string())
    );
}

#[test]
fn broken_ref_reported() {
    let spec = load("broken-ref.yaml");
    let kinds: Vec<_> = spec.problems().iter().map(|p| p.kind).collect();
    assert_eq!(kinds, [ReportKind::BrokenRef, ReportKind::BrokenRef]);
    assert!(
        spec.problems()[0]
            .message
            .contains("#/components/schemas/Missing")
    );
    assert!(spec.problems()[1].message.contains("missing.yaml#/Error"));

    assert!(matches!(
        spec.resolve(DocId(0), &r("#/components/schemas/Missing")),
        Resolved::Broken(_)
    ));
    assert!(matches!(
        spec.resolve(DocId(0), &r("missing.yaml#/Error")),
        Resolved::Broken(_)
    ));
    assert!(matches!(
        spec.resolve(DocId(0), &r("#/components/schemas/Present")),
        Resolved::Found(..)
    ));
}

#[test]
fn cyclic_ref_is_broken_not_hang() {
    let spec = load("cyclic-ref.yaml");
    match spec.resolve(DocId(0), &r("#/components/schemas/A")) {
        Resolved::Broken(m) => assert!(m.starts_with("cyclic $ref"), "{m}"),
        other => panic!("{other:?}"),
    }
    // One item per distinct ref string of the cycle (A and B); the recursive
    // Node schema is fine.
    let kinds: Vec<_> = spec.problems().iter().map(|p| p.kind).collect();
    assert_eq!(kinds, [ReportKind::BrokenRef; 2], "{:?}", spec.problems());
    assert!(spec.problems().iter().all(|p| !p.message.contains("Node")));
    assert!(matches!(
        spec.resolve(DocId(0), &r("#/components/schemas/Node")),
        Resolved::Found(..)
    ));
}

#[test]
fn swagger2_refused() {
    let err = load_spec(&fixture("swagger2.json")).unwrap_err();
    assert!(matches!(err, OpenApiError::Swagger2), "{err:?}");
    assert_eq!(
        err.to_string(),
        "Swagger 2.0 isn't supported; convert it to OpenAPI 3 first"
    );
}

#[test]
fn not_openapi_refused() {
    let path = fixture("multi-file/params.yaml");
    let err = load_spec(&path).unwrap_err();
    assert!(
        matches!(&err, OpenApiError::NotOpenApi(p) if p == &path),
        "{err:?}"
    );

    let dir = tempfile::tempdir().unwrap();
    let v4 = dir.path().join("v4.yaml");
    std::fs::write(&v4, "openapi: 4.0.0\ninfo: {title: x, version: '1'}\n").unwrap();
    let err = load_spec(&v4).unwrap_err();
    assert!(
        matches!(&err, OpenApiError::UnsupportedVersion(v) if v == "4.0.0"),
        "{err:?}"
    );

    let missing = dir.path().join("nope.yaml");
    assert!(matches!(load_spec(&missing), Err(OpenApiError::Io { .. })));
}

#[test]
fn parse_error_carries_line() {
    let dir = tempfile::tempdir().unwrap();
    let yaml = dir.path().join("bad.yaml");
    std::fs::write(&yaml, "openapi: 3.0.3\ninfo:\n  title: [unclosed\n").unwrap();
    let err = load_spec(&yaml).unwrap_err();
    let OpenApiError::Parse { message, .. } = &err else {
        panic!("{err:?}")
    };
    assert!(message.contains("line"), "{message}");

    let json = dir.path().join("bad.json");
    std::fs::write(&json, "{\n  \"openapi\": \"3.0.3\",\n  oops\n}\n").unwrap();
    let err = load_spec(&json).unwrap_err();
    let OpenApiError::Parse { message, .. } = &err else {
        panic!("{err:?}")
    };
    assert!(message.contains("line 3"), "{message}");
}

#[test]
fn bundle_is_self_contained() {
    let original = load("multi-file/main.yaml");
    let snapshot = original.snapshot();
    assert_eq!(snapshot.ext, "json");
    assert!(snapshot.bytes.ends_with(b"}\n"));

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("multi.json");
    std::fs::write(&path, &snapshot.bytes).unwrap();
    let bundled = load_spec(&path).unwrap();
    assert_eq!(bundled.problems(), &[]);
    assert_eq!(bundled.version(), SpecVersion::V3_1);

    // Every ref resolves to the same (fully inlined) value.
    let mut want = deref(&original, DocId(0), original.root(), 8);
    let mut got = deref(&bundled, DocId(0), bundled.root(), 8);
    assert!(
        got.as_object_mut()
            .unwrap()
            .shift_remove("x-rc-files")
            .is_some()
    );
    want.as_object_mut().unwrap().remove("x-rc-files");
    assert_eq!(got, want);
    assert!(!serde_json::to_string(&got).unwrap().contains("<broken>"));

    // Local refs in the root stay as written; refs into files are rewritten.
    // Load order: params.yaml is file 1, schemas/pet.yaml is file 2.
    let root = bundled.root();
    assert_eq!(
        root.pointer("/components/schemas/Alias/$ref"),
        Some(&json!("#/components/schemas/Pet"))
    );
    assert_eq!(
        root.pointer("/components/schemas/Pet/$ref"),
        Some(&json!("#/x-rc-files/2"))
    );
    assert_eq!(
        root.pointer("/x-rc-files/2/properties/tag/$ref"),
        Some(&json!("#/x-rc-files/2/$defs/Tag"))
    );
    assert_eq!(
        root.pointer("/x-rc-files/2/properties/owner/$ref"),
        Some(&json!("#/components/schemas/Owner"))
    );

    // The bundle is a single file, so its own snapshot is a byte copy.
    assert_eq!(bundled.snapshot().bytes, snapshot.bytes);
}

#[test]
fn single_file_snapshot_is_source_bytes() {
    for (name, ext) in [("petstore-3.0.yaml", "yaml"), ("petstore-3.0.json", "json")] {
        let spec = load(name);
        let snapshot = spec.snapshot();
        assert_eq!(snapshot.ext, ext);
        assert_eq!(snapshot.bytes, std::fs::read(fixture(name)).unwrap());
    }
    // Remote and broken refs don't make a spec multi-file.
    let spec = load("broken-ref.yaml");
    assert_eq!(
        spec.snapshot().bytes,
        std::fs::read(fixture("broken-ref.yaml")).unwrap()
    );
}

#[test]
fn self_referencing_single_file_is_bundled() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("openapi.yaml");
    std::fs::write(&path, SELF_REF).unwrap();
    let spec = load_spec(&path).unwrap();
    assert_eq!(spec.problems(), &[]);
    let snapshot = spec.snapshot();
    assert_eq!(snapshot.ext, "json");

    // Stored elsewhere (as `.openapi/<name>.json`), every ref still resolves.
    let other = tempfile::tempdir().unwrap();
    let stored = other.path().join("shop.json");
    std::fs::write(&stored, &snapshot.bytes).unwrap();
    let bundled = load_spec(&stored).unwrap();
    assert_eq!(bundled.problems(), &[]);
    let root = bundled.root();
    assert_eq!(
        root.pointer("/paths/~1items/get/parameters/0/$ref"),
        Some(&json!("#/components/parameters/Limit"))
    );
    assert_eq!(
        deref(&bundled, DocId(0), root, 8),
        deref(&spec, DocId(0), spec.root(), 8)
    );
}

const SELF_REF: &str = r#"openapi: 3.0.3
info: {title: Shop, version: '1'}
paths:
  /items:
    get:
      operationId: listItems
      parameters:
        - $ref: 'openapi.yaml#/components/parameters/Limit'
      responses: {'200': {description: ok}}
components:
  parameters:
    Limit: {name: limit, in: query, schema: {type: integer}, example: 10}
"#;
