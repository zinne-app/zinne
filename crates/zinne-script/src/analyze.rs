//! Static analysis of scripts (R20): a lexical scan that flags calls outside
//! the supported `pm.*` subset. The Postman importer reports them.

/// Supported `pm.*`/`postman.*` member paths; an entry ending in `.*` covers everything under it.
///
/// `tests/analyze.rs` evaluates every non-wildcard entry against the real
/// bootstrap, so this list cannot drift from it.
pub const SUPPORTED: &[&str] = &[
    "pm.test",
    "pm.test.skip",
    "pm.expect",
    "pm.response.*",
    "pm.request.*",
    "pm.info.*",
    "pm.setNextRequest",
    "pm.sendRequest",
    "pm.iterationData.*",
    "data.*",
    "pm.environment.get",
    "pm.environment.set",
    "pm.environment.unset",
    "pm.environment.has",
    "pm.environment.toObject",
    "pm.environment.name",
    "pm.environment.replaceIn",
    "pm.collectionVariables.get",
    "pm.collectionVariables.set",
    "pm.collectionVariables.unset",
    "pm.collectionVariables.has",
    "pm.collectionVariables.toObject",
    "pm.collectionVariables.replaceIn",
    "pm.globals.get",
    "pm.globals.set",
    "pm.globals.unset",
    "pm.globals.has",
    "pm.globals.toObject",
    "pm.globals.replaceIn",
    "pm.variables.get",
    "pm.variables.set",
    "pm.variables.unset",
    "pm.variables.has",
    "pm.variables.toObject",
    "pm.variables.replaceIn",
    "postman.setEnvironmentVariable",
    "postman.getEnvironmentVariable",
    "postman.clearEnvironmentVariable",
    "postman.setGlobalVariable",
    "postman.getGlobalVariable",
    "postman.clearGlobalVariable",
    "postman.setNextRequest",
];

/// Supported `CryptoJS` callable paths; a prefix of an entry (`CryptoJS.enc`) is covered too.
///
/// `tests/analyze.rs` checks each is a function in the real sandbox.
pub const CRYPTO_SUPPORTED: &[&str] = &[
    "CryptoJS.enc.Utf8.parse",
    "CryptoJS.enc.Utf8.stringify",
    "CryptoJS.enc.Latin1.parse",
    "CryptoJS.enc.Latin1.stringify",
    "CryptoJS.enc.Hex.parse",
    "CryptoJS.enc.Hex.stringify",
    "CryptoJS.enc.Base64.parse",
    "CryptoJS.enc.Base64.stringify",
    "CryptoJS.SHA256",
    "CryptoJS.SHA1",
    "CryptoJS.MD5",
    "CryptoJS.HmacSHA256",
    "CryptoJS.HmacSHA1",
];

/// Bare names that are always flagged (`require` and the timers only as calls).
const ALWAYS_CALLS: &[&str] = &["require", "setTimeout", "setInterval", "xml2Json"];
const ALWAYS_NAMES: &[&str] = &["cheerio"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnsupportedCall {
    pub call: String,
    /// 1-based
    pub line: usize,
}

fn is_supported(chain: &str) -> bool {
    if chain.starts_with("CryptoJS") {
        return CRYPTO_SUPPORTED
            .iter()
            .any(|e| *e == chain || (e.starts_with(chain) && e[chain.len()..].starts_with('.')));
    }
    SUPPORTED
        .iter()
        .any(|entry| match entry.strip_suffix(".*") {
            Some(base) => {
                chain == base || (chain.starts_with(base) && chain[base.len()..].starts_with('.'))
            }
            None => {
                chain == *entry
                // A prefix of an entry (`pm.environment` held in a variable).
                || (entry.starts_with(chain) && entry[chain.len()..].starts_with('.'))
            }
        })
}

fn ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '$'
}

