use std::io;
use std::path::PathBuf;

/// Why a spec could not be loaded. Problems with `$ref`s are never errors;
/// they are [`crate::ReportItem`]s.
#[derive(Debug, thiserror::Error)]
pub enum OpenApiError {
    #[error("could not read {}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("{}: {message}", path.display())]
    Parse { path: PathBuf, message: String },
    #[error("{} is not an OpenAPI document (no `openapi` field)", .0.display())]
    NotOpenApi(PathBuf),
    #[error("Swagger 2.0 isn't supported; convert it to OpenAPI 3 first")]
    Swagger2,
    #[error("OpenAPI {0} isn't supported (3.0 and 3.1 are)")]
    UnsupportedVersion(String),
    #[error("no OpenAPI source named `{0}` in this collection")]
    UnknownSource(String),
    #[error("the snapshot {0} is missing")]
    MissingSnapshot(String),
    #[error("the [[openapi]] entry `{0}` has an invalid name or snapshot path")]
    InvalidSource(String),
}
