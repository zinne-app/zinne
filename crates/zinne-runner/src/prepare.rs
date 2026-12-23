//! Turning an effective request into a wire-ready `PreparedRequest`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use url::Url;
use zinne_core::graphql::check_variables;
use zinne_core::graphql_schema::INTROSPECTION_OPERATION;
use zinne_core::inherit::EffectiveRequest;
use zinne_core::model::{
    ApiKeyLocation, Auth, Body, GraphQl, KeyValue, Method, PartValue, Request,
};
use zinne_core::path_params::{path_param_rows, substitute_path_params};
use zinne_core::vars::VarContext;
use zinne_http::{
    DEFAULT_USER_AGENT, HttpSettings, PreparedBody, PreparedPart, PreparedPartKind,
    PreparedRequest, SendAuth, SigV4,
};

use crate::grpc::GrpcCall;
use crate::subscription::{
    PROTOCOL_HEADER, PROTOCOLS, Subscription, runs_over_websocket, ws_to_http,
};

pub struct Prepared {
    pub request: PreparedRequest,
    /// Digest or AWS Signature auth, worked out while sending. `None` with an
    /// explicit `Authorization` header.
    pub auth: Option<SendAuth>,
    /// Variable names that did not resolve, each once. Names in path param
    /// values come before the template's own names.
    pub unresolved: Vec<String>,
    /// The GraphQL operation to run over the WebSocket `request` opens.
    pub(crate) subscription: Option<Subscription>,
    /// The gRPC method to call at `request`'s URL.
    pub(crate) grpc: Option<GrpcCall>,
}

impl Prepared {
    /// The URL of a gRPC request's server: `request`'s without the method.
    pub fn grpc_base(&self) -> Option<&str> {
        Some(&self.grpc.as_ref()?.base)
    }
}

#[derive(Debug, Clone, PartialEq, thiserror::Error, serde::Serialize, serde::Deserialize)]
pub enum PrepareError {
    #[error("invalid URL: {0}")]
    InvalidUrl(String),
    #[error("file not found: {}", .0.display())]
    FileNotFound(PathBuf),
    #[error(
        "{} is outside the collection; a variable chose it, so it isn't sent",
        .0.display()
    )]
    UnsafeFilePath(PathBuf),
    /// Holds what the JSON parser said, never the text itself.
    #[error("GraphQL variables must be a JSON object: {0}")]
    InvalidGraphQlVariables(String),
    /// As above.
    #[error("GraphQL connection params must be a JSON object: {0}")]
    InvalidConnectionParams(String),
    /// A field the signature can't be made without. Names the field.
    #[error("AWS Signature: the {0} is empty")]
    MissingAwsField(String),
    #[error("a ws:// or wss:// URL needs the WS method")]
    WebSocketUrl,
    #[error("a grpc:// or grpcs:// URL needs the GRPC method")]
    GrpcUrl,
    #[error("choose the gRPC method to call")]
    NoGrpcMethod,
    /// The method as written.
    #[error("{0:?} isn't a gRPC method; one looks like package.Service/Method")]
    InvalidGrpcMethod(String),
    /// What the auth is called.
    #[error("a gRPC call can't have {0}")]
    GrpcAuth(String),
}

/// Interpolates while collecting unresolved names (deduplicated, in order).
struct Interp<'a, 'b> {
    vars: &'a VarContext<'b>,
    unresolved: Vec<String>,
}

impl Interp<'_, '_> {
    fn text(&mut self, input: &str) -> String {
        let out = self.vars.interpolate(input);
        for name in out.unresolved {
            if !self.unresolved.contains(&name) {
                self.unresolved.push(name);
            }
        }
        out.text
    }

    fn pairs(&mut self, list: &[KeyValue]) -> Vec<(String, String)> {
        list.iter()
            .filter(|kv| kv.enabled)
            .map(|kv| (self.text(&kv.name), self.text(&kv.value)))
            .collect()
    }

    /// A path as written may point anywhere (the user picked it), but one a
    /// variable changed must stay inside the collection: an imported
    /// collection or environment must not make Send upload a local file.
    fn path(&mut self, path: &Path, root: &Path) -> Result<PathBuf, PrepareError> {
        self.path_to(path, root, Path::is_file)
    }

    /// As [`Interp::path`], for whatever `is_there` accepts.
    fn path_to(
        &mut self,
        path: &Path,
        root: &Path,
        is_there: fn(&Path) -> bool,
    ) -> Result<PathBuf, PrepareError> {
        let written = path.to_string_lossy();
        let text = self.text(&written);
        let templated = text != written;
        let resolved = root.join(&text);
        if templated && escapes_root(Path::new(&text)) {
            Err(PrepareError::UnsafeFilePath(resolved))
        } else if is_there(&resolved) {
            Ok(resolved)
        } else {
            Err(PrepareError::FileNotFound(resolved))
        }
    }
}

