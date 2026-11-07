//! No-code assertions evaluated against a [`ResponseView`].

use regex::Regex;
use serde_json::Value;
use zinne_core::model::{Assert, AssertOp};
use zinne_core::vars::VarContext;

use crate::response_view::ResponseView;

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AssertResult {
    pub expr: String,
    pub op: AssertOp,
    pub expected: Option<Value>,
    pub actual: Option<Value>,
    pub passed: bool,
    pub message: String,
}

pub fn check(a: &Assert, view: &ResponseView, vars: &VarContext) -> AssertResult {
    // Only a top-level string is interpolated.
    let expected = a.value.as_ref().map(|v| match v {
        Value::String(s) => Value::String(vars.interpolate(s).text),
        other => other.clone(),
    });
    let mut result = AssertResult {
        expr: a.expr.clone(),
        op: a.op.clone(),
        expected: expected.clone(),
        actual: None,
        passed: false,
        message: String::new(),
    };
    let actual = match view.eval(&a.expr) {
        Ok(v) => v,
        Err(e) => {
            result.message = e;
            return result;
        }
    };
    let outcome = compare(&a.op, &actual, expected.as_ref());
    result.actual = Some(actual.clone());
    match outcome {
        Ok(true) => {
            result.passed = true;
            result.message = match expected.as_ref() {
                Some(v) => format!("{} {} {}", a.expr, op_name(&a.op), v),
                None => format!("{} {}", a.expr, op_name(&a.op)),
            };
        }
        Ok(false) => {
            result.message = format!(
                "expected {} {} {}, got {}",
                a.expr,
                op_name(&a.op),
                expected.as_ref().map_or("(none)".into(), Value::to_string),
                actual
            );
        }
        Err(e) => result.message = e,
    }
    result
}

/// The operator as written in a request file (`eq`, `isType`, …).
pub fn op_name(op: &AssertOp) -> &'static str {
    match op {
        AssertOp::Eq => "eq",
        AssertOp::Neq => "neq",
        AssertOp::Gt => "gt",
        AssertOp::Lt => "lt",
        AssertOp::Contains => "contains",
        AssertOp::Matches => "matches",
        AssertOp::Exists => "exists",
        AssertOp::IsType => "isType",
    }
}

fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// Ok(passed), or Err(message) when the assertion itself is unusable.
fn compare(op: &AssertOp, actual: &Value, expected: Option<&Value>) -> Result<bool, String> {
    if *op == AssertOp::Exists {
        return Ok(!actual.is_null());
    }
    let expected = expected.ok_or_else(|| format!("{} needs an expected value", op_name(op)))?;
    match op {
        AssertOp::Eq => Ok(loose_eq(actual, expected)),
        AssertOp::Neq => Ok(!loose_eq(actual, expected)),
        AssertOp::Gt | AssertOp::Lt => {
            // Strict: only real JSON numbers on both sides (numeric strings are not numbers here).
            let (Some(a), Some(e)) = (actual.as_f64(), expected.as_f64()) else {
                return Err(format!(
                    "{} needs numbers, got {} and {}",
                    op_name(op),
                    type_name(actual),
                    type_name(expected)
                ));
            };
            Ok(if *op == AssertOp::Gt { a > e } else { a < e })
        }
        AssertOp::Contains => match actual {
            Value::String(s) => Ok(s.contains(&as_text(expected))),
            Value::Array(items) => Ok(items.iter().any(|i| loose_eq(i, expected))),
            Value::Object(map) => Ok(map.contains_key(&as_text(expected))),
            other => Err(format!("contains cannot be used on a {}", type_name(other))),
        },
        AssertOp::Matches => {
            let re = Regex::new(&as_text(expected)).map_err(|e| format!("invalid regex: {e}"))?;
            Ok(re.is_match(&as_text(actual)))
        }
        AssertOp::IsType => {
            let name = expected
                .as_str()
                .ok_or_else(|| "isType needs a type name string".to_string())?;
            if !["string", "number", "boolean", "object", "array", "null"].contains(&name) {
                return Err(format!("unknown type name {name:?}"));
            }
            Ok(type_name(actual) == name)
        }
        AssertOp::Exists => unreachable!(),
    }
}

/// JSON equality, except a number and a numeric string compare as numbers.
fn loose_eq(a: &Value, b: &Value) -> bool {
    if a == b {
        return true;
    }
    match (a, b) {
        (Value::Number(n), Value::String(s)) | (Value::String(s), Value::Number(n)) => {
            matches!((n.as_f64(), s.trim().parse::<f64>()), (Some(x), Ok(y)) if x == y)
        }
        _ => false,
    }
}

/// Strings as-is, anything else as compact JSON.
fn as_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}
