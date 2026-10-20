//! Headless cURL command parsing (no GPUI).

mod emit;
mod parse;
mod split;

pub use emit::{notice_summary, substitute_base_url, to_curl};
pub use parse::{CurlImport, CurlNotice, looks_like_curl, parse_curl};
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
