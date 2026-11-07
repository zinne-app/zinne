//! Local axum servers used by integration tests. No external network access.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::{
    Router,
    body::Body,
    extract::{Multipart, Path, Query, Request},
    http::{StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::{any, get, post},
};
use serde_json::{Value, json};
use tokio::{net::TcpListener, task::JoinHandle};

/// A running test server. The server stops when this value is dropped.
pub struct TestServer {
    pub base_url: String,
    handle: JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

/// Router with every test route. Exposed so later tasks can extend it.
pub fn router() -> Router {
    Router::new()
        .route("/echo", any(echo))
        .route("/status/{code}", any(status))
        .route("/slow/{ms}", any(slow))
        .route("/bytes/{n}", get(bytes))
        .route("/lines/{n}", get(lines))
        .route("/redirect/{n}", any(redirect_chain))
        .route("/redirect-to", any(redirect_to))
        .route("/set-cookie/{name}/{value}", any(set_cookie))
        .route("/login", any(login))
        .route("/token", post(token))
        .route("/gzip", get(gzip))
        .layer(axum::middleware::from_fn(handle_time))
}

/// Adds `x-handle-us`: the server's own handling time in microseconds.
async fn handle_time(req: Request, next: axum::middleware::Next) -> Response {
    let start = std::time::Instant::now();
    let mut res = next.run(req).await;
    let us = start.elapsed().as_micros();
    if let Ok(v) = header::HeaderValue::from_str(&us.to_string()) {
        res.headers_mut().insert("x-handle-us", v);
    }
    res
}

/// `/gzip`: `{"gzip":true}` gzip-compressed, whatever `Accept-Encoding` says.
async fn gzip() -> Response {
    use std::io::Write;
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(br#"{"gzip":true}"#).expect("gzip write");
    let body = enc.finish().expect("gzip finish");
    (
        [
            (header::CONTENT_ENCODING, "gzip"),
            (header::CONTENT_TYPE, "application/json"),
        ],
        body,
    )
        .into_response()
}

/// `/login`: always answers `{"access_token":"T1"}`.
async fn login() -> Response {
    axum::Json(json!({"access_token": "T1"})).into_response()
}

/// `POST /token`: an OAuth client-credentials endpoint for client `id` with
/// secret `secret`. With `Authorization: Basic aWQ6c2VjcmV0` and the form
/// field `grant_type=client_credentials` it answers
/// `200 {"access_token":"tok-123","expires_in":3600}`, otherwise
/// `401 {"error":"invalid_client"}`. `?slow=<ms>` delays the answer.
async fn token(
    Query(q): Query<HashMap<String, String>>,
    headers: header::HeaderMap,
    body: String,
) -> Response {
    if let Some(ms) = q.get("slow").and_then(|s| s.parse::<u64>().ok()) {
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }
    let basic_ok = headers
        .get(header::AUTHORIZATION)
        .is_some_and(|v| v.as_bytes() == b"Basic aWQ6c2VjcmV0");
    let grant_ok = body
        .split('&')
        .any(|pair| pair == "grant_type=client_credentials");
    if basic_ok && grant_ok {
        axum::Json(json!({"access_token": "tok-123", "expires_in": 3600})).into_response()
    } else {
        (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"error": "invalid_client"})),
        )
            .into_response()
    }
}

/// Serve `app` on `127.0.0.1:0` and return its handle.
pub async fn serve(app: Router) -> TestServer {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind test server");
    let addr = listener.local_addr().expect("local addr");
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    TestServer {
        base_url: format!("http://{addr}"),
        handle,
    }
}

/// Spawn the standard test server.
pub async fn spawn() -> TestServer {
    serve(router()).await
}

/// A running HTTPS test server with a fresh self-signed certificate for
/// `localhost`. The server stops and the certificate file is removed when
/// this value is dropped.
pub struct TlsTestServer {
    /// `https://localhost:<port>`.
    pub base_url: String,
    /// PEM file holding the server's self-signed certificate.
    pub cert_pem_path: PathBuf,
    handle: axum_server::Handle<std::net::SocketAddr>,
    _dir: tempfile::TempDir,
}

impl Drop for TlsTestServer {
    fn drop(&mut self) {
        self.handle.shutdown();
    }
}

/// Spawn the standard router over HTTPS with a self-signed `localhost` cert.
pub async fn spawn_tls() -> TlsTestServer {
    let (cert_pem, key_pem) = self_signed_localhost();
    let dir = tempfile::tempdir().expect("temp dir");
    let cert_pem_path = dir.path().join("localhost.pem");
    std::fs::write(&cert_pem_path, &cert_pem).expect("write cert pem");

    let config = axum_server::tls_rustls::RustlsConfig::from_pem(
        cert_pem.into_bytes(),
        key_pem.into_bytes(),
    )
    .await
    .expect("rustls config");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind tls server");
    listener.set_nonblocking(true).expect("nonblocking");
    let port = listener.local_addr().expect("local addr").port();
    let handle = axum_server::Handle::new();
    let server = axum_server::from_tcp_rustls(listener, config)
        .expect("tls server")
        .handle(handle.clone());
    tokio::spawn(async move {
        let _ = server.serve(router().into_make_service()).await;
    });
    TlsTestServer {
        base_url: format!("https://localhost:{port}"),
        cert_pem_path,
        handle,
        _dir: dir,
    }
}

