//! Which parts of a request as sent came from secret variables, worked out
//! at send time from the same snapshot the run uses, so the UI can mask them
//! however the draft or environment changes afterwards.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::Path;

use indexmap::IndexMap;
use zinne_core::collection::{Collection, RelPath};
use zinne_core::inherit::resolve_effective;
use zinne_core::model::{ApiKeyLocation, Auth, Body, PartValue, Request};
use zinne_core::path_params::{encode_segment, path_param_rows};
use zinne_core::runtime::RuntimeVars;
use zinne_core::vars::{VarContext, VarSource, var_refs};

/// What a secret value shows as.
pub const MASK: &str = "••••••";

/// Secret values shorter than this are not masked by value, so a secret `a`
/// doesn't mask every `a` in a URL.
pub const MIN_SECRET_LEN: usize = 3;

/// How deep variable values are followed when looking for a secret.
const MAX_DEPTH: usize = 10;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SentMask {
    /// Resolved secret values, their URL-encoded forms, their JSON-escaped
    /// forms (with and without `\/`) and the escaped forms a script prints
    /// them in, longest first.
    values: Vec<String>,
    /// Lowercased names of headers whose value derives from a secret.
    headers: HashSet<String>,
    /// Captured variables the environment active at send declares secret,
    /// so their capture rows mask whatever environment is active later.
    secret_captures: HashSet<String>,
}

/// Walks variable references, remembering what each name leads to.
struct Finder<'a, 'b> {
    ctx: &'a VarContext<'b>,
    /// Whether a name references a secret; `false` while being walked, which
    /// also ends cycles.
    seen: HashMap<String, bool>,
    values: Vec<String>,
}

impl Finder<'_, '_> {
    /// Whether `text` references a secret, directly or through the values of
    /// the variables it references; collects the secrets' resolved values.
    fn secret(&mut self, text: &str, depth: usize) -> bool {
        if depth >= MAX_DEPTH {
            return false;
        }
        let mut any = false;
        for (_, name) in var_refs(text) {
            if let Some(found) = self.seen.get(&name) {
                any |= *found;
                continue;
            }
            self.seen.insert(name.clone(), false);
            let found = match self.ctx.lookup(&name) {
                // Declared secret, whichever layer (a capture, say) resolved it.
                Some((value, source))
                    if source != VarSource::Dynamic && self.ctx.is_secret(&name) =>
                {
                    let resolved = self.ctx.interpolate(&value).text;
                    if resolved.chars().count() >= MIN_SECRET_LEN {
                        self.values.push(resolved);
                    }
                    self.secret(&value, depth + 1);
                    true
                }
                Some((value, _)) => self.secret(&value, depth + 1),
                None => false,
            };
            self.seen.insert(name, found);
            any |= found;
        }
        any
    }
}

