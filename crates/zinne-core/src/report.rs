//! The import report shared by the OpenAPI and Postman importers.

use crate::collection::RelPath;

/// One report row: something skipped, approximated or moved by an import.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportEntry {
    /// The display label of what this is about.
    pub kind: String,
    pub message: String,
    /// OpenAPI operation key, or Postman item path `Folder / Sub / Request`
    pub context: Option<String>,
    /// The request the entry is about, once written.
    pub request: Option<RelPath>,
}
