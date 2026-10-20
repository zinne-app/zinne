//! Postman auth → [`Auth`] (R17).

use serde_json::Value;
use zinne_core::model::{ApiKeyLocation, Auth};
use zinne_core::vars::var_refs;

use crate::ReportKind;
use crate::collection::text_of;

/// Maps an `auth` object. `absent` is what a missing or `null` auth means at
/// this level: `Inherit` on requests and folders, `None` on the collection.
pub(crate) fn map_auth(
    auth: Option<&Value>,
    absent: Auth,
    note: &mut dyn FnMut(ReportKind, String),
) -> Auth {
    let Some(ty) = auth.and_then(|a| a.get("type")).and_then(Value::as_str) else {
        return absent;
    };
    let auth = auth.expect("a type implies an auth object");
    let param = |name: &str| param(auth, ty, name);
    let mut literal = |what: &str, value: &str| {
        if is_literal(value) {
            note(
                ReportKind::LiteralCredential,
                format!(
                    "the {what} is stored as written in a committed file; move it to a secret variable"
                ),
            );
        }
    };
    match ty {
        "noauth" => Auth::None,
        "bearer" => {
            let token = param("token");
            literal("bearer token", &token);
            Auth::Bearer { token }
        }
        "basic" => {
            let username = param("username");
            let password = param("password");
            literal("basic auth password", &password);
            Auth::Basic { username, password }
        }
        "apikey" => {
            let key = param("key");
            let value = param("value");
            literal("API key value", &value);
            let location = match param("in").as_str() {
                "query" => ApiKeyLocation::Query,
                _ => ApiKeyLocation::Header,
            };
            Auth::ApiKey {
                key,
                value,
                location,
            }
        }
        other => {
            note(
                ReportKind::UnsupportedAuth,
                format!("{other} auth isn't supported; set to no auth"),
            );
            Auth::None
        }
    }
}

/// One parameter of `auth[ty]`: a v2.0 object (`{"token": "x"}`) or a v2.1
/// array (`[{"key": "token", "value": "x"}]`). Missing is `""`.
fn param(auth: &Value, ty: &str, name: &str) -> String {
    let found = match auth.get(ty) {
        Some(Value::Object(map)) => map.get(name),
        Some(Value::Array(list)) => list
            .iter()
            .find(|p| p.get("key").and_then(Value::as_str) == Some(name))
            .and_then(|p| p.get("value")),
        _ => None,
    };
    found.map(text_of).unwrap_or_default()
}

/// Non-empty text outside `{{var}}` references.
fn is_literal(value: &str) -> bool {
    let mut rest = value.to_string();
    for (range, _) in var_refs(value).into_iter().rev() {
        rest.replace_range(range, "");
    }
    !rest.trim().is_empty()
}
