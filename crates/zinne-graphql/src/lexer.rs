//! GraphQL tokens with their byte ranges.

use std::ops::Range;

pub type Span = Range<usize>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Name,
    Int,
    Float,
    /// A `"string"` or `"""block"""`.
    Str,
    /// One of `{}()[]:=!|&$@`.
    Punct(u8),
    Spread,
    /// A Zinne `{{var}}`.
    Template,
    /// A character GraphQL has no use for, or an unclosed string.
    Bad,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub kind: Kind,
    pub span: Span,
}

pub struct Lexed {
    pub tokens: Vec<Token>,
    /// The text ends inside a comment, a string or a `{{var}}`, so a caret
    /// there isn't in the query's own syntax.
    pub ends_inside: bool,
}

pub fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

pub fn lex(src: &str) -> Lexed {
    let b = src.as_bytes();
    let mut tokens = Vec::new();
    let mut ends_inside = false;
    let mut i = 0;
    while i < b.len() {
        let start = i;
        let kind = match b[i] {
            b' ' | b'\t' | b'\r' | b'\n' | b',' => {
                i += 1;
                continue;
            }
            b'#' => {
                i = src[i..].find('\n').map_or(b.len(), |n| i + n);
                ends_inside = i == b.len();
                continue;
            }
            b'{' if b.get(i + 1) == Some(&b'{') => match template_end(src, i) {
                Some(end) => {
                    i = end;
                    Kind::Template
                }
                None => {
                    // `{{na`, still being typed.
                    let rest = &src[i + 2..];
                    ends_inside |= !rest.contains(['{', '}', '\n']);
                    i += 1;
                    Kind::Punct(b'{')
                }
            },
            c @ (b'{' | b'}' | b'(' | b')' | b'[' | b']' | b':' | b'=' | b'!' | b'|' | b'&'
            | b'$' | b'@') => {
                i += 1;
                Kind::Punct(c)
            }
            b'.' if src[i..].starts_with("...") => {
                i += 3;
                Kind::Spread
            }
            b'"' => {
                let closed = if src[i..].starts_with("\"\"\"") {
                    block_string_end(src, i + 3)
                } else {
                    string_end(b, i + 1)
                };
                match closed {
                    Ok(end) => {
                        i = end;
                        Kind::Str
                    }
                    Err(end) => {
                        i = end;
                        ends_inside |= end == b.len();
                        Kind::Bad
                    }
                }
            }
            b'-' | b'0'..=b'9' => {
                i += 1;
                let mut float = false;
                while i < b.len() {
                    match b[i] {
                        b'0'..=b'9' => {}
                        b'.' | b'e' | b'E' => float = true,
                        b'+' | b'-' if matches!(b[i - 1], b'e' | b'E') => {}
                        _ => break,
                    }
                    i += 1;
                }
                if float { Kind::Float } else { Kind::Int }
            }
            c if is_name_byte(c) => {
                while i < b.len() && is_name_byte(b[i]) {
                    i += 1;
                }
                Kind::Name
            }
            _ => {
                let c = src[i..].chars().next().expect("i is a char boundary");
                i += c.len_utf8();
                if c == '\u{feff}' {
                    continue;
                }
                Kind::Bad
            }
        };
        tokens.push(Token {
            kind,
            span: start..i,
        });
    }
    Lexed {
        tokens,
        ends_inside,
    }
}

/// The end of a `{{var}}` starting at `at`. Minified GraphQL never holds
/// `{{`, so nothing of its own is taken for one.
fn template_end(src: &str, at: usize) -> Option<usize> {
    let rest = &src[at + 2..];
    let end = rest.find("}}")?;
    (!rest[..end].contains(['{', '}', '\n'])).then_some(at + 2 + end + 2)
}

/// Past the closing quote, or `Err` with where an unclosed string stops.
fn string_end(b: &[u8], mut i: usize) -> Result<usize, usize> {
    while i < b.len() {
        match b[i] {
            b'"' => return Ok(i + 1),
            b'\n' => return Err(i),
            b'\\' if b.get(i + 1).is_some_and(|c| *c != b'\n') => i += 2,
            _ => i += 1,
        }
    }
    Err(b.len())
}

fn block_string_end(src: &str, mut i: usize) -> Result<usize, usize> {
    while let Some(n) = src[i..].find("\"\"\"") {
        let quote = i + n;
        i = quote + 3;
        if !src[..quote].ends_with('\\') {
            return Ok(i);
        }
    }
    Err(src.len())
}
