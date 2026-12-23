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
        .route("/ws/graphql", any(graphql))
        .route("/ws/graphql-legacy", any(graphql_legacy))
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

/// `/ws/graphql` and `GET /graphql`: runs GraphQL operations over
/// `graphql-transport-ws`.
///
/// The connection params must not hold `"token": "bad"`; with
/// `"mute": true` they are never answered. An operation whose query has
/// `broken` gets an error. Any other gets three results, `count` 1 to 3 with
/// the connection params and variables, and then ends, unless its query has
/// `forever`.
pub(crate) async fn graphql(ws: WebSocketUpgrade) -> Response {
    ws.protocols(["graphql-transport-ws"])
        .on_upgrade(|socket| serve_graphql(socket, false))
}

/// `/ws/graphql-legacy`: the same over the older `graphql-ws`.
async fn graphql_legacy(ws: WebSocketUpgrade) -> Response {
    ws.protocols(["graphql-ws"])
        .on_upgrade(|socket| serve_graphql(socket, true))
}

async fn serve_graphql(mut socket: WebSocket, legacy: bool) {
    let (start, stop, result) = if legacy {
        ("start", "stop", "data")
    } else {
        ("subscribe", "complete", "next")
    };
    let mut params = Value::Null;
    while let Some(Ok(message)) = socket.recv().await {
        let Message::Text(text) = message else {
            continue;
        };
        let got: Value = serde_json::from_str(&text).unwrap_or_default();
        let kind = got["type"].as_str().unwrap_or_default();
        let mut answers = Vec::new();
        if kind == "connection_init" {
            params = got["payload"].clone();
            if params["mute"] == true {
                continue;
            }
            if params["token"] == "bad" {
                if legacy {
                    answers.push(
                        json!({"type": "connection_error", "payload": {"message": "bad token"}}),
                    );
                } else {
                    let frame = CloseFrame {
                        code: 4403,
                        reason: "Forbidden".into(),
                    };
                    let _ = socket.send(Message::Close(Some(frame))).await;
                    continue;
                }
            } else {
                answers.push(json!({"type": "connection_ack"}));
                answers.push(json!({"type": if legacy { "ka" } else { "ping" }}));
            }
        } else if kind == start {
            let id = &got["id"];
            let query = got["payload"]["query"].as_str().unwrap_or_default();
            if query.contains("broken") {
                let error = json!({"message": "no such field"});
                let payload = if legacy { error } else { json!([error]) };
                answers.push(json!({"id": id, "type": "error", "payload": payload}));
            } else {
                for count in 1..=3 {
                    let data = json!({"count": count, "params": params, "variables": got["payload"]["variables"]});
                    answers.push(json!({"id": id, "type": result, "payload": {"data": data}}));
                }
                if !query.contains("forever") {
                    answers.push(json!({"id": id, "type": "complete"}));
                }
            }
        } else if kind != stop && kind != "pong" {
            let frame = CloseFrame {
                code: 4400,
                reason: "Invalid message".into(),
            };
            let _ = socket.send(Message::Close(Some(frame))).await;
            continue;
        }
        for answer in answers {
            if socket
                .send(Message::Text(answer.to_string().into()))
                .await
                .is_err()
            {
                return;
            }
        }
    }
}
