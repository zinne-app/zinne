//! Maps a Postman v2.0/v2.1 collection to our model (R14–R18, R20, R22, R23).
//!
//! The output depends only on the input: lists keep Postman's item order and
//! nothing is read back out of a hash map.

use indexmap::IndexMap;
use serde_json::Value;
use zinne_core::collection::RelPath;
use zinne_core::fsops::slugify;
use zinne_core::model::{
    Auth, Body, KeyValue, Method, PartValue, Request, RequestSettings, Scripts,
};
use zinne_core::path_params::path_param_rows;
use zinne_core::vars::{DYNAMIC_NAMES, var_refs};

use crate::auth::map_auth;
use crate::body::map_body;
use crate::{PostmanFile, ReportItem, ReportKind};

/// A request and where it goes.
#[derive(Clone, Debug, PartialEq)]
pub struct PmRequest {
    /// The original names joined with ` / `, e.g. `Folder / Sub / Request`.
    pub item_path: String,
    /// The file stem (R14), unique within its folder.
    pub stem: String,
    pub request: Request,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PmFolder {
    /// The directory name (a slug); `""` for the root.
    pub dir: String,
    pub name: String,
    pub auth: Auth,
    pub scripts: Scripts,
    /// In Postman's item order.
    pub children: Vec<PmNode>,
}

// Boxing the larger `Request` variant would only add an allocation per request.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum PmNode {
    Folder(PmFolder),
    Request(PmRequest),
}

#[derive(Clone, Debug, PartialEq)]
pub struct PmCollection {
    /// `info.name`, or `""` when there is none.
    pub name: String,
    pub vars: IndexMap<String, String>,
    pub auth: Auth,
    pub scripts: Scripts,
    pub root: PmFolder,
    pub report: Vec<ReportItem>,
}

const RESERVED_ROOT_STEM: &str = "collection";
const RESERVED_ROOT_DIR: &str = "environments";

/// Maps a collection.
pub fn map_collection(file: &PostmanFile) -> PmCollection {
    let json = &file.json;
    let mut m = Mapper {
        report: Vec::new(),
        vars: IndexMap::new(),
        examples: 0,
        requests: 0,
        current_request: None,
    };
    let name = json.pointer("/info/name").map(text_of).unwrap_or_default();
    m.variables(json.get("variable"), None);
    m.folder_settings(json.get("protocolProfileBehavior"), None);
    let auth = map_auth(json.get("auth"), Auth::None, &mut m.notes(None));
    m.unknown_dynamic(auth_texts(&auth), None);
    let scripts = m.scripts(field_or_legacy(json, "event", "events"), None);
    let children = m.items(json.get("item"), &[], true);
    if m.examples > 0 {
        m.note(
            ReportKind::ExamplesDropped,
            None,
            format!("{} saved response examples were dropped", m.examples),
        );
    }
    PmCollection {
        name: name.clone(),
        vars: m.vars,
        auth,
        scripts,
        root: PmFolder {
            dir: String::new(),
            name,
            auth: Auth::Inherit,
            scripts: Scripts::default(),
            children,
        },
        report: m.report,
    }
}

