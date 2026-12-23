use std::fmt;
use std::path::PathBuf;

use url::form_urlencoded;
use zinne_core::model::{
    Auth, AwsSigV4, Body, GraphQl, KeyValue, Method, Part, PartValue, Request,
};

use crate::{CurlError, split_command};

/// The header that carries temporary AWS credentials' session token.
pub(crate) const SESSION_TOKEN: &str = "X-Amz-Security-Token";

/// The headers every WebSocket handshake makes anew.
const HANDSHAKE: [&str; 5] = [
    "Connection",
    "Upgrade",
    "Sec-WebSocket-Key",
    "Sec-WebSocket-Version",
    "Sec-WebSocket-Extensions",
];

#[derive(Debug, Clone, PartialEq)]
pub struct CurlImport {
    pub request: Request,
    pub notices: Vec<CurlNotice>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CurlNotice {
    /// An unknown flag, e.g. `--http2`.
    IgnoredFlag(String),
    /// A known flag that is not mapped, e.g. `-T`.
    Unsupported { flag: String, reason: String },
    /// A positional argument after the URL.
    ExtraArgument(String),
    /// Text after an unquoted `|`, `;` or `&`.
    IgnoredTrailing(String),
    /// An `Accept-Encoding` value that lists `br` or `zstd` (R4).
    UndecodableEncoding(String),
    /// Produced by the cURL emitter, not by the parser.
    ReplacedBaseUrl { from: String },
}

impl fmt::Display for CurlNotice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CurlNotice::IgnoredFlag(flag) => write!(f, "Ignored {flag}"),
            CurlNotice::Unsupported { flag, reason } => write!(f, "{flag} not supported: {reason}"),
            CurlNotice::ExtraArgument(arg) => write!(f, "Ignored extra argument {arg}"),
            CurlNotice::IgnoredTrailing(text) => write!(f, "Ignored trailing command {text}"),
            CurlNotice::UndecodableEncoding(value) => write!(
                f,
                "Accept-Encoding \"{value}\" lists br/zstd; those responses cannot be decoded"
            ),
            CurlNotice::ReplacedBaseUrl { from } => {
                write!(f, "Replaced {from} with {{{{baseUrl}}}}")
            }
        }
    }
}

/// True when the text's first word is `curl` or `curl.exe`, after one
/// optional `$ ` shell prompt (as docs print commands).
pub fn looks_like_curl(text: &str) -> bool {
    matches!(
        strip_prompt(text).split_whitespace().next(),
        Some("curl" | "curl.exe")
    )
}

