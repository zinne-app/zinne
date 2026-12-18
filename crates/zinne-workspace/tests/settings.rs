use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tempfile::TempDir;
use zinne_http::ProxySetting;
use zinne_workspace::settings::{
    DockSide, HttpPrefs, ProxyPref, ScriptPrefs, Settings, ThemeChoice,
};

const HANDWRITTEN: &str = r#"# my settings
theme = "mocha"   # dark
dock = "bottom"
sidebar_visible = false
recent_collections = ["/path/a", "/path/b"]
extra = 1

[http]
timeout_ms = 5000
proxy = "http://proxy:8080"
ca_file = "/ca.pem"
client_cert_pem = "/cert.pem"
skip_tls_verify = true
other = "kept"
"#;

#[test]
fn missing_settings_default() {
    let dir = TempDir::new().unwrap();
    let s = Settings::load(&dir.path().join("settings.toml")).unwrap();
    assert_eq!(s.dock, DockSide::Right);
    assert_eq!(s.theme, ThemeChoice::System);
    assert_eq!(s.http.timeout_ms, 30000);
    assert!(s.sidebar_visible);
    assert_eq!(s, Settings::default());
}

#[test]
fn roundtrip_handwritten_byte_identical() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("settings.toml");
    fs::write(&path, HANDWRITTEN).unwrap();
    let s = Settings::load(&path).unwrap();
    assert_eq!(s.theme, ThemeChoice::Mocha);
    assert_eq!(s.dock, DockSide::Bottom);
    s.save(&path).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), HANDWRITTEN);
}

#[test]
fn save_keeps_unknown_keys_and_edits_in_place() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("settings.toml");
    fs::write(&path, HANDWRITTEN).unwrap();
    let mut s = Settings::load(&path).unwrap();
    s.theme = ThemeChoice::Latte;
    s.save(&path).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert_eq!(text, HANDWRITTEN.replace("\"mocha\"", "\"latte\""));
}

#[test]
fn fresh_save_roundtrips() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("sub").join("settings.toml");
    let mut s = Settings::default();
    s.push_recent(PathBuf::from("/x"));
    s.http.proxy = ProxyPref::Off;
    s.save(&path).unwrap();
    assert_eq!(Settings::load(&path).unwrap(), s);
}

#[test]
fn push_recent_dedups_and_caps_at_10() {
    let mut s = Settings::default();
    for i in 0..12 {
        s.push_recent(PathBuf::from(format!("/c{i}")));
    }
    assert_eq!(s.recent_collections.len(), 10);
    assert_eq!(s.recent_collections[0], PathBuf::from("/c11"));
    s.push_recent(PathBuf::from("/c5"));
    assert_eq!(s.recent_collections.len(), 10);
    assert_eq!(s.recent_collections[0], PathBuf::from("/c5"));
    assert_eq!(
        s.recent_collections
            .iter()
            .filter(|p| p.as_path() == std::path::Path::new("/c5"))
            .count(),
        1
    );
}

#[test]
fn proxy_url_maps_to_manual() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("settings.toml");
    for (value, want) in [
        ("system", ProxyPref::System),
        ("off", ProxyPref::Off),
        (
            "http://p:3128",
            ProxyPref::Manual("http://p:3128".to_string()),
        ),
    ] {
        fs::write(&path, format!("[http]\nproxy = \"{value}\"\n")).unwrap();
        assert_eq!(Settings::load(&path).unwrap().http.proxy, want);
    }
}

#[test]
fn http_settings_mapping() {
    let s = Settings {
        http: HttpPrefs {
            timeout_ms: 1500,
            proxy: ProxyPref::Manual("http://p:1".into()),
            ca_file: Some("/ca.pem".into()),
            client_cert_pem: Some("/cert.pem".into()),
            skip_tls_verify: true,
        },
        ..Settings::default()
    };
    let h = s.http_settings();
    assert_eq!(h.default_timeout, Duration::from_millis(1500));
    assert_eq!(h.proxy, ProxySetting::Manual("http://p:1".into()));
    assert_eq!(h.ca_file, Some(PathBuf::from("/ca.pem")));
    assert_eq!(h.client_cert_pem, Some(PathBuf::from("/cert.pem")));
    assert!(h.skip_tls_verify);
}

#[test]
fn malformed_settings_save_refused() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("settings.toml");
    fs::write(&path, "theme = [oops").unwrap();
    let err = Settings::default().save(&path).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidData);
    assert_eq!(fs::read_to_string(&path).unwrap(), "theme = [oops");
    assert!(Settings::load(&path).is_err());
}

