//! Shows a URL in the system browser, for OAuth 2.0 browser sign-in.

use std::process::Command;
use std::sync::Arc;

use zinne_runner::BrowserOpener;

/// The command (and leading arguments) that opens a URL in the default browser.
#[cfg(target_os = "macos")]
const OPEN: &[&str] = &["open"];
/// Not `cmd /c start`: cmd would split the URL at its `&`s.
#[cfg(windows)]
const OPEN: &[&str] = &["rundll32", "url.dll,FileProtocolHandler"];
#[cfg(not(any(target_os = "macos", windows)))]
const OPEN: &[&str] = &["xdg-open"];

/// Opens a URL with `open` (macOS), `rundll32 url.dll` (Windows) or
/// `xdg-open` (elsewhere), started directly (no shell) and not waited for;
/// only a failure to start it is reported. The child is reaped on a thread of
/// its own.
pub fn system_browser() -> BrowserOpener {
    Arc::new(|url: &str| {
        let mut child = Command::new(OPEN[0]).args(&OPEN[1..]).arg(url).spawn()?;
        std::thread::spawn(move || child.wait());
        Ok(())
    })
}
