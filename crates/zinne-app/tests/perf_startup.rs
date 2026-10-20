//! Startup time, measured on the release binary with `ZINNE_MEASURE_STARTUP=1`.
//! The display-dependent checks are ignored; run them in release:
//! `cargo test --release -p zinne-app --test perf_startup -- --ignored --nocapture`.

use std::fs;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use gpui_kit::base::Root;
use gpui_kit::{AppContext as _, TestAppContext};
use tempfile::TempDir;
use zinne_app::model::WorkspaceModel;
use zinne_app::shell::Shell;
use zinne_app::startup::{StartupEnv, StartupProbe, startup_settings};
use zinne_workspace::settings::Settings;
use zinne_workspace::workspace::Workspace;

const RUNS: usize = 5;

/// One app at a time, so the measurements don't compete.
static SERIAL: Mutex<()> = Mutex::new(());

/// 500 requests in 25 folders of 20.
fn write_500_requests(root: &Path) {
    fs::write(
        root.join("collection.toml"),
        "version = 1\nname = \"Big\"\n\n[vars]\nbaseUrl = \"http://127.0.0.1:1\"\n",
    )
    .unwrap();
    for f in 0..25 {
        let dir = root.join(format!("folder-{f:02}"));
        fs::create_dir(&dir).unwrap();
        for r in 0..20 {
            fs::write(
                dir.join(format!("request-{r:02}.toml")),
                format!(
                    "name = \"Request {f}-{r}\"\nmethod = \"GET\"\n\
                     url = \"{{{{baseUrl}}}}/items/{r}\"\n\n[headers]\nX-Request = \"{r}\"\n"
                ),
            )
            .unwrap();
        }
    }
}

fn sample_settings(dir: &Path, recent: &Path) -> PathBuf {
    let path = dir.join("settings.toml");
    let settings = Settings {
        recent_collections: vec![recent.to_path_buf()],
        ..Settings::default()
    };
    settings.save(&path).unwrap();
    path
}

#[test]
fn startup_env_reads_the_variables() {
    let env = StartupEnv::from_vars(|name| match name {
        "ZINNE_MEASURE_STARTUP" => Some("1".into()),
        "ZINNE_OPEN" => Some("/tmp/big".into()),
        _ => None,
    });
    assert!(env.measure);
    assert_eq!(env.open, Some(PathBuf::from("/tmp/big")));

    let env = StartupEnv::from_vars(|name| match name {
        "ZINNE_MEASURE_STARTUP" => Some("0".into()),
        "ZINNE_OPEN" => Some("".into()),
        _ => None,
    });
    assert!(!env.measure);
    assert_eq!(env.open, None);
}

#[test]
fn startup_opens_rc_open_instead_of_the_most_recent() {
    let dir = TempDir::new().unwrap();
    let path = sample_settings(dir.path(), Path::new("/recent"));
    let plain = StartupEnv::default();
    let start = startup_settings(&plain, Some(path.clone()));
    assert_eq!(
        plain.collection_to_open(&start.settings),
        Some("/recent".into())
    );
    let env = StartupEnv {
        open: Some("/big".into()),
        ..StartupEnv::default()
    };
    assert_eq!(env.collection_to_open(&start.settings), Some("/big".into()));
}

/// Measuring must never change the user's config: no settings path, so
/// opening a collection (which pushes it to the recent list) writes nothing.
#[gpui_kit::test]
async fn measure_mode_never_writes_settings(cx: &mut TestAppContext) {
    let dir = TempDir::new().unwrap();
    let big = dir.path().join("big");
    fs::create_dir(&big).unwrap();
    write_500_requests(&big);
    let path = sample_settings(dir.path(), Path::new("/recent"));
    let before = fs::read(&path).unwrap();

    let env = StartupEnv {
        measure: true,
        open: Some(big.clone()),
    };
    let start = startup_settings(&env, Some(path.clone()));
    assert_eq!(start.path, None);
    assert_eq!(
        start.settings.recent_collections,
        vec![PathBuf::from("/recent")]
    );

    let model = cx.new(|_| WorkspaceModel::new(Workspace::new(start.settings), start.path));
    let open = model.update(cx, |m, cx| m.open_in_background(big.clone(), cx));
    open.await.unwrap().expect("opened");
    cx.run_until_parked();
    model.read_with(cx, |m, _| {
        assert_eq!(m.ws.settings().recent_collections[0], big);
    });
    let quit = model.update(cx, |m, cx| m.save_settings(cx));
    quit.await.unwrap();
    assert_eq!(fs::read(&path).unwrap(), before);
}

