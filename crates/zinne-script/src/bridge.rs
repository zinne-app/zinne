//! What crosses between the host and the bootstrap's `pm` object: the
//! phase's input JSON, the `__rc_*` host functions, and reading back the
//! request and the legacy `tests[...]` after each script.

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use rquickjs::{Ctx, Function};
use serde_json::{Value as Json, json};
use zinne_core::data_file::value_text;
use zinne_core::model::{Body, GraphQl, KeyValue, Method, PartValue, Request};
use zinne_core::path_params::path_param_rows;
use zinne_core::vars::dynamic_value;

use crate::types::*;

/// The host side of one phase's `pm` object.
pub(crate) struct Bridge {
    phase: Phase,
    /// The script running now, for its test results.
    pub(crate) origin: RefCell<String>,
    tests: RefCell<Vec<TestResult>>,
    ops: RefCell<Vec<VarOp>>,
    next: RefCell<Option<NextRequest>>,
    /// `pm.sendRequest` calls handed to the sender, in order.
    pub(crate) exchanges: RefCell<Vec<ScriptExchange>>,
    /// Crosses into JS only on the first `__rc_body()` call (lazy body).
    body: bytes::Bytes,
    /// The request as the bootstrap received it, and the one it started from.
    request_json: Json,
    request: Request,
}

impl Bridge {
    pub(crate) fn new(input: &PhaseInput) -> Bridge {
        Bridge {
            phase: input.phase,
            origin: RefCell::new(String::new()),
            tests: RefCell::new(Vec::new()),
            ops: RefCell::new(Vec::new()),
            next: RefCell::new(None),
            exchanges: RefCell::new(Vec::new()),
            body: input
                .response
                .as_ref()
                .map(|r| r.body.clone())
                .unwrap_or_default(),
            request_json: request_json(&input.request),
            request: input.request.clone(),
        }
    }

    /// The one JSON string the bootstrap parses:
    /// `{phase, requestName, request, response, vars, iteration, canSend, sendLimit}`.
    pub(crate) fn input_json(&self, input: &PhaseInput) -> String {
        let phase = match input.phase {
            Phase::Pre => "pre",
            Phase::Post => "post",
        };
        json!({
            "phase": phase,
            "requestName": input.request.name,
            "request": self.request_json,
            "response": input.response.as_ref().map(response_json),
            "vars": vars_json(&input.vars),
            "iteration": {"index": input.iteration.index, "count": input.iteration.count},
            "canSend": input.sender.is_some(),
            "sendLimit": MAX_SEND_REQUESTS,
        })
        .to_string()
    }

    fn record_test(&self, name: String, outcome: TestOutcome) {
        self.tests.borrow_mut().push(TestResult {
            phase: self.phase,
            origin: self.origin.borrow().clone(),
            name,
            outcome,
        });
    }

    /// Read back what `__rc_take()` returned (as JSON text): records the
    /// legacy tests and, in the pre phase, returns the request as it stands
    /// after this script (a later script may undo an earlier one's change).
    pub(crate) fn take(&self, taken: &str) -> Option<Request> {
        let taken: Json = serde_json::from_str(taken).ok()?;
        for t in taken["legacyTests"].as_array().into_iter().flatten() {
            let name = t["name"].as_str().unwrap_or_default().to_owned();
            let outcome = if t["passed"].as_bool() == Some(true) {
                TestOutcome::Passed
            } else {
                TestOutcome::Failed("false".into())
            };
            self.record_test(name, outcome);
        }
        let request = &taken["request"];
        if self.phase == Phase::Post {
            return None;
        }
        // Unchanged: the original, exactly (stale path params included).
        if *request == self.request_json {
            return Some(self.request.clone());
        }
        Some(apply_request(&self.request, request))
    }

    pub(crate) fn phase(&self) -> Phase {
        self.phase
    }

