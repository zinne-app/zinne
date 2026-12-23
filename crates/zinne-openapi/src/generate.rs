//! Requests, environments and auth generated from a loaded spec (§8b, R7,
//! R9, R20). Deterministic: everything follows document order, and no hash
//! container is ever iterated.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Map, Value};
use url::Url;
use zinne_core::collection::RelPath;
use zinne_core::fsops::slugify;
use zinne_core::model::{
    ApiKeyLocation, Auth, Body, KeyValue, Method, Part, PartValue, Request, Source,
};
use zinne_core::path_params::path_param_rows;

use crate::report::{ReportItem, ReportKind};
use crate::sample::sample;
use crate::spec::{DocId, Resolved, Spec};

/// `baseUrl` when the spec has no servers (R9).
pub const DEFAULT_BASE_URL: &str = "http://localhost";
/// The environment created when the spec has no servers (R9).
const DEFAULT_ENVIRONMENT: &str = "default";
/// The title used when `info.title` is missing or blank (R20).
const DEFAULT_TITLE: &str = "api";
/// Generation order of the methods of one path item (R7).
const METHODS: [&str; 8] = [
    "get", "put", "post", "delete", "options", "head", "patch", "trace",
];
/// Names a generated file or folder can't take at the collection root.
const RESERVED_ROOT_STEMS: [&str; 1] = ["collection"];
const RESERVED_ROOT_FOLDERS: [&str; 1] = ["environments"];

#[derive(Clone, Debug, PartialEq)]
pub struct GenEnvironment {
    pub name: String,
    pub base_url: String,
}

/// One operation's request and where it goes in the collection.
#[derive(Clone, Debug, PartialEq)]
pub struct GenOperation {
    /// `operationId`, else `"<METHOD> <path>"` (R7).
    pub key: String,
    pub folder: RelPath,
    /// The operation's first tag.
    pub tag: Option<String>,
    pub stem: String,
    pub request: Request,
}

impl GenOperation {
    /// `<folder>/<stem>.toml`.
    pub fn path(&self) -> RelPath {
        self.folder.join(&format!("{}.toml", self.stem))
    }
}

/// Everything an import or sync needs from a spec.
#[derive(Clone, Debug, PartialEq)]
pub struct Generated {
    pub title: String,
    pub base_url: String,
    pub environments: Vec<GenEnvironment>,
    /// The collection's auth.
    pub auth: Auth,
    /// Variables of the security schemes in use, created as empty secrets.
    pub secret_vars: Vec<String>,
    pub operations: Vec<GenOperation>,
    pub report: Vec<ReportItem>,
}

/// A security scheme we can express, and the variables it uses.
struct Mapped {
    auth: Auth,
    vars: Vec<String>,
}

/// Deterministic: same spec bytes → equal `Generated`.
pub fn generate(spec: &Spec, source_name: &str) -> Generated {
    let mut g = Gen {
        spec,
        report: spec.problems().to_vec(),
        secret_vars: Vec::new(),
    };
    let root = spec.root();
    let title = root
        .pointer("/info/title")
        .and_then(Value::as_str)
        .filter(|t| !t.trim().is_empty())
        .unwrap_or(DEFAULT_TITLE)
        .to_string();
    let environments = g.environments(root.get("servers"));
    let base_url = environments[0].base_url.clone();
    let schemes = g.schemes();
    let top = root.get("security");
    let auth = g.requirement_auth(top, &schemes);
    let operations = g.operations(source_name, top, &schemes);
    if root
        .get("webhooks")
        .and_then(Value::as_object)
        .is_some_and(|w| !w.is_empty())
    {
        g.note(
            ReportKind::Webhooks,
            None,
            "webhooks aren't imported".to_string(),
        );
    }
    Generated {
        title,
        base_url,
        environments,
        auth,
        secret_vars: g.secret_vars,
        operations,
        report: g.report,
    }
}

struct Gen<'a> {
    spec: &'a Spec,
    report: Vec<ReportItem>,
    secret_vars: Vec<String>,
}

