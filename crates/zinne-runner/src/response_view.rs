//! Read-only view over an [`HttpResponse`] that evaluates `res.*` expressions.

use std::cell::OnceCell;

use serde_json::Value;
use zinne_http::HttpResponse;

/// One step of a `res.body` path.
#[derive(Debug, PartialEq)]
enum Segment {
    Key(String),
    Index(usize),
}

pub struct ResponseView<'a> {
    response: &'a HttpResponse,
    json: OnceCell<Option<Value>>,
}

impl<'a> ResponseView<'a> {
    pub fn new(r: &'a HttpResponse) -> Self {
        ResponseView {
            response: r,
            json: OnceCell::new(),
        }
    }

    /// Evaluates an expression such as `res.status` or `res.body.items[0].id`.
    pub fn eval(&self, expr: &str) -> Result<Value, String> {
        let expr = expr.trim();
        match expr {
            "res.status" => return Ok(Value::from(self.response.status)),
            "res.time" => return Ok(Value::from(self.response.elapsed.as_millis() as u64)),
            "res.body" => return Ok(self.whole_body()),
            _ => {}
        }
        if let Some(name) = expr.strip_prefix("res.headers.") {
            return self.header(name);
        }
        if let Some(name) = expr.strip_prefix("res.cookies.") {
            return self.cookie(name);
        }
        if let Some(path) = expr.strip_prefix("res.body")
            && (path.starts_with('.') || path.starts_with('['))
        {
            let segments = parse_path(path).map_err(|e| format!("{e} in {expr}"))?;
            let mut cur = self
                .json()
                .ok_or_else(|| format!("body is not JSON, cannot read {expr}"))?;
            for seg in &segments {
                let next = match seg {
                    Segment::Key(k) => cur.get(k.as_str()),
                    Segment::Index(i) => cur.get(*i),
                };
                cur = next.ok_or_else(|| format!("no value at {expr}"))?;
            }
            return Ok(cur.clone());
        }
        Err(format!("unknown expression {expr}"))
    }

    fn json(&self) -> Option<&Value> {
        self.json
            .get_or_init(|| serde_json::from_slice(&self.response.body).ok())
            .as_ref()
    }

    fn whole_body(&self) -> Value {
        match self.json() {
            Some(v) => v.clone(),
            None => Value::String(String::from_utf8_lossy(&self.response.body).into_owned()),
        }
    }

    fn header(&self, name: &str) -> Result<Value, String> {
        let values: Vec<&str> = self
            .response
            .headers
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
            .collect();
        if values.is_empty() {
            Err(format!("no header {name}"))
        } else {
            Ok(Value::String(values.join(", ")))
        }
    }

    fn cookie(&self, name: &str) -> Result<Value, String> {
        self.response
            .headers
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case("set-cookie"))
            .filter_map(|(_, v)| v.split(';').next()?.split_once('='))
            .find(|(n, _)| n.trim() == name)
            .map(|(_, v)| Value::String(v.trim().to_string()))
            .ok_or_else(|| format!("no cookie {name}"))
    }
}

/// Tokenizes `.key`, `["key with.dots"]` and `[index]` segments.
fn parse_path(path: &str) -> Result<Vec<Segment>, String> {
    let mut out = Vec::new();
    let mut rest = path;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('.') {
            let end = after.find(['.', '[']).unwrap_or(after.len());
            if end == 0 {
                return Err("empty key".into());
            }
            out.push(Segment::Key(after[..end].to_string()));
            rest = &after[end..];
        } else if let Some(after) = rest.strip_prefix('[') {
            let close = after.find(']').ok_or("unclosed '['")?;
            // A quoted key may itself contain ']', so look for the closing quote first.
            let first = after.chars().next();
            if let Some(q @ ('"' | '\'')) = first {
                let body = &after[1..];
                let end = body.find(q).ok_or("unterminated quoted key")?;
                let tail = body[end + 1..].strip_prefix(']').ok_or("expected ']'")?;
                out.push(Segment::Key(body[..end].to_string()));
                rest = tail;
            } else {
                let idx = after[..close]
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| format!("bad index [{}]", &after[..close]))?;
                out.push(Segment::Index(idx));
                rest = &after[close + 1..];
            }
        } else {
            return Err(format!("unexpected text '{rest}'"));
        }
    }
    Ok(out)
}
