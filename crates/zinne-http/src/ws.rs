//! WebSockets (RFC 6455). The handshake goes through the engine like any
//! request, so proxies, TLS settings, cookies, redirects and auth apply to
//! it; the connection it upgrades is then driven by [`WebSocket::run`].

use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use futures_util::{SinkExt as _, StreamExt as _};
use reqwest::Url;
use reqwest::header::{
    CONNECTION, HeaderMap, HeaderValue, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_EXTENSIONS,
    SEC_WEBSOCKET_KEY, SEC_WEBSOCKET_VERSION, UPGRADE,
};
use sha1::{Digest as _, Sha1};
use tokio::sync::mpsc;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_util::sync::CancellationToken;

use crate::engine::{ClientKind, error_text, read_response, respond};
use crate::{AuthSent, HttpEngine, HttpError, HttpResponse, PreparedRequest, SendAuth};

/// The largest message taken; a larger one ends the connection.
const MAX_MESSAGE: usize = 64 << 20;

/// How long closing waits for the other side to answer.
const CLOSE_WAIT: Duration = Duration::from_secs(2);

/// What the handshake got.
pub struct WsSent {
    /// `101` with an empty body, or the response that refused.
    pub response: HttpResponse,
    /// What the auth added, as for [`HttpEngine::send_with_auth`].
    pub auth: Option<AuthSent>,
    /// The headers the handshake added.
    pub headers: Vec<(String, String)>,
    /// `None` when the server refused.
    pub socket: Option<WebSocket>,
}

