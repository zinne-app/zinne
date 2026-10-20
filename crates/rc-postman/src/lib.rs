//! Headless Postman import: reads, classifies and (in later modules) maps
//! Postman collections and environments. No GPUI.

mod error;
mod read;
mod report;

pub use error::PostmanError;
pub use read::{FileKind, PostmanFile, SchemaVersion, read_file};
pub use report::{ReportItem, ReportKind};