impl PmCollection {
    /// Every request with its path in the new collection, depth-first in item order.
    pub fn requests(&self) -> impl Iterator<Item = (RelPath, &PmRequest)> {
        fn walk<'a>(folder: &'a PmFolder, at: &RelPath, out: &mut Vec<(RelPath, &'a PmRequest)>) {
            for child in &folder.children {
                match child {
                    PmNode::Folder(f) => walk(f, &at.join(&f.dir), out),
                    PmNode::Request(r) => out.push((at.join(&format!("{}.toml", r.stem)), r)),
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.root, &RelPath::root(), &mut out);
        out.into_iter()
    }

    /// The number of folders below the root.
    pub fn folder_count(&self) -> usize {
        fn count(folder: &PmFolder) -> usize {
            folder
                .children
                .iter()
                .map(|c| match c {
                    PmNode::Folder(f) => 1 + count(f),
                    PmNode::Request(_) => 0,
                })
                .sum()
        }
        count(&self.root)
    }
}

/// A JSON value as text: strings as-is, `null` as `""`, anything else as its JSON.
pub(crate) fn text_of(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn non_empty_str(value: Option<&Value>) -> Option<String> {
    value.map(text_of).filter(|s| !s.trim().is_empty())
}

/// `base`, else `base-2`, `base-3`, … — the first that isn't `taken`.
pub(crate) fn unique(base: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(base) {
        return base.to_string();
    }
    (2..)
        .map(|n| format!("{base}-{n}"))
        .find(|c| !taken(c))
        .expect("an unbounded range always finds a free name")
}

/// R18, one variable list: disabled entries (`disabled: true` or
/// `enabled: false`) are skipped and the last enabled value of a name wins.
/// Reports `DisabledVariable` and `DuplicateVariable` through `note`.
pub(crate) fn enabled_variables(
    list: Option<&Value>,
    mut note: impl FnMut(ReportKind, String),
) -> IndexMap<String, String> {
    let mut local: IndexMap<String, String> = IndexMap::new();
    for entry in list.and_then(Value::as_array).into_iter().flatten() {
        let Some(name) = non_empty_str(entry.get("key").or_else(|| entry.get("id"))) else {
            continue;
        };
        let disabled = entry.get("disabled").and_then(Value::as_bool) == Some(true)
            || entry.get("enabled").and_then(Value::as_bool) == Some(false);
        if disabled {
            note(
                ReportKind::DisabledVariable,
                format!("the disabled variable `{name}` was skipped"),
            );
            continue;
        }
        let value = entry.get("value").map(text_of).unwrap_or_default();
        if local.insert(name.clone(), value).is_some() {
            note(
                ReportKind::DuplicateVariable,
                format!("`{name}` is defined more than once; the last value is kept"),
            );
        }
    }
    local
}

struct Mapper {
    report: Vec<ReportItem>,
    vars: IndexMap<String, String>,
    examples: usize,
    /// Requests mapped so far: the next one's index in `PmCollection::requests()`.
    requests: usize,
    /// The index of the request being mapped, for its report entries.
    current_request: Option<usize>,
}

impl Mapper {
    fn note(&mut self, kind: ReportKind, item: Option<&str>, message: String) {
        self.report.push(ReportItem {
            kind,
            item: item.map(str::to_string),
            message,
            request: self.current_request,
        });
    }

    /// A reporter for one item, for the auth and body mappers.
    fn notes<'s>(&'s mut self, item: Option<&'s str>) -> impl FnMut(ReportKind, String) + 's {
        move |kind, message| self.note(kind, item, message)
    }

    fn items(&mut self, list: Option<&Value>, parent: &[String], root: bool) -> Vec<PmNode> {
        // Files and folders share one namespace per folder, so `order` keys stay unique.
        let mut taken: Vec<String> = Vec::new();
        let mut out = Vec::new();
        for item in list.and_then(Value::as_array).into_iter().flatten() {
            let is_folder = item.get("item").is_some_and(Value::is_array)
                || item.get("request").is_none_or(Value::is_null);
            if is_folder {
                let name =
                    non_empty_str(item.get("name")).unwrap_or_else(|| "Untitled folder".into());
                let dir = unique(&slugify(&name), |s| {
                    taken.iter().any(|t| t == s) || (root && s == RESERVED_ROOT_DIR)
                });
                taken.push(dir.clone());
                let path = [parent, std::slice::from_ref(&name)].concat();
                let item_path = path.join(" / ");
                self.variables(item.get("variable"), Some(&item_path));
                self.folder_settings(item.get("protocolProfileBehavior"), Some(&item_path));
                let auth = map_auth(
                    item.get("auth"),
                    Auth::Inherit,
                    &mut self.notes(Some(&item_path)),
                );
                self.unknown_dynamic(auth_texts(&auth), Some(&item_path));
                let scripts =
                    self.scripts(field_or_legacy(item, "event", "events"), Some(&item_path));
                let children = self.items(item.get("item"), &path, false);
                out.push(PmNode::Folder(PmFolder {
                    dir,
                    name,
                    auth,
                    scripts,
                    children,
                }));
            } else {
                // Depth-first in item order, as `requests()` walks.
                self.current_request = Some(self.requests);
                let mut request = self.request(item, parent);
                self.current_request = None;
                self.requests += 1;
                let stem = unique(&slugify(&request.request.name), |s| {
                    taken.iter().any(|t| t == s) || (root && s == RESERVED_ROOT_STEM)
                });
                taken.push(stem.clone());
                request.stem = stem;
                out.push(PmNode::Request(request));
            }
        }
        out
    }

    /// Maps a request item; the caller sets its stem.
    fn request(&mut self, item: &Value, parent: &[String]) -> PmRequest {
        let req = item.get("request").expect("a request item");
        let field = |name: &str| req.as_object().and_then(|o| o.get(name));
        let url_value = match req {
            Value::String(_) => Some(req),
            _ => field("url"),
        };
        let (url, params, path_params) = map_url(url_value);
        let name = non_empty_str(item.get("name"))
            .or_else(|| Some(url.clone()).filter(|u| !u.trim().is_empty()))
            .unwrap_or_else(|| "Untitled request".into());
        let item_path = [parent, std::slice::from_ref(&name)].concat().join(" / ");
        let method = field("method")
            .map(text_of)
            .filter(|m| !m.trim().is_empty())
            .map_or(Method::Get, |m| {
                Method::from_name(&m.trim().to_ascii_uppercase())
            });
        let mut headers = map_headers(field("header"));

        self.variables(item.get("variable"), Some(&item_path));
        let settings = self.request_settings(item.get("protocolProfileBehavior"), &item_path);
        let auth = map_auth(
            field("auth"),
            Auth::Inherit,
            &mut self.notes(Some(&item_path)),
        );
        let body = map_body(
            field("body"),
            &mut headers,
            &mut self.notes(Some(&item_path)),
        );
        let request = Request {
            name,
            method,
            path_params,
            url,
            params,
            headers,
            auth,
            body,
            settings,
            ..Request::default()
        };
        self.unknown_dynamic(request_texts(&request), Some(&item_path));
        let scripts = self.scripts(field_or_legacy(item, "event", "events"), Some(&item_path));
        self.examples += field_or_legacy(item, "response", "responses")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        PmRequest {
            item_path,
            stem: String::new(),
            request: Request { scripts, ..request },
        }
    }

    /// R18: one `variable` list. Within the list the last enabled value of a
    /// name wins; a folder's or request's list then merges into the
    /// collection's, where the first value of a name wins.
    fn variables(&mut self, list: Option<&Value>, item: Option<&str>) {
        let local = enabled_variables(list, |kind, message| self.note(kind, item, message));
        for (name, value) in local {
            if item.is_some() {
                self.note(
                    ReportKind::ScopedVariable,
                    item,
                    format!("`{name}` is moved to the collection's variables"),
                );
            }
            match self.vars.get(&name) {
                Some(first) if *first != value => {
                    // No values: either may be a secret candidate.
                    let message =
                        format!("`{name}` keeps its first value; a later one was dropped");
                    self.note(ReportKind::VariableConflict, item, message);
                }
                Some(_) => {}
                None => {
                    self.vars.insert(name, value);
                }
            }
        }
    }

    /// R20: `event`s joined per kind; disabled ones dropped; unsupported calls
    /// reported once per (item, call).
    fn scripts(&mut self, events: Option<&Value>, item: Option<&str>) -> Scripts {
        let mut pre: Vec<String> = Vec::new();
        let mut post: Vec<String> = Vec::new();
        for event in events.and_then(Value::as_array).into_iter().flatten() {
            let (target, label) = match event.get("listen").and_then(Value::as_str) {
                Some("prerequest") => (&mut pre, "pre-request"),
                Some("test") => (&mut post, "test"),
                _ => continue,
            };
            if event.get("disabled").and_then(Value::as_bool) == Some(true) {
                self.note(
                    ReportKind::DisabledScript,
                    item,
                    format!("a disabled {label} script was dropped"),
                );
                continue;
            }
            let code = match event.pointer("/script/exec") {
                Some(Value::Array(lines)) => {
                    lines.iter().map(text_of).collect::<Vec<_>>().join("\n")
                }
                Some(v) => text_of(v),
                None => String::new(),
            };
            if !code.is_empty() {
                target.push(code);
            }
        }
        let scripts = Scripts {
            pre: pre.join("\n\n"),
            post: post.join("\n\n"),
        };
        let mut seen: Vec<String> = Vec::new();
        for (code, label) in [(&scripts.pre, "pre-request"), (&scripts.post, "test")] {
            for call in zinne_script::analyze(code) {
                if seen.contains(&call.call) {
                    continue;
                }
                self.note(
                    ReportKind::UnsupportedScriptCall,
                    item,
                    format!(
                        "`{}` isn't supported ({label} script, line {})",
                        call.call, call.line
                    ),
                );
                seen.push(call.call);
            }
        }
        scripts
    }

    /// R22 on a request item.
    fn request_settings(&mut self, behavior: Option<&Value>, item: &str) -> RequestSettings {
        let mut settings = RequestSettings::default();
        for (key, value) in behavior.and_then(Value::as_object).into_iter().flatten() {
            match (key.as_str(), value) {
                ("followRedirects", Value::Bool(b)) => settings.follow_redirects = Some(*b),
                ("strictSSL", Value::Bool(false)) => settings.skip_tls_verify = Some(true),
                ("strictSSL", Value::Bool(true)) => {}
                _ => self.note(
                    ReportKind::UnsupportedSetting,
                    Some(item),
                    format!("the `{key}` setting isn't supported"),
                ),
            }
        }
        settings
    }

    /// R22 on a folder or the collection: we have no settings there, so every key is reported.
    fn folder_settings(&mut self, behavior: Option<&Value>, item: Option<&str>) {
        for key in behavior
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .map(|(k, _)| k)
        {
            self.note(
                ReportKind::UnsupportedSetting,
                item,
                format!("the `{key}` setting isn't supported on a folder or collection"),
            );
        }
    }

    /// R23: `{{$name}}`s in `texts` that aren't built-ins, once per name.
    fn unknown_dynamic(&mut self, texts: Vec<&str>, item: Option<&str>) {
        let mut seen: Vec<String> = Vec::new();
        for (_, name) in texts.into_iter().flat_map(var_refs) {
            if name.starts_with('$')
                && !DYNAMIC_NAMES.contains(&name.as_str())
                && !seen.contains(&name)
            {
                self.note(
                    ReportKind::UnknownDynamicVariable,
                    item,
                    format!(
                        "`{{{{{name}}}}}` isn't a built-in dynamic variable; it is kept as written"
                    ),
                );
                seen.push(name);
            }
        }
    }
}

/// `value[key]`, else the legacy `value[legacy]` (Ruling T10a: `events`, `responses`).
fn field_or_legacy<'a>(value: &'a Value, key: &str, legacy: &str) -> Option<&'a Value> {
    value.get(key).or_else(|| value.get(legacy))
}

/// The texts of a request that may hold `{{$name}}`s (R23).
fn request_texts(request: &Request) -> Vec<&str> {
    fn pairs(kvs: &[KeyValue]) -> impl Iterator<Item = &str> {
        kvs.iter()
            .flat_map(|kv| [kv.name.as_str(), kv.value.as_str()])
    }
    let mut texts: Vec<&str> = vec![&request.url];
    texts.extend(pairs(&request.params));
    texts.extend(pairs(&request.path_params));
    texts.extend(pairs(&request.headers));
    match &request.body {
        Body::Json(t) | Body::Text(t) | Body::Xml(t) => texts.push(t),
        Body::GraphQl(g) => texts.extend([g.query.as_str(), &g.variables, &g.operation]),
        Body::FormUrlEncoded(kvs) => texts.extend(pairs(kvs)),
        Body::Multipart(parts) => {
            for p in parts {
                texts.push(&p.name);
                if let PartValue::Text(t) = &p.value {
                    texts.push(t);
                }
            }
        }
        Body::None | Body::File(_) => {}
    }
    texts.extend(auth_texts(&request.auth));
    texts
}

/// The fields of an auth that may hold `{{$name}}`s (R23).
fn auth_texts(auth: &Auth) -> Vec<&str> {
    match auth {
        Auth::Bearer { token } => vec![token],
        Auth::Basic { username, password } | Auth::Digest { username, password } => {
            vec![username, password]
        }
        Auth::AwsSigV4(a) => a.texts().into_iter().map(|s| s.as_str()).collect(),
        Auth::ApiKey { key, value, .. } => vec![key, value],
        Auth::OAuth2(o) => o.texts().into_iter().map(|s| s.as_str()).collect(),
        Auth::Inherit | Auth::None => vec![],
    }
}

/// R15: the URL template, its query params and its path params.
fn map_url(url: Option<&Value>) -> (String, Vec<KeyValue>, Vec<KeyValue>) {
    let (raw, query, variables) = match url {
        Some(Value::Object(o)) => {
            let raw = match o.get("raw") {
                Some(r) if !r.is_null() => text_of(r),
                _ => build_url(o),
            };
            (
                raw,
                o.get("query").and_then(Value::as_array),
                o.get("variable"),
            )
        }
        Some(v) => (text_of(v), None, None),
        None => (String::new(), None, None),
    };
    let cut = raw.find(['?', '#']).unwrap_or(raw.len());
    let template = raw[..cut].to_string();
    let params = match query {
        Some(list) => list
            .iter()
            .filter_map(|q| {
                let name = q.get("key").filter(|k| !k.is_null()).map(text_of)?;
                Some(KeyValue {
                    name,
                    value: q.get("value").map(text_of).unwrap_or_default(),
                    enabled: q.get("disabled").and_then(Value::as_bool) != Some(true),
                })
            })
            .collect(),
        None => {
            let rest = &raw[cut..];
            let query = rest
                .strip_prefix('?')
                .map(|q| q.split('#').next().unwrap_or(""))
                .unwrap_or("");
            url::form_urlencoded::parse(query.as_bytes())
                .map(|(name, value)| KeyValue {
                    name: name.into_owned(),
                    value: value.into_owned(),
                    enabled: true,
                })
                .collect()
        }
    };
    let vars: Vec<KeyValue> = variables
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| {
            let name = non_empty_str(v.get("key").or_else(|| v.get("id")))?;
            Some(KeyValue {
                name,
                value: v.get("value").map(text_of).unwrap_or_default(),
                enabled: true,
            })
        })
        .collect();
    let path_params = path_param_rows(&template, &vars);
    (template, params, path_params)
}

