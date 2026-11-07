//! The host side of `pm.sendRequest`: reading a queued call from the
//! bootstrap, handing the result back, and the exchange the user sees.

use serde_json::{Value as Json, json};

use crate::bridge::response_json;
use crate::types::*;

/// What `__rc_send_next()` popped: a call to send, or one that already
/// failed in JS (invalid request, over the limit).
#[derive(Debug, PartialEq)]
pub(crate) enum Next {
    Request(ScriptHttpRequest),
    Error(String),
}

/// Parse `{"request": {...}}` or `{"error": "..."}`.
pub(crate) fn parse_next(text: &str) -> Next {
    let Ok(v) = serde_json::from_str::<Json>(text) else {
        return Next::Error("invalid request".into());
    };
    if let Some(error) = v["error"].as_str() {
        return Next::Error(error.to_owned());
    }
    let r = &v["request"];
    let body = &r["body"];
    let body = match body["type"].as_str() {
        Some("text") => ScriptBody::Text(str_of(&body["text"])),
        Some("form") => ScriptBody::Form(pairs(&body["fields"])),
        Some("multipart") => ScriptBody::Multipart(pairs(&body["fields"])),
        _ => ScriptBody::None,
    };
    Next::Request(ScriptHttpRequest {
        method: str_of(&r["method"]),
        url: str_of(&r["url"]),
        headers: pairs(&r["headers"]),
        body,
    })
}

fn str_of(v: &Json) -> String {
    v.as_str().unwrap_or_default().to_owned()
}

/// `[[k, v], ...]`.
fn pairs(v: &Json) -> Vec<(String, String)> {
    v.as_array()
        .into_iter()
        .flatten()
        .map(|p| (str_of(&p[0]), str_of(&p[1])))
        .collect()
}

/// The argument of `__rc_send_done`: `{"response": {...}}` with the body as
/// (lossy UTF-8) text, or `{"error": "..."}`.
pub(crate) fn done_json(r: &Result<ScriptHttpResponse, String>) -> String {
    match r {
        Ok(res) => {
            let mut response = response_json(&ScriptResponse {
                status: res.status,
                reason: res.reason.clone(),
                headers: res.headers.clone(),
                body: res.body.clone(),
                elapsed: res.elapsed,
            });
            response["body"] = Json::String(String::from_utf8_lossy(&res.body).into_owned());
            json!({ "response": response })
        }
        Err(error) => json!({ "error": error }),
    }
    .to_string()
}

fn is_secret_header(name: &str) -> bool {
    ["authorization", "proxy-authorization", "cookie"]
        .iter()
        .any(|h| name.trim().eq_ignore_ascii_case(h))
}

/// The call as recorded for the user, with auth and cookie values `REDACTED`.
pub(crate) fn exchange(
    phase: Phase,
    origin: &str,
    req: &ScriptHttpRequest,
    outcome: &Result<ScriptHttpResponse, String>,
) -> ScriptExchange {
    ScriptExchange {
        phase,
        origin: origin.to_owned(),
        method: req.method.clone(),
        url: req.url.clone(),
        headers: req
            .headers
            .iter()
            .map(|(k, v)| {
                let v = if is_secret_header(k) { REDACTED } else { v };
                (k.clone(), v.to_owned())
            })
            .collect(),
        outcome: match outcome {
            Ok(res) => Ok(ExchangeStatus {
                status: res.status,
                reason: res.reason.clone(),
                elapsed: res.elapsed,
            }),
            Err(e) => Err(e.clone()),
        },
    }
}

/// The console `Warn` for a call that ended in `err`.
/// The error a call past `MAX_SEND_REQUESTS` gets, as the bootstrap words it.
pub(crate) fn limit_text() -> String {
    format!("too many pm.sendRequest calls in one phase (limit {MAX_SEND_REQUESTS})")
}

pub(crate) fn failed_text(req: Option<&ScriptHttpRequest>, error: &str) -> String {
    match req {
        Some(r) => format!("pm.sendRequest {} {} failed: {error}", r.method, r.url),
        None => format!("pm.sendRequest failed: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_request_and_an_error() {
        let next = parse_next(
            r#"{"request":{"method":"POST","url":"u","headers":[["A","1"]],
                "body":{"type":"form","fields":[["k","v"]]}}}"#,
        );
        assert_eq!(
            next,
            Next::Request(ScriptHttpRequest {
                method: "POST".into(),
                url: "u".into(),
                headers: vec![("A".into(), "1".into())],
                body: ScriptBody::Form(vec![("k".into(), "v".into())]),
            })
        );
        assert_eq!(parse_next(r#"{"error":"bad"}"#), Next::Error("bad".into()));
    }
}
