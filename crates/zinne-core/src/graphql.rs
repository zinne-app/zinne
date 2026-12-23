//! The JSON payload a GraphQL body is sent as, and reading one back.

use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::Value;
use serde_json::value::RawValue;

use crate::model::GraphQl;

impl GraphQl {
    /// The JSON sent over HTTP: `query`, then `variables` and `operationName`
    /// when they aren't blank. The variables go in exactly as written, so a
    /// large number keeps its digits; [`check_variables`] says whether that
    /// makes valid JSON.
    pub fn payload(&self) -> String {
        let mut out = format!("{{\"query\":{}", json_string(&self.query));
        let variables = self.variables.trim();
        if !variables.is_empty() {
            out.push_str(",\"variables\":");
            out.push_str(variables);
        }
        let operation = self.operation.trim();
        if !operation.is_empty() {
            out.push_str(",\"operationName\":");
            out.push_str(&json_string(operation));
        }
        out.push('}');
        out
    }

    /// Reads a payload back. `None` unless `text` is a JSON object with only
    /// GraphQL's keys and a `query` that reads as GraphQL: search APIs take a
    /// `{"query": "shoes"}` too.
    pub fn from_payload(text: &str) -> Option<GraphQl> {
        let payload: Payload = serde_json::from_str(text).ok()?;
        let variables = match payload.variables {
            Some(raw) => {
                check_variables(raw.get()).ok()?;
                pretty(raw.get())
            }
            None => String::new(),
        };
        is_document(&payload.query).then(|| GraphQl {
            query: payload.query,
            variables,
            operation: payload.operation_name.unwrap_or_default(),
            connection: String::new(),
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Payload {
    query: String,
    variables: Option<Box<RawValue>>,
    operation_name: Option<String>,
}

/// Whether `text`, with its `{{vars}}` resolved, can be sent as variables:
/// blank or a JSON object. The error says what is wrong without quoting the
/// text, which may hold secrets.
pub fn check_variables(text: &str) -> Result<(), String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(());
    }
    serde_json::from_str::<IgnoredAny>(text).map_err(|e| e.to_string())?;
    if text.starts_with('{') {
        Ok(())
    } else {
        Err("expected `{`".into())
    }
}

fn json_string(text: &str) -> String {
    Value::from(text).to_string()
}

/// Compact JSON indented for editing. Left alone when parsing it would change
/// it (a number too precise for `f64`, a repeated key).
fn pretty(raw: &str) -> String {
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return raw.to_string();
    };
    let compact = value.to_string();
    if compact == raw {
        format!("{value:#}")
    } else {
        raw.to_string()
    }
}

/// Whether `query` starts like a GraphQL document and selects something.
fn is_document(query: &str) -> bool {
    let start = query
        .lines()
        .map(str::trim_start)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .unwrap_or_default();
    let word = start
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .next()
        .unwrap_or_default();
    query.contains('{')
        && (start.starts_with('{')
            || matches!(word, "query" | "mutation" | "subscription" | "fragment"))
}