    pub(crate) fn finish(
        &self,
    ) -> (
        Vec<TestResult>,
        Vec<VarOp>,
        Option<NextRequest>,
        Vec<ScriptExchange>,
    ) {
        (
            self.tests.take(),
            self.ops.take(),
            self.next.take(),
            self.exchanges.take(),
        )
    }
}

/// Install `__rc_test`, `__rc_var`, `__rc_next`, `__rc_dynamic` and `__rc_body`.
pub(crate) fn install<'js>(ctx: &Ctx<'js>, bridge: &Rc<Bridge>) -> rquickjs::Result<()> {
    let globals = ctx.globals();
    let b = bridge.clone();
    globals.set(
        "__rc_test",
        Function::new(
            ctx.clone(),
            move |name: String, passed: bool, message: Option<String>, skipped: bool| {
                let outcome = if skipped {
                    TestOutcome::Skipped
                } else if passed {
                    TestOutcome::Passed
                } else {
                    TestOutcome::Failed(message.unwrap_or_default())
                };
                b.record_test(name, outcome);
            },
        )?,
    )?;
    let b = bridge.clone();
    globals.set(
        "__rc_var",
        Function::new(
            ctx.clone(),
            move |target: String, name: String, value: Option<String>| {
                let target = match target.as_str() {
                    "env" => VarTarget::Env,
                    "local" => VarTarget::Local,
                    _ => VarTarget::Collection,
                };
                b.ops.borrow_mut().push(VarOp {
                    target,
                    name,
                    value,
                });
            },
        )?,
    )?;
    let b = bridge.clone();
    globals.set(
        "__rc_next",
        Function::new(ctx.clone(), move |name: Option<String>| {
            *b.next.borrow_mut() = Some(match name {
                Some(n) => NextRequest::Name(n),
                None => NextRequest::Stop,
            });
        })?,
    )?;
    globals.set(
        "__rc_dynamic",
        Function::new(ctx.clone(), |name: String| dynamic_value(&name))?,
    )?;
    let b = bridge.clone();
    globals.set(
        "__rc_body",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
            rquickjs::String::from_str(ctx, &String::from_utf8_lossy(&b.body))
        })?,
    )?;
    Ok(())
}

fn list_json(list: &[KeyValue]) -> Json {
    list.iter()
        .map(|kv| json!({"key": kv.name, "value": kv.value, "disabled": !kv.enabled}))
        .collect()
}

fn pairs_json(map: &IndexMap<String, String>) -> Json {
    // Pairs, not an object: JS objects reorder integer-like keys.
    map.iter().map(|(k, v)| json!([k, v])).collect()
}

/// R9: the request in template form.
fn request_json(r: &Request) -> Json {
    let body = match &r.body {
        Body::None => json!({"mode": null}),
        Body::Json(raw) => json!({"mode": "raw", "raw": raw, "language": "json"}),
        Body::Text(raw) => json!({"mode": "raw", "raw": raw, "language": "text"}),
        Body::Xml(raw) => json!({"mode": "raw", "raw": raw, "language": "xml"}),
        Body::GraphQl(g) => json!({"mode": "graphql", "graphql": {
            "query": g.query, "variables": g.variables, "operationName": g.operation
        }}),
        Body::FormUrlEncoded(list) => json!({"mode": "urlencoded", "urlencoded": list_json(list)}),
        Body::Multipart(parts) => {
            let parts: Vec<Json> = parts
                .iter()
                .map(|p| match &p.value {
                    PartValue::Text(v) => {
                        json!({"key": p.name, "type": "text", "value": v, "disabled": !p.enabled})
                    }
                    PartValue::File(src) => json!({
                        "key": p.name, "type": "file", "src": src.to_string_lossy(), "disabled": !p.enabled
                    }),
                })
                .collect();
            json!({"mode": "formdata", "formdata": parts})
        }
        Body::File(src) => json!({"mode": "file", "file": {"src": src.to_string_lossy()}}),
    };
    json!({
        "name": r.name,
        "method": r.method.as_str(),
        "url": r.url,
        "query": list_json(&r.params),
        "variables": list_json(&path_param_rows(&r.url, &r.path_params)),
        "headers": list_json(&r.headers),
        "body": body,
    })
}