impl SentMask {
    /// The mask for `request` at `location`, sent under `env` with `runtime`
    /// and, in a data-driven run, the iteration's `data` row.
    pub fn compute(
        collection: &Collection,
        location: &RelPath,
        request: &Request,
        env: Option<&str>,
        runtime: &RuntimeVars,
        data: Option<&IndexMap<String, String>>,
    ) -> SentMask {
        let mut ctx = VarContext::new(collection, env, runtime);
        if let Some(data) = data {
            ctx = ctx.with_data(data);
        }
        let eff = resolve_effective(collection, location, request);
        let req = &eff.request;
        let mut f = Finder {
            ctx: &ctx,
            seen: HashMap::new(),
            values: Vec::new(),
        };
        let mut headers = HashSet::new();
        let name_of = |text: &str| ctx.interpolate(text).text.to_ascii_lowercase();

        f.secret(&req.url, 0);
        for kv in req.params.iter().filter(|kv| kv.enabled) {
            f.secret(&kv.name, 0);
            f.secret(&kv.value, 0);
        }
        for kv in path_param_rows(&req.url, &req.path_params) {
            f.secret(&kv.value, 0);
        }
        for h in req.headers.iter().filter(|h| h.enabled) {
            // Both sides walked, so both sides' secrets are collected.
            if f.secret(&h.name, 0) | f.secret(&h.value, 0) {
                headers.insert(name_of(&h.name));
            }
        }
        match &req.auth {
            Auth::Inherit | Auth::None => {}
            Auth::Bearer { token } => {
                if f.secret(token, 0) {
                    headers.insert("authorization".to_string());
                }
            }
            // A Digest answer can be used to guess the password offline.
            Auth::Basic { username, password } | Auth::Digest { username, password } => {
                if f.secret(username, 0) | f.secret(password, 0) {
                    headers.insert("authorization".to_string());
                }
            }
            Auth::ApiKey {
                key,
                value,
                location,
            } => {
                let secret = f.secret(key, 0) | f.secret(value, 0);
                if secret && *location == ApiKeyLocation::Header {
                    headers.insert(name_of(key));
                }
            }
            Auth::AwsSigV4(a) => {
                for text in a.texts() {
                    f.secret(text, 0);
                }
                // The signature doesn't give the secret key away, and its
                // scope is what one looks at when AWS refuses it, so only
                // the values (the access key, say) are masked there.
                if f.secret(&a.session_token, 0) {
                    headers.insert("x-amz-security-token".to_string());
                }
            }
            Auth::OAuth2(o) => {
                for text in o.texts() {
                    f.secret(text, 0);
                }
                // The fetched token is always a secret.
                headers.insert("authorization".to_string());
            }
        }
        match &req.body {
            Body::None => {}
            Body::Json(t) | Body::Text(t) | Body::Xml(t) => {
                f.secret(t, 0);
            }
            Body::GraphQl(g) => {
                for t in [&g.query, &g.variables, &g.operation, &g.connection] {
                    f.secret(t, 0);
                }
            }
            Body::FormUrlEncoded(fields) => {
                for kv in fields.iter().filter(|kv| kv.enabled) {
                    f.secret(&kv.name, 0);
                    f.secret(&kv.value, 0);
                }
            }
            Body::Multipart(parts) => {
                for part in parts.iter().filter(|p| p.enabled) {
                    f.secret(&part.name, 0);
                    match &part.value {
                        PartValue::Text(t) => f.secret(t, 0),
                        PartValue::File(p) => f.secret(&path_text(p), 0),
                    };
                }
            }
            Body::File(p) => {
                f.secret(&path_text(p), 0);
            }
        }

        for text in std::iter::once(&req.grpc.method)
            .chain(&req.grpc.protos)
            .chain(&req.grpc.import_paths)
        {
            f.secret(text, 0);
        }
        for m in &req.messages {
            f.secret(&m.content, 0);
        }

        let mask = SentMask {
            headers,
            ..SentMask::default()
        };
        mask.add_values(f.values)
    }