impl<'a> Gen<'a> {
    fn note(&mut self, kind: ReportKind, operation: Option<&str>, message: String) {
        self.report.push(ReportItem {
            kind,
            operation: operation.map(str::to_string),
            message,
        });
    }

    fn found(&self, doc: DocId, v: &'a Value) -> Option<(DocId, &'a Value)> {
        match self.spec.resolve(doc, v) {
            Resolved::Found(d, x) => Some((d, x)),
            // Already in `spec.problems()`.
            Resolved::Remote(_) | Resolved::Broken(_) => None,
        }
    }

    /// R9: one environment per server, or `default` when there is none.
    fn environments(&mut self, servers: Option<&Value>) -> Vec<GenEnvironment> {
        let mut envs: Vec<GenEnvironment> = Vec::new();
        for server in servers.and_then(Value::as_array).into_iter().flatten() {
            let Some((_, server)) = self.found(DocId(0), server) else {
                continue;
            };
            let Some(written) = server.get("url").and_then(Value::as_str) else {
                continue;
            };
            let mut url = substitute(written, server.get("variables"));
            let parsed = Url::parse(&url);
            // T10d: `{{baseUrl}}` is followed by a `/`-led path.
            if parsed.is_ok() && url.ends_with('/') {
                url.pop();
            }
            if parsed == Err(url::ParseError::RelativeUrlWithoutBase) {
                self.note(
                    ReportKind::RelativeServer,
                    None,
                    format!("server URL {url} is relative; it is kept as written"),
                );
            }
            let host = parsed.ok().and_then(|u| {
                let host = u.host_str()?.to_string();
                Some(match u.port() {
                    Some(port) => format!("{host}:{port}"),
                    None => host,
                })
            });
            let base = server
                .get("description")
                .and_then(Value::as_str)
                .and_then(slug)
                .or_else(|| host.as_deref().and_then(slug))
                .or_else(|| slug(&url))
                .unwrap_or_else(|| "server".to_string());
            let name = unique(&base, |n| envs.iter().any(|e| e.name == n));
            envs.push(GenEnvironment {
                name,
                base_url: url,
            });
        }
        if envs.is_empty() {
            self.note(
                ReportKind::NoServers,
                None,
                format!("the spec has no servers; baseUrl is {DEFAULT_BASE_URL}"),
            );
            envs.push(GenEnvironment {
                name: DEFAULT_ENVIRONMENT.to_string(),
                base_url: DEFAULT_BASE_URL.to_string(),
            });
        }
        envs
    }

    /// `components.securitySchemes`, in document order; `None` = unsupported.
    fn schemes(&mut self) -> Vec<(&'a str, Option<Mapped>)> {
        let root = self.spec.root();
        let Some(defined) = root
            .pointer("/components/securitySchemes")
            .and_then(Value::as_object)
        else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (key, scheme) in defined {
            let Some((_, scheme)) = self.found(DocId(0), scheme) else {
                continue;
            };
            let field = |f: &str| scheme.get(f).and_then(Value::as_str);
            let var = |name: &str| format!("{{{{{name}}}}}");
            let mapped = match field("type") {
                Some("http") => match field("scheme").map(str::to_ascii_lowercase).as_deref() {
                    Some("bearer") => Some(Mapped {
                        auth: Auth::Bearer {
                            token: var("token"),
                        },
                        vars: vec!["token".to_string()],
                    }),
                    Some("basic") => Some(Mapped {
                        auth: Auth::Basic {
                            username: var("username"),
                            password: var("password"),
                        },
                        vars: vec!["username".to_string(), "password".to_string()],
                    }),
                    Some("digest") => Some(Mapped {
                        auth: Auth::Digest {
                            username: var("username"),
                            password: var("password"),
                        },
                        vars: vec!["username".to_string(), "password".to_string()],
                    }),
                    _ => None,
                },
                Some("apiKey") => {
                    let location = match field("in") {
                        Some("header") => Some(ApiKeyLocation::Header),
                        Some("query") => Some(ApiKeyLocation::Query),
                        Some("cookie") => {
                            self.note(
                                ReportKind::ApiKeyInCookie,
                                None,
                                format!(
                                    "security scheme `{key}`: API keys in cookies aren't supported"
                                ),
                            );
                            None
                        }
                        _ => None,
                    };
                    match (location, field("name")) {
                        (Some(location), Some(name)) => Some(Mapped {
                            auth: Auth::ApiKey {
                                key: name.to_string(),
                                value: var(key),
                                location,
                            },
                            vars: vec![key.clone()],
                        }),
                        _ => None,
                    }
                }
                Some("oauth2") => {
                    self.note(
                        ReportKind::OAuth2,
                        None,
                        format!("security scheme `{key}`: OAuth2 isn't supported"),
                    );
                    None
                }
                Some("openIdConnect") => {
                    self.note(
                        ReportKind::OpenIdConnect,
                        None,
                        format!("security scheme `{key}`: OpenID Connect isn't supported"),
                    );
                    None
                }
                _ => None,
            };
            out.push((key.as_str(), mapped));
        }
        out
    }

