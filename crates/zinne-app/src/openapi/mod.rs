//! "Import OpenAPI…": the spec is read and generated off the UI thread, the
//! import dialog picks where the new collection goes, it is written off the
//! UI thread too, then opened, and the import report lists what was skipped
//! or approximated (R20). "Update from OpenAPI…" previews a sync off the
//! UI thread and applies it through the model's disk queue (D1, R12).

mod import;
mod sync;

pub use import::{ImportDialog, import_summary};
pub(crate) use import::{ReadingSpec, default_destination, prepare, valid_folder_name};
pub use sync::{SyncView, key_bindings as sync_key_bindings, updated_message};
