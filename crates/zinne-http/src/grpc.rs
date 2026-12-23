//! gRPC calls over HTTP/2: messages in frames, and the status that follows
//! them. What the messages hold is up to the caller.

use std::io::Read as _;
use std::pin::Pin;
use std::sync::Mutex;
use std::task::{Context, Poll};

use bytes::{Buf as _, Bytes, BytesMut};
use futures_core::Stream;
use http_body_util::BodyExt as _;
use percent_encoding::percent_decode_str;
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use reqwest::{Body, Method, Url};
use tokio::sync::{mpsc, oneshot};

use crate::engine::{ClientKind, map_body_error, map_error, text};
use crate::{HttpError, PreparedRequest};

/// The largest message taken, compressed or not.
const MAX_MESSAGE: usize = 64 << 20;

/// How much of an answer that isn't gRPC is read.
const MAX_OTHER_BODY: usize = 10 << 20;

/// The headers HTTP/2 has no place for.
const NOT_IN_HTTP2: [&str; 7] = [
    "connection",
    "keep-alive",
    "proxy-connection",
    "transfer-encoding",
    "upgrade",
    "host",
    "content-length",
];

/// What the caller sends.
pub enum GrpcBody {
    One(Bytes),
    /// Messages as they come. The sender's end is the end of them.
    Many {
        messages: mpsc::UnboundedReceiver<Bytes>,
        /// Told when the connection is there and the call has begun, which
        /// may be long before the server answers anything.
        begun: oneshot::Sender<()>,
    },
}

/// How a call ended.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrpcStatus {
    pub code: u16,
    pub message: String,
    /// `grpc-status-details-bin`, decoded.
    pub details: Option<Bytes>,
    /// The metadata sent after the messages, as text.
    pub trailers: Vec<(String, String)>,
}

/// A server's answer to a call, its messages not read yet.
pub struct GrpcAnswer {
    pub http_status: u16,
    pub http_reason: String,
    pub headers: Vec<(String, String)>,
    /// Whether the server speaks gRPC here; if not, there is only
    /// [`GrpcAnswer::other_body`].
    pub is_grpc: bool,
    raw_headers: HeaderMap,
    body: Body,
    buffer: BytesMut,
    encoding: Option<String>,
    trailers: Option<HeaderMap>,
}

/// One message in its frame, not compressed.
fn frame(message: &[u8]) -> Bytes {
    let mut out = Vec::with_capacity(message.len() + 5);
    out.push(0);
    out.extend_from_slice(&(message.len() as u32).to_be_bytes());
    out.extend_from_slice(message);
    out.into()
}

/// The frames of messages as they come.
struct Outgoing {
    messages: mpsc::UnboundedReceiver<Bytes>,
    begun: Option<oneshot::Sender<()>>,
}

impl Stream for Outgoing {
    type Item = Result<Bytes, std::convert::Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        // Asked for a body, the connection is there and has the headers.
        if let Some(begun) = self.begun.take() {
            let _ = begun.send(());
        }
        self.messages
            .poll_recv(cx)
            .map(|m| m.map(|m| Ok(frame(&m))))
    }
}

fn pairs(headers: &HeaderMap) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(n, v)| (n.as_str().to_owned(), text(v)))
        .collect()
}

impl crate::HttpEngine {
    /// Call the method `req`'s URL ends in. The request's method and body are
    /// ignored. Returns once the server answers with headers, which may be
    /// after it has all messages, or gives up. There is no time limit here,
    /// no redirect is followed and cookies aren't sent.
    ///
    /// Without TLS the call doesn't go through a proxy: HTTP proxies don't
    /// pass HTTP/2 on.
    pub async fn open_grpc(
        &self,
        req: &PreparedRequest,
        body: GrpcBody,
    ) -> Result<GrpcAnswer, HttpError> {
        let url = Url::parse(&req.url)
            .map_err(|e| HttpError::InvalidRequest(format!("url {:?}: {e}", req.url)))?;
        let plain = url.scheme() == "http";
        let client = self.client(req.skip_tls_verify, ClientKind::Grpc { plain })?;
        let mut headers = HeaderMap::new();
        for (k, v) in &req.headers {
            if NOT_IN_HTTP2.iter().any(|n| k.eq_ignore_ascii_case(n)) {
                continue;
            }
            let name = HeaderName::from_bytes(k.as_bytes())
                .map_err(|e| HttpError::InvalidRequest(format!("header name {k:?}: {e}")))?;
            let value = HeaderValue::from_str(v)
                .map_err(|e| HttpError::InvalidRequest(format!("header {k:?} value: {e}")))?;
            headers.append(name, value);
        }
        let body = match body {
            GrpcBody::One(message) => Body::from(frame(&message)),
            GrpcBody::Many { messages, begun } => Body::wrap_stream(Outgoing {
                messages,
                begun: Some(begun),
            }),
        };
        let response = client
            .request(Method::POST, url)
            .headers(headers)
            .body(body)
            .send()
            .await
            .map_err(|e| map_error(&e))?;
        let status = response.status();
        let raw_headers = response.headers().clone();
        let content_type = raw_headers
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        let header = |name: &str| raw_headers.get(name).and_then(|v| v.to_str().ok());
        let encoding = header("grpc-encoding")
            .filter(|e| *e != "identity")
            .map(str::to_owned);
        // An error from something before the server, a proxy say, may be one
        // in gRPC's terms as well.
        let is_grpc = (status.as_u16() == 200 && content_type.starts_with("application/grpc"))
            || raw_headers.contains_key("grpc-status");
        Ok(GrpcAnswer {
            http_status: status.as_u16(),
            http_reason: status.canonical_reason().unwrap_or("").to_owned(),
            headers: pairs(&raw_headers),
            is_grpc,
            raw_headers,
            body: http::Response::from(response).into_body(),
            buffer: BytesMut::new(),
            encoding,
            trailers: None,
        })
    }
}

