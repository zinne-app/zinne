//! The app-wide workspace entity and the global tokio runner.

use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use gpui_kit::{AppContext as _, Context, Global, Task};
use rc_workspace::runs::Runner;
use rc_workspace::settings::Settings;
use rc_workspace::workspace::{CollectionId, LoadedCollection, Workspace, WorkspaceError};

/// The headless workspace plus where its settings are saved. `settings_path`
/// is `None` when there is nowhere to save, or the settings file was
/// unreadable at startup (it is never written over).
pub struct WorkspaceModel {
    pub ws: Workspace,
    pub settings_path: Option<PathBuf>,
    saves: Arc<SaveOrder>,
}

/// The HTTP runtime, shared by every view.
pub struct RunnerGlobal(pub Arc<Runner>);

impl Global for RunnerGlobal {}

/// Background settings saves finish in any order; the gate makes sure an
/// older snapshot never lands after a newer one.
#[derive(Default)]
struct SaveOrder {
    latest: AtomicU64,
    lock: Mutex<()>,
}

/// The settings to start with, from [`load_settings`].
pub struct StartupSettings {
    pub settings: Settings,
    pub path: Option<PathBuf>,
    /// The notification to show once the window exists.
    pub error: Option<String>,
}

/// Load settings from `path`. An unreadable or invalid file gives the
/// defaults, no save path, and an error message.
pub fn load_settings(path: Option<PathBuf>) -> StartupSettings {
    let Some(path) = path else {
        return StartupSettings {
            settings: Settings::default(),
            path: None,
            error: None,
        };
    };
    match Settings::load(&path) {
        Ok(settings) => StartupSettings {
            settings,
            path: Some(path),
            error: None,
        },
        Err(e) => StartupSettings {
            settings: Settings::default(),
            path: None,
            error: Some(format!(
                "Settings file is invalid: {e}; changes won't be saved"
            )),
        },
    }
}

impl WorkspaceModel {
    pub fn new(ws: Workspace, settings_path: Option<PathBuf>) -> WorkspaceModel {
        WorkspaceModel {
            ws,
            settings_path,
            saves: Arc::default(),
        }
    }

    /// Write a snapshot of the settings off the UI thread. Resolves to `Ok`
    /// at once when there is no settings path, or when a newer save superseded
    /// this one.
    pub fn save_settings(&self, cx: &mut Context<Self>) -> Task<io::Result<()>> {
        let Some(path) = self.settings_path.clone() else {
            return Task::ready(Ok(()));
        };
        let settings = self.ws.settings().clone();
        let saves = Arc::clone(&self.saves);
        let generation = saves.latest.fetch_add(1, Ordering::SeqCst) + 1;
        cx.background_spawn(async move {
            let _guard = saves.lock.lock().unwrap_or_else(|e| e.into_inner());
            if saves.latest.load(Ordering::SeqCst) != generation {
                return Ok(());
            }
            settings.save(&path)
        })
    }

    /// Load the collection at `root` off the UI thread, then open it.
    /// Resolves to `None` when `root` is no longer a directory.
    pub fn open_in_background(
        &self,
        root: PathBuf,
        cx: &mut Context<Self>,
    ) -> Task<Result<Option<CollectionId>, WorkspaceError>> {
        let http = self.ws.settings().http_settings();
        let load = cx.background_spawn(async move {
            if !root.is_dir() {
                return Ok(None);
            }
            LoadedCollection::load(&root, http).map(Some)
        });
        cx.spawn(async move |this, cx| {
            let Some(loaded) = load.await? else {
                return Ok(None);
            };
            let id = this
                .update(cx, |m, cx| {
                    let id = m.ws.open_loaded(loaded);
                    cx.notify();
                    id
                })
                .map_err(|e| io::Error::other(e.to_string()))?;
            Ok(Some(id))
        })
    }
}
