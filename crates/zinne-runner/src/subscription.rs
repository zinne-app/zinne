//! GraphQL operations over a WebSocket: `graphql-transport-ws`, and the older
//! `graphql-ws` of `subscriptions-transport-ws`, whichever the server picks.

use std::time::Duration;

use serde::Deserialize;
use serde_json::value::RawValue;
use tokio::sync::mpsc;
use zinne_core::model::{Body, GraphQl, Method, Request};
use zinne_graphql::{OperationKind, operation_kind};
use zinne_http::{WebSocket, WsCommand, WsEvent, WsPayload};

pub(crate) const PROTOCOL_HEADER: &str = "Sec-WebSocket-Protocol";
/// What is offered to the server. The older one goes first: servers that
/// speak only that take the first offer, then refuse it if it is the other.
/// Those of the current one look for theirs.
pub(crate) const PROTOCOLS: &str = "graphql-ws, graphql-transport-ws";
const LEGACY: &str = "graphql-ws";

/// How long the server may take to accept the connection once it is open.
const ACK_WAIT: Duration = Duration::from_secs(10);

/// The one operation of a connection needs no better id.
const ID: &str = "1";

/// Whether `url` starts with `ws://` or `wss://`.
pub fn is_ws_url(url: &str) -> bool {
    url.trim_start()
        .split_once("://")
        .is_some_and(|(s, _)| s.eq_ignore_ascii_case("ws") || s.eq_ignore_ascii_case("wss"))
}

/// `ws://…` as `http://…`, and `wss` as `https`.
pub(crate) fn ws_to_http(url: &str) -> String {
    match url.trim_start().split_once("://") {
        Some((s, rest)) if s.eq_ignore_ascii_case("ws") => format!("http://{rest}"),
        Some((s, rest)) if s.eq_ignore_ascii_case("wss") => format!("https://{rest}"),
        _ => url.to_string(),
    }
}

/// Whether a GraphQL body goes over a WebSocket: a subscription, or anything
/// sent to a `ws` URL. Not one whose `Accept` header asks for an event
/// stream, the way to subscribe over HTTP.
pub(crate) fn runs_over_websocket(g: &GraphQl, url: &str, headers: &[(String, String)]) -> bool {
    let streams = headers.iter().any(|(n, v)| {
        n.eq_ignore_ascii_case("accept") && v.to_ascii_lowercase().contains("text/event-stream")
    });
    is_ws_url(url)
        || (!streams && operation_kind(&g.query, &g.operation) == Some(OperationKind::Subscription))
}

/// Whether sending `request` as written runs a GraphQL operation over a
/// WebSocket. A guess where a variable or a script decides it.
pub fn subscribes(request: &Request) -> bool {
    let Body::GraphQl(g) = &request.body else {
        return false;
    };
    let headers: Vec<_> = request
        .headers
        .iter()
        .filter(|h| h.enabled)
        .map(|h| (h.name.clone(), h.value.clone()))
        .collect();
    request.method != Method::WebSocket && runs_over_websocket(g, &request.url, &headers)
}

/// An operation ready to go, its variables filled in.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Subscription {
    payload: String,
    /// JSON, or blank.
    connection: String,
}

impl Subscription {
    pub(crate) fn new(sent: &GraphQl, connection: &str) -> Subscription {
        Subscription {
            payload: sent.payload(),
            connection: connection.trim().to_string(),
        }
    }

    fn init(&self) -> String {
        match self.connection.as_str() {
            "" => r#"{"type":"connection_init"}"#.into(),
            params => format!(r#"{{"type":"connection_init","payload":{params}}}"#),
        }
    }
}

/// A connection a run opened. Dropping it cuts it off.
pub struct OpenSocket {
    socket: WebSocket,
    subscription: Option<(Subscription, bool)>,
}

impl OpenSocket {
    pub(crate) fn new(
        socket: WebSocket,
        subscription: Option<Subscription>,
        headers: &[(String, String)],
    ) -> OpenSocket {
        // A server that doesn't say is taken to speak the current one.
        let legacy = headers
            .iter()
            .any(|(n, v)| n.eq_ignore_ascii_case(PROTOCOL_HEADER) && v.trim() == LEGACY);
        OpenSocket {
            socket,
            subscription: subscription.map(|s| (s, legacy)),
        }
    }

    /// Whether the connection runs a GraphQL operation, rather than taking
    /// messages.
    pub fn is_subscription(&self) -> bool {
        self.subscription.is_some()
    }