/// Whether a path is absolute or climbs above its base with `..`.
fn escapes_root(path: &Path) -> bool {
    use std::path::Component;
    let mut depth: usize = 0;
    for part in path.components() {
        match part {
            Component::Prefix(_) | Component::RootDir => return true,
            Component::CurDir => {}
            Component::ParentDir => match depth.checked_sub(1) {
                Some(d) => depth = d,
                None => return true,
            },
            Component::Normal(_) => depth += 1,
        }
    }
    false
}

fn has_name(list: &[(String, String)], name: &str) -> bool {
    list.iter().any(|(n, _)| n.eq_ignore_ascii_case(name))
}

pub fn prepare(
    eff: &EffectiveRequest,
    vars: &VarContext,
    collection_root: &Path,
    defaults: &HttpSettings,
) -> Result<Prepared, PrepareError> {
    let req = &eff.request;
    let mut it = Interp {
        vars,
        unresolved: Vec::new(),
    };

    // Path params go into the template first, so a value is never interpolated twice.
    // Interpolate each value once, so a repeated name gets one value (`{{$guid}}`).
    let values: std::collections::HashMap<String, String> =
        path_param_rows(&req.url, &req.path_params)
            .into_iter()
            .map(|kv| {
                let value = it.text(&kv.value);
                (kv.name, value)
            })
            .collect();
    let tpl = substitute_path_params(&req.url, |name| {
        values.get(name).cloned().unwrap_or_default()
    });
    let mut url_text = it.text(&tpl);
    let params = it.pairs(&req.params);
    let mut headers = it.pairs(&req.headers);

    // Auth never overrides an explicit enabled header or param.
    let mut query_extra: Option<(String, String)> = None;
    let mut send_auth = None;
    let explicit = has_name(&headers, "Authorization");
    match &req.auth {
        // OAuth 2.0's token is fetched and added by `run`.
        Auth::Inherit | Auth::None | Auth::OAuth2(_) => {}
        Auth::Digest { username, password } => {
            let (username, password) = (it.text(username), it.text(password));
            if !explicit {
                send_auth = Some(SendAuth::Digest { username, password });
            }
        }
        Auth::AwsSigV4(a) => {
            // None of these holds a space, but a pasted one can end in one.
            let [access_key, secret_key, session_token, region, service] =
                a.texts().map(|t| it.text(t).trim().to_string());
            if !explicit {
                for (what, value) in [
                    ("access key", &access_key),
                    ("secret key", &secret_key),
                    ("region", &region),
                    ("service", &service),
                ] {
                    if value.is_empty() {
                        return Err(PrepareError::MissingAwsField(what.into()));
                    }
                }
                send_auth = Some(SendAuth::AwsSigV4(SigV4 {
                    access_key,
                    secret_key,
                    session_token,
                    region,
                    service,
                }));
            }
        }
        Auth::Bearer { token } => {
            let v = format!("Bearer {}", it.text(token));
            if !has_name(&headers, "Authorization") {
                headers.push(("Authorization".into(), v));
            }
        }
        Auth::Basic { username, password } => {
            let creds = format!("{}:{}", it.text(username), it.text(password));
            if !has_name(&headers, "Authorization") {
                headers.push((
                    "Authorization".into(),
                    format!("Basic {}", STANDARD.encode(creds)),
                ));
            }
        }
        Auth::ApiKey {
            key,
            value,
            location,
        } => {
            let (k, v) = (it.text(key), it.text(value));
            match location {
                ApiKeyLocation::Header => {
                    if !has_name(&headers, &k) {
                        headers.push((k, v));
                    }
                }
                ApiKeyLocation::Query => {
                    if !params.iter().any(|(n, _)| *n == k) {
                        query_extra = Some((k, v));
                    }
                }
            }
        }
    }

    if req.method == Method::Grpc {
        url_text = grpc_to_http(&url_text);
    }
    if !url_text.contains("://") {
        let scheme = if req.method == Method::WebSocket {
            "ws"
        } else {
            "http"
        };
        url_text = format!("{scheme}://{url_text}");
    }
    let mut subscription = None;
    let mut websocket = req.method == Method::WebSocket;
    let (body, default_type) = match &req.body {
        // A handshake has no body.
        _ if websocket => (PreparedBody::None, None),
        // A call's body is its messages.
        _ if req.method == Method::Grpc => (PreparedBody::None, None),
        Body::None => (PreparedBody::None, None),
        Body::Json(t) => (
            PreparedBody::Bytes(it.text(t).into_bytes()),
            Some("application/json".to_string()),
        ),
        Body::GraphQl(g) => {
            let sent = GraphQl {
                query: it.text(&g.query),
                variables: it.text(&g.variables),
                operation: it.text(&g.operation),
                connection: String::new(),
            };
            check_variables(&sent.variables).map_err(PrepareError::InvalidGraphQlVariables)?;
            if sent.operation == INTROSPECTION_OPERATION {
                // Schemas are asked for over HTTP, whatever the URL.
                url_text = ws_to_http(&url_text);
            }
            if runs_over_websocket(&sent, &url_text, &headers) {
                let connection = it.text(&g.connection);
                check_variables(&connection).map_err(PrepareError::InvalidConnectionParams)?;
                if !has_name(&headers, PROTOCOL_HEADER) {
                    headers.push((PROTOCOL_HEADER.into(), PROTOCOLS.into()));
                }
                subscription = Some(Subscription::new(&sent, &connection));
                websocket = true;
                (PreparedBody::None, None)
            } else {
                (
                    PreparedBody::Bytes(sent.payload().into_bytes()),
                    Some("application/json".to_string()),
                )
            }
        }
        Body::Xml(t) => (
            PreparedBody::Bytes(it.text(t).into_bytes()),
            Some("application/xml".to_string()),
        ),
        Body::Text(t) => (
            PreparedBody::Bytes(it.text(t).into_bytes()),
            Some("text/plain".to_string()),
        ),
        Body::FormUrlEncoded(fields) => {
            let mut ser = url::form_urlencoded::Serializer::new(String::new());
            for (n, v) in it.pairs(fields) {
                ser.append_pair(&n, &v);
            }
            (
                PreparedBody::Bytes(ser.finish().into_bytes()),
                Some("application/x-www-form-urlencoded".to_string()),
            )
        }
        Body::File(p) => {
            let path = it.path(p, collection_root)?;
            let bytes =
                std::fs::read(&path).map_err(|_| PrepareError::FileNotFound(path.clone()))?;
            let ct = mime_guess::from_path(&path)
                .first_or_octet_stream()
                .essence_str()
                .to_string();
            (PreparedBody::Bytes(bytes), Some(ct))
        }
        Body::Multipart(parts) => {
            let mut out = Vec::new();
            for part in parts.iter().filter(|p| p.enabled) {
                let name = it.text(&part.name);
                let kind = match &part.value {
                    PartValue::Text(t) => PreparedPartKind::Text(it.text(t)),
                    PartValue::File(p) => PreparedPartKind::File {
                        path: it.path(p, collection_root)?,
                    },
                };
                out.push(PreparedPart { name, kind });
            }
            (PreparedBody::Multipart(out), None)
        }
    };
    if let Some(ct) = default_type
        && !has_name(&headers, "Content-Type")
    {
        headers.push(("Content-Type".into(), ct));
    }
    // Added here rather than only by the engine, so it shows in the request as sent.
    if !has_name(&headers, "User-Agent") {
        headers.push(("User-Agent".into(), DEFAULT_USER_AGENT.into()));
    }

    let mut url = Url::parse(&url_text).map_err(|_| PrepareError::InvalidUrl(url_text.clone()))?;
    // `{{baseUrl}}` usually is an HTTP one, so a WebSocket takes it too.
    match (websocket, url.scheme()) {
        (true, "http") => url.set_scheme("ws").expect("both are special schemes"),
        (true, "https") => url.set_scheme("wss").expect("both are special schemes"),
        (false, "ws" | "wss") => return Err(PrepareError::WebSocketUrl),
        (_, "grpc" | "grpcs") => return Err(PrepareError::GrpcUrl),
        _ => {}
    }
    let s = &req.settings;
    let timeout = s.timeout_ms.map(Duration::from_millis);
    let mut grpc = None;
    let mut all_params = params;
    if req.method == Method::Grpc {
        let not_for_it = match &send_auth {
            Some(SendAuth::Digest { .. }) => Some("Digest auth"),
            Some(SendAuth::AwsSigV4(_)) => Some("an AWS Signature"),
            None => query_extra.as_ref().map(|_| "an API key in the query"),
        };
        if let Some(auth) = not_for_it {
            return Err(PrepareError::GrpcAuth(auth.into()));
        }
        let call = grpc_call(req, &mut it, &mut url, collection_root)?;
        set_grpc_headers(&mut headers, timeout);
        grpc = Some(call);
        all_params.clear();
    }
    all_params.extend(query_extra);
    if !all_params.is_empty() {
        let mut q = url.query_pairs_mut();
        for (n, v) in &all_params {
            q.append_pair(n, v);
        }
    }

    Ok(Prepared {
        request: PreparedRequest {
            method: if websocket {
                Method::WebSocket.as_str()
            } else {
                req.method.as_str()
            }
            .to_string(),
            url: url.into(),
            headers,
            body,
            timeout,
            follow_redirects: s.follow_redirects.unwrap_or(true),
            skip_tls_verify: s.skip_tls_verify.unwrap_or(defaults.skip_tls_verify),
        },
        auth: send_auth,
        unresolved: it.unresolved,
        subscription,
        grpc,
    })
}