    /// Note which of `captures` the active environment (in `ctx`) declares
    /// secret, fixed at send time like the rest of the mask.
    pub fn with_secret_captures<'a>(
        mut self,
        ctx: &VarContext<'_>,
        captures: impl IntoIterator<Item = &'a str>,
    ) -> SentMask {
        self.secret_captures.extend(
            captures
                .into_iter()
                .filter(|name| ctx.is_secret(name))
                .map(str::to_string),
        );
        self
    }

    /// Whether the capture of `var` shows masked.
    pub fn is_secret_capture(&self, var: &str) -> bool {
        self.secret_captures.contains(var)
    }

    /// Also mask each of `values` (those of at least [`MIN_SECRET_LEN`]
    /// chars) and its encoded and printed forms, e.g. the secrets a script
    /// bound.
    pub fn with_values(self, values: &[String]) -> SentMask {
        let long = values
            .iter()
            .filter(|v| v.chars().count() >= MIN_SECRET_LEN)
            .cloned();
        self.add_values(long)
    }

    /// Add each value with its form, path and segment encodings and the
    /// forms a script prints it in, keeping the values longest first so a
    /// longer secret masks before its parts.
    fn add_values(mut self, new: impl IntoIterator<Item = String>) -> SentMask {
        let values = &mut self.values;
        for v in new {
            // As sent in a query string or a URL path.
            let form: String = url::form_urlencoded::byte_serialize(v.as_bytes()).collect();
            let path = form.replace('+', "%20");
            // As sent as a path param value (one encoded segment).
            let segment = encode_segment(&v);
            // As a script prints it: inside a console object's JSON, and as
            // a `pm.expect` failure message quotes it (cut when long).
            let json = json_inner(&v);
            // As JSON writers that escape `/` (PHP's `json_encode`) send it.
            let json_slash = json.replace('/', "\\/");
            let quoted = quote_inner(&v);
            let cut = quote_cut(&v);
            let mut forms = vec![v, form, path, segment, json, json_slash, quoted];
            forms.extend(cut);
            for candidate in forms {
                if !values.contains(&candidate) {
                    values.push(candidate);
                }
            }
        }
        values.sort_by_key(|v| std::cmp::Reverse(v.len()));
        self
    }

    /// Whether a sent header named `name` derives from a secret, so
    /// [`SentMask::header_value`] masks all of its value.
    pub fn is_secret_header(&self, name: &str) -> bool {
        self.headers.contains(&name.to_ascii_lowercase())
    }

    /// The byte length of the longest value form masked, 0 for none.
    pub fn longest_len(&self) -> usize {
        self.values.first().map_or(0, String::len)
    }

    /// Where a cut at byte `end` of `text` would split a secret (a joined
    /// run of overlapping value forms that starts before `end` and ends
    /// after it), the start of that run; `None` when the cut splits none.
    pub fn straddle_start(&self, text: &str, end: usize) -> Option<usize> {
        let mut hi = (end + self.longest_len()).min(text.len());
        while !text.is_char_boundary(hi) {
            hi += 1;
        }
        self.secret_ranges(&text[..hi])
            .into_iter()
            .find(|r| r.start < end && end < r.end)
            .map(|r| r.start)
    }

    /// The byte ranges of `text` holding a value form, every occurrence
    /// counted (overlapping ones too) and overlapping ones joined, in order,
    /// so masking a range never leaves part of a secret beside it.
    fn secret_ranges(&self, text: &str) -> Vec<Range<usize>> {
        let mut found = Vec::new();
        for v in &self.values {
            let mut from = 0;
            while let Some(i) = text[from..].find(v.as_str()) {
                let start = from + i;
                found.push(start..start + v.len());
                from = start + text[start..].chars().next().map_or(1, char::len_utf8);
            }
        }
        found.sort_by_key(|r| r.start);
        let mut joined: Vec<Range<usize>> = Vec::new();
        for r in found {
            match joined.last_mut() {
                Some(last) if r.start < last.end => last.end = last.end.max(r.end),
                _ => joined.push(r),
            }
        }
        joined
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty() && self.headers.is_empty()
    }

    /// `text` with every secret value replaced by [`MASK`].
    pub fn text(&self, text: &str) -> String {
        let ranges = self.secret_ranges(text);
        if ranges.is_empty() {
            return text.to_string();
        }
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        for r in ranges {
            out.push_str(&text[at..r.start]);
            out.push_str(MASK);
            at = r.end;
        }
        out.push_str(&text[at..]);
        out
    }

    /// A sent header's value: all of it masked for a header that derives from
    /// a secret (a Basic auth's base64 can't be matched by value), otherwise
    /// with secret values masked.
    pub fn header_value(&self, name: &str, value: &str) -> String {
        if self.is_secret_header(name) {
            MASK.to_string()
        } else {
            self.text(value)
        }
    }
}

/// How long a string `expect.js`'s `quote()` shows before cutting it, in
/// UTF-16 units (`MAX_STRING` there).
const QUOTE_MAX: usize = 120;

/// `JSON.stringify(v)` without its outer quotes, as a console object shows a
/// string (serde_json escapes exactly as JavaScript does for a Rust string).
fn json_inner(v: &str) -> String {
    let json = serde_json::to_string(v).expect("a string serializes");
    json[1..json.len() - 1].to_string()
}

/// `expect.js`'s `quote()` escaping without the outer `'`: JSON escapes with
/// `\"` back to `"`, then `'` escaped as `\'`.
fn quote_escape(json: &str) -> String {
    json.replace("\\\"", "\"").replace('\'', "\\'")
}

fn quote_inner(v: &str) -> String {
    quote_escape(&json_inner(v))
}

/// How `quote()` shows a string longer than [`QUOTE_MAX`] UTF-16 units: the
/// first [`QUOTE_MAX`] units (a pair cut in half leaves a lone surrogate,
/// which `JSON.stringify` writes as `\udXXX`) then `…`, escaped.
fn quote_cut(v: &str) -> Option<String> {
    if v.encode_utf16().count() <= QUOTE_MAX {
        return None;
    }
    let mut prefix = String::new();
    let mut units = 0;
    let mut lone = None;
    for c in v.chars() {
        let n = c.len_utf16();
        if units + n > QUOTE_MAX {
            if units < QUOTE_MAX {
                let mut buf = [0u16; 2];
                lone = Some(c.encode_utf16(&mut buf)[0]);
            }
            break;
        }
        prefix.push(c);
        units += n;
    }
    let mut json = json_inner(&prefix);
    if let Some(high) = lone {
        json.push_str(&format!("\\u{high:04x}"));
    }
    json.push('…');
    Some(quote_escape(&json))
}

fn path_text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}
