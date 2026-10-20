//! Postman bodies → [`Body`] (R16).

use std::path::{Path, PathBuf};

use rc_core::model::{Body, KeyValue, Part, PartValue};
use serde_json::{Map, Value};

use crate::ReportKind;
use crate::collection::text_of;

/// Maps a request `body`. `headers` steer a raw body and may gain the
/// Content-Type Postman sends for JavaScript and HTML. File `src`s are checked
/// relative to `base_dir`.
pub(crate) fn map_body(
    body: Option<&Value>,
    headers: &mut Vec<KeyValue>,
    base_dir: &Path,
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
                        PartValue::File(file_src(row.get("src"), &name, base_dir, note))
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
            Body::File(file_src(src, "body", base_dir, note))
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

/// A file `src` as written: an array takes its first item (`MultipleFiles`);
/// an empty `src`, or one missing relative to `base_dir`, is `MissingFile`.
fn file_src(
    src: Option<&Value>,
    what: &str,
    base_dir: &Path,
    note: &mut dyn FnMut(ReportKind, String),
) -> PathBuf {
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
    } else if !base_dir.join(&src).exists() {
        note(
            ReportKind::MissingFile,
            format!("`{src}` (for `{what}`) wasn't found next to the collection file"),
        );
    }
    PathBuf::from(src)
}