#[test]
fn scripts_defaults_not_written() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("settings.toml");
    let s = Settings::default();
    assert_eq!(
        s.scripts,
        ScriptPrefs {
            timeout_ms: 5000,
            memory_mb: 64
        }
    );
    s.save(&path).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(!text.contains("scripts"), "{text}");
    // Saving over a hand-written file adds nothing either.
    fs::write(&path, HANDWRITTEN).unwrap();
    Settings::load(&path).unwrap().save(&path).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), HANDWRITTEN);
    // Only the value that differs is written.
    let mut s = Settings::default();
    s.scripts.memory_mb = 128;
    s.save(&path).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("[scripts]\nmemory_mb = 128\n"), "{text}");
    assert!(!text.contains("timeout_ms = 5000"), "{text}");
}

#[test]
fn scripts_roundtrip() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("settings.toml");
    let s = Settings {
        scripts: ScriptPrefs {
            timeout_ms: 1500,
            memory_mb: 32,
        },
        ..Settings::default()
    };
    s.save(&path).unwrap();
    assert_eq!(Settings::load(&path).unwrap(), s);
    // A hand-written table round-trips byte-identically, defaults included.
    let text = format!("{HANDWRITTEN}\n[scripts]\ntimeout_ms = 5000 # default\nmemory_mb = 16\n");
    fs::write(&path, &text).unwrap();
    let loaded = Settings::load(&path).unwrap();
    assert_eq!(loaded.scripts.memory_mb, 16);
    loaded.save(&path).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
    let limits = loaded.script_limits();
    assert_eq!(limits.timeout, Duration::from_millis(5000));
    assert_eq!(limits.memory_bytes, 16 * 1024 * 1024);
}

#[test]
fn script_limits_clamped() {
    let s = Settings {
        scripts: ScriptPrefs {
            timeout_ms: 0,
            memory_mb: 1,
        },
        ..Settings::default()
    };
    let limits = s.script_limits();
    assert_eq!(limits.timeout, Duration::from_millis(100));
    assert_eq!(limits.memory_bytes, 8 * 1024 * 1024);
    let d = Settings::default().script_limits();
    assert_eq!(d, zinne_runner::Limits::default());
}

#[test]
fn settings_path_is_dot_config_under_home() {
    let path = Settings::path_for(None, Some(Path::new("/home/me")));
    assert_eq!(
        path,
        Some(PathBuf::from("/home/me/.config/zinne/settings.toml"))
    );
}

#[test]
fn settings_path_follows_absolute_xdg_config_home() {
    let path = Settings::path_for(Some(OsStr::new("/xdg")), Some(Path::new("/home/me")));
    assert_eq!(path, Some(PathBuf::from("/xdg/zinne/settings.toml")));
}

#[test]
fn settings_path_ignores_empty_or_relative_xdg_config_home() {
    for xdg in ["", "relative/dir"] {
        let path = Settings::path_for(Some(OsStr::new(xdg)), Some(Path::new("/home/me")));
        assert_eq!(
            path,
            Some(PathBuf::from("/home/me/.config/zinne/settings.toml")),
            "{xdg:?}"
        );
    }
}

#[test]
fn settings_path_needs_a_home_without_xdg_config_home() {
    assert_eq!(Settings::path_for(None, None), None);
}

#[test]
fn history_path_rules() {
    use std::ffi::OsStr;
    use std::path::{Path, PathBuf};
    use zinne_workspace::settings::history_path;
    assert_eq!(
        history_path(Some(OsStr::new("/x")), Some(Path::new("/h"))),
        Some(PathBuf::from("/x/zinne/history.sqlite"))
    );
    assert_eq!(
        history_path(Some(OsStr::new("rel")), Some(Path::new("/h"))),
        Some(PathBuf::from("/h/.local/share/zinne/history.sqlite"))
    );
    assert_eq!(history_path(None, None), None);
}

#[test]
fn wrap_response_round_trips() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("settings.toml");
    let mut s = Settings::default();
    assert!(!s.wrap_response);
    s.save(&path).unwrap();
    assert!(!Settings::load(&path).unwrap().wrap_response);
    s.wrap_response = true;
    s.save(&path).unwrap();
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("wrap_response = true")
    );
    assert!(Settings::load(&path).unwrap().wrap_response);
}

#[test]
fn history_visible_round_trips() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("settings.toml");
    let mut s = Settings::default();
    assert!(!s.history_visible);
    s.history_visible = true;
    s.save(&path).unwrap();
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("history_visible = true")
    );
    assert!(Settings::load(&path).unwrap().history_visible);

    // A hand-written file keeps its own formatting around the new key.
    let text = HANDWRITTEN.replace("extra = 1", "history_visible = true\nextra = 1");
    fs::write(&path, &text).unwrap();
    let loaded = Settings::load(&path).unwrap();
    assert!(loaded.history_visible);
    loaded.save(&path).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
}
