use std::iter::Peekable;
use std::str::CharIndices;

use crate::CurlError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Split {
    pub words: Vec<String>,
    /// Text from the first unquoted `|`, `;`, `&&` or `&` to the end.
    pub trailing: Option<String>,
}

type Chars<'a> = Peekable<CharIndices<'a>>;

/// Splits a shell command line into words (bash/zsh quoting rules).
pub fn split_command(input: &str) -> Result<Split, CurlError> {
    let mut chars = input.char_indices().peekable();
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut trailing = None;

    while let Some((idx, c)) = chars.next() {
        match c {
            ' ' | '\t' | '\n' | '\r' => end_word(&mut words, &mut cur, &mut in_word),
            '|' | ';' | '&' => {
                end_word(&mut words, &mut cur, &mut in_word);
                trailing = Some(input[idx..].trim_end().to_string());
                break;
            }
            '#' if !in_word => {
                for (_, c) in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            '\\' => match chars.peek().map(|&(_, n)| n) {
                Some('\n') => {
                    chars.next();
                }
                Some('\r') if continuation_after_cr(&chars) => {
                    chars.next();
                    chars.next();
                }
                Some(n) => {
                    chars.next();
                    cur.push(n);
                    in_word = true;
                }
                None => {
                    cur.push('\\');
                    in_word = true;
                }
            },
            '^' if caret_continuation(&chars) => {
                if chars.next().map(|(_, c)| c) == Some('\r') {
                    chars.next();
                }
            }
            '\'' => {
                in_word = true;
                single_quoted(&mut chars, &mut cur)?;
            }
            '"' => {
                in_word = true;
                double_quoted(&mut chars, &mut cur)?;
            }
            '$' if chars.peek().map(|&(_, n)| n) == Some('\'') => {
                chars.next();
                in_word = true;
                ansi_quoted(&mut chars, &mut cur)?;
            }
            c => {
                cur.push(c);
                in_word = true;
            }
        }
    }
    end_word(&mut words, &mut cur, &mut in_word);
    Ok(Split { words, trailing })
}

fn end_word(words: &mut Vec<String>, cur: &mut String, in_word: &mut bool) {
    if *in_word {
        words.push(std::mem::take(cur));
        *in_word = false;
    }
}

/// The peeked char is `\r` and a `\n` follows it.
fn continuation_after_cr(chars: &Chars) -> bool {
    let mut it = chars.clone();
    it.next();
    it.next().map(|(_, c)| c) == Some('\n')
}

/// After a `^`: a newline (or `\r\n`) follows.
fn caret_continuation(chars: &Chars) -> bool {
    match chars.clone().next().map(|(_, c)| c) {
        Some('\n') => true,
        Some('\r') => continuation_after_cr(chars),
        _ => false,
    }
}

fn single_quoted(chars: &mut Chars, cur: &mut String) -> Result<(), CurlError> {
    for (_, c) in chars.by_ref() {
        if c == '\'' {
            return Ok(());
        }
        cur.push(c);
    }
    Err(CurlError::UnterminatedQuote('\''))
}

fn double_quoted(chars: &mut Chars, cur: &mut String) -> Result<(), CurlError> {
    while let Some((_, c)) = chars.next() {
        match c {
            '"' => return Ok(()),
            '\\' => match chars.peek().map(|&(_, n)| n) {
                Some(n @ ('"' | '\\' | '$' | '`')) => {
                    chars.next();
                    cur.push(n);
                }
                Some('\n') => {
                    chars.next();
                }
                Some('\r') if continuation_after_cr(chars) => {
                    chars.next();
                    chars.next();
                }
                _ => cur.push('\\'),
            },
            c => cur.push(c),
        }
    }
    Err(CurlError::UnterminatedQuote('"'))
}

fn ansi_quoted(chars: &mut Chars, cur: &mut String) -> Result<(), CurlError> {
    while let Some((_, c)) = chars.next() {
        match c {
            '\'' => return Ok(()),
            '\\' => {
                let Some((_, e)) = chars.next() else { break };
                match e {
                    'n' => cur.push('\n'),
                    't' => cur.push('\t'),
                    'r' => cur.push('\r'),
                    '\\' => cur.push('\\'),
                    '\'' => cur.push('\''),
                    '"' => cur.push('"'),
                    'a' => cur.push('\u{7}'),
                    'b' => cur.push('\u{8}'),
                    'e' | 'E' => cur.push('\u{1b}'),
                    'f' => cur.push('\u{c}'),
                    'v' => cur.push('\u{b}'),
                    'x' => push_code(chars, cur, 16, 2, "\\x"),
                    'u' => push_code(chars, cur, 16, 4, "\\u"),
                    'U' => push_code(chars, cur, 16, 8, "\\U"),
                    '0'..='7' => {
                        let mut v = e.to_digit(8).unwrap_or(0);
                        for _ in 0..2 {
                            match chars.peek().and_then(|&(_, n)| n.to_digit(8)) {
                                Some(d) => {
                                    v = v * 8 + d;
                                    chars.next();
                                }
                                None => break,
                            }
                        }
                        // bash wraps octal values to a byte
                        cur.push(char::from_u32(v & 0xff).unwrap_or('\u{fffd}'));
                    }
                    other => {
                        cur.push('\\');
                        cur.push(other);
                    }
                }
            }
            c => cur.push(c),
        }
    }
    Err(CurlError::UnterminatedQuote('\''))
}

/// Reads up to `max` digits of `radix`; with none, keeps the escape text.
fn push_code(chars: &mut Chars, cur: &mut String, radix: u32, max: usize, raw: &str) {
    let mut v: u32 = 0;
    let mut n = 0;
    while n < max {
        match chars.peek().and_then(|&(_, c)| c.to_digit(radix)) {
            Some(d) => {
                v = v.saturating_mul(radix).saturating_add(d);
                chars.next();
                n += 1;
            }
            None => break,
        }
    }
    if n == 0 {
        cur.push_str(raw);
    } else {
        cur.push(char::from_u32(v).unwrap_or('\u{fffd}'));
    }
}