    /// The first supported scheme of the first requirement of `security`,
    /// else `Auth::None`; records its variables as secrets.
    fn requirement_auth(
        &mut self,
        security: Option<&Value>,
        schemes: &[(&str, Option<Mapped>)],
    ) -> Auth {
        let first = security
            .and_then(Value::as_array)
            .and_then(|r| r.first())
            .and_then(Value::as_object);
        let mapped = first.into_iter().flat_map(Map::keys).find_map(|name| {
            schemes
                .iter()
                .find(|(k, _)| k == name)
                .and_then(|(_, m)| m.as_ref())
        });
        let Some(mapped) = mapped else {
            return Auth::None;
        };
        for var in &mapped.vars {
            if !self.secret_vars.contains(var) {
                self.secret_vars.push(var.clone());
            }
        }
        mapped.auth.clone()
    }

    /// Paths in document order, then the R7 method order.
    fn operations(
        &mut self,
        source_name: &str,
        top: Option<&Value>,
        schemes: &[(&str, Option<Mapped>)],
    ) -> Vec<GenOperation> {
        let mut out = Vec::new();
        // operationIds already used as keys (T10e).
        let mut ids: Vec<&str> = Vec::new();
        // Stems taken so far, per folder.
        let mut taken: BTreeMap<String, Vec<String>> = BTreeMap::new();
        taken.insert(
            String::new(),
            RESERVED_ROOT_STEMS.iter().map(|s| s.to_string()).collect(),
        );
        let Some(paths) = self.spec.root().get("paths").and_then(Value::as_object) else {
            return out;
        };
        for (path, item) in paths {
            let Some((doc, item)) = self.found(DocId(0), item) else {
                continue;
            };
            for method in METHODS {
                let Some(op) = item.get(method).filter(|o| o.is_object()) else {
                    continue;
                };
                let upper = method.to_ascii_uppercase();
                let fallback = format!("{upper} {path}");
                let text = |f: &str| {
                    op.get(f)
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                };
                let operation_id = text("operationId");
                // A repeated operationId (invalid, but seen) keys by method and path.
                let key = match operation_id.filter(|id| !ids.contains(id)) {
                    Some(id) => {
                        ids.push(id);
                        id.to_string()
                    }
                    None => fallback.clone(),
                };
                let name = text("summary")
                    .or(operation_id)
                    .map_or(fallback, str::to_string);
                let tag = op
                    .get("tags")
                    .and_then(Value::as_array)
                    .and_then(|t| t.first())
                    .and_then(Value::as_str)
                    .filter(|t| !t.trim().is_empty())
                    .map(str::to_string);
                let folder = match &tag {
                    Some(t) => {
                        let slug = slugify(t);
                        let reserved = |s: &str| RESERVED_ROOT_FOLDERS.contains(&s);
                        RelPath::root().join(&unique(&slug, reserved))
                    }
                    None => RelPath::root(),
                };
                let stems = taken.entry(folder.as_str().to_string()).or_default();
                let stem = unique(&slugify(operation_id.unwrap_or(&name)), |s| {
                    stems.iter().any(|t| t == s)
                });
                stems.push(stem.clone());

                let (params, mut headers, path_vals) = self.parameters(&key, doc, item, op);
                let body = match op.get("requestBody") {
                    Some(rb) => self.body(&key, doc, rb, &mut headers),
                    None => Body::None,
                };
                let auth = match op.get("security") {
                    None => Auth::Inherit,
                    Some(s) if Some(s) == top => Auth::Inherit,
                    Some(s) => self.requirement_auth(Some(s), schemes),
                };
                if op
                    .get("callbacks")
                    .and_then(Value::as_object)
                    .is_some_and(|c| !c.is_empty())
                {
                    self.note(
                        ReportKind::Callbacks,
                        Some(&key),
                        "callbacks aren't imported".to_string(),
                    );
                }
                let url = format!("{{{{baseUrl}}}}{}", template(path));
                let request = Request {
                    name,
                    method: Method::from_name(&upper),
                    path_params: path_param_rows(&url, &path_vals),
                    url,
                    params,
                    headers,
                    auth,
                    body,
                    source: Some(Source {
                        openapi: source_name.to_string(),
                        operation: key.clone(),
                    }),
                    ..Request::default()
                };
                out.push(GenOperation {
                    key,
                    folder,
                    tag,
                    stem,
                    request,
                });
            }
        }
        out
    }