impl GrpcAnswer {
    /// The next message, or `None` after the last.
    pub async fn message(&mut self) -> Result<Option<Bytes>, HttpError> {
        loop {
            if let Some(message) = self.take_message()? {
                return Ok(Some(message));
            }
            match self.body.frame().await {
                Some(Ok(frame)) => match frame.into_data() {
                    Ok(data) => self.buffer.extend_from_slice(&data),
                    Err(frame) => self.trailers = frame.into_trailers().ok(),
                },
                Some(Err(e)) => return Err(map_body_error(&e)),
                None if self.buffer.is_empty() => return Ok(None),
                None => return Err(HttpError::Io("the last message is cut off".into())),
            }
        }
    }

    /// A message that has arrived whole.
    fn take_message(&mut self) -> Result<Option<Bytes>, HttpError> {
        let Some((head, rest)) = self.buffer.split_first_chunk::<5>() else {
            return Ok(None);
        };
        let compressed = head[0] == 1;
        if head[0] > 1 {
            return Err(HttpError::Io("the answer isn't in gRPC's format".into()));
        }
        let len = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
        if len > MAX_MESSAGE {
            return Err(too_large());
        }
        if rest.len() < len {
            return Ok(None);
        }
        self.buffer.advance(5);
        let message = self.buffer.split_to(len).freeze();
        if !compressed {
            return Ok(Some(message));
        }
        match self.encoding.as_deref() {
            Some("gzip") => gunzip(&message).map(Some),
            other => Err(HttpError::Io(format!(
                "a message is compressed with {}, which isn't supported",
                other.unwrap_or("something the server didn't name")
            ))),
        }
    }

    /// How the call ended, once [`GrpcAnswer::message`] gave `None`.
    pub fn status(self) -> GrpcStatus {
        // Without messages, the status may be among the headers.
        let (from, trailers) = match &self.trailers {
            Some(t) if t.contains_key("grpc-status") => (t, pairs(t)),
            _ if self.raw_headers.contains_key("grpc-status") => (&self.raw_headers, Vec::new()),
            _ => {
                return GrpcStatus {
                    code: 2,
                    message: "the server ended the call without a status".into(),
                    trailers: self.trailers.as_ref().map(pairs).unwrap_or_default(),
                    ..GrpcStatus::default()
                };
            }
        };
        let get = |name: &str| from.get(name).map(text);
        GrpcStatus {
            // One that isn't a number is "unknown", as is no number at all.
            code: get("grpc-status")
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(2),
            message: get("grpc-message")
                .map(|m| percent_decode_str(&m).decode_utf8_lossy().into_owned())
                .unwrap_or_default(),
            details: get("grpc-status-details-bin").and_then(|d| from_base64(&d)),
            trailers,
        }
    }

    /// The body of an answer that isn't gRPC, up to 10 MB.
    pub async fn other_body(mut self) -> Result<Bytes, HttpError> {
        let mut out = Vec::new();
        while let Some(frame) = self.body.frame().await {
            if let Ok(data) = frame.map_err(|e| map_body_error(&e))?.into_data() {
                out.extend_from_slice(&data);
            }
            if out.len() >= MAX_OTHER_BODY {
                out.truncate(MAX_OTHER_BODY);
                break;
            }
        }
        Ok(out.into())
    }
}

fn too_large() -> HttpError {
    HttpError::Io("a message is over 64 MB".into())
}

fn gunzip(bytes: &[u8]) -> Result<Bytes, HttpError> {
    let mut out = Vec::new();
    let mut from = flate2::read::MultiGzDecoder::new(bytes).take(MAX_MESSAGE as u64 + 1);
    from.read_to_end(&mut out)
        .map_err(|e| HttpError::Io(format!("a compressed message can't be read: {e}")))?;
    if out.len() > MAX_MESSAGE {
        return Err(too_large());
    }
    Ok(out.into())
}

/// A `-bin` header's value: Base64, its padding optional.
fn from_base64(value: &str) -> Option<Bytes> {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD_NO_PAD;
    let value = value.trim().trim_end_matches('=');
    STANDARD_NO_PAD.decode(value).ok().map(Bytes::from)
}

/// The messages someone writes for a call that is under way.
#[derive(Debug, Default)]
pub struct GrpcSender(Mutex<Option<mpsc::UnboundedSender<Bytes>>>);

impl GrpcSender {
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<mpsc::UnboundedSender<Bytes>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Start taking messages; they come out of the returned end.
    pub fn open(&self) -> mpsc::UnboundedReceiver<Bytes> {
        let (tx, rx) = mpsc::unbounded_channel();
        *self.lock() = Some(tx);
        rx
    }

    /// Whether messages can be sent now.
    pub fn is_open(&self) -> bool {
        self.lock().as_ref().is_some_and(|tx| !tx.is_closed())
    }

    /// `false` when the call takes no messages, or no more.
    pub fn send(&self, message: Bytes) -> bool {
        self.lock()
            .as_ref()
            .is_some_and(|tx| tx.send(message).is_ok())
    }

    /// Tell the server there are no more messages. `false` when it knew.
    pub fn finish(&self) -> bool {
        self.lock().take().is_some()
    }
}
