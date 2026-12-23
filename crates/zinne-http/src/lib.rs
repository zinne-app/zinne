//! HTTP engine: sends prepared requests and reports timing, errors and cancellation.

mod cookies;
mod digest;
mod engine;
mod grpc;
mod redirect;
pub mod serde_b64;
mod sigv4;
mod sse;
mod tls;
mod types;
mod ws;

pub use cookies::{CookieError, CookieInfo, cookie_domain};
pub use engine::{AuthSent, HttpEngine, SendAuth, Sent};
pub use grpc::{GrpcAnswer, GrpcBody, GrpcSender, GrpcStatus};
pub use sigv4::{SigV4, sends_payload_hash};
pub use sse::{Live, LiveEvent, MAX_STREAM_BODY, SseEvent};
pub use types::*;
pub use ws::{WebSocket, WsClose, WsCommand, WsEvent, WsPayload, WsSent, close_code_name};