/// An open connection. Dropping it cuts it off without a close message.
pub struct WebSocket {
    stream: WebSocketStream<reqwest::Upgraded>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WsPayload {
    Text(String),
    Binary(Bytes),
}

impl WsPayload {
    pub fn len(&self) -> usize {
        match self {
            WsPayload::Text(t) => t.len(),
            WsPayload::Binary(b) => b.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WsCommand {
    Send(WsPayload),
    Close,
}

/// How a connection closed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WsClose {
    /// The other side's close code; `None` when it gave none.
    pub code: Option<u16>,
    pub reason: String,
    /// The other side closed first.
    pub by_server: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WsEvent {
    Received(WsPayload),
    /// Something sent without being asked to: a GraphQL subscription, once
    /// the server is ready for it. [`WebSocket::run`] never gives this.
    Sent(WsPayload),
    /// The GraphQL operation is over; the connection closes next. Neither
    /// this.
    Completed,
    /// The last event of a connection that closed properly.
    Closed(WsClose),
    /// The last event of one that broke.
    Failed(String),
}

/// The meaning of a close code, for those RFC 6455 and its registry define.
pub fn close_code_name(code: u16) -> Option<&'static str> {
    Some(match code {
        1000 => "Normal closure",
        1001 => "Going away",
        1002 => "Protocol error",
        1003 => "Unsupported data",
        1007 => "Invalid data",
        1008 => "Policy violation",
        1009 => "Message too big",
        1010 => "Extension required",
        1011 => "Internal error",
        1012 => "Service restart",
        1013 => "Try again later",
        1014 => "Bad gateway",
        _ => return None,
    })
}

/// `ws` → `http`, `wss` → `https`; anything else stays.
pub(crate) fn to_http(url: &mut Url) {
    let scheme = match url.scheme() {
        "ws" => "http",
        "wss" => "https",
        _ => return,
    };
    let _ = url.set_scheme(scheme);
}

/// `http://…` → `ws://…`, for showing.
fn shown_url(url: &str) -> String {
    match url.strip_prefix("http") {
        Some(rest) if rest.starts_with([':', 's']) => format!("ws{rest}"),
        _ => url.to_string(),
    }
}

/// The `Sec-WebSocket-Accept` that answers `key`.
fn accept_for(key: &str) -> String {
    let mut sha = Sha1::new();
    sha.update(key.as_bytes());
    sha.update(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    STANDARD.encode(sha.finalize())
}

/// Why a `101` isn't a WebSocket this client can use.
fn check(headers: &HeaderMap, key: &str) -> Result<(), String> {
    let get = |name| {
        headers
            .get(name)
            .and_then(|v: &HeaderValue| v.to_str().ok())
    };
    if !get(UPGRADE).is_some_and(|v| v.eq_ignore_ascii_case("websocket")) {
        return Err("the server switched to something other than a WebSocket".into());
    }
    if get(SEC_WEBSOCKET_ACCEPT).map(str::trim) != Some(accept_for(key).as_str()) {
        return Err("the server's Sec-WebSocket-Accept header is wrong".into());
    }
    match get(SEC_WEBSOCKET_EXTENSIONS) {
        Some(extension) if !extension.trim().is_empty() => Err(format!(
            "the server turned on {extension}, which wasn't asked for"
        )),
        _ => Ok(()),
    }
}

impl HttpEngine {
    /// Open a WebSocket: `req`'s method and body are ignored, and its own
    /// `Connection`, `Upgrade` and `Sec-WebSocket-Key`, `-Version` and
    /// `-Extensions` headers are replaced, so a request copied from a
    /// browser works. A `Sec-WebSocket-Protocol` header goes out as it is.
    /// The timeout covers the handshake only.
    pub async fn open_websocket(
        &self,
        mut req: PreparedRequest,
        auth: Option<SendAuth>,
        cancel: CancellationToken,
    ) -> Result<WsSent, HttpError> {
        let client = self.client(req.skip_tls_verify, ClientKind::Http)?;
        let timeout = self.timeout(&req);
        let start = Instant::now();
        req.method = "GET".into();
        req.body = crate::PreparedBody::None;

        let mut bytes = [0u8; 16];
        getrandom::getrandom(&mut bytes)
            .map_err(|e| HttpError::Io(format!("no random numbers: {e}")))?;
        let key = STANDARD.encode(bytes);
        let own = [
            (CONNECTION, "Upgrade", "Connection"),
            (UPGRADE, "websocket", "Upgrade"),
            (SEC_WEBSOCKET_VERSION, "13", "Sec-WebSocket-Version"),
            (SEC_WEBSOCKET_KEY, key.as_str(), "Sec-WebSocket-Key"),
        ];
        req.headers.retain(|(n, _)| !is_handshake_header(n));
        let mut headers = HeaderMap::new();
        for (name, value, _) in &own {
            let value = HeaderValue::from_str(value)
                .map_err(|e| HttpError::InvalidRequest(e.to_string()))?;
            headers.insert(name.clone(), value);
        }

        let open = async {
            let answer = respond(&client, req, auth, Some(headers)).await?;
            let upgraded = answer.response.status().as_u16() == 101;
            let (mut response, socket) = if upgraded {
                check(answer.response.headers(), &key).map_err(HttpError::Connect)?;
                let response = HttpResponse {
                    status: 101,
                    reason: "Switching Protocols".into(),
                    headers: answer
                        .response
                        .headers()
                        .iter()
                        .map(|(n, v)| {
                            let v = String::from_utf8_lossy(v.as_bytes()).into_owned();
                            (n.as_str().to_owned(), v)
                        })
                        .collect(),
                    body: Bytes::new(),
                    elapsed: start.elapsed(),
                    final_url: answer.response.url().to_string(),
                    redirects: answer.redirects,
                };
                let io = answer
                    .response
                    .upgrade()
                    .await
                    .map_err(|e| HttpError::Io(error_text(&e)))?;
                let config = WebSocketConfig::default()
                    .max_message_size(Some(MAX_MESSAGE))
                    .max_frame_size(Some(MAX_MESSAGE));
                let stream = WebSocketStream::from_raw_socket(io, Role::Client, Some(config)).await;
                (response, Some(WebSocket { stream }))
            } else {
                let response = read_response(answer.response, answer.redirects, start).await?;
                (response, None)
            };
            response.final_url = shown_url(&response.final_url);
            for hop in &mut response.redirects {
                hop.url = shown_url(&hop.url);
            }
            let auth = answer.auth.map(|a| AuthSent {
                url: shown_url(&a.url),
                ..a
            });
            Ok(WsSent {
                response,
                auth,
                headers: own
                    .iter()
                    .map(|(_, v, shown)| (shown.to_string(), v.to_string()))
                    .collect(),
                socket,
            })
        };
        tokio::select! {
            _ = cancel.cancelled() => Err(HttpError::Cancelled),
            r = tokio::time::timeout(timeout, open) => r.unwrap_or(Err(HttpError::Timeout)),
        }
    }
}

/// Whether the handshake sets header `name` itself.
fn is_handshake_header(name: &str) -> bool {
    [
        "connection",
        "upgrade",
        "sec-websocket-key",
        "sec-websocket-version",
        "sec-websocket-extensions",
    ]
    .iter()
    .any(|h| name.eq_ignore_ascii_case(h))
}

fn closed(frame: Option<CloseFrame>, by_server: bool) -> WsEvent {
    WsEvent::Closed(WsClose {
        code: frame.as_ref().map(|f| f.code.into()),
        reason: frame.map(|f| f.reason.to_string()).unwrap_or_default(),
        by_server,
    })
}

fn failed(error: &WsError) -> WsEvent {
    WsEvent::Failed(error.to_string())
}

impl WebSocket {
    /// Carry messages both ways until either side closes. Everything
    /// received goes to `events`, ending with one `Closed` or `Failed`;
    /// pings are answered but not reported. A dropped `commands` sender or
    /// `events` receiver closes the connection, so nothing keeps it open once
    /// its owner is gone.
    pub async fn run(
        mut self,
        mut commands: mpsc::UnboundedReceiver<WsCommand>,
        events: mpsc::Sender<WsEvent>,
    ) {
        loop {
            tokio::select! {
                command = commands.recv() => match command {
                    Some(WsCommand::Send(payload)) => {
                        let message = match payload {
                            WsPayload::Text(t) => Message::Text(t.into()),
                            WsPayload::Binary(b) => Message::Binary(b),
                        };
                        if let Err(e) = self.stream.send(message).await {
                            let _ = events.send(failed(&e)).await;
                            return;
                        }
                    }
                    Some(WsCommand::Close) | None => return self.close(&events).await,
                },
                message = self.stream.next() => {
                    let event = match message {
                        Some(Ok(Message::Text(t))) => {
                            WsEvent::Received(WsPayload::Text(t.as_str().to_owned()))
                        }
                        Some(Ok(Message::Binary(b))) => WsEvent::Received(WsPayload::Binary(b)),
                        Some(Ok(Message::Close(frame))) => {
                            // Reading on sends the answer and waits for the
                            // server to hang up.
                            let end = async { while let Some(Ok(_)) = self.stream.next().await {} };
                            let _ = tokio::time::timeout(CLOSE_WAIT, end).await;
                            let _ = events.send(closed(frame, true)).await;
                            return;
                        }
                        Some(Ok(_)) => continue,
                        Some(Err(e)) => failed(&e),
                        None => closed(None, true),
                    };
                    let last = !matches!(event, WsEvent::Received(_));
                    if events.send(event).await.is_err() {
                        return self.close(&events).await;
                    }
                    if last {
                        return;
                    }
                }
            }
        }
    }

    /// Say goodbye and wait a moment for the answer; messages that arrive
    /// meanwhile still count.
    async fn close(mut self, events: &mpsc::Sender<WsEvent>) {
        let normal = CloseFrame {
            code: CloseCode::Normal,
            reason: "".into(),
        };
        let end = async {
            if self.stream.close(Some(normal)).await.is_err() {
                return None;
            }
            while let Some(Ok(message)) = self.stream.next().await {
                let payload = match message {
                    Message::Text(t) => WsPayload::Text(t.as_str().to_owned()),
                    Message::Binary(b) => WsPayload::Binary(b),
                    Message::Close(frame) => return frame,
                    _ => continue,
                };
                let _ = events.send(WsEvent::Received(payload)).await;
            }
            None
        };
        let frame = tokio::time::timeout(CLOSE_WAIT, end).await.unwrap_or(None);
        let _ = events.send(closed(frame, false)).await;
    }

    /// Close a connection nothing is to be sent over.
    pub async fn close_now(self) {
        let (events, mut rest) = mpsc::channel(16);
        let drain = async { while rest.recv().await.is_some() {} };
        tokio::join!(
            async {
                self.close(&events).await;
                drop(events);
            },
            drain
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 6455 §1.3.
    #[test]
    fn accept_key() {
        assert_eq!(
            accept_for("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn url_schemes() {
        for (ws, http) in [
            ("ws://h:81/a?b", "http://h:81/a?b"),
            ("wss://h/a", "https://h/a"),
        ] {
            let mut url = Url::parse(ws).unwrap();
            to_http(&mut url);
            assert_eq!(url.as_str(), http);
            assert_eq!(shown_url(http), ws);
        }
        assert_eq!(shown_url("httpx://h"), "httpx://h");
    }

    #[test]
    fn checks_the_answer() {
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        let mut h = HeaderMap::new();
        assert!(check(&h, key).is_err());
        h.insert(UPGRADE, HeaderValue::from_static("WebSocket"));
        assert!(check(&h, key).unwrap_err().contains("Accept"));
        h.insert(
            SEC_WEBSOCKET_ACCEPT,
            HeaderValue::from_static("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="),
        );
        assert_eq!(check(&h, key), Ok(()));
        h.insert(
            SEC_WEBSOCKET_EXTENSIONS,
            HeaderValue::from_static("permessage-deflate"),
        );
        assert!(check(&h, key).unwrap_err().contains("permessage-deflate"));
    }
}