/// With a collection to open, startup ends at the first render that shows it,
/// and it is reported once.
#[gpui_kit::test]
async fn probe_waits_for_the_opened_collection(cx: &mut TestAppContext) {
    let dir = TempDir::new().unwrap();
    write_500_requests(dir.path());
    cx.update(|cx| {
        gpui_kit::init(cx);
        zinne_app::theme::load_themes(cx);
        cx.set_global(StartupProbe::new(Instant::now(), true));
    });
    let model = cx.new(|_| WorkspaceModel::new(Workspace::new(Settings::default()), None));
    let shell_model = model.clone();
    let (_root, vcx) = cx.add_window_view(move |window, cx| {
        let shell = cx.new(|cx| Shell::new(shell_model, window, cx));
        Root::new(shell, window, cx)
    });
    vcx.run_until_parked();
    assert_eq!(
        vcx.update(|_, cx| cx.global::<StartupProbe>().reported()),
        None
    );

    let root = dir.path().to_path_buf();
    let open = model.update(vcx, |m, cx| m.open_in_background(root, cx));
    open.await.unwrap().expect("opened");
    vcx.run_until_parked();
    let first = vcx.update(|_, cx| cx.global::<StartupProbe>().reported());
    assert!(first.is_some());
    vcx.update(|window, _| window.refresh());
    vcx.run_until_parked();
    assert_eq!(
        vcx.update(|_, cx| cx.global::<StartupProbe>().reported()),
        first
    );
}

/// Without a collection to open, the first render is the end of startup.
#[gpui_kit::test]
fn probe_reports_on_the_first_render(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        zinne_app::theme::load_themes(cx);
        cx.set_global(StartupProbe::new(Instant::now(), false));
    });
    let model = cx.new(|_| WorkspaceModel::new(Workspace::new(Settings::default()), None));
    let (_root, vcx) = cx.add_window_view(move |window, cx| {
        let shell = cx.new(|cx| Shell::new(model, window, cx));
        Root::new(shell, window, cx)
    });
    vcx.run_until_parked();
    assert!(
        vcx.update(|_, cx| cx.global::<StartupProbe>().reported())
            .is_some()
    );
}

/// Whether a window can be opened here. Set `ZINNE_NO_DISPLAY=1` to skip anyway.
fn display_available() -> Result<(), String> {
    if std::env::var_os("ZINNE_NO_DISPLAY").is_some() {
        return Err("ZINNE_NO_DISPLAY is set".into());
    }
    #[cfg(target_os = "macos")]
    {
        // NULL when this process is not in a Quartz GUI session (for example
        // over SSH, or with no window server).
        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            fn CGSessionCopyCurrentDictionary() -> *const std::ffi::c_void;
        }
        #[link(name = "CoreFoundation", kind = "framework")]
        unsafe extern "C" {
            fn CFRelease(cf: *const std::ffi::c_void);
        }
        // SAFETY: plain CoreGraphics call; a non-null result is ours to release.
        let session = unsafe { CGSessionCopyCurrentDictionary() };
        if session.is_null() {
            return Err("no window server session".into());
        }
        // SAFETY: `session` is non-null and came from a Copy function, so we
        // own one reference; it is released once and not used afterwards.
        unsafe { CFRelease(session) };
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
        if set("DISPLAY") || set("WAYLAND_DISPLAY") {
            Ok(())
        } else {
            Err("neither DISPLAY nor WAYLAND_DISPLAY is set".into())
        }
    }
}