    /// Query params, headers and path params, in that order. Path-item parameters come first, each
    /// replaced in place by an operation parameter with the same
    /// `(name, in)`; the operation's other parameters follow.
    fn parameters(
        &mut self,
        key: &str,
        doc: DocId,
        item: &'a Value,
        op: &'a Value,
    ) -> (Vec<KeyValue>, Vec<KeyValue>, Vec<KeyValue>) {
        let resolved = |v: Option<&'a Value>| -> Vec<(DocId, &'a Value)> {
            v.and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|p| self.found(doc, p))
                .collect()
        };
        let id = |p: &Value| {
            (
                p.get("name").and_then(Value::as_str).map(str::to_string),
                p.get("in").and_then(Value::as_str).map(str::to_string),
            )
        };
        let mut merged = resolved(item.get("parameters"));
        for p in resolved(op.get("parameters")) {
            match merged.iter_mut().find(|q| id(q.1) == id(p.1)) {
                Some(slot) => *slot = p,
                None => merged.push(p),
            }
        }

        let (mut params, mut headers, mut path) = (Vec::new(), Vec::new(), Vec::new());
        for (pdoc, p) in merged {
            let (Some(name), Some(location)) = id(p) else {
                continue;
            };
            let target = match location.as_str() {
                "query" => &mut params,
                "path" => &mut path,
                // OpenAPI: these header parameters are ignored.
                "header"
                    if ["accept", "content-type", "authorization"]
                        .contains(&name.to_ascii_lowercase().as_str()) =>
                {
                    continue;
                }
                "header" => &mut headers,
                "cookie" => {
                    self.note(
                        ReportKind::CookieParam,
                        Some(key),
                        format!("cookie parameter `{name}` isn't imported"),
                    );
                    continue;
                }
                _ => continue,
            };
            let value = self.param_value(key, pdoc, p);
            target.push(KeyValue {
                name,
                value,
                enabled: p.get("required").and_then(Value::as_bool) == Some(true),
            });
        }
        (params, headers, path)
    }

    /// `example`, then the first `examples` value, then the schema's
    /// `example`/`default`, else `""`.
    fn param_value(&mut self, key: &str, doc: DocId, p: &'a Value) -> String {
        if let Some(x) = p.get("example") {
            return text(x);
        }
        if let Some(x) = self.first_example(key, doc, p) {
            return text(x);
        }
        p.get("schema")
            .and_then(|s| self.found(doc, s))
            .and_then(|(_, s)| s.get("example").or_else(|| s.get("default")))
            .map(text)
            .unwrap_or_default()
    }

    /// The `value` of the first entry of `holder.examples`; an
    /// `externalValue` is reported and gives `None`.
    fn first_example(&mut self, key: &str, doc: DocId, holder: &'a Value) -> Option<&'a Value> {
        let first = holder
            .get("examples")
            .and_then(Value::as_object)?
            .values()
            .next()?;
        let (_, example) = self.found(doc, first)?;
        if let Some(v) = example.get("value") {
            return Some(v);
        }
        if let Some(external) = example.get("externalValue").and_then(Value::as_str) {
            self.note(
                ReportKind::ExternalExample,
                Some(key),
                format!("external example {external} isn't fetched"),
            );
        }
        None
    }

    /// The body for `requestBody` (in `doc`); adds a Content-Type header
    /// when the body type wouldn't send the media type itself.
    fn body(
        &mut self,
        key: &str,
        doc: DocId,
        request_body: &'a Value,
        headers: &mut Vec<KeyValue>,
    ) -> Body {
        let Some((doc, rb)) = self.found(doc, request_body) else {
            return Body::None;
        };
        let Some(content) = rb.get("content").and_then(Value::as_object) else {
            return Body::None;
        };
        let essence = |m: &str| {
            m.split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase()
        };
        let Some((media_type, media)) = content
            .iter()
            .find(|(m, _)| essence(m) == "application/json")
            .or_else(|| content.iter().find(|(m, _)| essence(m).ends_with("+json")))
            .or_else(|| content.iter().next())
        else {
            return Body::None;
        };
        let kind = essence(media_type);
        let (body, default_type) = if kind == "application/x-www-form-urlencoded" {
            let fields = self
                .fields(doc, media)
                .into_iter()
                .map(|(name, value, _, enabled)| KeyValue {
                    name,
                    value,
                    enabled,
                })
                .collect();
            (Body::FormUrlEncoded(fields), Some(kind.as_str()))
        } else if kind == "multipart/form-data" {
            let parts = self
                .fields(doc, media)
                .into_iter()
                .map(|(name, value, binary, enabled)| Part {
                    name,
                    value: if binary {
                        PartValue::File(PathBuf::new())
                    } else {
                        PartValue::Text(value)
                    },
                    enabled,
                })
                .collect();
            (Body::Multipart(parts), Some(kind.as_str()))
        } else if kind.ends_with("/json") || kind.ends_with("+json") {
            let value = match media.get("example") {
                Some(x) => Some(x.clone()),
                None => match self.first_example(key, doc, media) {
                    Some(x) => Some(x.clone()),
                    None => media.get("schema").map(|schema| {
                        let (value, gaps) = sample(self.spec, doc, schema);
                        for gap in gaps {
                            self.note(
                                ReportKind::NoSample,
                                Some(key),
                                format!("no body sample for {gap}"),
                            );
                        }
                        value
                    }),
                },
            };
            let json = value
                .map(|v| match v {
                    // JSON text written as a string example.
                    Value::String(s) => match serde_json::from_str::<Value>(&s) {
                        Ok(parsed) if parsed.is_object() || parsed.is_array() => parsed,
                        _ => Value::String(s),
                    },
                    v => v,
                })
                .map(|v| serde_json::to_string_pretty(&v).expect("a Value always serializes"))
                .unwrap_or_default();
            (Body::Json(json), Some("application/json"))
        } else if kind.contains("xml") {
            (
                Body::Xml(self.example_text(key, doc, media)),
                Some("application/xml"),
            )
        } else if kind.starts_with("text/") {
            (
                Body::Text(self.example_text(key, doc, media)),
                Some("text/plain"),
            )
        } else {
            (Body::File(PathBuf::new()), None)
        };
        // Form and multipart send their own type (multipart needs its
        // boundary), whatever parameters the media key has; a wildcard
        // isn't a type to send.
        let sends_own = matches!(body, Body::FormUrlEncoded(_) | Body::Multipart(_));
        if !sends_own
            && !kind.contains('*')
            && default_type != Some(media_type.trim().to_ascii_lowercase().as_str())
        {
            headers.push(KeyValue {
                name: "Content-Type".to_string(),
                value: media_type.clone(),
                enabled: true,
            });
        }
        body
    }

    /// The media `example` or first `examples` value as text, else `""`.
    fn example_text(&mut self, key: &str, doc: DocId, media: &'a Value) -> String {
        match media.get("example") {
            Some(x) => text(x),
            None => self
                .first_example(key, doc, media)
                .map(text)
                .unwrap_or_default(),
        }
    }

    /// Form fields from the schema's properties: (name, value, is binary,
    /// is required).
    fn fields(&self, doc: DocId, media: &'a Value) -> Vec<(String, String, bool, bool)> {
        let Some((doc, schema)) = media.get("schema").and_then(|s| self.found(doc, s)) else {
            return Vec::new();
        };
        let required: Vec<&str> = schema
            .get("required")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
            return Vec::new();
        };
        properties
            .iter()
            .map(|(name, prop)| {
                let prop = self.found(doc, prop).map(|(_, p)| p);
                let value = prop
                    .and_then(|p| {
                        p.get("example")
                            .or_else(|| p.get("default"))
                            .or_else(|| p.pointer("/enum/0"))
                    })
                    .map(text)
                    .unwrap_or_default();
                let binary =
                    prop.and_then(|p| p.get("format")).and_then(Value::as_str) == Some("binary");
                (
                    name.clone(),
                    value,
                    binary,
                    required.contains(&name.as_str()),
                )
            })
            .collect()
    }
}