    /// As [`WebSocket::run`]. A subscription starts by itself, gives its
    /// results alone, without what the protocol wraps them in, and closes the
    /// connection when it is over; it ignores [`WsCommand::Send`].
    pub async fn run(
        self,
        commands: mpsc::UnboundedReceiver<WsCommand>,
        events: mpsc::Sender<WsEvent>,
    ) {
        let Some((subscription, legacy)) = self.subscription else {
            return self.socket.run(commands, events).await;
        };
        let (to_socket, socket_commands) = mpsc::unbounded_channel();
        let (socket_events, from_socket) = mpsc::channel(16);
        let session = Session {
            subscription,
            legacy,
            started: false,
            closing: false,
            failure: None,
            to_socket,
            events,
        };
        tokio::join!(
            self.socket.run(socket_commands, socket_events),
            session.run(commands, from_socket)
        );
    }
}

/// What both protocols' messages look like.
#[derive(Deserialize)]
struct Envelope {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    payload: Option<Box<RawValue>>,
}

struct Session {
    subscription: Subscription,
    legacy: bool,
    /// The server accepted the connection and was sent the operation.
    started: bool,
    closing: bool,
    /// Why the connection is being closed, when that is a failure.
    failure: Option<String>,
    to_socket: mpsc::UnboundedSender<WsCommand>,
    events: mpsc::Sender<WsEvent>,
}

impl Session {
    fn send(&self, text: String) {
        // Fails only when the socket has ended, which its last event says.
        let _ = self.to_socket.send(WsCommand::Send(WsPayload::Text(text)));
    }

    fn close(&mut self) {
        if !self.closing {
            self.closing = true;
            let _ = self.to_socket.send(WsCommand::Close);
        }
    }

    async fn run(
        mut self,
        mut commands: mpsc::UnboundedReceiver<WsCommand>,
        mut from_socket: mpsc::Receiver<WsEvent>,
    ) {
        self.send(self.subscription.init());
        let late = tokio::time::sleep(ACK_WAIT);
        tokio::pin!(late);
        loop {
            tokio::select! {
                command = commands.recv(), if !self.closing => {
                    if matches!(command, Some(WsCommand::Send(_))) {
                        continue;
                    }
                    if self.started {
                        let stop = if self.legacy { "stop" } else { "complete" };
                        self.send(format!(r#"{{"id":"{ID}","type":"{stop}"}}"#));
                    }
                    self.close();
                }
                () = &mut late, if !self.started && !self.closing => {
                    let wait = ACK_WAIT.as_secs();
                    self.failure = Some(format!(
                        "the server didn't accept the GraphQL connection within {wait} seconds"
                    ));
                    self.close();
                }
                event = from_socket.recv() => {
                    let last = matches!(event, None | Some(WsEvent::Closed(_) | WsEvent::Failed(_)));
                    let event = match event {
                        Some(WsEvent::Received(WsPayload::Text(text))) => self.received(text),
                        Some(WsEvent::Closed(_)) if self.failure.is_some() => {
                            self.failure.take().map(WsEvent::Failed)
                        }
                        other => other,
                    };
                    if let Some(event) = event
                        && self.events.send(event).await.is_err()
                    {
                        return;
                    }
                    if last {
                        return;
                    }
                }
            }
        }
    }

    /// Act on a message, and give what there is to show of it.
    fn received(&mut self, text: String) -> Option<WsEvent> {
        let show = |text: String| Some(WsEvent::Received(WsPayload::Text(text)));
        let Ok(Envelope { kind, payload }) = serde_json::from_str(&text) else {
            return show(text);
        };
        let payload = payload.map(|p| p.get().to_string());
        match kind.as_str() {
            "connection_ack" => {
                if self.started || self.closing {
                    return None;
                }
                self.started = true;
                let kind = if self.legacy { "start" } else { "subscribe" };
                let payload = self.subscription.payload.clone();
                self.send(format!(
                    r#"{{"id":"{ID}","type":"{kind}","payload":{payload}}}"#
                ));
                Some(WsEvent::Sent(WsPayload::Text(payload)))
            }
            "ping" => {
                self.send(r#"{"type":"pong"}"#.into());
                None
            }
            "pong" | "ka" => None,
            "next" | "data" => show(payload.unwrap_or(text)),
            // As the errors of any GraphQL response.
            "error" => {
                self.close();
                show(match payload {
                    Some(p) if p.starts_with('[') => format!(r#"{{"errors":{p}}}"#),
                    Some(p) => format!(r#"{{"errors":[{p}]}}"#),
                    None => text,
                })
            }
            "complete" => {
                self.close();
                Some(WsEvent::Completed)
            }
            "connection_error" => {
                let why = payload.unwrap_or_default();
                self.failure = Some(format!("the server refused the GraphQL connection: {why}"));
                self.close();
                None
            }
            "connection_terminate" => {
                self.close();
                None
            }
            _ => show(text),
        }
    }
}
