use std::path::PathBuf;
use std::time::Duration;

use bytes::Bytes;

/// The `User-Agent` sent when a request sets none. Some servers and gateways
/// reject requests without one.
pub const DEFAULT_USER_AGENT: &str = concat!("Zinne/", env!("CARGO_PKG_VERSION"));

/// A fully resolved request, ready to send.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PreparedRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: PreparedBody,
    /// Overall timeout for the whole exchange; `None` uses the engine default.
    pub timeout: Option<Duration>,
    pub follow_redirects: bool,
    pub skip_tls_verify: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum PreparedBody {
    None,
    Bytes(#[serde(with = "crate::serde_b64")] Vec<u8>),
    Multipart(Vec<PreparedPart>),
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PreparedPart {
    pub name: String,
    pub kind: PreparedPartKind,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum PreparedPartKind {
    Text(String),
    /// File part: the filename is the path's file name, the MIME type is
    /// guessed from the extension (default `application/octet-stream`).
    File {
        path: PathBuf,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxySetting {
    System,
    Manual(String),
    Off,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HttpSettings {
    pub default_timeout: Duration,
    pub ca_file: Option<PathBuf>,
    /// Client certificate and key in one PEM file.
    pub client_cert_pem: Option<PathBuf>,
    pub proxy: ProxySetting,
    /// Global default for skipping TLS verification; a request can override it.
    pub skip_tls_verify: bool,
}

impl Default for HttpSettings {
    fn default() -> Self {
        HttpSettings {
            default_timeout: Duration::from_secs(30),
            ca_file: None,
            client_cert_pem: None,
            proxy: ProxySetting::System,
            skip_tls_verify: false,
        }
    }
}

/// One cookie held in the engine's jar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CookieInfo {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
}

/// One followed redirect: the URL that was requested and the 3xx status it
/// answered with.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RedirectHop {
    pub status: u16,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct HttpResponse {
    pub status: u16,
    pub reason: String,
    pub headers: Vec<(String, String)>,
    #[serde(with = "crate::serde_b64")]
    pub body: Bytes,
    /// From the start of the send to the end of the body.
    pub elapsed: Duration,
    pub final_url: String,
    pub redirects: Vec<RedirectHop>,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error, serde::Serialize, serde::Deserialize)]
pub enum HttpError {
    #[error("request cancelled")]
    Cancelled,
    #[error("request timed out")]
    Timeout,
    #[error("connection failed: {0}")]
    Connect(String),
    #[error("TLS error: {0}")]
    Tls(String),
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    #[error("I/O error: {0}")]
    Io(String),
    #[error("too many redirects")]
    TooManyRedirects,
}
