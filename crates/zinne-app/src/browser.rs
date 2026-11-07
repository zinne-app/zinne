//! Shows a URL in the system browser, for OAuth 2.0 browser sign-in.

use std::process::Command;
use std::sync::Arc;

use zinne_runner::BrowserOpener;

/// The command that opens a URL in the default browser.
#[cfg(target_os = "macos")]
const OPEN: &str = "open";
#[cfg(not(target_os = "macos"))]
const OPEN: &str = "xdg-open";

/// Opens a URL with `open` (macOS) or `xdg-open` (elsewhere), started
/// directly (no shell) and not waited for; only a failure to start it is
/// reported. The child is reaped on a thread of its own.
pub fn system_browser() -> BrowserOpener {
    Arc::new(|url: &str| {
        let mut child = Command::new(OPEN).arg(url).spawn()?;
        std::thread::spawn(move || child.wait());
        Ok(())
    })
}
