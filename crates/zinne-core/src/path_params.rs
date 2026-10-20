//! Path parameters: `:name` segments in a URL template.
//!
//! The scan works on the raw template (before interpolation). `{{...}}` spans are opaque.
//! A param must start a path segment: `/` + `:` + `[A-Za-z_][A-Za-z0-9_]*`.

use std::ops::Range;

use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};

use crate::model::KeyValue;

/// Characters escaped when a value is inserted as one path segment.
const SEGMENT: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'<')
    .add(b'>')
    .add(b'`')
    .add(b'?')
    .add(b'{')
    .add(b'}')
    .add(b'/')
    .add(b'\\')
    .add(b'%');

/// One `:name` reference in a URL template.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathParamRef {
    pub name: String,
    /// Byte range of `:name` in the template (colon included, the preceding `/` excluded).
    pub range: Range<usize>,
}

/// End (exclusive) of the `{{...}}` span starting at `i`, or the end of `s` if unterminated.
fn skip_braces(s: &str, i: usize) -> usize {
    s[i + 2..].find("}}").map_or(s.len(), |e| i + 2 + e + 2)
}

/// Every ref in `url`, in order, repeats included.
pub fn path_param_refs(url: &str) -> Vec<PathParamRef> {
    let b = url.as_bytes();
    // Scheme: a `://` outside `{{}}`, before any `?` or `#`.
    let mut start = 0;
    let mut i = 0;
    while i < b.len() {
        if b[i..].starts_with(b"{{") {
            i = skip_braces(url, i);
        } else if matches!(b[i], b'?' | b'#') {
            break;
        } else if b[i..].starts_with(b"://") {
            start = i + 3;
            break;
        } else {
            i += 1;
        }
    }
    let mut refs = Vec::new();
    let mut i = start;
    while i < b.len() {
        if b[i..].starts_with(b"{{") {
            i = skip_braces(url, i);
            continue;
        }
        if matches!(b[i], b'?' | b'#') {
            break;
        }
        if b[i] == b'/'
            && b.get(i + 1) == Some(&b':')
            && b.get(i + 2)
                .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
        {
            let from = i + 1;
            let mut end = i + 3;
            while b
                .get(end)
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
            {
                end += 1;
            }
            refs.push(PathParamRef {
                name: url[from + 1..end].to_string(),
                range: from..end,
            });
            i = end;
            continue;
        }
        i += 1;
    }
    refs
}

/// Unique param names in first-seen order.
pub fn path_param_names(url: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for r in path_param_refs(url) {
        if !names.contains(&r.name) {
            names.push(r.name);
        }
    }
    names
}

/// One row per name of `url`: the value of the first entry of `list` with that name, else `""`.
pub fn path_param_rows(url: &str, list: &[KeyValue]) -> Vec<KeyValue> {
    path_param_names(url)
        .into_iter()
        .map(|name| {
            let value = list
                .iter()
                .find(|kv| kv.name == name)
                .map(|kv| kv.value.clone())
                .unwrap_or_default();
            KeyValue {
                name,
                value,
                enabled: true,
            }
        })
        .collect()
}

/// Rows for `new_url`, carrying a rename: when both URLs have the same number of names, a new
/// name missing from `list` takes the value of the old name at its index if that old name is gone.
pub fn sync_path_params(old_url: &str, new_url: &str, list: &[KeyValue]) -> Vec<KeyValue> {
    let old = path_param_names(old_url);
    let new = path_param_names(new_url);
    let mut rows = path_param_rows(new_url, list);
    if old.len() == new.len() {
        for (i, row) in rows.iter_mut().enumerate() {
            if !list.iter().any(|kv| kv.name == row.name)
                && !new.contains(&old[i])
                && let Some(kv) = list.iter().find(|kv| kv.name == old[i])
            {
                row.value = kv.value.clone();
            }
        }
    }
    rows
}

/// Percent-encodes `value` as a single path segment.
pub fn encode_segment(value: &str) -> String {
    utf8_percent_encode(value, SEGMENT).to_string()
}

/// Replaces each ref in `url` with `encode_segment(&value(name))`; the rest is untouched.
pub fn substitute_path_params(url: &str, mut value: impl FnMut(&str) -> String) -> String {
    let mut out = String::with_capacity(url.len());
    let mut last = 0;
    for r in path_param_refs(url) {
        out.push_str(&url[last..r.range.start]);
        out.push_str(&encode_segment(&value(&r.name)));
        last = r.range.end;
    }
    out.push_str(&url[last..]);
    out
}