/// `grpc://` is without TLS, `grpcs://` with it.
fn grpc_to_http(url: &str) -> String {
    match url.trim().split_once("://") {
        Some((s, rest)) if s.eq_ignore_ascii_case("grpc") => format!("http://{rest}"),
        Some((s, rest)) if s.eq_ignore_ascii_case("grpcs") => format!("https://{rest}"),
        _ => url.to_owned(),
    }
}

/// The call `req` asks for; its method becomes the end of `url`, whose query
/// goes.
fn grpc_call(
    req: &Request,
    it: &mut Interp,
    url: &mut Url,
    root: &Path,
) -> Result<GrpcCall, PrepareError> {
    let written = it.text(&req.grpc.method);
    if written.trim().is_empty() {
        return Err(PrepareError::NoGrpcMethod);
    }
    let (service, method) = zinne_grpc::split_method(&written)
        .ok_or_else(|| PrepareError::InvalidGrpcMethod(written.clone()))?;
    let method = format!("{service}/{method}");
    let mut paths = |list: &[String], is_there: fn(&Path) -> bool| {
        list.iter()
            .map(|p| it.path_to(Path::new(p), root, is_there))
            .collect::<Result<Vec<_>, _>>()
    };
    let protos = paths(&req.grpc.protos, Path::is_file)?;
    let import_paths = paths(&req.grpc.import_paths, Path::is_dir)?;
    let messages = req.messages.iter().map(|m| it.text(&m.content)).collect();
    url.set_query(None);
    url.set_fragment(None);
    let base = url.as_str().trim_end_matches('/').to_owned();
    let path = format!("{}/{method}", url.path().trim_end_matches('/'));
    url.set_path(&path);
    Ok(GrpcCall {
        method,
        base,
        messages,
        protos,
        import_paths,
        root: root.to_owned(),
    })
}

