use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::PostmanError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SchemaVersion {
    V2_0,
    V2_1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Collection(SchemaVersion),
    Environment,
    Globals,
}

pub struct PostmanFile {
    pub path: PathBuf,
    pub kind: FileKind,
    pub json: Value,
}

/// Reads and classifies a Postman file (R13).
pub fn read_file(path: &Path) -> Result<PostmanFile, PostmanError> {
    let bytes = std::fs::read(path).map_err(|source| PostmanError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let parse = |message: String| PostmanError::Parse {
        path: path.to_path_buf(),
        message,
    };
    let text = decode(&bytes).map_err(parse)?;
    let json: Value = serde_json::from_str(&text)
        .map_err(|e| parse(format!("invalid JSON at line {}: {e}", e.line())))?;
    let kind = classify(&json).ok_or_else(|| PostmanError::NotPostman(path.to_path_buf()))??;
    Ok(PostmanFile {
        path: path.to_path_buf(),
        kind,
        json,
    })
}

fn decode(bytes: &[u8]) -> Result<String, String> {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8(rest.to_vec()).map_err(|e| format!("not valid UTF-8: {e}"));
    }
    let utf16 = |rest: &[u8], from: fn([u8; 2]) -> u16| {
        if !rest.len().is_multiple_of(2) {
            return Err("UTF-16 text has an odd number of bytes".to_string());
        }
        let units: Vec<u16> = rest.as_chunks::<2>().0.iter().map(|c| from(*c)).collect();
        String::from_utf16(&units).map_err(|e| format!("not valid UTF-16: {e}"))
    };
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(rest, u16::from_le_bytes);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return utf16(rest, u16::from_be_bytes);
    }
    String::from_utf8(bytes.to_vec())
        .map_err(|e| format!("not valid UTF-8 (a UTF-16 file needs a byte order mark): {e}"))
}

/// `None` means not Postman; `Some(Err(_))` is a refused Postman kind.
fn classify(json: &Value) -> Option<Result<FileKind, PostmanError>> {
    match json {
        Value::Object(map) => {
            if map.get("item").is_some_and(Value::is_array) {
                let schema = json
                    .pointer("/info/schema")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let version = if schema.contains("/v2.0.0/") {
                    SchemaVersion::V2_0
                } else {
                    SchemaVersion::V2_1
                };
                Some(Ok(FileKind::Collection(version)))
            } else if map.get("requests").is_some_and(Value::is_array) {
                Some(Err(PostmanError::V1Collection))
            } else if map.get("values").is_some_and(Value::is_array) {
                let globals =
                    map.get("_postman_variable_scope").and_then(Value::as_str) == Some("globals");
                Some(Ok(if globals {
                    FileKind::Globals
                } else {
                    FileKind::Environment
                }))
            } else {
                None
            }
        }
        Value::Array(items)
            if items.iter().all(|i| {
                i.as_object()
                    .is_some_and(|o| o.contains_key("key") && o.contains_key("value"))
            }) =>
        {
            Some(Ok(FileKind::Globals))
        }
        _ => None,
    }
}