/// A URL from `protocol`, `host`, `port` and `path` when there is no `raw`.
fn build_url(o: &serde_json::Map<String, Value>) -> String {
    let segments = |v: Option<&Value>, sep: &str| -> String {
        match v {
            Some(Value::Array(parts)) => parts
                .iter()
                .map(|p| match p {
                    Value::Object(seg) => seg.get("value").map(text_of).unwrap_or_default(),
                    other => text_of(other),
                })
                .collect::<Vec<_>>()
                .join(sep),
            Some(v) => text_of(v),
            None => String::new(),
        }
    };
    let mut out = String::new();
    if let Some(protocol) = non_empty_str(o.get("protocol")) {
        out.push_str(protocol.trim_end_matches("://"));
        out.push_str("://");
    }
    out.push_str(&segments(o.get("host"), "."));
    if let Some(port) = non_empty_str(o.get("port")) {
        out.push(':');
        out.push_str(&port);
    }
    let path = segments(o.get("path"), "/");
    if !path.is_empty() {
        if !path.starts_with('/') {
            out.push('/');
        }
        out.push_str(&path);
    }
    out
}

/// Headers from a list of `{key, value, disabled}` or a `Name: value` per line string.
fn map_headers(header: Option<&Value>) -> Vec<KeyValue> {
    match header {
        Some(Value::Array(list)) => list
            .iter()
            .filter(|h| h.is_object())
            .map(|h| KeyValue {
                name: h.get("key").map(text_of).unwrap_or_default(),
                value: h.get("value").map(text_of).unwrap_or_default(),
                enabled: h.get("disabled").and_then(Value::as_bool) != Some(true),
            })
            .collect(),
        Some(Value::String(text)) => text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|line| {
                let (name, value) = line.split_once(':').unwrap_or((line, ""));
                KeyValue {
                    name: name.trim().to_string(),
                    value: value.trim().to_string(),
                    enabled: true,
                }
            })
            .collect(),
        _ => Vec::new(),
    }
}
