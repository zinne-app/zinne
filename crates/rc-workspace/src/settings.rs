//! App settings in `dirs::config_dir()/rest-client/settings.toml`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rc_core::collection::write_atomic;
use rc_core::error::FormatError;
use rc_core::format::write::{Schema, reconcile, to_document};
use rc_http::{HttpSettings, ProxySetting};
use serde::{Deserialize, Serialize};
use toml_edit::{DocumentMut, Item, Value};

/// Placeholder app directory name under the platform config directory.
pub const APP_DIR_NAME: &str = "rest-client";
const SETTINGS_FILE: &str = "settings.toml";
const MAX_RECENT: usize = 10;
const DEFAULT_TIMEOUT_MS: u64 = 30_000;
/// Script limits (D1, R10) and the floors `script_limits` clamps to.
const DEFAULT_SCRIPT_TIMEOUT_MS: u64 = 5_000;
const DEFAULT_SCRIPT_MEMORY_MB: u64 = 64;
const MIN_SCRIPT_TIMEOUT_MS: u64 = 100;
const MIN_SCRIPT_MEMORY_MB: u64 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    #[default]
    System,
    Latte,
    Frappe,
    Macchiato,
    Mocha,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DockSide {
    #[default]
    Right,
    Bottom,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub enum ProxyPref {
    #[default]
    System,
    Off,
    Manual(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct HttpPrefs {
    pub timeout_ms: u64,
    pub proxy: ProxyPref,
    pub ca_file: Option<PathBuf>,
    /// Client certificate and key in one PEM file.
    pub client_cert_pem: Option<PathBuf>,
    pub skip_tls_verify: bool,
}

impl Default for HttpPrefs {
    fn default() -> Self {
        HttpPrefs {
            timeout_ms: DEFAULT_TIMEOUT_MS,
            proxy: ProxyPref::System,
            ca_file: None,
            client_cert_pem: None,
            skip_tls_verify: false,
        }
    }
}

/// Limits for each pre-request and post-response script.
#[derive(Clone, Debug, PartialEq)]
pub struct ScriptPrefs {
    pub timeout_ms: u64,
    pub memory_mb: u64,
}

impl Default for ScriptPrefs {
    fn default() -> Self {
        ScriptPrefs {
            timeout_ms: DEFAULT_SCRIPT_TIMEOUT_MS,
            memory_mb: DEFAULT_SCRIPT_MEMORY_MB,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub theme: ThemeChoice,
    pub dock: DockSide,
    pub sidebar_visible: bool,
    /// Most recent first. Stored as strings, so a non-UTF-8 path is saved
    /// lossily (invalid bytes become U+FFFD).
    pub recent_collections: Vec<PathBuf>,
    pub http: HttpPrefs,
    pub scripts: ScriptPrefs,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme: ThemeChoice::System,
            dock: DockSide::Right,
            sidebar_visible: true,
            recent_collections: Vec::new(),
            http: HttpPrefs::default(),
            scripts: ScriptPrefs::default(),
        }
    }
}

/// On-disk shape. Missing keys take the model defaults.
#[derive(Serialize, Deserialize)]
#[serde(default)]
struct FileSettings {
    theme: ThemeChoice,
    dock: DockSide,
    sidebar_visible: bool,
    recent_collections: Vec<String>,
    http: FileHttp,
    /// Only values that differ from the defaults are written (R10).
    #[serde(skip_serializing_if = "FileScripts::is_empty")]
    scripts: FileScripts,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct FileScripts {
    #[serde(skip_serializing_if = "Option::is_none")]
    timeout_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    memory_mb: Option<u64>,
}

impl FileScripts {
    fn is_empty(&self) -> bool {
        self.timeout_ms.is_none() && self.memory_mb.is_none()
    }
}

impl From<&ScriptPrefs> for FileScripts {
    fn from(s: &ScriptPrefs) -> Self {
        let d = ScriptPrefs::default();
        FileScripts {
            timeout_ms: (s.timeout_ms != d.timeout_ms).then_some(s.timeout_ms),
            memory_mb: (s.memory_mb != d.memory_mb).then_some(s.memory_mb),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct FileHttp {
    timeout_ms: u64,
    /// `system`, `off`, or a proxy URL.
    proxy: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    ca_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    client_cert_pem: Option<String>,
    skip_tls_verify: bool,
}

impl Default for FileSettings {
    fn default() -> Self {
        Self::from(&Settings::default())
    }
}

impl Default for FileHttp {
    fn default() -> Self {
        Self::from(&HttpPrefs::default())
    }
}

fn lossy(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

impl From<&Settings> for FileSettings {
    fn from(s: &Settings) -> Self {
        FileSettings {
            theme: s.theme,
            dock: s.dock,
            sidebar_visible: s.sidebar_visible,
            recent_collections: s.recent_collections.iter().map(|p| lossy(p)).collect(),
            http: FileHttp::from(&s.http),
            scripts: FileScripts::from(&s.scripts),
        }
    }
}

impl From<&HttpPrefs> for FileHttp {
    fn from(h: &HttpPrefs) -> Self {
        FileHttp {
            timeout_ms: h.timeout_ms,
            proxy: match &h.proxy {
                ProxyPref::System => "system".to_string(),
                ProxyPref::Off => "off".to_string(),
                ProxyPref::Manual(url) => url.clone(),
            },
            ca_file: h.ca_file.as_deref().map(lossy),
            client_cert_pem: h.client_cert_pem.as_deref().map(lossy),
            skip_tls_verify: h.skip_tls_verify,
        }
    }
}

impl From<FileSettings> for Settings {
    fn from(f: FileSettings) -> Self {
        Settings {
            theme: f.theme,
            dock: f.dock,
            sidebar_visible: f.sidebar_visible,
            recent_collections: f
                .recent_collections
                .into_iter()
                .map(PathBuf::from)
                .collect(),
            http: HttpPrefs {
                timeout_ms: f.http.timeout_ms,
                proxy: match f.http.proxy.as_str() {
                    "system" => ProxyPref::System,
                    "off" => ProxyPref::Off,
                    url => ProxyPref::Manual(url.to_string()),
                },
                ca_file: f.http.ca_file.map(PathBuf::from),
                client_cert_pem: f.http.client_cert_pem.map(PathBuf::from),
                skip_tls_verify: f.http.skip_tls_verify,
            },
            scripts: ScriptPrefs {
                timeout_ms: f.scripts.timeout_ms.unwrap_or(DEFAULT_SCRIPT_TIMEOUT_MS),
                memory_mb: f.scripts.memory_mb.unwrap_or(DEFAULT_SCRIPT_MEMORY_MB),
            },
        }
    }
}

impl Settings {
    /// `dirs::config_dir()/rest-client/settings.toml`, if the platform has a
    /// config directory.
    pub fn default_path() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join(APP_DIR_NAME).join(SETTINGS_FILE))
    }

    /// Read the settings file; a missing file means the defaults.
    pub fn load(path: &Path) -> Result<Settings, FormatError> {
        let text = match fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Settings::default()),
            Err(e) => {
                return Err(FormatError::new(format!(
                    "cannot read {}: {e}",
                    path.display()
                )));
            }
        };
        let file: FileSettings = toml::from_str(&text).map_err(|e| FormatError {
            line: e
                .span()
                .map(|s| text[..s.start.min(text.len())].matches('\n').count() + 1),
            message: e.message().to_string(),
        })?;
        Ok(file.into())
    }

    /// Write the file atomically, keeping unknown keys, comments and the
    /// formatting of everything unchanged. A malformed existing file is an
    /// `InvalidData` error and nothing is written.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let existing = match fs::read_to_string(path) {
            Ok(t) => Some(t.parse::<DocumentMut>().map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{} is malformed, not overwriting: {e}", path.display()),
                )
            })?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        let fresh = to_document(&FileSettings::from(self));
        let text = match existing {
            Some(mut doc) => {
                reconcile(&mut doc, &fresh, &SettingsSchema);
                doc.to_string()
            }
            None => fresh.to_string(),
        };
        write_atomic(path, &text)
    }

    /// Put `root` first, dropping an earlier occurrence and anything past ten.
    pub fn push_recent(&mut self, root: PathBuf) {
        self.recent_collections.retain(|p| *p != root);
        self.recent_collections.insert(0, root);
        self.recent_collections.truncate(MAX_RECENT);
    }

    pub fn http_settings(&self) -> HttpSettings {
        HttpSettings {
            default_timeout: Duration::from_millis(self.http.timeout_ms),
            ca_file: self.http.ca_file.clone(),
            client_cert_pem: self.http.client_cert_pem.clone(),
            proxy: match &self.http.proxy {
                ProxyPref::System => ProxySetting::System,
                ProxyPref::Off => ProxySetting::Off,
                ProxyPref::Manual(url) => ProxySetting::Manual(url.clone()),
            },
            skip_tls_verify: self.http.skip_tls_verify,
        }
    }

    /// The script limits, the timeout clamped to at least 100 ms and the
    /// memory to at least 8 MiB (R10).
    pub fn script_limits(&self) -> rc_runner::Limits {
        let memory_mb = self.scripts.memory_mb.max(MIN_SCRIPT_MEMORY_MB);
        rc_runner::Limits {
            timeout: Duration::from_millis(self.scripts.timeout_ms.max(MIN_SCRIPT_TIMEOUT_MS)),
            memory_bytes: usize::try_from(memory_mb.saturating_mul(1024 * 1024))
                .unwrap_or(usize::MAX),
        }
    }
}

struct SettingsSchema;

impl Schema for SettingsSchema {
    fn owns(&self, path: &[&str], key: &str) -> bool {
        match path {
            [] => matches!(
                key,
                "theme" | "dock" | "sidebar_visible" | "recent_collections" | "http" | "scripts"
            ),
            ["scripts"] => matches!(key, "timeout_ms" | "memory_mb"),
            ["http"] => matches!(
                key,
                "timeout_ms" | "proxy" | "ca_file" | "client_cert_pem" | "skip_tls_verify"
            ),
            _ => false,
        }
    }

    /// Whether the key being absent parses to the same value as `item`.
    fn is_default(&self, path: &[&str], key: &str, item: &Item) -> bool {
        match (path, key) {
            ([], "http" | "scripts") => {
                matches!(item, Item::Table(_) | Item::Value(Value::InlineTable(_)))
            }
            ([], "theme") => item.as_str() == Some("system"),
            ([], "dock") => item.as_str() == Some("right"),
            ([], "sidebar_visible") => item.as_bool() == Some(true),
            ([], "recent_collections") => item.as_array().is_some_and(|a| a.is_empty()),
            (["http"], "timeout_ms") => item.as_integer() == Some(DEFAULT_TIMEOUT_MS as i64),
            (["http"], "proxy") => item.as_str() == Some("system"),
            (["http"], "skip_tls_verify") => item.as_bool() == Some(false),
            (["scripts"], "timeout_ms") => {
                item.as_integer() == Some(DEFAULT_SCRIPT_TIMEOUT_MS as i64)
            }
            (["scripts"], "memory_mb") => {
                item.as_integer() == Some(DEFAULT_SCRIPT_MEMORY_MB as i64)
            }
            _ => false,
        }
    }
}
