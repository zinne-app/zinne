//! Request file (TOML) <-> `Request`. The private serde structs below define the
//! canonical key names once; the writer reuses them.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::kv::{KvTable, from_tables};
use crate::error::FormatError;
use crate::model::*;

fn yes() -> bool {
    true
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct FileRequest {
    pub name: String,
    pub method: Option<String>,
    pub url: String,
    pub params: KvTable,
    pub params_disabled: KvTable,
    pub headers: KvTable,
    pub headers_disabled: KvTable,
    pub auth: Option<FileAuth>,
    pub body: Option<FileBody>,
    #[serde(rename = "assert")]
    pub asserts: Vec<FileAssert>,
    #[serde(rename = "capture")]
    pub captures: Vec<FileCapture>,
    #[serde(rename = "script")]
    pub scripts: FileScripts,
    pub settings: FileSettings,
    pub source: Option<FileSource>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct FileAuth {
    #[serde(rename = "type")]
    pub kind: String,
    pub token: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub key: Option<String>,
    pub value: Option<String>,
    #[serde(rename = "in")]
    pub location: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct FileBody {
    #[serde(rename = "type")]
    pub kind: String,
    pub content: Option<String>,
    pub path: Option<String>,
    pub fields: KvTable,
    pub fields_disabled: KvTable,
    #[serde(rename = "part")]
    pub parts: Vec<FilePart>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct FilePart {
    pub name: String,
    pub value: Option<String>,
    pub file: Option<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct FileAssert {
    pub expr: String,
    pub op: FileAssertOp,
    pub value: Option<serde_json::Value>,
    #[serde(default = "yes")]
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
    #[serde(default = "yes")]
    pub enabled: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct FileScripts {
    pub pre: String,
    pub post: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct FileSettings {
    pub timeout_ms: Option<u64>,
    pub follow_redirects: Option<bool>,
    pub skip_tls_verify: Option<bool>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct FileSource {
    pub openapi: String,
    pub operation: String,
}

/// Parse a request file. Missing sections take defaults; unknown keys are ignored.
pub fn parse_request(text: &str) -> Result<Request, FormatError> {
    let file: FileRequest = toml::from_str(text).map_err(|e| FormatError {
        line: e
            .span()
            .map(|s| text[..s.start.min(text.len())].matches('\n').count() + 1),
        message: e.message().to_string(),
    })?;
    file.into_model()
}

impl FileRequest {
    fn into_model(self) -> Result<Request, FormatError> {
        Ok(Request {
            name: self.name,
            method: self.method.map(method_from_str).unwrap_or_default(),
            url: self.url,
            params: from_tables(self.params, self.params_disabled),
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

fn method_from_str(s: String) -> Method {
    match s.as_str() {
        "GET" => Method::Get,
        "POST" => Method::Post,
        "PUT" => Method::Put,
        "PATCH" => Method::Patch,
        "DELETE" => Method::Delete,
        "HEAD" => Method::Head,
        "OPTIONS" => Method::Options,
        _ => Method::Custom(s),
    }
}

impl FileAuth {
    fn into_model(self) -> Result<Auth, FormatError> {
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
