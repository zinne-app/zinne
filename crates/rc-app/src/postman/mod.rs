//! "Import Postman Collection…": the collection (and any environments added
//! in the dialog) is read and mapped off the UI thread, the import dialog
//! picks where the new collection goes and which candidates stay secret
//! (R19), it is written off the UI thread too, then opened, and the shared
//! import report lists what was skipped or approximated (D3, D4).

mod import;
mod secrets;

pub use import::{PostmanImportDialog, imported_message, postman_summary};
pub(crate) use import::{ReadingPostman, prepare};
pub use secrets::{SecretToggled, SecretsSection, key_bindings, secret_row_text};