/// `text` without leading whitespace and one leading `$ ` prompt.
fn strip_prompt(text: &str) -> &str {
    let t = text.trim_start();
    match t.strip_prefix('$') {
        Some(rest) if rest.starts_with(char::is_whitespace) => rest.trim_start(),
        _ => t,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Arity {
    None,
    Value,
}

struct Flag {
    short: Option<char>,
    long: &'static str,
    arity: Arity,
}

const fn f(short: Option<char>, long: &'static str, arity: Arity) -> Flag {
    Flag { short, long, arity }
}

use Arity::{None as N, Value as V};

const FLAGS: &[Flag] = &[
    // Mapped, no value.
    f(Some('k'), "insecure", N),
    f(Some('L'), "location", N),
    f(Some('I'), "head", N),
    f(Some('G'), "get", N),
    f(Option::None, "compressed", N),
    f(Option::None, "digest", N),
    f(Option::None, "basic", N),
    // Output-only (R16): accepted silently.
    f(Some('s'), "silent", N),
    f(Some('S'), "show-error", N),
    f(Some('v'), "verbose", N),
    f(Some('i'), "include", N),
    f(Some('f'), "fail", N),
    f(Some('g'), "globoff", N),
    f(Some('O'), "remote-name", N),
    f(Option::None, "no-progress-meter", N),
    f(Some('o'), "output", V),
    f(Some('w'), "write-out", V),
    f(Some('D'), "dump-header", V),
    f(Option::None, "trace", V),
    f(Option::None, "trace-ascii", V),
    f(Option::None, "stderr", V),
    // Mapped, with a value.
    f(Some('X'), "request", V),
    f(Some('H'), "header", V),
    f(Some('d'), "data", V),
    f(Option::None, "data-ascii", V),
    f(Option::None, "data-binary", V),
    f(Option::None, "data-raw", V),
    f(Option::None, "data-urlencode", V),
    f(Option::None, "json", V),
    f(Some('F'), "form", V),
    f(Option::None, "form-string", V),
    f(Some('u'), "user", V),
    f(Option::None, "aws-sigv4", V),
    f(Some('b'), "cookie", V),
    f(Some('A'), "user-agent", V),
    f(Some('e'), "referer", V),
    f(Some('m'), "max-time", V),
    f(Option::None, "url", V),
    // Known, value-taking, not mapped.
    f(Option::None, "connect-timeout", V),
    f(Option::None, "retry", V),
    f(Option::None, "retry-delay", V),
    f(Option::None, "cacert", V),
    f(Option::None, "capath", V),
    f(Some('E'), "cert", V),
    f(Option::None, "key", V),
    f(Option::None, "pass", V),
    f(Some('x'), "proxy", V),
    f(Some('U'), "proxy-user", V),
    f(Option::None, "resolve", V),
    f(Option::None, "limit-rate", V),
    f(Option::None, "interface", V),
    f(Some('c'), "cookie-jar", V),
    f(Some('T'), "upload-file", V),
    f(Some('r'), "range", V),
    f(Some('K'), "config", V),
    f(Option::None, "max-redirs", V),
    f(Some('y'), "speed-time", V),
    f(Some('Y'), "speed-limit", V),
];

/// Value-taking flags reported as `Unsupported` rather than `IgnoredFlag`.
const UNSUPPORTED_VALUE_FLAGS: &[&str] = &["upload-file", "config", "cookie-jar", "range"];

/// One `-d`-style argument.
enum Data {
    Text(String),
    File(PathBuf),
}

#[derive(Default)]
struct State {
    url: Option<String>,
    method: Option<String>,
    head: bool,
    get: bool,
    compressed: bool,
    digest: bool,
    /// The value of `--aws-sigv4`.
    aws: Option<String>,
    headers: Vec<KeyValue>,
    auth: Option<Auth>,
    data: Vec<Data>,
    json: bool,
    parts: Vec<Part>,
    settings: zinne_core::model::RequestSettings,
    notices: Vec<CurlNotice>,
}

impl State {
    fn unsupported(&mut self, flag: &str, reason: &str) {
        self.notices.push(CurlNotice::Unsupported {
            flag: flag.to_string(),
            reason: reason.to_string(),
        });
    }

    fn header(&self, name: &str) -> Option<&KeyValue> {
        self.headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(name))
    }

    fn push_header(&mut self, name: &str, value: &str) {
        self.headers.push(KeyValue {
            name: name.to_string(),
            value: value.to_string(),
            enabled: true,
        });
    }

    fn set_url(&mut self, url: &str) {
        if self.url.is_none() {
            self.url = Some(url.to_string());
        } else {
            self.notices
                .push(CurlNotice::ExtraArgument(url.to_string()));
        }
    }

    fn apply(&mut self, typed: &str, long: &str, value: &str) {
        match long {
            "request" => self.method = Some(value.to_string()),
            "header" => self.add_header(typed, value),
            "data" | "data-ascii" => self.add_data(typed, value, true),
            "data-binary" => self.add_data(typed, value, false),
            "data-raw" => self.data.push(Data::Text(value.to_string())),
            "data-urlencode" => self.add_urlencode(typed, value),
            "json" => {
                self.json = true;
                match value.strip_prefix('@') {
                    Some("-") => self.unsupported(typed, "reads stdin"),
                    Some(path) => self.data.push(Data::File(path.into())),
                    None => self.data.push(Data::Text(value.to_string())),
                }
            }
            "form" => self.add_form(typed, value, false),
            "form-string" => self.add_form(typed, value, true),
            "user" => {
                let (username, password) = match value.split_once(':') {
                    Some((u, p)) => (u.to_string(), p.to_string()),
                    None => {
                        self.unsupported(typed, "no password given; curl would prompt");
                        (value.to_string(), String::new())
                    }
                };
                self.auth = Some(Auth::Basic { username, password });
            }
            "aws-sigv4" => self.aws = Some(value.to_string()),
            "cookie" => self.add_cookie(typed, value),
            "user-agent" => self.push_header("User-Agent", value),
            "referer" => self.push_header("Referer", value),
            "max-time" => match value.parse::<f64>() {
                Ok(s) if s.is_finite() && s >= 0.0 => {
                    self.settings.timeout_ms = Some((s * 1000.0).round() as u64)
                }
                _ => self.unsupported(typed, &format!("invalid duration {value}")),
            },
            "url" => self.set_url(value),
            "output" | "write-out" | "dump-header" | "trace" | "trace-ascii" | "stderr" => {}
            other if UNSUPPORTED_VALUE_FLAGS.contains(&other) => {
                self.unsupported(typed, "not mapped to a request setting");
            }
            _ => self
                .notices
                .push(CurlNotice::IgnoredFlag(typed.to_string())),
        }
    }

    fn apply_switch(&mut self, typed: &str, long: &str) {
        match long {
            "insecure" => self.settings.skip_tls_verify = Some(true),
            "location" => self.settings.follow_redirects = Some(true),
            "head" => self.head = true,
            "get" => self.get = true,
            "compressed" => self.compressed = true,
            // As in curl, the last one given wins.
            "digest" => self.digest = true,
            "basic" => self.digest = false,
            "silent" | "show-error" | "verbose" | "include" | "fail" | "globoff"
            | "remote-name" | "no-progress-meter" => {}
            _ => self
                .notices
                .push(CurlNotice::IgnoredFlag(typed.to_string())),
        }
    }

    fn add_header(&mut self, typed: &str, value: &str) {
        if value.starts_with('@') {
            self.unsupported(typed, "headers from a file");
        } else if let Some((name, rest)) = value.split_once(':') {
            let name = name.trim();
            let rest = rest.trim_start();
            if name.is_empty() || rest.is_empty() {
                self.unsupported(typed, &format!("header \"{value}\" has no value"));
            } else {
                self.push_header(name, rest);
            }
        } else if let Some(name) = value.strip_suffix(';') {
            self.push_header(name.trim(), "");
        } else {
            self.unsupported(typed, &format!("header \"{value}\" has no colon"));
        }
    }

    fn add_data(&mut self, typed: &str, value: &str, strips_newlines: bool) {
        match value.strip_prefix('@') {
            Some("-") => self.unsupported(typed, "reads stdin"),
            Some(path) => {
                if strips_newlines {
                    self.unsupported(
                        typed,
                        "curl strips newlines from -d @file; the file is sent as is",
                    );
                }
                self.data.push(Data::File(path.into()));
            }
            None => self.data.push(Data::Text(value.to_string())),
        }
    }

    fn add_urlencode(&mut self, typed: &str, value: &str) {
        // curl looks for '=' first, then '@'.
        if let Some((name, content)) = value.split_once('=') {
            let encoded = encode(content);
            let item = if name.is_empty() {
                encoded
            } else {
                format!("{name}={encoded}")
            };
            self.data.push(Data::Text(item));
        } else if value.contains('@') {
            self.unsupported(typed, "content from a file");
        } else {
            self.data.push(Data::Text(encode(value)));
        }
    }

    fn add_form(&mut self, typed: &str, value: &str, literal: bool) {
        let Some((name, raw)) = value.split_once('=') else {
            self.unsupported(typed, &format!("\"{value}\" is not name=value"));
            return;
        };
        let mut raw = raw;
        if !literal {
            const MARKERS: [&str; 4] = [";type=", ";filename=", ";headers=", ";encoder="];
            if let Some(cut) = MARKERS.iter().filter_map(|m| raw.find(m)).min() {
                raw = &raw[..cut];
                self.unsupported(typed, "type=/filename= suffix dropped");
            }
        }
        let part_value = match raw.strip_prefix('@').filter(|_| !literal) {
            Some(path) => PartValue::File(path.into()),
            None => match raw.strip_prefix('<').filter(|_| !literal) {
                Some(path) => {
                    self.unsupported(typed, "name=<file sent as a file part");
                    PartValue::File(path.into())
                }
                None => PartValue::Text(raw.to_string()),
            },
        };
        self.parts.push(Part {
            name: name.to_string(),
            value: part_value,
            enabled: true,
        });
    }

    fn add_cookie(&mut self, typed: &str, value: &str) {
        if !value.contains('=') {
            self.unsupported(typed, "cookie jar files are not read");
            return;
        }
        match self
            .headers
            .iter_mut()
            .find(|h| h.name.eq_ignore_ascii_case("Cookie"))
        {
            Some(h) => h.value = format!("{}; {value}", h.value),
            None => self.push_header("Cookie", value),
        }
    }
}

/// Form-encodes with `%20` for spaces, as curl does.
fn encode(s: &str) -> String {
    form_urlencoded::byte_serialize(s.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}

fn is_curl_word(word: &str) -> bool {
    word == "curl" || word == "curl.exe" || word.ends_with("/curl")
}

/// Parses a cURL command line into a request (R15-R17).
pub fn parse_curl(command: &str) -> Result<CurlImport, CurlError> {
    let split = split_command(strip_prompt(command))?;
    let mut words = split.words.iter();
    if !words.next().is_some_and(|w| is_curl_word(w)) {
        return Err(CurlError::NotCurl);
    }
    let mut st = State::default();
    let mut only_positional = false;

    while let Some(word) = words.next() {
        if only_positional || word == "-" || !word.starts_with('-') {
            st.set_url(word);
        } else if word == "--" {
            only_positional = true;
        } else if let Some(name) = word.strip_prefix("--") {
            match FLAGS.iter().find(|fl| fl.long == name) {
                Some(fl) if fl.arity == V => {
                    let value = words
                        .next()
                        .ok_or_else(|| CurlError::MissingValue(word.clone()))?;
                    st.apply(word, fl.long, value);
                }
                Some(fl) => st.apply_switch(word, fl.long),
                None => st.notices.push(CurlNotice::IgnoredFlag(word.clone())),
            }
        } else {
            let body = &word[1..];
            for (idx, c) in body.char_indices() {
                let typed = format!("-{c}");
                match FLAGS.iter().find(|fl| fl.short == Some(c)) {
                    Some(fl) if fl.arity == V => {
                        let rest = &body[idx + c.len_utf8()..];
                        let value = if rest.is_empty() {
                            words
                                .next()
                                .ok_or_else(|| CurlError::MissingValue(typed.clone()))?
                                .as_str()
                        } else {
                            rest
                        };
                        st.apply(&typed, fl.long, value);
                        break;
                    }
                    Some(fl) => st.apply_switch(&typed, fl.long),
                    None => st.notices.push(CurlNotice::IgnoredFlag(typed)),
                }
            }
        }
    }

    let raw_url = st.url.take().ok_or(CurlError::NoUrl)?;
    finish(st, &raw_url, split.trailing)
}

fn finish(mut st: State, raw_url: &str, trailing: Option<String>) -> Result<CurlImport, CurlError> {
    // The URL is split as a string, never normalised (templated URLs survive).
    let no_fragment = raw_url.split('#').next().unwrap_or("");
    let (url, query) = match no_fragment.split_once('?') {
        Some((u, q)) => (u, q),
        None => (no_fragment, ""),
    };
    let mut params = decode_pairs(query);

    let has_body_flags = !st.data.is_empty() || !st.parts.is_empty();
    let scheme = url.split_once("://").map(|(s, _)| s.to_ascii_lowercase());
    let websocket = matches!(scheme.as_deref(), Some("ws" | "wss"))
        || st
            .header("upgrade")
            .is_some_and(|h| h.value.eq_ignore_ascii_case("websocket"));
    if websocket {
        // A browser's copied command has the handshake; Zinne makes its own.
        st.headers.retain(|h| {
            !HANDSHAKE
                .iter()
                .any(|name| h.name.eq_ignore_ascii_case(name))
        });
    }
    let method = if websocket {
        Method::WebSocket
    } else if let Some(m) = &st.method {
        Method::from_name(m)
    } else if st.head {
        Method::Head
    } else if st.get {
        Method::Get
    } else if has_body_flags {
        Method::Post
    } else {
        Method::Get
    };

    let mut body = Body::None;
    if !st.parts.is_empty() {
        body = Body::Multipart(std::mem::take(&mut st.parts));
    } else if st.get {
        // -G: the data becomes the query string.
        let mut joined = Vec::new();
        for item in std::mem::take(&mut st.data) {
            match item {
                Data::Text(t) => joined.push(t),
                Data::File(_) => st.unsupported("-G", "data from a file cannot go in the query"),
            }
        }
        params.extend(decode_pairs(&joined.join("&")));
    } else if !st.data.is_empty() {
        body = data_body(&mut st);
    }

    if st.json {
        if st.header("content-type").is_none() {
            st.push_header("Content-Type", "application/json");
        }
        if st.header("accept").is_none() {
            st.push_header("Accept", "application/json");
        }
    }
    if st.compressed && st.header("accept-encoding").is_none() {
        st.push_header("Accept-Encoding", "gzip, deflate");
    }
    if let Some(ae) = st.header("accept-encoding") {
        let lists_undecodable = ae
            .value
            .split(',')
            .map(|t| t.split(';').next().unwrap_or("").trim())
            .any(|t| t.eq_ignore_ascii_case("br") || t.eq_ignore_ascii_case("zstd"));
        if lists_undecodable {
            let value = ae.value.clone();
            st.notices.push(CurlNotice::UndecodableEncoding(value));
        }
    }
    if matches!(body, Body::Text(_)) && st.header("content-type").is_none() {
        st.push_header("Content-Type", "application/x-www-form-urlencoded");
    }

    let mut auth = special_auth(&mut st, url);
    if auth.is_none()
        && let Some(pos) = st.headers.iter().position(|h| {
            h.name.eq_ignore_ascii_case("authorization")
                && h.value.len() > 7
                && h.value
                    .get(..7)
                    .is_some_and(|p| p.eq_ignore_ascii_case("bearer "))
        })
    {
        let h = st.headers.remove(pos);
        auth = Some(Auth::Bearer {
            token: h.value[7..].trim().to_string(),
        });
    }

    if let Some(t) = trailing {
        st.notices.push(CurlNotice::IgnoredTrailing(t));
    }

    Ok(CurlImport {
        request: Request {
            method,
            url: url.to_string(),
            params,
            headers: st.headers,
            auth: auth.unwrap_or(Auth::Inherit),
            body,
            settings: st.settings,
            ..Default::default()
        },
        notices: st.notices,
    })
}

/// The `-u` credentials under the scheme the other flags ask for.
fn special_auth(st: &mut State, url: &str) -> Option<Auth> {
    let auth = st.auth.take();
    let credentials = |auth| match auth {
        Some(Auth::Basic { username, password }) => (username, password),
        _ => Default::default(),
    };
    if let Some(provider) = st.aws.take() {
        // provider1[:provider2[:region[:service]]]
        let mut parts = provider.split(':').skip(2).map(str::to_string);
        let mut region = parts.next().unwrap_or_default();
        let mut service = parts.next().unwrap_or_default();
        // As curl does, read what's missing from `service.region.…`.
        let after_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
        let host = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
        let mut labels = host.split('.');
        if let (Some(first), Some(second), Some(_)) = (labels.next(), labels.next(), labels.next())
            && !host.contains("{{")
        {
            if service.is_empty() {
                service = first.to_string();
            }
            if region.is_empty() {
                region = second.to_string();
            }
        }
        let session = st
            .headers
            .iter()
            .position(|h| h.name.eq_ignore_ascii_case(SESSION_TOKEN))
            .map(|i| st.headers.remove(i).value);
        let (access_key, secret_key) = credentials(auth);
        return Some(Auth::AwsSigV4(AwsSigV4 {
            access_key,
            secret_key,
            session_token: session.unwrap_or_default(),
            region,
            service,
        }));
    }
    if st.digest && auth.is_some() {
        let (username, password) = credentials(auth);
        return Some(Auth::Digest { username, password });
    }
    auth
}

fn decode_pairs(s: &str) -> Vec<KeyValue> {
    form_urlencoded::parse(s.as_bytes())
        .map(|(k, v)| KeyValue {
            name: k.into_owned(),
            value: v.into_owned(),
            enabled: true,
        })
        .collect()
}

/// R17: the body type from the Content-Type or the data itself.
fn data_body(st: &mut State) -> Body {
    let items = std::mem::take(&mut st.data);
    if let [Data::File(path)] = items.as_slice() {
        return Body::File(path.clone());
    }
    let mut texts = Vec::new();
    for item in items {
        match item {
            Data::Text(t) => texts.push(t),
            Data::File(_) => st.unsupported("-d", "a file cannot be combined with other data"),
        }
    }
    // curl concatenates --json values as is, and joins -d values with `&`.
    let text = texts.join(if st.json { "" } else { "&" });
    let ct = st
        .header("content-type")
        .map(|h| h.value.to_ascii_lowercase());
    let ct_has = |needle: &str| ct.as_deref().is_some_and(|c| c.contains(needle));

    let is_json_container = serde_json::from_str::<serde_json::Value>(&text)
        .is_ok_and(|v| v.is_object() || v.is_array());
    if st.json || ct_has("json") || is_json_container {
        match GraphQl::from_payload(&text) {
            Some(g) => Body::GraphQl(Box::new(g)),
            None => Body::Json(text),
        }
    } else if looks_like_form(&text) && (ct.is_none() || ct_has("x-www-form-urlencoded")) {
        Body::FormUrlEncoded(decode_pairs(&text))
    } else if ct_has("xml") || text.trim_start().starts_with('<') {
        Body::Xml(text)
    } else {
        Body::Text(text)
    }
}

/// `k=v(&k=v)*` with every key non-empty and no whitespace, `<`, `>` or `"`.
fn looks_like_form(text: &str) -> bool {
    !text.is_empty()
        && !text.contains(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"'))
        && text
            .split('&')
            .all(|seg| seg.split_once('=').is_some_and(|(k, _)| !k.is_empty()))
}
