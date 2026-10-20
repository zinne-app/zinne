//! Headless send history: records, a SQLite store and a worker-thread handle.
mod handle;
mod record;
mod store;

pub use handle::HistoryHandle;
pub use record::{HistoryError, MAX_BODY, MAX_SENDS, Owner, SendMeta, SendSummary, StoredSend};
pub use store::HistoryStore;
