//! The Body tab's JSON filter: a JSONPath query (RFC 9535) over the response
//! body, with the matches shown as a pretty-printed array.

use serde_json::Value;
use serde_json_path::JsonPath;

/// The query as JSONPath. `$` may be left out: `.items[0]` and `items[0]`
/// both mean `$.items[0]`. Empty means no filter.
pub fn normalize(query: &str) -> Option<String> {
    let q = query.trim();
    if q.is_empty() {
        None
    } else if q.starts_with('$') {
        Some(q.to_string())
    } else if q.starts_with('.') || q.starts_with('[') {
        Some(format!("${q}"))
    } else {
        Some(format!("$.{q}"))
    }
}

/// What a filter produced: the number of matches and their text.
#[derive(Debug, PartialEq)]
pub struct Filtered {
    pub count: usize,
    /// The matches as a pretty-printed JSON array (2-space indent).
    pub text: String,
}

/// Run `query` (see [`normalize`]) over `value`. The error is the parser's
/// message, for showing under the field.
pub fn filter(value: &Value, query: &str) -> Result<Filtered, String> {
    let Some(path) = normalize(query) else {
        return Err("empty filter".into());
    };
    let path = JsonPath::parse(&path).map_err(|e| e.to_string())?;
    let nodes: Vec<&Value> = path.query(value).all();
    let text = serde_json::to_string_pretty(&nodes).map_err(|e| e.to_string())?;
    Ok(Filtered {
        count: nodes.len(),
        text,
    })
}