pub(crate) fn response_json(r: &ScriptResponse) -> Json {
    let headers: Vec<Json> = r
        .headers
        .iter()
        .map(|(k, v)| json!({"key": k, "value": v, "disabled": false}))
        .collect();
    json!({
        "code": r.status,
        "status": r.reason,
        "responseTime": u64::try_from(r.elapsed.as_millis()).unwrap_or(u64::MAX),
        "responseSize": r.body.len(),
        "headers": headers,
    })
}

fn vars_json(v: &Vars) -> Json {
    json!({
        "envName": v.env_name,
        "local": pairs_json(&v.local),
        "runtimeEnv": pairs_json(&v.runtime_env),
        "runtimeCollection": pairs_json(&v.runtime_collection),
        "secrets": pairs_json(&v.secrets),
        "environment": pairs_json(&v.environment),
        "collection": pairs_json(&v.collection),
        // Typed pairs for `pm.iterationData`, and the `{{name}}` text of each
        // value (one rule, `value_text`) for the variable layer.
        "data": v.data.iter().map(|(k, x)| json!([k, x])).collect::<Json>(),
        "dataText": v
            .data
            .iter()
            .map(|(k, x)| json!([k, value_text(x)]))
            .collect::<Json>(),
    })
}

fn str_of(v: &Json) -> String {
    v.as_str().unwrap_or_default().to_owned()
}

fn list_of(v: &Json) -> Vec<KeyValue> {
    v.as_array()
        .into_iter()
        .flatten()
        .map(|m| KeyValue {
            name: str_of(&m["key"]),
            value: str_of(&m["value"]),
            enabled: m["disabled"].as_bool() != Some(true),
        })
        .collect()
}

/// The rows for `url`, values from the script; a name the original request
/// has keeps its `enabled` flag (scripts don't see or change it).
fn path_params(original: &Request, url: &str, list: &[KeyValue]) -> Vec<KeyValue> {
    let mut rows = path_param_rows(url, list);
    for row in &mut rows {
        if let Some(old) = original.path_params.iter().find(|kv| kv.name == row.name) {
            row.enabled = old.enabled;
        }
    }
    rows
}

/// `original` with the script's changes from the bootstrap's request state.
/// Auth, asserts and the rest are not exposed and stay as they were.
fn apply_request(original: &Request, v: &Json) -> Request {
    let url = str_of(&v["url"]);
    let body = &v["body"];
    let raw = || str_of(&body["raw"]);
    let body = match body["mode"].as_str() {
        None => Body::None,
        Some("raw") => match body["language"].as_str() {
            Some("json") => Body::Json(raw()),
            Some("xml") => Body::Xml(raw()),
            _ => Body::Text(raw()),
        },
        Some("urlencoded") => Body::FormUrlEncoded(list_of(&body["urlencoded"])),
        Some("graphql") => {
            let g = &body["graphql"];
            Body::GraphQl(Box::new(GraphQl {
                query: str_of(&g["query"]),
                variables: str_of(&g["variables"]),
                operation: str_of(&g["operationName"]),
                // Not shown to scripts.
                connection: match &original.body {
                    Body::GraphQl(g) => g.connection.clone(),
                    _ => String::new(),
                },
            }))
        }
        // Multipart and file bodies are read-only (R9).
        Some(_) => original.body.clone(),
    };
    Request {
        method: Method::from_name(&str_of(&v["method"])),
        params: list_of(&v["query"]),
        path_params: path_params(original, &url, &list_of(&v["variables"])),
        headers: list_of(&v["headers"]),
        url,
        body,
        ..original.clone()
    }
}
