use zinne_core::collection::Fingerprint;
use zinne_core::format::meta::{OpenApiSource, parse_collection, write_collection};

const HAND: &str = r#"# My API
version = 1
name = "Sample"

[script]
pre = "x"

# Petstore, synced from the web
[[openapi]]
name = "petstore"   # short name
source = "https://example.com/petstore.yaml"
snapshot = ".openapi/petstore.yaml"
extra = "kept"

# Local one
[[openapi]]
name = "local"
source = "../specs/local.json"
snapshot = ".openapi/local.json"
"#;

#[test]
fn openapi_sources_roundtrip_byte_identical() {
    let meta = parse_collection(HAND).unwrap();
    assert_eq!(meta.openapi.len(), 2);
    assert_eq!(meta.openapi[0].name, "petstore");
    assert_eq!(meta.openapi[1].snapshot, ".openapi/local.json");
    assert_eq!(write_collection(&meta, Some(HAND)), HAND);
}

#[test]
fn update_source_touches_one_line() {
    let mut meta = parse_collection(HAND).unwrap();
    meta.openapi[0].source = "https://example.com/v2.yaml".into();
    let out = write_collection(&meta, Some(HAND));
    let a: Vec<&str> = HAND.lines().collect();
    let b: Vec<&str> = out.lines().collect();
    assert_eq!(a.len(), b.len());
    let diff: Vec<_> = a.iter().zip(&b).filter(|(x, y)| x != y).collect();
    assert_eq!(diff.len(), 1);
    assert_eq!(*diff[0].1, r#"source = "https://example.com/v2.yaml""#);
}

#[test]
fn add_openapi_source_appends_table() {
    let mut meta = parse_collection(HAND).unwrap();
    meta.openapi.push(OpenApiSource {
        name: "third".into(),
        source: "s.json".into(),
        snapshot: ".openapi/third.json".into(),
    });
    let out = write_collection(&meta, Some(HAND));
    assert!(out.starts_with(HAND));
    assert!(out.contains("[[openapi]]\nname = \"third\""));
    assert_eq!(parse_collection(&out).unwrap().openapi, meta.openapi);
}

#[test]
fn missing_name_is_format_error() {
    assert!(parse_collection("version = 1\n[[openapi]]\nsource = \"a\"\n").is_err());
    assert!(parse_collection("version = 1\n[[openapi]]\nname = \"a\"\n").is_err());
    let m = parse_collection("version = 1\n[[openapi]]\nname = \"a\"\nsource = \"b\"\n").unwrap();
    assert_eq!(m.openapi[0].snapshot, "");
}

#[test]
fn json_keeps_insertion_order() {
    let v: serde_json::Value = serde_json::from_str(r#"{"b":1,"a":2}"#).unwrap();
    assert_eq!(serde_json::to_string(&v).unwrap(), r#"{"b":1,"a":2}"#);
}

#[test]
fn fingerprint_of_is_public() {
    assert_eq!(Fingerprint::of(b"x"), Fingerprint::of(b"x"));
    assert_ne!(Fingerprint::of(b"x"), Fingerprint::of(b"y"));
}
