//! Server-sent events.

use std::io;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::Path;
use axum::http::{HeaderMap, header};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use futures_util::stream::{self, Stream};
use serde_json::Value;

/// The `/sse/…` route.
pub fn routes() -> Router {
    Router::new().route("/sse/{kind}", any(stream))
}

fn respond(events: impl Stream<Item = io::Result<String>> + Send + 'static) -> Response {
    let headers = [(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")];
    (headers, Body::from_stream(events)).into_response()
}

/// `/sse/{kind}`: events `tick` with ids 1, 2, … and the data `{"n":1}`, one
/// every 10 ms. `kind` is how many there are before the stream ends,
/// `forever`, `quiet`, which sends eight and then nothing, `cut`, which
/// breaks off after two, or `burst`, 5000 of them at
/// once.
async fn stream(Path(kind): Path<String>) -> Response {
    let count = match kind.as_str() {
        "forever" => u64::MAX,
        "cut" => 2,
        "quiet" => 8,
        "burst" => 5000,
        n => n.parse().unwrap_or(0),
    };
    let burst = kind == "burst";
    let cut = kind == "cut";
    let quiet = kind == "quiet";
    respond(stream::unfold(0u64, move |n| async move {
        if n == count {
            if quiet {
                std::future::pending::<()>().await;
            }
            if cut {
                // An error drops what the server hasn't written out yet.
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            return cut.then(|| (Err(io::Error::other("cut")), n + 1));
        }
        if n > count {
            return None;
        }
        if !burst {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let n = n + 1;
        let event = format!(": note\nid: {n}\nevent: tick\ndata: {{\"n\":{n}}}\n\n");
        Some((Ok(event), n))
    }))
}

/// `POST /graphql`: when the request accepts an event stream, three results
/// and the end, as `graphql-sse` sends them; else [`crate::graphql`].
pub async fn graphql(headers: HeaderMap, body: axum::Json<Value>) -> Response {
    let accept = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok());
    if !accept.is_some_and(|a| a.contains("text/event-stream")) {
        return crate::graphql(headers, body).await.into_response();
    }
    let next = (1..=3).map(|n| format!("event: next\ndata: {{\"data\":{{\"count\":{n}}}}}\n\n"));
    let events = next.chain(["event: complete\ndata:\n\n".into()]);
    respond(stream::iter(events.map(Ok)))
}
