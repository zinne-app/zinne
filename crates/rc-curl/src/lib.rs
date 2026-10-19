//! Headless cURL command parsing (no GPUI).

mod split;

pub use split::{Split, split_command};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CurlError {
    #[error("unterminated {0} quote")]
    UnterminatedQuote(char),
    #[error("not a curl command")]
    NotCurl,
    #[error("no URL in the command")]
    NoUrl,
    #[error("{0} needs a value")]
    MissingValue(String),
}
