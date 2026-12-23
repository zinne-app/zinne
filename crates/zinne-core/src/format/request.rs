//! Request file (TOML) <-> `Request`. The private serde structs below define the
//! canonical key names and order once; parsing and writing both go through them.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use toml_edit::{DocumentMut, Item, TableLike, Value};

use super::kv::{KvTable, from_tables, to_tables};
use super::write::{Schema, reconcile, to_document};
use crate::error::FormatError;
use crate::model::*;

fn yes() -> bool {
    true
}

fn is_true(b: &bool) -> bool {
    *b
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct FileRequest {
    pub name: String,
    pub method: Option<String>,
    pub url: String,
    #[serde(skip_serializing_if = "KvTable::is_empty")]
    pub params: KvTable,
    #[serde(skip_serializing_if = "KvTable::is_empty")]
    pub params_disabled: KvTable,
    #[serde(skip_serializing_if = "KvTable::is_empty")]
    pub path_params: KvTable,
    #[serde(skip_serializing_if = "KvTable::is_empty")]
    pub headers: KvTable,
    #[serde(skip_serializing_if = "KvTable::is_empty")]
    pub headers_disabled: KvTable,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth: Option<FileAuth>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<FileBody>,
    #[serde(skip_serializing_if = "FileGrpc::is_empty")]
    pub grpc: FileGrpc,
    #[serde(rename = "message", skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<FileMessage>,
    #[serde(rename = "assert", skip_serializing_if = "Vec::is_empty")]
    pub asserts: Vec<FileAssert>,
    #[serde(rename = "capture", skip_serializing_if = "Vec::is_empty")]
    pub captures: Vec<FileCapture>,
    #[serde(rename = "script", skip_serializing_if = "FileScripts::is_empty")]
    pub scripts: FileScripts,
    #[serde(skip_serializing_if = "FileSettings::is_empty")]
    pub settings: FileSettings,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<FileSource>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct FileAuth {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grant: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_auth: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redirect_uri: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pkce: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub access_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secret_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    #[serde(rename = "in", skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct FileBody {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variables: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "KvTable::is_empty")]
    pub fields: KvTable,
    #[serde(skip_serializing_if = "KvTable::is_empty")]
    pub fields_disabled: KvTable,
    #[serde(rename = "part", skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<FilePart>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct FilePart {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub enabled: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct FileGrpc {
    pub method: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub protos: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub import_paths: Vec<String>,
}

impl FileGrpc {
    fn is_empty(&self) -> bool {
        self.method.is_empty() && self.protos.is_empty() && self.import_paths.is_empty()
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct FileMessage {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub content: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct FileAssert {
    pub expr: String,
    pub op: FileAssertOp,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<serde_json::Value>,
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum FileAssertOp {
    Eq,
    Neq,
    Gt,
    Lt,
    Contains,
    Matches,
    Exists,
    #[serde(rename = "isType")]
    IsType,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct FileCapture {
    pub var: String,
    pub from: String,
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub enabled: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct FileScripts {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub pre: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub post: String,
}

impl FileScripts {
    pub(crate) fn into_model(self) -> Scripts {
        Scripts {
            pre: self.pre,
            post: self.post,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.pre.is_empty() && self.post.is_empty()
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct FileSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub follow_redirects: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skip_tls_verify: Option<bool>,
}

impl FileSettings {
    fn is_empty(&self) -> bool {
        self.timeout_ms.is_none()
            && self.follow_redirects.is_none()
            && self.skip_tls_verify.is_none()
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct FileSource {
    pub openapi: String,
    pub operation: String,
}

/// Parse a request file. Missing sections take defaults; unknown keys are ignored.
pub fn parse_request(text: &str) -> Result<Request, FormatError> {
    let file: FileRequest = from_toml(text)?;
    file.into_model()
}

/// Deserialize TOML text, reporting the 1-based line of a syntax or type error.
pub(crate) fn from_toml<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, FormatError> {
    toml::from_str(text).map_err(|e| FormatError {
        line: e
            .span()
            .map(|s| text[..s.start.min(text.len())].matches('\n').count() + 1),
        message: e.message().to_string(),
    })
}

impl FileRequest {
    fn into_model(self) -> Result<Request, FormatError> {
        Ok(Request {
            name: self.name,
            method: self
                .method
                .as_deref()
                .map(Method::from_name)
                .unwrap_or_default(),
            url: self.url,
            params: from_tables(self.params, self.params_disabled),
            path_params: from_tables(self.path_params, KvTable::new()),
            headers: from_tables(self.headers, self.headers_disabled),
            auth: self
                .auth
                .map(FileAuth::into_model)
                .transpose()?
                .unwrap_or_default(),
            body: self
                .body
                .map(FileBody::into_model)
                .transpose()?
                .unwrap_or_default(),
            grpc: Grpc {
                method: self.grpc.method,
                protos: self.grpc.protos,
                import_paths: self.grpc.import_paths,
            },
            messages: self
                .messages
                .into_iter()
                .map(FileMessage::into_model)
                .collect::<Result<_, _>>()?,
            asserts: self
                .asserts
                .into_iter()
                .map(FileAssert::into_model)
                .collect(),
            captures: self
                .captures
                .into_iter()
                .map(|c| Capture {
                    var: c.var,
                    from: c.from,
                    enabled: c.enabled,
                })
                .collect(),
            scripts: Scripts {
                pre: self.scripts.pre,
                post: self.scripts.post,
            },
            settings: RequestSettings {
                timeout_ms: self.settings.timeout_ms,
                follow_redirects: self.settings.follow_redirects,
                skip_tls_verify: self.settings.skip_tls_verify,
            },
            source: self.source.map(|s| Source {
                openapi: s.openapi,
                operation: s.operation,
            }),
        })
    }
}

impl FileAuth {
    pub(crate) fn into_model(self) -> Result<Auth, FormatError> {
        let s = |v: Option<String>| v.unwrap_or_default();
        Ok(match self.kind.as_str() {
            "" | "inherit" => Auth::Inherit,
            "none" => Auth::None,
            "bearer" => Auth::Bearer {
                token: s(self.token),
            },
            "basic" => Auth::Basic {
                username: s(self.username),
                password: s(self.password),
            },
            "apikey" => Auth::ApiKey {
                key: s(self.key),
                value: s(self.value),
                location: match self.location.as_deref() {
                    None | Some("header") => ApiKeyLocation::Header,
                    Some("query") => ApiKeyLocation::Query,
                    Some(other) => {
                        return Err(FormatError::new(format!(
                            "unknown apikey location `{other}`"
                        )));
                    }
                },
            },
            "oauth2" => {
                let grant = match self.grant.as_deref() {
                    None | Some("") | Some("client_credentials") => OAuth2Grant::ClientCredentials,
                    Some("authorization_code") => OAuth2Grant::AuthorizationCode {
                        auth_url: s(self.auth_url),
                        redirect_uri: s(self.redirect_uri),
                        pkce: self.pkce.unwrap_or(true),
                    },
                    Some("password") => OAuth2Grant::Password {
                        username: s(self.username),
                        password: s(self.password),
                    },
                    Some(other) => {
                        return Err(FormatError::new(format!(
                            "unsupported oauth2 grant `{other}`"
                        )));
                    }
                };
                Auth::OAuth2(OAuth2 {
                    grant,
                    token_url: s(self.token_url),
                    client_id: s(self.client_id),
                    client_secret: s(self.client_secret),
                    scope: s(self.scope),
                    client_auth: match self.client_auth.as_deref() {
                        None | Some("basic") => ClientAuth::Basic,
                        Some("body") => ClientAuth::Body,
                        Some(other) => {
                            return Err(FormatError::new(format!(
                                "unknown oauth2 client_auth `{other}`"
                            )));
                        }
                    },
                })
            }
            "digest" => Auth::Digest {
                username: s(self.username),
                password: s(self.password),
            },
            "aws-sigv4" => Auth::AwsSigV4(AwsSigV4 {
                access_key: s(self.access_key),
                secret_key: s(self.secret_key),
                session_token: s(self.session_token),
                region: s(self.region),
                service: s(self.service),
            }),
            other => return Err(FormatError::new(format!("unknown auth type `{other}`"))),
        })
    }
}

impl FileBody {
    fn into_model(self) -> Result<Body, FormatError> {
        let content = self.content.unwrap_or_default();
        Ok(match self.kind.as_str() {
            "" | "none" => Body::None,
            "json" => Body::Json(content),
            "text" => Body::Text(content),
            "xml" => Body::Xml(content),
            "graphql" => Body::GraphQl(Box::new(GraphQl {
                query: self.query.unwrap_or_default(),
                variables: self.variables.unwrap_or_default(),
                operation: self.operation.unwrap_or_default(),
                connection: self.connection.unwrap_or_default(),
            })),
            "form-urlencoded" => {
                Body::FormUrlEncoded(from_tables(self.fields, self.fields_disabled))
            }
            "multipart" => Body::Multipart(
                self.parts
                    .into_iter()
                    .map(|p| Part {
                        name: p.name,
                        value: match p.file {
                            Some(f) => PartValue::File(PathBuf::from(f)),
                            None => PartValue::Text(p.value.unwrap_or_default()),
                        },
                        enabled: p.enabled,
                    })
                    .collect(),
            ),
            "file" => Body::File(PathBuf::from(self.path.unwrap_or_default())),
            other => return Err(FormatError::new(format!("unknown body type `{other}`"))),
        })
    }
}

impl FileMessage {
    fn into_model(self) -> Result<Message, FormatError> {
        let kind = match self.kind.as_str() {
            "" => MessageKind::Text,
            id => MessageKind::from_id(id)
                .ok_or_else(|| FormatError::new(format!("unknown message type `{id}`")))?,
        };
        Ok(Message {
            name: self.name,
            kind,
            content: self.content,
        })
    }
}

impl FileAssert {
    fn into_model(self) -> Assert {
        Assert {
            expr: self.expr,
            op: match self.op {
                FileAssertOp::Eq => AssertOp::Eq,
                FileAssertOp::Neq => AssertOp::Neq,
                FileAssertOp::Gt => AssertOp::Gt,
                FileAssertOp::Lt => AssertOp::Lt,
                FileAssertOp::Contains => AssertOp::Contains,
                FileAssertOp::Matches => AssertOp::Matches,
                FileAssertOp::Exists => AssertOp::Exists,
                FileAssertOp::IsType => AssertOp::IsType,
            },
            value: self.value,
            enabled: self.enabled,
        }
    }
}

/// Write a request file. With `existing`, only what changed semantically is
/// rewritten (see [`reconcile`]); without it, the canonical layout is produced.
///
/// Callers must pass `existing` text that parses as TOML: unparseable text is
/// replaced by the canonical layout, losing its content. `Collection::save_request`
/// checks this and refuses to save over a malformed file.
pub fn write_request(req: &Request, existing: Option<&str>) -> String {
    let fresh = to_document(&FileRequest::from_model(req));
    match existing.and_then(|text| text.parse::<DocumentMut>().ok()) {
        Some(mut doc) => {
            reconcile(&mut doc, &fresh, &RequestSchema);
            doc.to_string()
        }
        None => fresh.to_string(),
    }
}

impl FileRequest {
    fn from_model(r: &Request) -> Self {
        let (params, params_disabled) = to_tables(&r.params);
        let (headers, headers_disabled) = to_tables(&r.headers);
        FileRequest {
            name: r.name.clone(),
            method: Some(r.method.as_str().to_string()),
            url: r.url.clone(),
            params,
            params_disabled,
            path_params: to_tables(&r.path_params).0,
            headers,
            headers_disabled,
            auth: FileAuth::from_model(&r.auth),
            body: FileBody::from_model(&r.body),
            grpc: FileGrpc {
                method: r.grpc.method.clone(),
                protos: r.grpc.protos.clone(),
                import_paths: r.grpc.import_paths.clone(),
            },
            messages: r
                .messages
                .iter()
                .map(|m| FileMessage {
                    name: m.name.clone(),
                    kind: m.kind.id().to_string(),
                    content: m.content.clone(),
                })
                .collect(),
            asserts: r.asserts.iter().map(FileAssert::from_model).collect(),
            captures: r
                .captures
                .iter()
                .map(|c| FileCapture {
                    var: c.var.clone(),
                    from: c.from.clone(),
                    enabled: c.enabled,
                })
                .collect(),
            scripts: FileScripts {
                pre: r.scripts.pre.clone(),
                post: r.scripts.post.clone(),
            },
            settings: FileSettings {
                timeout_ms: r.settings.timeout_ms,
                follow_redirects: r.settings.follow_redirects,
                skip_tls_verify: r.settings.skip_tls_verify,
            },
            source: r.source.as_ref().map(|s| FileSource {
                openapi: s.openapi.clone(),
                operation: s.operation.clone(),
            }),
        }
    }
}

impl FileAuth {
    pub(crate) fn from_model(a: &Auth) -> Option<Self> {
        let kind = |k: &str| FileAuth {
            kind: k.to_string(),
            ..Default::default()
        };
        Some(match a {
            Auth::Inherit => return None,
            Auth::None => kind("none"),
            Auth::Bearer { token } => FileAuth {
                token: Some(token.clone()),
                ..kind("bearer")
            },
            Auth::Basic { username, password } => FileAuth {
                username: Some(username.clone()),
                password: Some(password.clone()),
                ..kind("basic")
            },
            Auth::ApiKey {
                key,
                value,
                location,
            } => FileAuth {
                key: Some(key.clone()),
                value: Some(value.clone()),
                location: Some(
                    match location {
                        ApiKeyLocation::Header => "header",
                        ApiKeyLocation::Query => "query",
                    }
                    .to_string(),
                ),
                ..kind("apikey")
            },
            Auth::OAuth2(o) => FileAuth {
                grant: Some(o.grant.id().to_string()),
                auth_url: match &o.grant {
                    OAuth2Grant::AuthorizationCode { auth_url, .. } => Some(auth_url.clone()),
                    _ => None,
                },
                redirect_uri: match &o.grant {
                    OAuth2Grant::AuthorizationCode { redirect_uri, .. } => {
                        Some(redirect_uri.clone())
                    }
                    _ => None,
                },
                pkce: match &o.grant {
                    OAuth2Grant::AuthorizationCode { pkce: false, .. } => Some(false),
                    _ => None,
                },
                username: match &o.grant {
                    OAuth2Grant::Password { username, .. } => Some(username.clone()),
                    _ => None,
                },
                password: match &o.grant {
                    OAuth2Grant::Password { password, .. } => Some(password.clone()),
                    _ => None,
                },
                token_url: Some(o.token_url.clone()),
                client_id: Some(o.client_id.clone()),
                client_secret: Some(o.client_secret.clone()),
                // Optional keys stay out of the file at their defaults.
                scope: (!o.scope.is_empty()).then(|| o.scope.clone()),
                client_auth: (o.client_auth == ClientAuth::Body).then(|| "body".to_string()),
                ..kind("oauth2")
            },
            Auth::Digest { username, password } => FileAuth {
                username: Some(username.clone()),
                password: Some(password.clone()),
                ..kind("digest")
            },
            Auth::AwsSigV4(a) => FileAuth {
                access_key: Some(a.access_key.clone()),
                secret_key: Some(a.secret_key.clone()),
                // Stays out of the file when there is none.
                session_token: (!a.session_token.is_empty()).then(|| a.session_token.clone()),
                region: Some(a.region.clone()),
                service: Some(a.service.clone()),
                ..kind("aws-sigv4")
            },
        })
    }
}

impl FileBody {
    fn from_model(b: &Body) -> Option<Self> {
        let kind = |k: &str| FileBody {
            kind: k.to_string(),
            ..Default::default()
        };
        let content = |k: &str, c: &String| FileBody {
            content: Some(c.clone()),
            ..kind(k)
        };
        Some(match b {
            Body::None => return None,
            Body::Json(c) => content("json", c),
            Body::Text(c) => content("text", c),
            Body::Xml(c) => content("xml", c),
            Body::GraphQl(g) => FileBody {
                query: Some(g.query.clone()),
                // Optional keys stay out of the file at their defaults.
                variables: (!g.variables.is_empty()).then(|| g.variables.clone()),
                operation: (!g.operation.is_empty()).then(|| g.operation.clone()),
                connection: (!g.connection.is_empty()).then(|| g.connection.clone()),
                ..kind("graphql")
            },
            Body::FormUrlEncoded(fields) => {
                let (fields, fields_disabled) = to_tables(fields);
                FileBody {
                    fields,
                    fields_disabled,
                    ..kind("form-urlencoded")
                }
            }
            Body::Multipart(parts) => FileBody {
                parts: parts
                    .iter()
                    .map(|p| {
                        let (value, file) = match &p.value {
                            PartValue::Text(t) => (Some(t.clone()), None),
                            PartValue::File(f) => (None, Some(f.to_string_lossy().into_owned())),
                        };
                        FilePart {
                            name: p.name.clone(),
                            value,
                            file,
                            enabled: p.enabled,
                        }
                    })
                    .collect(),
                ..kind("multipart")
            },
            Body::File(path) => FileBody {
                path: Some(path.to_string_lossy().into_owned()),
                ..kind("file")
            },
        })
    }
}

impl FileAssert {
    fn from_model(a: &Assert) -> Self {
        FileAssert {
            expr: a.expr.clone(),
            op: match a.op {
                AssertOp::Eq => FileAssertOp::Eq,
                AssertOp::Neq => FileAssertOp::Neq,
                AssertOp::Gt => FileAssertOp::Gt,
                AssertOp::Lt => FileAssertOp::Lt,
                AssertOp::Contains => FileAssertOp::Contains,
                AssertOp::Matches => FileAssertOp::Matches,
                AssertOp::Exists => FileAssertOp::Exists,
                AssertOp::IsType => FileAssertOp::IsType,
            },
            value: a.value.clone().and_then(toml_safe_json),
            enabled: a.enabled,
        }
    }
}

/// TOML has no null and only signed 64-bit integers: drop nulls and widen
/// out-of-range integers to floats so serialization cannot fail.
fn toml_safe_json(v: serde_json::Value) -> Option<serde_json::Value> {
    use serde_json::Value as J;
    Some(match v {
        J::Null => return None,
        J::Number(n) if n.as_i64().is_none() && n.as_u64().is_some() => {
            J::from(n.as_f64().unwrap_or_default())
        }
        J::Array(a) => J::Array(a.into_iter().filter_map(toml_safe_json).collect()),
        J::Object(o) => J::Object(
            o.into_iter()
                .filter_map(|(k, v)| Some((k, toml_safe_json(v)?)))
                .collect(),
        ),
        other => other,
    })
}

/// Which request-file keys the model owns, and which values mean "absent".
pub(crate) struct RequestSchema;

const OWNED_ROOT: &[&str] = &[
    "name",
    "method",
    "url",
    "params",
    "params_disabled",
    "path_params",
    "headers",
    "headers_disabled",
    "auth",
    "body",
    "grpc",
    "message",
    "assert",
    "capture",
    "script",
    "settings",
    "source",
];

/// Keys of the fixed-shape tables; `None` for data tables (params, headers,
/// form fields, assert values) where every key is an entry.
fn struct_keys(path: &[&str]) -> Option<&'static [&'static str]> {
    Some(match path {
        [] => OWNED_ROOT,
        ["auth"] => &[
            "type",
            "token",
            "username",
            "password",
            "key",
            "value",
            "in",
            "grant",
            "token_url",
            "client_id",
            "client_secret",
            "scope",
            "client_auth",
            "auth_url",
            "redirect_uri",
            "pkce",
            "access_key",
            "secret_key",
            "session_token",
            "region",
            "service",
        ],
        ["body"] => &[
            "type",
            "content",
            "query",
            "variables",
            "operation",
            "connection",
            "path",
            "fields",
            "fields_disabled",
            "part",
        ],
        ["body", "part"] => &["name", "value", "file", "enabled"],
        ["grpc"] => &["method", "protos", "import_paths"],
        ["message"] => &["name", "type", "content"],
        ["assert"] => &["expr", "op", "value", "enabled"],
        ["capture"] => &["var", "from", "enabled"],
        ["script"] => &["pre", "post"],
        ["settings"] => &["timeout_ms", "follow_redirects", "skip_tls_verify"],
        ["source"] => &["openapi", "operation"],
        _ => return None,
    })
}

impl Schema for RequestSchema {
    fn owns(&self, path: &[&str], key: &str) -> bool {
        struct_keys(path).is_none_or(|keys| keys.contains(&key))
    }

    fn ordered(&self, path: &[&str]) -> bool {
        matches!(
            path,
            ["params" | "params_disabled" | "path_params" | "headers" | "headers_disabled"]
                | ["body", "fields" | "fields_disabled"]
        )
    }

    fn ignored(&self, path: &[&str], key: &str, table: &dyn TableLike) -> bool {
        let kind = table.get("type").and_then(Item::as_str).unwrap_or_default();
        let used: &[&str] = match (path, kind) {
            (["auth"], "bearer") => &["token"],
            (["auth"], "basic" | "digest") => &["username", "password"],
            (["auth"], "aws-sigv4") => &[
                "access_key",
                "secret_key",
                "session_token",
                "region",
                "service",
            ],
            (["auth"], "apikey") => &["key", "value", "in"],
            (["auth"], "oauth2") => {
                match table
                    .get("grant")
                    .and_then(Item::as_str)
                    .unwrap_or_default()
                {
                    "authorization_code" => &[
                        "grant",
                        "token_url",
                        "client_id",
                        "client_secret",
                        "scope",
                        "client_auth",
                        "auth_url",
                        "redirect_uri",
                        "pkce",
                    ],
                    "password" => &[
                        "grant",
                        "token_url",
                        "client_id",
                        "client_secret",
                        "scope",
                        "client_auth",
                        "username",
                        "password",
                    ],
                    _ => &[
                        "grant",
                        "token_url",
                        "client_id",
                        "client_secret",
                        "scope",
                        "client_auth",
                    ],
                }
            }
            (["auth"], _) => &[],
            (["body"], "json" | "text" | "xml") => &["content"],
            (["body"], "graphql") => &["query", "variables", "operation", "connection"],
            (["body"], "form-urlencoded") => &["fields", "fields_disabled"],
            (["body"], "multipart") => &["part"],
            (["body"], "file") => &["path"],
            (["body"], _) => &[],
            _ => return false,
        };
        key != "type" && !used.contains(&key)
    }

    fn is_default(&self, path: &[&str], key: &str, item: &Item) -> bool {
        if struct_keys(path).is_none() {
            return false; // every data entry means something
        }
        let str_is = |allowed: &[&str]| item.as_str().is_some_and(|s| allowed.contains(&s));
        match (path, key) {
            ([], "method") => str_is(&["GET"]),
            ([], "source") => false,
            (["auth"], "type") => str_is(&["", "inherit"]),
            (["auth"], "in") => str_is(&["header"]),
            (["auth"], "client_auth") => str_is(&["basic"]),
            (["auth"], "pkce") => item.as_bool() == Some(true),
            (["body"], "type") => str_is(&["", "none"]),
            (["message"], "type") => str_is(&["", "text"]),
            (["body", "part"] | ["assert"] | ["capture"], "enabled") => {
                item.as_bool() == Some(true)
            }
            // Required, or presence alone changes the model.
            (["body", "part"], "name" | "file")
            | (["assert"], "expr" | "op" | "value")
            | (["capture"], "var" | "from")
            | (["settings"], _) => false,
            _ => match item {
                Item::Table(_) => true,
                Item::Value(Value::InlineTable(_)) => true,
                Item::Value(Value::String(s)) => s.value().is_empty(),
                Item::Value(Value::Array(a)) => a.is_empty(),
                _ => false,
            },
        }
    }
}