fn ident_part(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// Distinct calls outside the subset, in first-seen order (R20).
///
/// Comments, `'…'`/`"…"` strings and template literals (`${}` included) are
/// skipped; regex literals are not recognised. Report-only misses (R20):
/// `pm['sendRequest']()`, a chain broken by a line break (`pm\n.cookies.get()`),
/// destructuring (`const {sendRequest} = pm`) and `window.setTimeout(`. A false
/// positive: `pm.environment.get.call(…)` is flagged as `pm.environment.get.call`.
pub fn analyze(code: &str) -> Vec<UnsupportedCall> {
    let s: Vec<char> = code.chars().collect();
    let mut out: Vec<UnsupportedCall> = vec![];
    let mut line = 1;
    let mut i = 0;
    let mut prev: Option<char> = None; // previous significant char before an identifier
    let mut flag = |call: String, line: usize| {
        if !out.iter().any(|u| u.call == call) {
            out.push(UnsupportedCall { call, line });
        }
    };
    while i < s.len() {
        let c = s[i];
        match c {
            '\n' => {
                line += 1;
                i += 1;
            }
            '/' if s.get(i + 1) == Some(&'/') => {
                while i < s.len() && s[i] != '\n' {
                    i += 1;
                }
            }
            '/' if s.get(i + 1) == Some(&'*') => {
                i += 2;
                while i < s.len() && !(s[i] == '*' && s.get(i + 1) == Some(&'/')) {
                    if s[i] == '\n' {
                        line += 1;
                    }
                    i += 1;
                }
                i = (i + 2).min(s.len());
            }
            '\'' | '"' | '`' => {
                i += 1;
                while i < s.len() && s[i] != c {
                    if s[i] == '\\' {
                        i += 1;
                        // A backslash before a line break continues the string.
                        if s.get(i) == Some(&'\r') && s.get(i + 1) == Some(&'\n') {
                            i += 1;
                        }
                        if s.get(i) == Some(&'\n') {
                            line += 1;
                        }
                    } else if s[i] == '\n' {
                        // An unterminated '…' or "…" ends at the line; a template spans lines.
                        if c != '`' {
                            break;
                        }
                        line += 1;
                    }
                    i += 1;
                }
                // An unterminated '…' or "…" stops at the line break, which stays
                // for the main loop to count.
                if s.get(i) == Some(&c) {
                    i += 1;
                }
                prev = Some(c);
            }
            _ if ident_start(c) => {
                let start = i;
                while i < s.len() && ident_part(s[i]) {
                    i += 1;
                }
                let word: String = s[start..i].iter().collect();
                let member = prev == Some('.');
                prev = Some('a');
                if member {
                    continue;
                }
                if matches!(word.as_str(), "pm" | "postman" | "CryptoJS") {
                    let mut chain = word;
                    loop {
                        let mut j = i;
                        if s.get(j) == Some(&'?') && s.get(j + 1) == Some(&'.') {
                            j += 1;
                        }
                        if s.get(j) != Some(&'.') || !s.get(j + 1).is_some_and(|&c| ident_start(c))
                        {
                            break;
                        }
                        j += 1;
                        let from = j;
                        while j < s.len() && ident_part(s[j]) {
                            j += 1;
                        }
                        chain.push('.');
                        chain.extend(&s[from..j]);
                        i = j;
                    }
                    if chain.contains('.') && !is_supported(&chain) {
                        flag(chain, line);
                    }
                } else if ALWAYS_NAMES.contains(&word.as_str()) {
                    flag(word, line);
                } else if ALWAYS_CALLS.contains(&word.as_str()) {
                    let mut j = i;
                    while j < s.len() && s[j].is_whitespace() && s[j] != '\n' {
                        j += 1;
                    }
                    if s.get(j) == Some(&'(') {
                        flag(word, line);
                    }
                }
            }
            _ => {
                if c == '.' {
                    // `...` is a spread, not member access; ':' marks "not a member dot".
                    prev = Some(if matches!(prev, Some('.' | ':')) {
                        ':'
                    } else {
                        '.'
                    });
                } else if !c.is_whitespace() {
                    prev = Some(c);
                }
                i += 1;
            }
        }
    }
    out
}
