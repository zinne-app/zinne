use std::path::{Path, PathBuf};

use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use zinne_openapi::{DocId, MAX_SAMPLE_DEPTH, MAX_SAMPLE_NODES, Spec, load_spec, sample};

fn load(name: &str) -> Spec {
    let path: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/specs")
        .join(name);
    load_spec(&path).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn named(spec: &Spec, name: &str) -> (Value, Vec<String>) {
    let schema = json!({ "$ref": format!("#/components/schemas/{name}") });
    sample(spec, DocId(0), &schema)
}

fn inline(spec: &Spec, schema: Value) -> Value {
    sample(spec, DocId(0), &schema).0
}

/// Names whose sample is the same in both fixtures.
fn table() -> Vec<(&'static str, Value)> {
    vec![
        ("Str", json!("string")),
        ("Int", json!(0)),
        ("Num", json!(0.0)),
        ("Bool", json!(false)),
        ("OnlyNull", Value::Null),
        ("NullableInt", json!(0)),
        ("NullableEnum", json!("a")),
        ("Pet", json!({ "name": "string", "id": 0 })),
        ("NoRequired", json!({})),
        ("NoType", json!({ "a": false })),
        ("ItemsOnly", json!([0])),
        ("PetList", json!([{ "name": "string", "id": 0 }])),
        ("Extended", json!({ "id": 0, "label": "string" })),
        ("OneOfNull", json!("user@example.com")),
        ("AnyOfRef", json!({ "name": "string", "id": 0 })),
        ("ConstValue", json!("fixed")),
    ]
}

#[test]
fn schema_table() {
    for file in ["schemas-3.0.yaml", "schemas-3.1.yaml"] {
        let spec = load(file);
        for (name, expected) in table() {
            let (got, gaps) = named(&spec, name);
            assert_eq!(got, expected, "{file}: {name}");
            assert!(gaps.is_empty(), "{file}: {name}: {gaps:?}");
        }
    }
}

#[test]
fn formats_table() {
    let spec = load("schemas-3.0.yaml");
    for (name, expected) in [
        ("DateTime", "2024-01-01T00:00:00Z"),
        ("Date", "2024-01-01"),
        ("Email", "user@example.com"),
        ("Uuid", "00000000-0000-0000-0000-000000000000"),
        ("Uri", "https://example.com"),
        ("Url", "https://example.com"),
        ("Binary", ""),
        ("Byte", ""),
        ("OtherFormat", "string"),
    ] {
        assert_eq!(named(&spec, name).0, json!(expected), "{name}");
    }
}

#[test]
fn number_is_a_json_float() {
    let spec = load("schemas-3.0.yaml");
    assert_eq!(named(&spec, "Num").0.to_string(), "0.0");
    assert_eq!(named(&spec, "Int").0.to_string(), "0");
}

#[test]
fn recursive_schema_terminates() {
    for file in ["schemas-3.0.yaml", "schemas-3.1.yaml"] {
        let spec = load(file);
        assert_eq!(
            named(&spec, "Node").0,
            json!({ "value": "string", "children": [{}] }),
            "{file}"
        );
        // A -> B -> A, through an object field and through an array.
        assert_eq!(
            named(&spec, "A").0,
            json!({ "b": { "a": {}, "list": [{}] } }),
            "{file}"
        );
        assert_eq!(
            named(&spec, "B").0,
            json!({ "a": { "b": {} }, "list": [{ "b": {} }] }),
            "{file}"
        );
    }
}

#[test]
fn all_of_merges_required_properties() {
    let spec = load("schemas-3.1.yaml");
    assert_eq!(
        named(&spec, "Extended").0,
        json!({ "id": 0, "label": "string" })
    );
    // Later branches win on a shared key.
    let merged = inline(
        &spec,
        json!({ "allOf": [
            { "type": "object", "required": ["k"], "properties": { "k": { "type": "string" } } },
            { "type": "object", "required": ["k"], "properties": { "k": { "type": "integer" } } },
        ]}),
    );
    assert_eq!(merged, json!({ "k": 0 }));
    // A non-object branch: the first non-null sample wins.
    let mixed = inline(
        &spec,
        json!({ "allOf": [ { "type": "null" }, { "type": "string" }, { "type": "integer" } ] }),
    );
    assert_eq!(mixed, json!("string"));
}

#[test]
fn one_of_skips_null_branch() {
    let spec = load("schemas-3.0.yaml");
    assert_eq!(named(&spec, "OneOfNull").0, json!("user@example.com"));
    let any = inline(
        &spec,
        json!({ "anyOf": [{ "type": ["null"] }, { "type": "integer" }] }),
    );
    assert_eq!(any, json!(0));
}

#[test]
fn nullable_30_and_type_array_31_agree() {
    let v30 = load("schemas-3.0.yaml");
    let v31 = load("schemas-3.1.yaml");
    for name in ["NullableInt", "NullableEnum"] {
        let a = named(&v30, name);
        assert_eq!(a, named(&v31, name), "{name}");
        assert_ne!(a.0, Value::Null, "{name}");
    }
}

#[test]
fn example_precedence() {
    let spec = load("schemas-3.0.yaml");
    assert_eq!(named(&spec, "ExampleWins").0, json!("ex"));
    assert_eq!(named(&spec, "DefaultWins").0, json!("dflt"));
    assert_eq!(named(&spec, "EnumFirst").0, json!("first"));
    // `const` sits between `examples[0]` and `default`.
    assert_eq!(named(&spec, "ConstValue").0, json!("fixed"));
    // `examples[0]` is a 3.1 rule: it beats `const`, and 3.0 ignores it.
    let schema = json!({ "type": "string", "examples": ["e1"], "const": "c" });
    assert_eq!(
        inline(&load("schemas-3.1.yaml"), schema.clone()),
        json!("e1")
    );
    assert_eq!(inline(&spec, schema), json!("c"));
    // An explicit value is used even when it is an object.
    assert_eq!(
        inline(
            &spec,
            json!({ "type": "object", "example": { "a": 1 }, "required": ["z"] })
        ),
        json!({ "a": 1 })
    );
}

#[test]
fn broken_ref_returns_gap() {
    let spec = load("schemas-3.0.yaml");
    let (value, gaps) = named(&spec, "BrokenField");
    assert_eq!(value, json!({ "x": null }));
    assert_eq!(gaps.len(), 1, "{gaps:?}");
    assert!(gaps[0].contains("Missing"), "{gaps:?}");

    let (value, gaps) = named(&spec, "RemoteField");
    assert_eq!(value, json!({ "x": null }));
    assert_eq!(gaps, vec!["https://example.com/s.yaml#/Thing".to_string()]);
}

#[test]
fn depth_is_bounded() {
    let spec = load("schemas-3.0.yaml");
    let mut schema = json!({ "type": "object" });
    for _ in 0..(MAX_SAMPLE_DEPTH + 4) {
        schema = json!({ "type": "object", "required": ["n"], "properties": { "n": schema } });
    }
    let mut v = inline(&spec, schema);
    let mut depth = 0;
    while let Some(next) = v.get("n") {
        v = next.clone();
        depth += 1;
    }
    assert_eq!(depth, MAX_SAMPLE_DEPTH + 1);
    assert_eq!(v, json!({}));

    let mut arr = json!({ "type": "string" });
    for _ in 0..(MAX_SAMPLE_DEPTH + 4) {
        arr = json!({ "type": "array", "items": arr });
    }
    let mut v = inline(&spec, arr);
    let mut depth = 0;
    while let Some(next) = v.get(0) {
        v = next.clone();
        depth += 1;
    }
    assert_eq!(depth, MAX_SAMPLE_DEPTH + 1);
    assert_eq!(v, json!([]));
}

#[test]
fn malformed_schemas_never_panic() {
    let spec = load("schemas-3.1.yaml");
    let cases = [
        json!(null),
        json!(true),
        json!("str"),
        json!([1, 2]),
        json!({ "type": "object", "required": "id" }),
        json!({ "type": "object", "required": [1, null, "x"], "properties": [] }),
        json!({ "type": "array", "items": 5 }),
        json!({ "type": "array", "items": [] }),
        json!({ "type": "wibble" }),
        json!({ "type": 7 }),
        json!({ "type": [] }),
        json!({ "type": [1, "null"] }),
        json!({ "allOf": 3 }),
        json!({ "allOf": [] }),
        json!({ "allOf": [1, "x", null] }),
        json!({ "oneOf": "x" }),
        json!({ "oneOf": [] }),
        json!({ "anyOf": [{ "type": "null" }] }),
        json!({ "enum": [] }),
        json!({ "enum": "x" }),
        json!({ "examples": [] }),
        json!({ "examples": 3 }),
        json!({ "$ref": 5 }),
        json!({ "$ref": "#/nope" }),
        json!({ "$ref": "" }),
        json!({ "properties": 3 }),
    ];
    for c in cases {
        let a = sample(&spec, DocId(0), &c);
        assert_eq!(a, sample(&spec, DocId(0), &c), "{c}");
    }
}

#[test]
fn ref_cycles_terminate() {
    let spec = load("cyclic-ref.yaml");
    let (v, gaps) = sample(
        &spec,
        DocId(0),
        &json!({ "$ref": "#/components/schemas/A" }),
    );
    assert_eq!(v, Value::Null);
    assert_eq!(gaps.len(), 1, "{gaps:?}");
}

#[test]
fn generation_is_deterministic() {
    let spec = load("schemas-3.1.yaml");
    for (name, _) in table() {
        assert_eq!(named(&spec, name), named(&spec, name), "{name}");
    }
}

#[test]
fn required_order_follows_the_required_list() {
    let spec = load("schemas-3.0.yaml");
    assert_eq!(
        named(&spec, "Pet").0.to_string(),
        r#"{"name":"string","id":0}"#
    );
    assert_eq!(
        inline(
            &spec,
            json!({ "type": "object", "required": ["z", "a", "m"],
                    "properties": { "a": {}, "m": {}, "z": {} } })
        )
        .to_string(),
        r#"{"z":null,"a":null,"m":null}"#
    );
}

#[test]
fn all_of_sibling_keys_are_merged_last() {
    let spec = load("schemas-3.1.yaml");
    let schema = json!({
        "allOf": [{ "$ref": "#/components/schemas/Base" }],
        "required": ["extra", "id"],
        "properties": { "extra": { "type": "boolean" }, "id": { "type": "string" } }
    });
    let v = inline(&spec, schema);
    assert_eq!(v, json!({ "id": "string", "extra": false }));
}

#[test]
fn wide_dag_is_capped() {
    // 10 levels, each with 10 required properties referencing the next level.
    let mut schemas = serde_json::Map::new();
    for level in 0..10 {
        let props: serde_json::Map<String, Value> = (0..10)
            .map(|i| {
                (
                    format!("p{i}"),
                    json!({ "$ref": format!("#/l{}", level + 1) }),
                )
            })
            .collect();
        let required: Vec<String> = (0..10).map(|i| format!("p{i}")).collect();
        schemas.insert(
            format!("l{level}"),
            json!({ "type": "object", "required": required, "properties": props }),
        );
    }
    schemas.insert("l10".into(), json!({ "type": "string" }));
    // Serve the synthetic schemas as the spec's root so `#/lN` resolves.
    let dir = tempfile::tempdir().unwrap();
    let mut root = serde_json::Map::new();
    root.insert("openapi".into(), json!("3.0.3"));
    root.insert("info".into(), json!({ "title": "w", "version": "1" }));
    root.insert("paths".into(), json!({}));
    root.extend(schemas);
    let path = dir.path().join("wide.json");
    std::fs::write(&path, serde_json::to_vec(&Value::Object(root)).unwrap()).unwrap();
    let wide = load_spec(&path).unwrap();

    let start = std::time::Instant::now();
    let a = sample(&wide, DocId(0), &json!({ "$ref": "#/l0" }));
    assert!(start.elapsed().as_secs() < 5);
    assert_eq!(a, sample(&wide, DocId(0), &json!({ "$ref": "#/l0" })));
    fn count(v: &Value) -> usize {
        match v {
            Value::Object(m) => 1 + m.values().map(count).sum::<usize>(),
            Value::Array(a) => 1 + a.iter().map(count).sum::<usize>(),
            _ => 1,
        }
    }
    assert!(count(&a.0) <= MAX_SAMPLE_NODES * 2, "{}", count(&a.0));
}