/// The headers every call has. A `Content-Type` for something else, which a
/// collection may set for all its requests, makes way.
fn set_grpc_headers(headers: &mut Vec<(String, String)>, timeout: Option<Duration>) {
    headers.retain(|(n, v)| {
        !n.eq_ignore_ascii_case("te")
            && (!n.eq_ignore_ascii_case("content-type") || v.starts_with(GRPC_TYPE))
    });
    for (name, value) in GRPC_HEADERS {
        if !has_name(headers, name) {
            headers.push((name.into(), value.into()));
        }
    }
    if let Some(timeout) = timeout
        && !has_name(headers, GRPC_TIMEOUT)
    {
        headers.push((GRPC_TIMEOUT.into(), grpc_timeout(timeout)));
    }
}

const GRPC_TYPE: &str = "application/grpc";
pub(crate) const GRPC_TIMEOUT: &str = "grpc-timeout";
pub(crate) const GRPC_HEADERS: [(&str, &str); 3] = [
    ("Content-Type", GRPC_TYPE),
    ("TE", "trailers"),
    ("grpc-accept-encoding", "gzip"),
];

/// A time as `grpc-timeout` has it: at most eight digits and a unit.
pub(crate) fn grpc_timeout(timeout: Duration) -> String {
    match timeout.as_millis() {
        ms @ 0..=99_999_999 => format!("{ms}m"),
        _ => format!("{}S", timeout.as_secs().min(99_999_999)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grpc_timeouts() {
        for (ms, want) in [
            (1, "1m"),
            (99_999_999, "99999999m"),
            (100_000_000, "100000S"),
        ] {
            assert_eq!(grpc_timeout(Duration::from_millis(ms)), want);
        }
    }

    #[test]
    fn grpc_urls() {
        assert_eq!(grpc_to_http("grpc://h:1/a"), "http://h:1/a");
        assert_eq!(grpc_to_http(" GRPCS://h"), "https://h");
        assert_eq!(grpc_to_http("h:1"), "h:1");
        assert_eq!(grpc_to_http("https://h"), "https://h");
    }
}
