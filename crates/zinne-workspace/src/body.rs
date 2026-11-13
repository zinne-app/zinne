//! Headless response body model: kind detection, pretty-printing, a line
//! index and per-line JSON token spans. Built off the UI thread; the dock
//! renders only the visible lines.

use std::ops::Range;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyKind {
    Json,
    Text,
    Binary,
    Empty,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tok {
    Key,
    String,
    Number,
    Bool,
    Null,
    Punct,
    Plain,
}

pub struct BodyDoc {
    kind: BodyKind,
    text: String,
    /// Byte offset of the start of every line. Empty for an empty text.
    line_starts: Vec<usize>,
}

impl BodyDoc {
    /// Heavy for large bodies: call off the UI thread.
    pub fn build(bytes: &[u8], content_type: Option<&str>) -> BodyDoc {
        if bytes.is_empty() {
            return Self::with(BodyKind::Empty, String::new());
        }
        let Ok(text) = std::str::from_utf8(bytes) else {
            return Self::with(BodyKind::Binary, String::new());
        };
        if bytes.contains(&0) {
            return Self::with(BodyKind::Binary, String::new());
        }
        let declared = content_type.is_some_and(|c| c.to_ascii_lowercase().contains("json"));
        let valid = serde_json::from_slice::<serde::de::IgnoredAny>(bytes).is_ok();
        if !declared && !valid {
            return Self::with(BodyKind::Text, text.to_owned());
        }
        // Already multi-line (or not parseable): keep the original text.
        let text = if valid && !is_formatted(text) {
            reindent(text)
        } else {
            text.to_owned()
        };
        Self::with(BodyKind::Json, text)
    }

    fn with(kind: BodyKind, text: String) -> BodyDoc {
        let mut line_starts = Vec::new();
        if !text.is_empty() {
            line_starts.push(0);
            line_starts.extend(
                text.bytes()
                    .enumerate()
                    .filter(|&(i, b)| b == b'\n' && i + 1 < text.len())
                    .map(|(i, _)| i + 1),
            );
        }
        BodyDoc {
            kind,
            text,
            line_starts,
        }
    }

    pub fn kind(&self) -> BodyKind {
        self.kind
    }

    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    /// Byte offset of line `i` in [`BodyDoc::text`]. Panics when out of range.
    pub fn line_start(&self, i: usize) -> usize {
        self.line_starts[i]
    }

    /// Line `i` without its `\n` / `\r\n`. Panics when out of range.
    pub fn line(&self, i: usize) -> &str {
        let start = self.line_starts[i];
        let end = self
            .line_starts
            .get(i + 1)
            .copied()
            .unwrap_or(self.text.len());
        let line = &self.text[start..end];
        let line = line.strip_suffix('\n').unwrap_or(line);
        line.strip_suffix('\r').unwrap_or(line)
    }

    /// At most the first `max_bytes` of line `i`, cut back to a char
    /// boundary. Panics when out of range.
    pub fn line_prefix(&self, i: usize, max_bytes: usize) -> &str {
        let line = self.line(i);
        if line.len() <= max_bytes {
            return line;
        }
        let mut end = max_bytes;
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        &line[..end]
    }

    /// Token spans of [`BodyDoc::line_prefix`]: only the prefix is lexed, so
    /// a huge line costs no more than `max_bytes`.
    pub fn spans_prefix(&self, i: usize, max_bytes: usize) -> Vec<(Range<usize>, Tok)> {
        let line = self.line_prefix(i, max_bytes);
        if self.kind == BodyKind::Json {
            lex_line(line)
        } else {
            vec![(0..line.len(), Tok::Plain)]
        }
    }

    /// Full (pretty) text, for copy.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Token spans of line `i` (byte ranges within the line). Non-JSON bodies
    /// get a single `Plain` span.
    pub fn spans(&self, i: usize) -> Vec<(Range<usize>, Tok)> {
        self.spans_prefix(i, usize::MAX)
    }

    /// Non-overlapping matches as `(line, byte range within the line)`.
    /// Case-insensitive mode folds ASCII only (byte offsets stay valid);
    /// non-ASCII letters match case-sensitively.
    pub fn search(&self, needle: &str, case_sensitive: bool) -> Vec<(usize, Range<usize>)> {
        let mut out = Vec::new();
        if needle.is_empty() {
            return out;
        }
        let folded_needle = needle.to_ascii_lowercase();
        let folded_text = (!case_sensitive).then(|| self.text.to_ascii_lowercase());
        let (hay, needle) = match &folded_text {
            Some(t) => (t.as_str(), folded_needle.as_str()),
            None => (self.text.as_str(), needle),
        };
        for i in 0..self.line_count() {
            let start = self.line_starts[i];
            let len = self.line(i).len();
            let line = &hay[start..start + len];
            let mut from = 0;
            while let Some(p) = line[from..].find(needle) {
                let s = from + p;
                out.push((i, s..s + needle.len()));
                from = s + needle.len();
            }
        }
        out
    }
}

/// Already formatted: several non-empty lines, none of them huge. A compact
/// body (even with a trailing newline) or a short header over one giant line
/// is not, and gets re-indented.
fn is_formatted(text: &str) -> bool {
    let mut non_empty = 0;
    for line in text.lines() {
        if line.len() > 4096 {
            return false;
        }
        if !line.trim().is_empty() {
            non_empty += 1;
        }
    }
    non_empty > 1
}

/// Re-indent valid JSON with 2 spaces, preserving key order and scalar text.
fn reindent(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = String::with_capacity(src.len() + src.len() / 4);
    let mut depth = 0usize;
    let mut i = 0;
    let newline = |out: &mut String, depth: usize| {
        out.push('\n');
        for _ in 0..depth {
            out.push_str("  ");
        }
    };
    while i < b.len() {
        match b[i] {
            b' ' | b'\t' | b'\r' | b'\n' => i += 1,
            b'"' => {
                let start = i;
                i += 1;
                while b[i] != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
                out.push_str(&src[start..i]);
            }
            c @ (b'{' | b'[') => {
                i += 1;
                let mut j = i;
                while matches!(b[j], b' ' | b'\t' | b'\r' | b'\n') {
                    j += 1;
                }
                out.push(c as char);
                if b[j] == if c == b'{' { b'}' } else { b']' } {
                    out.push(b[j] as char);
                    i = j + 1;
                } else {
                    depth += 1;
                    newline(&mut out, depth);
                }
            }
            c @ (b'}' | b']') => {
                depth -= 1;
                newline(&mut out, depth);
                out.push(c as char);
                i += 1;
            }
            b',' => {
                out.push(',');
                newline(&mut out, depth);
                i += 1;
            }
            b':' => {
                out.push_str(": ");
                i += 1;
            }
            _ => {
                // Number or literal: copy up to the next delimiter.
                let start = i;
                while i < b.len()
                    && !matches!(
                        b[i],
                        b' ' | b'\t' | b'\r' | b'\n' | b',' | b':' | b'}' | b']'
                    )
                {
                    i += 1;
                }
                out.push_str(&src[start..i]);
            }
        }
    }
    out
}

fn lex_line(line: &str) -> Vec<(Range<usize>, Tok)> {
    let b = line.as_bytes();
    let mut spans = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let start = i;
        match b[i] {
            b' ' | b'\t' | b'\r' => i += 1,
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                i = (i + 1).min(b.len());
                while !line.is_char_boundary(i) {
                    i += 1;
                }
                let mut k = i;
                while k < b.len() && matches!(b[k], b' ' | b'\t') {
                    k += 1;
                }
                let tok = if b.get(k) == Some(&b':') {
                    Tok::Key
                } else {
                    Tok::String
                };
                spans.push((start..i, tok));
            }
            b'{' | b'}' | b'[' | b']' | b',' | b':' => {
                i += 1;
                spans.push((start..i, Tok::Punct));
            }
            b'-' | b'0'..=b'9' => {
                while i < b.len() && matches!(b[i], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
                {
                    i += 1;
                }
                spans.push((start..i, Tok::Number));
            }
            _ => {
                // Literals and anything unexpected, up to the next delimiter.
                while i < b.len()
                    && !matches!(
                        b[i],
                        b' ' | b'\t' | b'\r' | b',' | b':' | b'}' | b']' | b'"'
                    )
                {
                    i += 1;
                }
                if i == start {
                    i += 1;
                }
                // Never split a multi-byte char: advance to a boundary.
                while !line.is_char_boundary(i) {
                    i += 1;
                }
                let tok = match &line[start..i] {
                    "true" | "false" => Tok::Bool,
                    "null" => Tok::Null,
                    _ => Tok::Plain,
                };
                spans.push((start..i, tok));
            }
        }
    }
    spans
}

/// `0 B`, `251 B`, `1.2 KB`, `50.0 MB` (1 KB = 1024 B).
pub fn format_size(bytes: usize) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut v = bytes as f64 / 1024.0;
    for unit in ["KB", "MB", "GB"] {
        // Compare the rounded value so 1_048_575 becomes "1.0 MB", not "1024.0 KB".
        if (v * 10.0).round() / 10.0 < 1024.0 || unit == "GB" {
            return format!("{v:.1} {unit}");
        }
        v /= 1024.0;
    }
    unreachable!()
}

/// `200 OK · 42 ms · 1.2 KB`
pub fn status_line(status: u16, reason: &str, elapsed: Duration, size: usize) -> String {
    format!(
        "{status} {reason} · {} ms · {}",
        elapsed.as_millis(),
        format_size(size)
    )
}
