//! HTTP engine: sends prepared requests and reports timing, errors and cancellation.

mod digest;
mod engine;
mod redirect;
pub mod serde_b64;
mod sigv4;
mod tls;
mod types;

pub use engine::{AuthSent, HttpEngine, SendAuth, Sent};
pub use sigv4::{SigV4, sends_payload_hash};
pub use types::*;
