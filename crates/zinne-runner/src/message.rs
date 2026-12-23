//! Turning a saved WebSocket message into what goes over the wire.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use zinne_core::model::{Message, MessageKind};
use zinne_core::vars::VarContext;
use zinne_http::WsPayload;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MessageError {
    /// Holds what the decoder said, never the text itself.
    #[error("the binary message isn't valid Base64: {0}")]
    Base64(String),
    /// It isn't the message the gRPC method takes.
    #[error(transparent)]
    Grpc(zinne_grpc::SchemaError),
}

/// `message` with its variables filled in, and the names that didn't
/// resolve. JSON goes out exactly as written; Base64 may have line breaks.
pub fn message_payload(
    message: &Message,
    vars: &VarContext,
) -> Result<(WsPayload, Vec<String>), MessageError> {
    let done = vars.interpolate(&message.content);
    let payload = match message.kind {
        MessageKind::Text | MessageKind::Json => WsPayload::Text(done.text),
        MessageKind::Binary => {
            let packed: String = done.text.split_whitespace().collect();
            let bytes = STANDARD
                .decode(packed)
                .map_err(|e| MessageError::Base64(e.to_string()))?;
            WsPayload::Binary(bytes.into())
        }
    };
    Ok((payload, done.unresolved))
}
