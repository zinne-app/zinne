//! "Import OpenAPI…": the spec is read and generated off the UI thread, the
//! import dialog picks where the new collection goes, it is written off the
//! UI thread too, then opened, and the import report lists what was skipped
//! or approximated (R20).

mod import;
mod report;

pub use import::{ImportDialog, import_summary};
pub(crate) use import::{ReadingSpec, prepare};
pub use report::{ReportView, kind_label};
