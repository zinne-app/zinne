//! WebSocket routes.

use axum::{
    Router,
    extract::{
        Path,
        ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade},
    },
    http::HeaderMap,
    response::Response,
    routing::any,
};
use serde_json::{Value, json};

/// The `/ws/…` routes.
pub fn routes() -> Router {
    Router::new()
        .route("/ws/echo", any(echo))
        .route("/ws/headers", any(headers))
        .route("/ws/close/{code}/{reason}", any(close))
        .route("/ws/drop", any(cut))
        .route("/ws/flood/{n}", any(flood))
}

/// `/ws/echo`: sends every message back. Speaks the subprotocol `chat` when
/// offered.
async fn echo(ws: WebSocketUpgrade) -> Response {
    ws.protocols(["chat"]).on_upgrade(async |mut socket| {
        while let Some(Ok(message)) = socket.recv().await {
            if matches!(message, Message::Text(_) | Message::Binary(_))
                && socket.send(message).await.is_err()
            {
                return;
            }
        }
    })
}

/// `/ws/headers`: sends the handshake's headers as one JSON object, then
/// waits.
async fn headers(headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    let map: serde_json::Map<String, Value> = headers
        .iter()
        .map(|(n, v)| {
            let v = String::from_utf8_lossy(v.as_bytes()).into_owned();
            (n.as_str().to_owned(), json!(v))
        })
        .collect();
    ws.on_upgrade(async move |mut socket| {
        let text = Value::Object(map).to_string();
        let _ = socket.send(Message::Text(text.into())).await;
        while let Some(Ok(_)) = socket.recv().await {}
    })
}

/// `/ws/close/{code}/{reason}`: closes at once, after one `bye`.
async fn close(Path((code, reason)): Path<(u16, String)>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(async move |mut socket: WebSocket| {
        let _ = socket.send(Message::Text("bye".into())).await;
        let frame = CloseFrame {
            code,
            reason: reason.into(),
        };
        let _ = socket.send(Message::Close(Some(frame))).await;
        while let Some(Ok(_)) = socket.recv().await {}
    })
}

/// `/ws/drop`: hangs up without a close message after the first message.
async fn cut(ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(async |mut socket| {
        let _ = socket.recv().await;
    })
}

/// `/ws/flood/{n}`: sends `0` to `n - 1`, then waits.
async fn flood(Path(n): Path<usize>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(async move |mut socket: WebSocket| {
        for i in 0..n {
            if socket
                .send(Message::Text(i.to_string().into()))
                .await
                .is_err()
            {
                return;
            }
        }
        while let Some(Ok(_)) = socket.recv().await {}
    })
}
