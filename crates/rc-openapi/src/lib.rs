//! Headless OpenAPI 3.0/3.1 loading (no GPUI).

mod error;
mod report;
mod sample;
mod spec;

pub use error::OpenApiError;
pub use report::{ReportItem, ReportKind};
pub use sample::{MAX_SAMPLE_DEPTH, MAX_SAMPLE_NODES, sample};
pub use spec::{DocId, Resolved, Snapshot, Spec, SpecVersion, load_spec};
