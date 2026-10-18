//! Local axum servers used by integration tests. No external network access.

use std::time::Duration;

use axum::{
    Router,
    body::Body,
    extract::{Multipart, Path, Request},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{any, get},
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

async fn echo(req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let mut headers = serde_json::Map::new();
    for (k, v) in &parts.headers {
        headers.insert(
            k.as_str().to_owned(),
            Value::String(String::from_utf8_lossy(v.as_bytes()).into_owned()),
        );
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
