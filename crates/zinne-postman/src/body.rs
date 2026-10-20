//! Postman bodies → [`Body`] (R16).

use std::path::PathBuf;

use serde_json::{Map, Value};
use zinne_core::model::{Body, KeyValue, Part, PartValue};

use crate::ReportKind;
use crate::collection::text_of;

/// Maps a request `body`. `headers` steer a raw body and may gain the
/// Content-Type Postman sends for JavaScript and HTML. File `src`s are
/// checked by [`file_src`].
pub(crate) fn map_body(
    body: Option<&Value>,
    headers: &mut Vec<KeyValue>,
    note: &mut dyn FnMut(ReportKind, String),
) -> Body {
    let Some(body) = body else {
        return Body::None;
    };
    let field = |name: &str| body.get(name);
    match body.get("mode").and_then(Value::as_str) {
        Some("raw") => raw(body, headers),
        Some("urlencoded") => Body::FormUrlEncoded(
            rows(field("urlencoded"))
                .map(|(name, value, enabled, _)| KeyValue {
                    name,
                    value: text_of(value.unwrap_or(&Value::Null)),
                    enabled,
                })
                .collect(),
        ),
        Some("formdata") => Body::Multipart(
            rows(field("formdata"))
                .map(|(name, value, enabled, row)| {
                    let value = if row.get("type").and_then(Value::as_str) == Some("file") {
                        PartValue::File(file_src(row.get("src"), &name, note))
                    } else {
                        PartValue::Text(text_of(value.unwrap_or(&Value::Null)))
                    };
                    Part {
                        name,
                        value,
                        enabled,
                    }
                })
                .collect(),
        ),
        Some("file") => {
            let src = field("file").and_then(|f| f.get("src"));
            Body::File(file_src(src, "body", note))
        }
        Some("graphql") => {
            let gql = field("graphql");
            let query = gql
                .and_then(|g| g.get("query"))
                .map(text_of)
                .unwrap_or_default();
            let variables = match gql.and_then(|g| g.get("variables")) {
                Some(Value::String(s)) => serde_json::from_str::<Value>(s)
                    .ok()
                    .filter(Value::is_object),
                Some(v @ Value::Object(_)) => Some(v.clone()),
                _ => None,
            }
            .unwrap_or_else(|| Value::Object(Map::new()));
            let mut doc = Map::new();
            doc.insert("query".into(), Value::String(query));
            doc.insert("variables".into(), variables);
            note(
                ReportKind::GraphQlBody,
                "GraphQL body imported as JSON; check its Content-Type is application/json"
                    .to_string(),
            );
            Body::Json(
                serde_json::to_string_pretty(&Value::Object(doc)).expect("JSON always serialises"),
            )
        }
        _ => Body::None,
    }
}

fn raw(body: &Value, headers: &mut Vec<KeyValue>) -> Body {
    let text = body.get("raw").map(text_of).unwrap_or_default();
    let language = body
        .pointer("/options/raw/language")
        .and_then(Value::as_str)
        .unwrap_or("");
    let content_type = headers
        .iter()
        .find(|h| h.enabled && h.name.eq_ignore_ascii_case("content-type"))
        .map(|h| h.value.to_ascii_lowercase());
    match language {
        "json" => return Body::Json(text),
        "xml" => return Body::Xml(text),
        _ => {}
    }
    match content_type {
        Some(ct) if ct.contains("json") => Body::Json(text),
        Some(ct) if ct.contains("xml") => Body::Xml(text),
        Some(_) => Body::Text(text),
        None => {
            let sent = match language {
                "javascript" => Some("application/javascript"),
                "html" => Some("text/html"),
                _ => None,
            };
            if let Some(value) = sent {
                headers.push(KeyValue {
                    name: "Content-Type".into(),
                    value: value.into(),
                    enabled: true,
                });
            }
            Body::Text(text)
        }
    }
}

/// Form rows as (key, value, enabled, row), dropping rows whose key and value
/// (or file `src`) are both empty.
fn rows(list: Option<&Value>) -> impl Iterator<Item = (String, Option<&Value>, bool, &Value)> {
    list.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let name = row.get("key").map(text_of).unwrap_or_default();
            let value = row.get("value").or_else(|| row.get("src"));
            let empty_value = value.is_none_or(|v| v.is_null() || v.as_str() == Some(""));
            if name.is_empty() && empty_value {
                return None;
            }
            let enabled = row.get("disabled").and_then(Value::as_bool) != Some(true);
            Some((name, row.get("value"), enabled, row))
        })
}

/// A file `src` (Ruling F1): an array takes its first item
/// (`MultipleFiles`). An empty `src` is `MissingFile`. A relative one is kept
/// as written and reported `MissingFile` too: it is resolved against the new
/// collection's folder when sending, and the import copies no files. An
/// absolute one, or one that climbs out of the collection, is written empty
/// and reported `UnsafeFilePath`.
fn file_src(src: Option<&Value>, what: &str, note: &mut dyn FnMut(ReportKind, String)) -> PathBuf {
    let src = match src {
        Some(Value::Array(list)) => {
            if list.len() > 1 {
                note(
                    ReportKind::MultipleFiles,
                    format!("`{what}` has {} files; only the first is kept", list.len()),
                );
            }
            list.first().map(text_of).unwrap_or_default()
        }
        Some(v) => text_of(v),
        None => String::new(),
    };
    if src.is_empty() {
        note(
            ReportKind::MissingFile,
            format!("`{what}` has no file; choose one before sending"),
        );
    } else if escapes_collection(&src) {
        note(
            ReportKind::UnsafeFilePath,
            format!("`{src}` points outside the collection; pick the file again if you trust it"),
        );
        return PathBuf::new();
    } else {
        note(
            ReportKind::MissingFile,
            format!(
                "`{src}` is resolved against the collection folder when sending; copy the file there"
            ),
        );
    }
    PathBuf::from(src)
}

/// Whether `src`, read as text on any platform, is absolute (`/x`, `\x`, a
/// UNC `\\host\share`, a drive `C:\x` or `C:x`) or has a `..` that climbs
/// above the collection root. `/` and `\` both separate components.
fn escapes_collection(src: &str) -> bool {
    let bytes = src.as_bytes();
    let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if src.starts_with(['/', '\\']) || drive {
        return true;
    }
    let mut depth: usize = 0;
    for part in src.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => match depth.checked_sub(1) {
                Some(d) => depth = d,
                None => return true,
            },
            _ => depth += 1,
        }
    }
    false
}
