//! Captures: copy a response value into a variable.

use serde_json::Value;
use zinne_core::model::Capture;

use crate::response_view::ResponseView;

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CaptureResult {
    pub var: String,
    pub value: Option<String>,
    pub error: Option<String>,
}

/// Strings are stored as-is; any other JSON value as compact JSON text.
pub fn capture(c: &Capture, view: &ResponseView) -> CaptureResult {
    match view.eval(&c.from) {
        Ok(v) => CaptureResult {
            var: c.var.clone(),
            value: Some(match v {
                Value::String(s) => s,
                other => other.to_string(),
            }),
            error: None,
        },
        Err(e) => CaptureResult {
            var: c.var.clone(),
            value: None,
            error: Some(e),
        },
    }
}
