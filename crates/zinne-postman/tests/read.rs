use std::path::{Path, PathBuf};

use pretty_assertions::assert_eq;
use zinne_postman::{FileKind, PostmanError, ReportKind, SchemaVersion, read_file};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/postman")
        .join(name)
}

fn kind_of(bytes: &[u8]) -> Result<FileKind, PostmanError> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("f.json");
    std::fs::write(&path, bytes).unwrap();
    read_file(&path).map(|f| f.kind)
}

#[test]
fn kinds_table() {
    let v20 = FileKind::Collection(SchemaVersion::V2_0);
    let v21 = FileKind::Collection(SchemaVersion::V2_1);
    assert_eq!(kind_of(br#"{"item": []}"#).unwrap(), v21);
    assert_eq!(kind_of(br#"{"item": [], "requests": []}"#).unwrap(), v21);
    assert!(matches!(
        kind_of(br#"{"requests": []}"#),
        Err(PostmanError::V1Collection)
    ));
    assert_eq!(
        kind_of(br#"{"values": []}"#).unwrap(),
        FileKind::Environment
    );
    assert_eq!(
        kind_of(br#"{"values": [], "_postman_variable_scope": "environment"}"#).unwrap(),
        FileKind::Environment
    );
    assert_eq!(
        kind_of(br#"{"values": [], "_postman_variable_scope": "globals"}"#).unwrap(),
        FileKind::Globals
    );
    assert_eq!(
        kind_of(br#"[{"key": "a", "value": "1"}]"#).unwrap(),
        FileKind::Globals
    );
    // UTF-16 BE with BOM.
    let mut be = vec![0xFE, 0xFF];
    for u in r#"{"values": []}"#.encode_utf16() {
        be.extend(u.to_be_bytes());
    }
    assert_eq!(kind_of(&be).unwrap(), FileKind::Environment);

    let bom = read_file(&fixture("bom-in-collection-file.postman_collection.json")).unwrap();
    assert_eq!(bom.kind, v20);
    let env = read_file(&fixture(
        "utf16-le-encoding-in-env.postman_environment.json",
    ))
    .unwrap();
    assert_eq!(env.kind, FileKind::Environment);
    assert!(env.json["values"].as_array().is_some_and(|v| !v.is_empty()));
    assert!(matches!(
        read_file(&fixture("simplest.v1.json")),
        Err(PostmanError::V1Collection)
    ));
}

#[test]
fn schema_versions() {
    let kinds: Vec<_> = [
        br#"{"info": {"schema": "https://schema.getpostman.com/json/collection/v2.0.0/collection.json"}, "item": []}"#.as_slice(),
        br#"{"info": {"schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"}, "item": []}"#,
        br#"{"item": []}"#,
    ]
    .iter()
    .map(|b| kind_of(b).unwrap())
    .collect();
    assert_eq!(
        kinds,
        vec![
            FileKind::Collection(SchemaVersion::V2_0),
            FileKind::Collection(SchemaVersion::V2_1),
            FileKind::Collection(SchemaVersion::V2_1),
        ]
    );
}

#[test]
fn not_postman_refused() {
    for body in [
        br#"{"openapi": "3.0.0"}"#.as_slice(),
        b"[1, 2]",
        br#"[{"key": "a"}]"#,
    ] {
        assert!(matches!(kind_of(body), Err(PostmanError::NotPostman(_))));
    }
}

#[test]
fn invalid_json_has_line() {
    let err = kind_of(b"{\n  \"item\": [\n    oops\n  ]\n}").unwrap_err();
    let PostmanError::Parse { message, .. } = &err else {
        panic!("expected Parse, got {err:?}");
    };
    assert!(message.contains("line 3"), "{message}");
    assert!(err.to_string().contains("f.json"));
}

#[test]
fn utf16_without_bom_is_a_parse_error() {
    let bytes: Vec<u8> = r#"{"values": []}"#.encode_utf16().flat_map(u16::to_le_bytes).collect();
    assert!(matches!(kind_of(&bytes), Err(PostmanError::Parse { .. })));
}

#[test]
fn missing_file_is_io() {
    assert!(matches!(
        read_file(Path::new("/nonexistent/x.json")),
        Err(PostmanError::Io { .. })
    ));
}

#[test]
fn report_labels() {
    assert_eq!(ReportKind::UnsupportedAuth.label(), "Unsupported auth");
    assert_eq!(
        ReportKind::UnsupportedScriptCall.label(),
        "Unsupported script call"
    );
}
