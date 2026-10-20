use std::path::PathBuf;
use uuid::Uuid;
use zinne_runner::RunResult;

/// Most sends kept on disk; older ones are dropped on insert.
pub const MAX_SENDS: usize = 1000;
/// Largest response body kept on disk, in bytes.
pub const MAX_BODY: usize = 1024 * 1024;

/// Who a send belongs to. Text form: `req:<path>`, `draft:<uuid>`, `deleted:<uuid>`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Owner {
    Request(String),
    Draft(Uuid),
    Deleted(Uuid),
}

impl Owner {
    pub fn to_key(&self) -> String {
        match self {
            Owner::Request(p) => format!("req:{p}"),
            Owner::Draft(u) => format!("draft:{u}"),
            Owner::Deleted(u) => format!("deleted:{u}"),
        }
    }

    pub fn from_key(key: &str) -> Option<Owner> {
        if let Some(p) = key.strip_prefix("req:") {
            Some(Owner::Request(p.to_string()))
        } else if let Some(u) = key.strip_prefix("draft:") {
            Uuid::parse_str(u).ok().map(Owner::Draft)
        } else if let Some(u) = key.strip_prefix("deleted:") {
            Uuid::parse_str(u).ok().map(Owner::Deleted)
        } else {
            None
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SendMeta {
    pub at_ms: i64,
    pub collection_root: PathBuf,
    pub collection_name: String,
    pub owner: Owner,
    /// The request's effective location (`RelPath::as_str`).
    pub location: String,
    pub method: String,
    pub url: String,
    pub status: Option<u16>,
    pub error: Option<String>,
    pub duration_ms: u64,
    pub size: u64,
    pub env: Option<String>,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StoredSend {
    pub meta: SendMeta,
    /// `write_request(&request, None)` TOML.
    pub written: String,
    pub result: RunResult,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SendSummary {
    pub id: i64,
    pub meta: SendMeta,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum HistoryError {
    #[error("{0}")]
    Sqlite(String),
    #[error("{0}")]
    Io(String),
    #[error("{0}")]
    Decode(String),
    #[error("{0}")]
    Encode(String),
}

impl From<rusqlite::Error> for HistoryError {
    fn from(e: rusqlite::Error) -> Self {
        HistoryError::Sqlite(e.to_string())
    }
}
