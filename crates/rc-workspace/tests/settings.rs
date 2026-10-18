use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::time::Duration;

use rc_http::ProxySetting;
use rc_workspace::settings::{DockSide, HttpPrefs, ProxyPref, Settings, ThemeChoice};
use tempfile::TempDir;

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
