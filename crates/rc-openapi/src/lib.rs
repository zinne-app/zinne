//! Headless OpenAPI 3.0/3.1 loading (no GPUI).

mod apply;
mod error;
mod generate;
mod import;
mod merge;
mod report;
mod sample;
mod spec;
mod sync;

pub use apply::{ApplyError, ApplySummary, apply_sync};
pub use error::OpenApiError;
pub use generate::{DEFAULT_BASE_URL, GenEnvironment, GenOperation, Generated, generate};
pub use import::{ImportPlan, ImportResult, ReportEntry, relative_source};
pub use merge::{Field, FieldDiff, FieldOutcome, Merge, Pick, merge};
pub use report::{ReportItem, ReportKind};
pub use sample::{MAX_SAMPLE_DEPTH, MAX_SAMPLE_NODES, sample};
pub use spec::{DocId, Resolved, Snapshot, Spec, SpecVersion, load_spec};
pub use sync::{AddedOp, ChangedOp, Choices, RemovedChoice, RemovedOp, SyncPlan, plan_sync};
