//! Startup options from the environment, and the startup-time probe.
//!
//! - `ZINNE_OPEN=<dir>` opens that collection instead of the most recent one.
//! - `ZINNE_MEASURE_STARTUP=1` prints `history_opened=<bool>` and
//!   `startup_ms=<n>` once the app is interactive, then quits. It never
//!   writes the settings.

use std::io::Write as _;
use std::path::PathBuf;
use std::time::Instant;

use gpui_kit::{App, Global};
use zinne_workspace::settings::Settings;

use crate::model::{StartupSettings, load_settings};

#[derive(Debug, Default)]
pub struct StartupEnv {
    pub measure: bool,
    pub open: Option<PathBuf>,
}

impl StartupEnv {
    pub fn from_env() -> StartupEnv {
        StartupEnv::from_vars(|name| std::env::var_os(name))
    }

    pub fn from_vars(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> StartupEnv {
        StartupEnv {
            measure: var("ZINNE_MEASURE_STARTUP").is_some_and(|v| v == "1"),
            open: var("ZINNE_OPEN")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
        }
    }

    /// `ZINNE_OPEN`, or else the most recent collection.
    pub fn collection_to_open(&self, settings: &Settings) -> Option<PathBuf> {
        self.open
            .clone()
            .or_else(|| settings.recent_collections.first().cloned())
    }
}

/// [`load_settings`]; when measuring, without a save path, so nothing the
/// app does writes the user's settings.
pub fn startup_settings(env: &StartupEnv, path: Option<PathBuf>) -> StartupSettings {
    let mut start = load_settings(path);
    if env.measure {
        start.path = None;
    }
    start
}

/// Present while measuring startup. The app is interactive at the first
/// render of the shell, or, when a collection is being opened, at the first
/// render once it is open (shown in the sidebar).
pub struct StartupProbe {
    start: Instant,
    wait_for_collection: bool,
    reported: Option<u64>,
}

impl Global for StartupProbe {}

impl StartupProbe {
    pub fn new(start: Instant, wait_for_collection: bool) -> StartupProbe {
        StartupProbe {
            start,
            wait_for_collection,
            reported: None,
        }
    }

    /// The startup time printed, once it has been.
    pub fn reported(&self) -> Option<u64> {
        self.reported
    }
}

/// Called by the shell on every render: the first one that counts prints
/// `history_opened=<bool>` (whether the history worker had started), then
/// `startup_ms=<n>`, and quits the app.
pub(crate) fn shell_rendered(has_collection: bool, history_opened: bool, cx: &mut App) {
    let Some(probe) = cx.try_global::<StartupProbe>() else {
        return;
    };
    if probe.reported.is_some() || (probe.wait_for_collection && !has_collection) {
        return;
    }
    let ms = probe.start.elapsed().as_millis() as u64;
    cx.global_mut::<StartupProbe>().reported = Some(ms);
    let mut out = std::io::stdout().lock();
    writeln!(out, "history_opened={history_opened}").ok();
    writeln!(out, "startup_ms={ms}").ok();
    out.flush().ok();
    cx.defer(|cx| cx.quit());
}