/// Start the release binary with `ZINNE_MEASURE_STARTUP=1` and an empty HOME,
/// and return the `startup_ms` it prints. Checks nothing was written to HOME.
/// The settings file (and nothing else) a seeded run starts with.
fn seed_history_visible(home: &Path) -> PathBuf {
    let path = home.join(".config/zinne/settings.toml");
    let settings = Settings {
        history_visible: true,
        ..Settings::default()
    };
    settings.save(&path).unwrap();
    path
}

/// `history_visible`: the History panel was left open last session, so its
/// first list starts after the first frame. The history file must still not
/// exist when the measured run ends.
fn measure_once(open: Option<&Path>, history_visible: bool) -> u64 {
    let home = TempDir::new().unwrap();
    let seeded = history_visible.then(|| seed_history_visible(home.path()));
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_zinne"));
    cmd.env("ZINNE_MEASURE_STARTUP", "1")
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join(".config"))
        .env("XDG_CACHE_HOME", home.path().join(".cache"))
        .env("XDG_DATA_HOME", home.path().join(".local/share"))
        .env_remove("ZINNE_OPEN")
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    if let Some(dir) = open {
        cmd.env("ZINNE_OPEN", dir);
    }
    let mut child = cmd.spawn().expect("start zinne");
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            tx.send(line).ok();
        }
    });
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut startup = None;
    let mut history_opened = None;
    let mut lines = Vec::new();
    while startup.is_none() {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(line) => {
                if let Some(b) = line.strip_prefix("history_opened=") {
                    history_opened = Some(b == "true");
                }
                startup = line.strip_prefix("startup_ms=").map(|n| n.parse().unwrap());
                lines.push(line);
            }
            Err(_) => break,
        }
    }
    let exited = (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(50));
        matches!(child.try_wait(), Ok(Some(_)))
    });
    if !exited {
        child.kill().ok();
        child.wait().ok();
    }
    let ms = startup.unwrap_or_else(|| panic!("no startup_ms; output: {lines:?}"));
    assert!(exited, "zinne did not quit after measuring");
    // Printed with startup_ms: whether the history worker (and so its
    // file) had started by the measured frame.
    assert_eq!(
        history_opened,
        Some(false),
        "history opened before the first interactive frame; output: {lines:?}"
    );
    let written: Vec<_> = walk(home.path())
        .into_iter()
        .filter(|p| Some(p) != seeded.as_ref())
        .collect();
    assert!(written.is_empty(), "measuring wrote {written:?}");
    ms
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(walk(&path));
        } else {
            out.push(path);
        }
    }
    out
}

/// macOS draws no frame after the first for a window that is not visible,
/// which every window is behind the lock screen.
fn screen_unlocked() -> Result<(), String> {
    if !cfg!(target_os = "macos") {
        return Ok(());
    }
    let out = Command::new("ioreg")
        .args(["-n", "Root", "-d1"])
        .output()
        .map_err(|e| format!("ioreg: {e}"))?;
    if String::from_utf8_lossy(&out.stdout).contains("\"CGSSessionScreenIsLocked\"=Yes") {
        return Err("the screen is locked, so the window draws no frame after the first".into());
    }
    Ok(())
}

/// `Ok` to measure; `None` to skip, with a message. With `require` (CI's
/// `ZINNE_REQUIRE_DISPLAY=1`) a missing display fails instead, so the targets
/// are never passed without measuring.
fn skip_or_fail(label: &str, usable: Result<(), String>, require: bool) -> Option<()> {
    match usable {
        Ok(()) => Some(()),
        Err(why) => {
            let message = format!("skipping {label}: no usable display ({why})");
            assert!(!require, "ZINNE_REQUIRE_DISPLAY=1: {message}");
            eprintln!("{message}");
            None
        }
    }
}

