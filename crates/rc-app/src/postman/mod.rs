//! "Import Postman Collection…": the collection (and any environments added
//! in the dialog) is read and mapped off the UI thread, the import dialog
//! picks where the new collection goes and which candidates stay secret
//! (R19), it is written off the UI thread too, then opened, and the shared
//! import report lists what was skipped or approximated (D3, D4).
//! "Import Postman Environment…" imports environment and globals files into
//! an open collection through the model's disk queue (`env_import.rs`).

mod env_import;
mod import;
mod secrets;

pub use env_import::{COLLECTION_GONE, EnvImportDialog, env_imported_message};
pub(crate) use env_import::{ReadingPostmanEnv, prepare as prepare_env};
pub use import::{PostmanImportDialog, imported_message, postman_summary};
pub(crate) use import::{ReadingPostman, prepare};
pub use secrets::{SecretToggled, SecretsSection, secret_row_text};

use gpui_kit::KeyBinding;

/// Enter presses the focused button or toggle in the Postman dialogs
/// instead of confirming them (the `SyncDetail` precedent).
pub fn key_bindings() -> Vec<KeyBinding> {
    let mut bindings = secrets::key_bindings();
    bindings.extend(import::key_bindings());
    bindings
}