/// A parameter-style text value: scalars as text, arrays of scalars
/// comma-joined, anything else compact JSON.
fn text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Array(a) if a.iter().all(|x| !x.is_array() && !x.is_object()) => {
            a.iter().map(text).collect::<Vec<_>>().join(",")
        }
        _ => serde_json::to_string(v).expect("a Value always serializes"),
    }
}

/// `slugify(s)`, or `None` when `s` has nothing to slug.
pub(crate) fn slug(s: &str) -> Option<String> {
    s.chars()
        .any(|c| c.is_ascii_alphanumeric())
        .then(|| slugify(s))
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

/// `/pets/{petId}` → `/pets/:petId` when the name starts a segment, is a
/// valid path-param name and isn't followed by more name characters;
/// otherwise `{name}` → `{{name}}` (a variable).
fn template(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 8);
    let mut rest = path;
    while let Some(open) = rest.find('{') {
        let Some(close) = rest[open..].find('}').map(|c| open + c) else {
            break;
        };
        let name = &rest[open + 1..close];
        out.push_str(&rest[..open]);
        let after = rest[close + 1..].chars().next();
        if name.is_empty() || name.contains('{') {
            out.push_str(&rest[open..=close]);
        } else if out.ends_with('/')
            && is_param_name(name)
            && !after.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            out.push(':');
            out.push_str(name);
        } else {
            out.push_str("{{");
            out.push_str(name);
            out.push_str("}}");
        }
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    out
}

/// `[A-Za-z_][A-Za-z0-9_]*`, the path-param name grammar.
fn is_param_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Server variables replaced by their `default` (else the first `enum`
/// value); unknown names stay as written.
fn substitute(url: &str, variables: Option<&Value>) -> String {
    let mut out = String::with_capacity(url.len());
    let mut rest = url;
    while let Some(open) = rest.find('{') {
        let Some(close) = rest[open..].find('}').map(|c| open + c) else {
            break;
        };
        let name = &rest[open + 1..close];
        out.push_str(&rest[..open]);
        let var = variables.and_then(|v| v.get(name));
        let value = var
            .and_then(|v| v.get("default"))
            .or_else(|| var.and_then(|v| v.pointer("/enum/0")))
            .filter(|v| !v.is_array() && !v.is_object() && !v.is_null());
        match value {
            Some(v) => out.push_str(&text(v)),
            None => out.push_str(&rest[open..=close]),
        }
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    out
}
