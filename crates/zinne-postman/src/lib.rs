//! Headless Postman import: reads, classifies and (in later modules) maps
//! Postman collections and environments. No GPUI.

mod auth;
mod body;
mod collection;
mod env;
mod env_import;
mod error;
mod import;
mod read;
mod report;
mod secrets;

pub use collection::{PmCollection, PmFolder, PmNode, PmRequest, map_collection};
pub use env::{PmEnvironment, map_environment, map_globals};
pub use env_import::{EnvImport, EnvImportSummary};
pub use error::PostmanError;
pub use import::{ImportResult, ImportSummary, PostmanImport};
pub use read::{FileKind, PostmanFile, SchemaVersion, read_file};
pub use report::{ReportItem, ReportKind};
pub use secrets::{SecretCandidate, SecretReason, SecretScope, looks_secret, secret_candidates};