/// Spawn a fake forward proxy: every request, whatever its method or URI,
/// gets the body `via-proxy <request URI as received>`.
pub async fn spawn_proxy() -> TestServer {
    serve(Router::new().fallback(proxy_answer)).await
}

/// Self-signed certificate (SAN `localhost` and `127.0.0.1`) valid from one
/// day ago for 30 days. Returns `(cert_pem, key_pem)`.
fn self_signed_localhost() -> (String, String) {
    let mut params =
        rcgen::CertificateParams::new(vec!["localhost".to_owned(), "127.0.0.1".to_owned()])
            .expect("cert params");
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "localhost");
    params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    // Short validity: platform verifiers reject very long-lived certificates.
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after epoch");
    let now = rcgen::date_time_ymd(1970, 1, 1) + since_epoch;
    params.not_before = now - Duration::from_secs(24 * 60 * 60);
    params.not_after = now + Duration::from_secs(30 * 24 * 60 * 60);
    let key = rcgen::KeyPair::generate().expect("key pair");
    let cert = params.self_signed(&key).expect("self-signed cert");
    (cert.pem(), key.serialize_pem())
}

async fn echo(req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let mut headers = serde_json::Map::new();
    // A repeated header reports all its values, joined with ", ".
    for k in parts.headers.keys() {
        let values: Vec<String> = parts
            .headers
            .get_all(k)
            .iter()
            .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
            .collect();
        headers.insert(k.as_str().to_owned(), Value::String(values.join(", ")));
    }
    let is_multipart = parts
        .headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().starts_with("multipart/"));

    let mut multipart_parts = Vec::new();
    let mut body_utf8 = String::new();
    if is_multipart {
        let req = Request::from_parts(parts.clone(), body);
        use axum::extract::FromRequest;
        match Multipart::from_request(req, &()).await {
            Ok(mut mp) => {
                while let Ok(Some(field)) = mp.next_field().await {
                    let name = field.name().map(str::to_owned);
                    let filename = field.file_name().map(str::to_owned);
                    let text = field.text().await.ok();
                    multipart_parts.push(json!({"name": name, "filename": filename, "text": text}));
                }
            }
            Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
        }
    } else if let Ok(b) = axum::body::to_bytes(body, usize::MAX).await {
        body_utf8 = String::from_utf8_lossy(&b).into_owned();
    }

    axum::Json(json!({
        "method": parts.method.as_str(),
        "path": parts.uri.path(),
        "query": parts.uri.query().unwrap_or(""),
        "headers": headers,
        "body_utf8": body_utf8,
        "multipart": multipart_parts,
    }))
    .into_response()
}

async fn status(Path(code): Path<u16>) -> Response {
    let code = StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST);
    (code, "").into_response()
}

async fn slow(Path(ms): Path<u64>) -> Response {
    tokio::time::sleep(Duration::from_millis(ms)).await;
    "done".into_response()
}

async fn bytes(Path(n): Path<usize>) -> Response {
    // xorshift64: cheap pseudo-random fill, no external rand crate.
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut buf = Vec::with_capacity(n);
    while buf.len() < n {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let take = (n - buf.len()).min(8);
        buf.extend_from_slice(&state.to_le_bytes()[..take]);
    }
    (
        [("content-type", "application/octet-stream")],
        Body::from(buf),
    )
        .into_response()
}

/// `/lines/{n}`: `n` lines of plain text, `line 0` to `line {n-1}`.
async fn lines(Path(n): Path<usize>) -> Response {
    let mut text = String::with_capacity(n * 12);
    for i in 0..n {
        text.push_str("line ");
        text.push_str(&i.to_string());
        text.push('\n');
    }
    ([("content-type", "text/plain")], text).into_response()
}

/// `/redirect/{n}`: 302 to `/redirect/{n-1}`, and from `/redirect/1` to `/echo`.
async fn redirect_chain(Path(n): Path<u32>) -> Response {
    let next = if n <= 1 {
        "/echo".to_owned()
    } else {
        format!("/redirect/{}", n - 1)
    };
    (StatusCode::FOUND, [(header::LOCATION, next)]).into_response()
}

/// `/redirect-to?url=<location>&status=<code>`: status defaults to 302.
async fn redirect_to(Query(q): Query<HashMap<String, String>>) -> Response {
    let Some(url) = q.get("url") else {
        return (StatusCode::BAD_REQUEST, "missing url").into_response();
    };
    let code = q
        .get("status")
        .and_then(|s| s.parse::<u16>().ok())
        .and_then(|c| StatusCode::from_u16(c).ok())
        .unwrap_or(StatusCode::FOUND);
    (code, [(header::LOCATION, url.clone())]).into_response()
}

/// `/set-cookie/{name}/{value}`: sets `name=value; Path=/`.
async fn set_cookie(Path((name, value)): Path<(String, String)>) -> Response {
    (
        [(header::SET_COOKIE, format!("{name}={value}; Path=/"))],
        "ok",
    )
        .into_response()
}

async fn proxy_answer(uri: Uri) -> Response {
    format!("via-proxy {uri}").into_response()
}
