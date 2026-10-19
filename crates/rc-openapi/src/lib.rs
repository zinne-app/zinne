//! Headless OpenAPI 3.0/3.1 loading (no GPUI).

mod error;
mod report;
mod spec;

pub use error::OpenApiError;
pub use report::{ReportItem, ReportKind};
pub use spec::{DocId, Resolved, Snapshot, Spec, SpecVersion, load_spec};