#[test]
fn missing_display_skips_unless_required() {
    assert_eq!(skip_or_fail("x", Ok(()), true), Some(()));
    assert_eq!(skip_or_fail("x", Ok(()), false), Some(()));
    assert_eq!(skip_or_fail("x", Err("none".into()), false), None);
    let required = std::panic::catch_unwind(|| skip_or_fail("x", Err("none".into()), true));
    let panic = required.expect_err("a required display must fail");
    let message = panic.downcast_ref::<String>().unwrap();
    assert!(
        message.contains("ZINNE_REQUIRE_DISPLAY=1: skipping x: no usable display (none)"),
        "{message}"
    );
}

/// Run `RUNS` measurements and return the median. `needs_frames`: the end
/// of startup is a later frame, not the first (drawn while opening the window).
fn median_startup(label: &str, open: Option<&Path>, needs_frames: bool) -> Option<u64> {
    median_startup_with(label, open, needs_frames, false)
}

fn median_startup_with(
    label: &str,
    open: Option<&Path>,
    needs_frames: bool,
    history_visible: bool,
) -> Option<u64> {
    let usable = display_available().and_then(|()| {
        if needs_frames {
            screen_unlocked()
        } else {
            Ok(())
        }
    });
    let require = std::env::var_os("ZINNE_REQUIRE_DISPLAY").is_some_and(|v| v == "1");
    skip_or_fail(label, usable, require)?;
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut times: Vec<u64> = (0..RUNS)
        .map(|_| measure_once(open, history_visible))
        .collect();
    eprintln!("{label}: startup_ms per run {times:?}");
    times.sort();
    let median = times[RUNS / 2];
    eprintln!("{label}: median {median} ms");
    Some(median)
}

#[test]
#[ignore = "perf job: needs a display, run with --release"]
fn startup_under_300ms() {
    if let Some(median) = median_startup("cold start", None, false) {
        assert!(median < 300, "median startup {median} ms");
    }
}

#[test]
#[ignore = "perf job: needs a display, run with --release"]
fn startup_with_500_requests_under_500ms() {
    let dir = TempDir::new().unwrap();
    write_500_requests(dir.path());
    if let Some(median) = median_startup("reopen 500 requests", Some(dir.path()), true) {
        assert!(median < 500, "median startup {median} ms");
    }
}

/// With the History panel remembered open, the history worker has not
/// started at the measured frame (the probe's `history_opened=false`) and
/// no history file exists under HOME after the measured run exits; the
/// cold-start bound still holds.
#[test]
#[ignore = "perf job: needs a display, run with --release"]
fn cold_start_creates_no_history_file() {
    if let Some(median) = median_startup_with("cold start, history panel open", None, false, true) {
        assert!(median < 300, "median startup {median} ms");
    }
}

/// The other half: with the panel remembered open, the app does open the
/// history file, but only after the window is up. Runs the app normally and
/// waits for the file to appear.
#[test]
#[ignore = "perf job: needs a display, run with --release"]
fn history_file_appears_after_the_first_frame() {
    let require = std::env::var_os("ZINNE_REQUIRE_DISPLAY").is_some_and(|v| v == "1");
    if skip_or_fail("history file", display_available(), require).is_none() {
        return;
    }
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let home = TempDir::new().unwrap();
    seed_history_visible(home.path());
    let file = home.path().join(".local/share/zinne/history.sqlite");
    let mut child = Command::new(env!("CARGO_BIN_EXE_zinne"))
        .env_remove("ZINNE_MEASURE_STARTUP")
        .env_remove("ZINNE_OPEN")
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join(".config"))
        .env("XDG_CACHE_HOME", home.path().join(".cache"))
        .env("XDG_DATA_HOME", home.path().join(".local/share"))
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("start zinne");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !file.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let appeared = file.exists();
    child.kill().ok();
    child.wait().ok();
    assert!(appeared, "the open History panel never started its list");
}
