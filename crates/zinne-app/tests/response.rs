use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use gpui_kit::base::Root;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Entity, Focusable as _, HighlightStyle, TestAppContext, VisualTestContext,
    hsla, px,
};
use serde_json::json;
use tempfile::TempDir;
use zinne_app::actions::keymap;
use zinne_app::model::{RunnerGlobal, WorkspaceModel};
use zinne_app::response::body_view::{BodyView, row_highlights};
use zinne_app::response::{DockTab, ResponseDock};
use zinne_app::shell::Shell;
use zinne_app::theme::{load_themes, zinne_colors};
use zinne_app::ui::badge::{method_color, status_color};
use zinne_core::collection::RelPath;
use zinne_core::model::{ApiKeyLocation, Assert, AssertOp, Auth, KeyValue, Request};
use zinne_http::HttpResponse;
use zinne_runner::RunResult;
use zinne_testserver::TestServer;
use zinne_workspace::body::{Tok, status_line};
use zinne_workspace::runs::Runner;
use zinne_workspace::sent_mask::SentMask;
use zinne_workspace::settings::{DockSide, ProxyPref, Settings};
use zinne_workspace::workspace::{CollectionId, RunState, TabId, Workspace};

fn p(s: &str) -> RelPath {
    RelPath::from(s)
}

fn kv(name: &str, value: &str) -> KeyValue {
    KeyValue {
        name: name.to_string(),
        value: value.to_string(),
        enabled: true,
    }
}

struct Setup<'a> {
    dir: TempDir,
    c: CollectionId,
    model: Entity<WorkspaceModel>,
    dock: Entity<ResponseDock>,
    vcx: &'a mut VisualTestContext,
    base_url: String,
    /// Keeps the test server, and the HTTP runtime it runs on, alive.
    _server: (TestServer, Arc<Runner>),
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let dest = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &dest);
        } else {
            fs::copy(entry.path(), dest).unwrap();
        }
    }
}

fn rewrite(root: &Path, rel: &str, from: &str, to: &str) {
    let file = p(rel).to_path(root);
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains(from), "{rel} has no `{from}`");
    fs::write(&file, text.replace(from, to)).unwrap();
}

fn init(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        load_themes(cx);
        cx.bind_keys(keymap());
        cx.bind_keys(zinne_app::response::body_view::key_bindings());
    });
}

/// The shell over a copy of `sample-api` with `local` active, its
/// `baseUrl`s pointing at a test server on an installed HTTP runtime.
fn open(cx: &mut TestAppContext) -> Setup<'_> {
    init(cx);
    let dir = TempDir::new().unwrap();
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../zinne-core/tests/fixtures/sample-api");
    copy_dir(&fixture, dir.path());
    let runner = Arc::new(Runner::new().unwrap());
    let server = runner.handle().block_on(zinne_testserver::spawn());
    for (rel, url) in [
        ("collection.toml", "https://api.example.com"),
        ("environments/local.toml", "http://localhost:8080"),
    ] {
        rewrite(dir.path(), rel, url, &server.base_url);
    }
    rewrite(dir.path(), "auth/login.toml", "/auth/login", "/login");
    cx.executor().allow_parking();
    cx.update(|cx| cx.set_global(RunnerGlobal(Arc::clone(&runner))));
    let mut settings = Settings::default();
    settings.http.proxy = ProxyPref::Off;
    let mut ws = Workspace::new(settings);
    let c = ws.open_collection(dir.path()).unwrap();
    ws.set_active_env(c, Some("local".to_string()));
    let model = cx.new(|_| WorkspaceModel::new(ws, None));
    let shell_model = model.clone();
    let (root, vcx) = cx.add_window_view(move |window, cx| {
        let shell = cx.new(|cx| Shell::new(shell_model, window, cx));
        Root::new(shell, window, cx)
    });
    let shell = vcx.update(|_, cx| root.read(cx).view().clone().downcast::<Shell>().unwrap());
    let dock = vcx.update(|_, cx| shell.read(cx).response_dock().clone());
    vcx.run_until_parked();
    Setup {
        dir,
        c,
        model,
        dock,
        vcx,
        base_url: server.base_url.clone(),
        _server: (server, runner),
    }
}

fn open_tab(s: &mut Setup, path: &str) -> TabId {
    let c = s.c;
    let t = s.model.update(s.vcx, |m, cx| {
        let t = m.ws.open_request(c, &p(path)).unwrap();
        cx.notify();
        t
    });
    s.vcx.run_until_parked();
    t
}

fn edit(s: &mut Setup, t: TabId, f: impl FnOnce(&mut Request)) {
    s.model.update(s.vcx, |m, cx| {
        m.ws.update_draft(t, f);
        cx.notify();
    });
}

fn send(s: &mut Setup, t: TabId) {
    s.model.update(s.vcx, |m, cx| m.send(t, cx));
}

fn label(vcx: &mut VisualTestContext, id: impl Into<gpui_kit::ElementId>) -> Option<String> {
    let id = id.into();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        window
            .try_find(id)
            .and_then(|e| e.label().map(str::to_string))
    })
}

fn exists(vcx: &mut VisualTestContext, id: impl Into<gpui_kit::ElementId>) -> bool {
    let id = id.into();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(id).is_some()
    })
}

/// The labels of `(prefix, 0..)` up to the first missing one.
fn labels(vcx: &mut VisualTestContext, prefix: &'static str) -> Vec<String> {
    (0..)
        .map_while(|ix: usize| label(vcx, (prefix, ix)))
        .collect::<Vec<_>>()
}

/// Let GPUI and the tokio runtime work until the tab's run is done, then
/// until the dock has formatted the body.
fn wait_done(s: &mut Setup, t: TabId) -> Arc<RunResult> {
    let start = Instant::now();
    loop {
        s.vcx.run_until_parked();
        let state = s
            .model
            .read_with(s.vcx, |m, _| m.ws.tab(t).unwrap().run.clone());
        if let RunState::Done(result) = state {
            s.vcx.run_until_parked();
            return result;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "run still {state:?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The empty state `id`'s title sits in the middle of it, across.
fn assert_centred(vcx: &mut VisualTestContext, id: &'static str) {
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let outer = window.find(id).bounds();
        let title = window.within(id).find("empty-title").bounds();
        let dx = (outer.center().x - title.center().x).abs();
        assert!(dx < px(2.), "{id}: title off centre by {dx:?}");
        assert!(title.top() > outer.top() + px(8.), "{id}: title at the top");
    });
}

fn select(s: &mut Setup, tab: DockTab) {
    s.dock.update(s.vcx, |d, cx| d.select(tab, cx));
}

#[gpui_kit::test]
fn status_line_shown_after_run(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_tab(&mut s, "users/list.toml");
    let send_key = if cfg!(target_os = "macos") {
        "⌘⏎"
    } else {
        "Ctrl+Enter"
    };
    assert_eq!(
        label(s.vcx, "response-empty"),
        Some(format!("No response yet. Press {send_key} to send"))
    );
    assert_centred(s.vcx, "response-empty");

    // While running: a spinner and the elapsed time.
    edit(&mut s, t, |r| r.url = "{{baseUrl}}/slow/300".to_string());
    send(&mut s, t);
    s.vcx.run_until_parked();
    let running = label(s.vcx, "response-status").unwrap();
    assert!(running.starts_with("Running · "), "{running}");
    assert!(running.ends_with(" s"), "{running}");
    assert!(exists(s.vcx, "response-spinner"));
    wait_done(&mut s, t);
    assert!(!exists(s.vcx, "response-spinner"));

    edit(&mut s, t, |r| {
        r.url = "{{baseUrl}}/bytes/1500".to_string();
        r.params.clear();
    });
    send(&mut s, t);
    let result = wait_done(&mut s, t);
    let resp = result.response.as_ref().unwrap();
    let expected = status_line(200, "OK", resp.elapsed, 1500);
    assert!(expected.ends_with(" · 1.5 KB"), "{expected}");
    assert_eq!(label(s.vcx, "response-status"), Some(expected));
    let (color, success) = s
        .vcx
        .update(|_, cx| (s.dock.read(cx).status_color(cx), cx.theme().success));
    assert_eq!(color, Some(success));
    assert!(!exists(s.vcx, "response-unresolved"));

    // 4xx is a warning.
    edit(&mut s, t, |r| r.url = "{{baseUrl}}/status/404".to_string());
    send(&mut s, t);
    wait_done(&mut s, t);
    let status = label(s.vcx, "response-status").unwrap();
    assert!(status.starts_with("404 Not Found · "), "{status}");
    // The status is a badge; time and size follow it, muted.
    let badge = s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window
            .within("response-status")
            .find("status-badge")
            .label()
            .map(str::to_string)
    });
    assert_eq!(badge.as_deref(), Some("404 Not Found"));
    assert!(exists(s.vcx, "body-message"));
    assert_eq!(label(s.vcx, "body-message").as_deref(), Some("No body"));

    // Colour by class, from the theme's zinne block.
    s.vcx.update(|_, cx| {
        let c = *zinne_colors(cx).expect("the shell applied a Catppuccin theme");
        assert_eq!(status_color(200, cx), c.status_2xx);
        assert_eq!(status_color(204, cx), c.status_2xx);
        assert_eq!(status_color(302, cx), c.status_3xx);
        assert_eq!(status_color(404, cx), c.status_4xx);
        assert_eq!(status_color(503, cx), c.status_5xx);
        // 3xx is not the accent PATCH used to share.
        assert_ne!(status_color(302, cx), cx.theme().accent);
    });
}

#[gpui_kit::test]
fn binary_body_shows_size_and_save(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_tab(&mut s, "users/list.toml");
    edit(&mut s, t, |r| {
        r.url = "{{baseUrl}}/bytes/2048".to_string();
        r.params.clear();
    });
    send(&mut s, t);
    let result = wait_done(&mut s, t);
    let raw = result.response.as_ref().unwrap().body.clone();
    assert_eq!(
        label(s.vcx, "body-message").as_deref(),
        Some("Binary body · 2.0 KB")
    );
    assert!(!exists(s.vcx, "body-copy"));
    assert!(exists(s.vcx, "body-save"));

    let target = s.dir.path().join("saved.bin");
    s.vcx.update(|window, cx| window.click("body-save", cx));
    s.vcx.run_until_parked();
    assert!(s.vcx.did_prompt_for_new_path());
    let chosen = target.clone();
    s.vcx.simulate_new_path_selection(move |_| Some(chosen));
    s.vcx.run_until_parked();
    assert_eq!(fs::read(&target).unwrap(), raw.to_vec());
}

/// A window holding only a body view.
fn body_window(cx: &mut TestAppContext) -> (Entity<BodyView>, &mut VisualTestContext) {
    init(cx);
    let (root, vcx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| BodyView::new(window, cx));
        Root::new(view, window, cx)
    });
    let view = vcx.update(|_, cx| root.read(cx).view().clone().downcast::<BodyView>().unwrap());
    (view, vcx)
}

#[gpui_kit::test]
fn body_renders_only_visible_rows(cx: &mut TestAppContext) {
    let (view, vcx) = body_window(cx);
    let text: String = (0..100_000).map(|i| format!("line {i}\n")).collect();
    let body = Bytes::from(text);
    view.update(vcx, |v, cx| {
        v.set_body(body.clone(), Some("text/plain".into()), cx)
    });
    // Formatting runs off the UI thread; until it lands the view says so.
    assert_eq!(label(vcx, "body-message").as_deref(), Some("Formatting…"));
    assert!(
        exists(vcx, "body-spinner"),
        "busy labels come with a spinner"
    );
    vcx.run_until_parked();
    assert_eq!(view.read_with(vcx, |v, _| v.line_count()), Some(100_000));
    assert!(!exists(vcx, "body-message"));

    let built = view.read_with(vcx, |v, _| v.rows_built());
    assert!(built > 0 && built < 200, "built {built} rows");
    assert!(exists(vcx, ("body-row", 0usize)));
    assert!(!exists(vcx, ("body-row", 99_999usize)));
    let rendered = vcx.update(|window, cx| {
        window.render_frame(cx);
        (0..1000usize)
            .filter(|ix| window.try_find(("body-row", *ix)).is_some())
            .count()
    });
    assert!(rendered > 0 && rendered < 200, "rendered {rendered} rows");

    // A newer body supersedes one still being formatted.
    view.update(vcx, |v, cx| {
        v.set_body(body.clone(), Some("text/plain".into()), cx);
        v.set_body(Bytes::from_static(b"a\nb\n"), None, cx);
    });
    vcx.run_until_parked();
    assert_eq!(view.read_with(vcx, |v, _| v.line_count()), Some(2));

    // A huge single line renders clipped, with an ellipsis.
    let line = Bytes::from("y".repeat(10_000_000));
    view.update(vcx, |v, cx| v.set_body(line, Some("text/plain".into()), cx));
    vcx.run_until_parked();
    let row = label(vcx, ("body-row", 0usize)).unwrap();
    assert!(row.len() < 2100 && row.ends_with('…'), "{}", row.len());
}

#[gpui_kit::test]
fn search_counts_matches(cx: &mut TestAppContext) {
    let (view, vcx) = body_window(cx);
    let items: Vec<_> = (0..17).map(|i| json!({"id": i, "name": "n"})).collect();
    let body = Bytes::from(serde_json::to_vec(&items).unwrap());
    view.update(vcx, |v, cx| {
        v.set_body(body, Some("application/json".into()), cx)
    });
    vcx.run_until_parked();
    assert_eq!(view.read_with(vcx, |v, _| v.match_label()), None);

    // ⌘F (FindInBody) focuses the search field.
    vcx.update(|window, cx| view.read(cx).focus_handle(cx).focus(window, cx));
    vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-f"
    } else {
        "ctrl-f"
    });
    vcx.simulate_input("ID");
    vcx.run_until_parked();
    let match_label = |vcx: &mut VisualTestContext| label(vcx, "match-count");
    assert_eq!(match_label(vcx).as_deref(), Some("1 / 17"));
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
    assert_eq!(match_label(vcx).as_deref(), Some("2 / 17"));
    vcx.simulate_keystrokes("shift-enter shift-enter shift-enter");
    vcx.run_until_parked();
    assert_eq!(match_label(vcx).as_deref(), Some("16 / 17"));
    vcx.simulate_keystrokes("enter enter");
    vcx.run_until_parked();
    assert_eq!(match_label(vcx).as_deref(), Some("1 / 17"));

    vcx.simulate_input("x");
    vcx.run_until_parked();
    assert_eq!(match_label(vcx).as_deref(), Some("0 / 0"));

    assert!(!exists(vcx, "match-hidden"));

    // Copy puts the whole formatted text on the clipboard.
    let text = view.read_with(vcx, |v, _| v.text().unwrap());
    vcx.update(|window, cx| window.click("body-copy", cx));
    let copied = vcx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(copied, Some(text.clone()));
    assert!(text.contains("\n  {\n    \"id\": 0,"), "{text}");

    // A match past the clipped part of its line gets a hint.
    let body = format!("short needle\n{}needle\n", "x".repeat(3000));
    view.update(vcx, |v, cx| {
        v.set_body(Bytes::from(body), Some("text/plain".into()), cx)
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| view.read(cx).focus_handle(cx).focus(window, cx));
    vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-f cmd-a"
    } else {
        "ctrl-f ctrl-a"
    });
    vcx.simulate_input("needle");
    vcx.run_until_parked();
    assert_eq!(match_label(vcx).as_deref(), Some("1 / 2"));
    assert!(!exists(vcx, "match-hidden"));
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
    assert_eq!(match_label(vcx).as_deref(), Some("2 / 2"));
    assert!(exists(vcx, "match-hidden"));
}

/// Click into the filter field and replace its text with `text`.
fn type_filter(vcx: &mut VisualTestContext, text: &str) {
    vcx.update(|window, cx| window.click("body-filter", cx));
    vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a backspace"
    } else {
        "ctrl-a backspace"
    });
    if !text.is_empty() {
        vcx.simulate_input(text);
    }
    vcx.run_until_parked();
}

#[gpui_kit::test]
fn filter_narrows_a_json_body(cx: &mut TestAppContext) {
    let (view, vcx) = body_window(cx);
    let body = json!({"items": [{"id": 7, "name": "a"}, {"id": 8, "name": "b"}], "total": 2});
    let body = Bytes::from(serde_json::to_vec(&body).unwrap());
    view.update(vcx, |v, cx| {
        v.set_body(body.clone(), Some("application/json".into()), cx)
    });
    vcx.run_until_parked();
    let whole = view.read_with(vcx, |v, _| v.line_count());
    assert!(exists(vcx, "body-filter"));
    assert!(!exists(vcx, "filter-status"));

    // `$` may be left out; the matches replace the body.
    type_filter(vcx, "items[*].id");
    assert_eq!(label(vcx, "filter-status").as_deref(), Some("2 matches"));
    assert_eq!(
        view.read_with(vcx, |v, _| v.text()).as_deref(),
        Some("[\n  7,\n  8\n]")
    );

    // Search and Copy work on what is shown.
    vcx.update(|window, cx| view.read(cx).focus_handle(cx).focus(window, cx));
    vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-f"
    } else {
        "ctrl-f"
    });
    vcx.simulate_input("8");
    vcx.run_until_parked();
    assert_eq!(label(vcx, "match-count").as_deref(), Some("1 / 1"));
    vcx.update(|window, cx| window.click("body-copy", cx));
    let copied = vcx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(copied.as_deref(), Some("[\n  7,\n  8\n]"));

    // A filter expression with one match.
    type_filter(vcx, "$.items[?@.id == 8].name");
    assert_eq!(label(vcx, "filter-status").as_deref(), Some("1 match"));
    assert_eq!(
        view.read_with(vcx, |v, _| v.text()).as_deref(),
        Some("[\n  \"b\"\n]")
    );

    // A bad path shows the whole body and the error.
    type_filter(vcx, "$.items[");
    let error = label(vcx, "filter-status").unwrap();
    assert!(!error.contains("match"), "{error}");
    assert_eq!(view.read_with(vcx, |v, _| v.line_count()), whole);

    // A new body keeps the filter and applies it.
    type_filter(vcx, "total");
    let next = Bytes::from_static(br#"{"total":5}"#);
    view.update(vcx, |v, cx| {
        v.set_body(next, Some("application/json".into()), cx)
    });
    vcx.run_until_parked();
    assert_eq!(
        view.read_with(vcx, |v, _| v.text()).as_deref(),
        Some("[\n  5\n]")
    );

    // Clearing the field shows the whole body again.
    type_filter(vcx, "");
    assert!(!exists(vcx, "filter-status"));
    assert_eq!(
        view.read_with(vcx, |v, _| v.text()).as_deref(),
        Some("{\n  \"total\": 5\n}")
    );

    // Text bodies have no filter.
    view.update(vcx, |v, cx| {
        v.set_body(Bytes::from_static(b"plain"), Some("text/plain".into()), cx)
    });
    vcx.run_until_parked();
    assert!(!exists(vcx, "body-filter"));
}

/// A 3×2 PNG.
fn png() -> Vec<u8> {
    let mut out = Vec::new();
    let img = image::RgbaImage::from_pixel(3, 2, image::Rgba([200, 30, 30, 255]));
    img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .unwrap();
    out
}

#[gpui_kit::test]
fn image_body_is_drawn(cx: &mut TestAppContext) {
    let (view, vcx) = body_window(cx);
    let bytes = png();
    let size = bytes.len();
    // Sniffed, whatever the content type says.
    view.update(vcx, |v, cx| {
        v.set_body(
            Bytes::from(bytes),
            Some("application/octet-stream".into()),
            cx,
        )
    });
    vcx.run_until_parked();
    assert!(exists(vcx, "body-image"));
    assert_eq!(
        label(vcx, "body-image-caption"),
        Some(format!("PNG image · {size} B"))
    );
    assert!(!exists(vcx, "body-message"));
    assert!(!exists(vcx, "body-copy"));
    assert!(!exists(vcx, "body-filter"));
    assert!(!exists(vcx, "body-open"));
    assert!(exists(vcx, "body-save"));

    // An SVG is drawn too, not listed as text.
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"/>"#;
    view.update(vcx, |v, cx| {
        v.set_body(Bytes::from_static(svg), Some("image/svg+xml".into()), cx)
    });
    vcx.run_until_parked();
    assert!(exists(vcx, "body-image"));
    assert_eq!(view.read_with(vcx, |v, _| v.line_count()), None);

    // A JSON body afterwards is listed again.
    view.update(vcx, |v, cx| {
        v.set_body(Bytes::from_static(b"[1]"), None, cx)
    });
    vcx.run_until_parked();
    assert!(!exists(vcx, "body-image"));
    assert!(!exists(vcx, "body-image-caption"));
    assert_eq!(view.read_with(vcx, |v, _| v.line_count()), Some(3));
}

#[gpui_kit::test]
fn html_body_opens_in_the_browser(cx: &mut TestAppContext) {
    let (view, vcx) = body_window(cx);
    let html = b"<!doctype html><p>hi</p>";
    view.update(vcx, |v, cx| {
        v.set_body(
            Bytes::from_static(html),
            Some("text/html; charset=utf-8".into()),
            cx,
        )
    });
    vcx.run_until_parked();
    // The source is still listed, with an Open button beside Copy.
    assert_eq!(view.read_with(vcx, |v, _| v.line_count()), Some(1));
    assert!(exists(vcx, "body-copy"));
    assert!(exists(vcx, "body-open"));
    vcx.update(|window, cx| window.click("body-open", cx));
    vcx.run_until_parked();
    let url = vcx.opened_url().expect("opened a URL");
    assert!(
        url.starts_with("file://") && url.ends_with(".html"),
        "{url}"
    );
    let path = PathBuf::from(url.strip_prefix("file://").unwrap());
    assert_eq!(fs::read(&path).unwrap(), html);
    fs::remove_file(path).ok();

    // JSON has no Open button.
    view.update(vcx, |v, cx| v.set_body(Bytes::from_static(b"{}"), None, cx));
    vcx.run_until_parked();
    assert!(!exists(vcx, "body-open"));
}

#[gpui_kit::test]
fn tests_tab_summary(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_tab(&mut s, "auth/login.toml");
    let assert = |expr: &str, value: serde_json::Value| Assert {
        expr: expr.to_string(),
        op: AssertOp::Eq,
        value: Some(value),
        enabled: true,
    };
    edit(&mut s, t, |r| {
        r.asserts = vec![
            assert("res.status", json!(200)),
            assert("res.body.access_token", json!("T1")),
            assert("res.status", json!(404)),
        ];
    });
    send(&mut s, t);
    wait_done(&mut s, t);
    let tabs = s.dock.read_with(s.vcx, |d, cx| d.tab_labels(cx));
    assert_eq!(
        tabs,
        [
            "Body",
            "Headers",
            "Tests, 2/3",
            "Timeline",
            "Console",
            "History, 1"
        ]
    );
    select(&mut s, DockTab::Tests);
    assert_eq!(
        label(s.vcx, "tests-summary").as_deref(),
        Some("2 passed · 1 failed")
    );
    let rows = labels(s.vcx, "assert-row");
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0], "✓ res.status eq 200");
    assert_eq!(rows[1], "✓ res.body.access_token eq \"T1\"");
    assert_eq!(rows[2], "✗ expected res.status eq 404, got 200");
    assert_eq!(labels(s.vcx, "capture-row"), ["token ← T1"]);

    select(&mut s, DockTab::Headers);
    let headers = labels(s.vcx, "header-row");
    assert!(
        headers.contains(&"content-type: application/json".to_string()),
        "{headers:?}"
    );
}

#[gpui_kit::test]
fn timeline_lists_hops(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_tab(&mut s, "users/list.toml");
    edit(&mut s, t, |r| {
        r.url = "{{baseUrl}}/redirect/2".to_string();
        r.params.clear();
        r.headers = vec![kv("X-Pass", "{{password}}"), kv("X-Mail", "{{email}}")];
        r.auth = Auth::Basic {
            username: "{{email}}".to_string(),
            password: "{{password}}".to_string(),
        };
    });
    send(&mut s, t);
    let result = wait_done(&mut s, t);
    let elapsed = result.response.as_ref().unwrap().elapsed.as_millis();
    select(&mut s, DockTab::Timeline);
    let base = s.base_url.clone();
    assert_eq!(
        labels(s.vcx, "hop"),
        [
            format!("302 → {base}/redirect/2"),
            format!("302 → {base}/redirect/1"),
        ]
    );
    assert_eq!(
        label(s.vcx, "final-status"),
        Some(format!("200 OK · {base}/echo"))
    );
    assert_eq!(
        label(s.vcx, "total-time"),
        Some(format!("Total · {elapsed} ms"))
    );
    assert_eq!(
        label(s.vcx, "sent-request"),
        Some(format!("GET {base}/redirect/2"))
    );
    let headers = labels(s.vcx, "sent-header");
    for expected in [
        "Accept: application/json",
        "X-Pass: ••••••",
        "X-Mail: dev@example.com",
        "Authorization: ••••••",
    ] {
        assert!(headers.contains(&expected.to_string()), "{headers:?}");
    }
    assert!(!headers.iter().any(|h| h.contains("hunter2")));
}

#[gpui_kit::test]
fn timeline_lists_script_requests(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_tab(&mut s, "users/list.toml");
    edit(&mut s, t, |r| {
        r.url = "{{baseUrl}}/echo".to_string();
        r.params.clear();
        r.scripts.pre = "pm.sendRequest('{{baseUrl}}/status/204', () => {});".to_string();
    });
    send(&mut s, t);
    wait_done(&mut s, t);
    select(&mut s, DockTab::Timeline);
    let base = s.base_url.clone();
    assert_eq!(
        labels(s.vcx, "script-request"),
        [format!("pre · request · GET {base}/status/204")]
    );
    let status = labels(s.vcx, "script-status");
    assert!(status[0].starts_with("204 "), "{status:?}");
    assert!(status[0].ends_with(" ms"), "{status:?}");
}

#[gpui_kit::test]
fn timeline_hides_script_requests_without_calls(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_tab(&mut s, "users/list.toml");
    edit(&mut s, t, |r| {
        r.url = "{{baseUrl}}/echo".to_string();
        r.params.clear();
        r.scripts.pre = "pm.variables.set('a', '1');".to_string();
    });
    send(&mut s, t);
    wait_done(&mut s, t);
    select(&mut s, DockTab::Timeline);
    assert!(!exists(s.vcx, ("script-request", 0usize)));
    assert!(!exists(s.vcx, "script-requests-heading"));
}

#[gpui_kit::test]
fn error_result_shows_error_text(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_tab(&mut s, "users/list.toml");
    edit(&mut s, t, |r| {
        r.url = "http://127.0.0.1:1/".to_string();
        r.params.clear();
        r.headers = vec![kv("X-A", "{{nope}}"), kv("X-B", "{{other}}")];
    });
    send(&mut s, t);
    let result = wait_done(&mut s, t);
    let error = result.response.as_ref().unwrap_err();
    assert_eq!(
        label(s.vcx, "response-status"),
        Some(format!("Error: {error}"))
    );
    let (color, danger) = s
        .vcx
        .update(|_, cx| (s.dock.read(cx).status_color(cx), cx.theme().danger));
    assert_eq!(color, Some(danger));
    assert_eq!(
        label(s.vcx, "response-unresolved").as_deref(),
        Some("Unresolved: nope, other")
    );
    assert!(!exists(s.vcx, ("body-row", 0usize)));
}

#[test]
fn row_highlights_layer_matches_over_tokens() {
    let red = hsla(0., 1., 0.5, 1.);
    let bg = hsla(0.5, 1., 0.5, 1.);
    let style = |tok: Tok| {
        (tok == Tok::Key).then(|| HighlightStyle {
            color: Some(red),
            ..Default::default()
        })
    };
    // `  "id": 1,` with a match on `id` and one running past the clip.
    let spans = [(2..6, Tok::Key), (6..7, Tok::Punct), (8..9, Tok::Number)];
    let marks = [(3..5, bg), (8..20, bg)];
    let out = row_highlights(10, &spans, &marks, style);
    let ranges: Vec<_> = out
        .iter()
        .map(|(r, h)| (r.clone(), h.color, h.background_color))
        .collect();
    assert_eq!(
        ranges,
        [
            (2..3, Some(red), None),
            (3..5, Some(red), Some(bg)),
            (5..6, Some(red), None),
            (8..9, None, Some(bg)),
            (9..10, None, Some(bg)),
        ]
    );
}

/// Every label the Timeline shows.
fn timeline_labels(s: &mut Setup) -> Vec<String> {
    let mut all = labels(s.vcx, "hop");
    all.extend(label(s.vcx, "final-status"));
    all.extend(label(s.vcx, "sent-request"));
    all.extend(labels(s.vcx, "sent-header"));
    all
}

#[gpui_kit::test]
fn timeline_mask_is_fixed_at_send_time(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_tab(&mut s, "users/list.toml");
    edit(&mut s, t, |r| {
        r.url = "{{baseUrl}}/redirect-to?url=/echo&t={{password}}".to_string();
        r.params.clear();
        r.headers = vec![kv("X-Pass", "{{password}}")];
    });
    send(&mut s, t);
    wait_done(&mut s, t);
    select(&mut s, DockTab::Timeline);
    let base = s.base_url.clone();
    let expected_hop = format!("302 → {base}/redirect-to?url=/echo&t=••••••");
    let check = |all: &[String]| {
        assert!(all.contains(&expected_hop), "{all:?}");
        assert!(all.contains(&"X-Pass: ••••••".to_string()), "{all:?}");
        assert!(!all.iter().any(|l| l.contains("hunter2")), "{all:?}");
    };
    check(&timeline_labels(&mut s));

    // Dropping the reference and switching environment after the send
    // changes nothing: the mask is the one from the send.
    let c = s.c;
    s.model.update(s.vcx, |m, cx| {
        m.ws.update_draft(t, |r| {
            r.url = "{{baseUrl}}/echo".to_string();
            r.headers.clear();
        });
        m.ws.set_active_env(c, Some("staging".to_string()));
        cx.notify();
    });
    s.vcx.run_until_parked();
    check(&timeline_labels(&mut s));
}

#[gpui_kit::test]
fn api_key_query_secret_masked_in_sent_url(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_tab(&mut s, "users/list.toml");
    edit(&mut s, t, |r| {
        r.url = "{{baseUrl}}/echo".to_string();
        r.params.clear();
        r.auth = Auth::ApiKey {
            key: "key".to_string(),
            value: "{{password}}".to_string(),
            location: ApiKeyLocation::Query,
        };
    });
    send(&mut s, t);
    let result = wait_done(&mut s, t);
    assert!(result.sent.as_ref().unwrap().url.contains("hunter2"));
    select(&mut s, DockTab::Timeline);
    let base = s.base_url.clone();
    assert_eq!(
        label(s.vcx, "sent-request"),
        Some(format!("GET {base}/echo?key=••••••"))
    );
    assert_eq!(
        label(s.vcx, "final-status"),
        Some(format!("200 OK · {base}/echo?key=••••••"))
    );
}

#[gpui_kit::test]
fn dock_lists_a_large_response_virtually(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_tab(&mut s, "users/list.toml");
    edit(&mut s, t, |r| {
        r.url = "{{baseUrl}}/lines/100000".to_string();
        r.params.clear();
    });
    send(&mut s, t);
    wait_done(&mut s, t);
    let body = s.dock.read_with(s.vcx, |d, _| d.body_view().clone());
    assert_eq!(body.read_with(s.vcx, |v, _| v.line_count()), Some(100_000));
    s.vcx.update(|window, cx| window.render_frame(cx));
    let built = body.read_with(s.vcx, |v, _| v.rows_built());
    assert!(built > 0 && built < 200, "built {built} rows");
    assert!(exists(s.vcx, ("body-row", 0usize)));
    assert!(!exists(s.vcx, ("body-row", 99_999usize)));
}

#[gpui_kit::test]
fn tests_tab_lists_script_results(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_tab(&mut s, "users/list.toml");
    // No asserts (Ruling P3): the summary counts the one failing pm.test.
    edit(&mut s, t, |r| {
        r.url = "{{baseUrl}}/echo".to_string();
        r.params.clear();
        r.asserts.clear();
        r.scripts.pre = "throw new Error('boom');".to_string();
        r.scripts.post = "pm.test('t', () => pm.expect(1).to.equal(2));".to_string();
    });
    send(&mut s, t);
    wait_done(&mut s, t);
    let tabs = s.dock.read_with(s.vcx, |d, cx| d.tab_labels(cx));
    assert_eq!(tabs[2], "Tests, 0/1");
    select(&mut s, DockTab::Tests);
    assert_eq!(
        label(s.vcx, "tests-summary").as_deref(),
        Some("0 passed · 1 failed")
    );
    assert_eq!(
        labels(s.vcx, "script-error"),
        ["Pre-request script (request) failed: Error: boom"]
    );
    assert_eq!(labels(s.vcx, "test-row"), ["✗ t — expected 1 to equal 2"]);
    assert!(labels(s.vcx, "assert-row").is_empty());
    assert!(labels(s.vcx, "capture-row").is_empty());
}

/// `local` with `token` declared secret too.
fn declare_token_secret(s: &mut Setup) {
    rewrite(
        s.dir.path(),
        "environments/local.toml",
        r#"secrets = ["password"]"#,
        r#"secrets = ["password", "token"]"#,
    );
    let root = s.dir.path().to_path_buf();
    s.model.update(s.vcx, |m, cx| {
        let c = m.ws.collections()[0].id;
        m.ws.close_collection(c);
        let c = m.ws.open_collection(&root).unwrap();
        m.ws.set_active_env(c, Some("local".to_string()));
        cx.notify();
    });
    s.c = s.model.read_with(s.vcx, |m, _| m.ws.collections()[0].id);
    s.vcx.run_until_parked();
}

#[gpui_kit::test]
fn secret_capture_row_masked(cx: &mut TestAppContext) {
    let mut s = open(cx);
    declare_token_secret(&mut s);
    let t = open_tab(&mut s, "auth/login.toml");
    send(&mut s, t);
    let result = wait_done(&mut s, t);
    assert_eq!(result.captures[0].value.as_deref(), Some("T1"));
    select(&mut s, DockTab::Tests);
    assert_eq!(labels(s.vcx, "capture-row"), ["token ← ••••••"]);
}

#[gpui_kit::test]
fn error_line_masks_secret(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_tab(&mut s, "users/list.toml");
    edit(&mut s, t, |r| {
        r.url = "http://exa mple.com/{{password}}".to_string();
        r.params.clear();
    });
    send(&mut s, t);
    let result = wait_done(&mut s, t);
    let error = result.response.as_ref().unwrap_err().to_string();
    assert!(error.contains("hunter2"), "{error}");
    let shown = label(s.vcx, "response-status").unwrap();
    assert_eq!(
        shown,
        format!("Error: {}", error.replace("hunter2", "••••••"))
    );
    assert!(!shown.contains("hunter2"));
}

#[gpui_kit::test]
fn capture_mask_fixed_when_result_lands(cx: &mut TestAppContext) {
    let mut s = open(cx);
    declare_token_secret(&mut s);
    let t = open_tab(&mut s, "auth/login.toml");
    send(&mut s, t);
    wait_done(&mut s, t);
    select(&mut s, DockTab::Tests);
    assert_eq!(labels(s.vcx, "capture-row"), ["token ← ••••••"]);

    // `staging` doesn't declare `token` secret; the row stays masked after
    // switching environment and switching tabs away and back.
    let c = s.c;
    s.model.update(s.vcx, |m, cx| {
        m.ws.set_active_env(c, Some("staging".to_string()));
        cx.notify();
    });
    s.vcx.run_until_parked();
    open_tab(&mut s, "users/list.toml");
    s.model.update(s.vcx, |m, cx| {
        m.ws.activate_tab(t);
        cx.notify();
    });
    s.vcx.run_until_parked();
    assert_eq!(labels(s.vcx, "capture-row"), ["token ← ••••••"]);
}

#[gpui_kit::test]
fn tests_tab_passed_skipped_and_timeout_rows(cx: &mut TestAppContext) {
    let mut s = open(cx);
    s.model
        .update(s.vcx, |m, _| m.ws.settings_mut().scripts.timeout_ms = 100);
    let t = open_tab(&mut s, "users/list.toml");
    edit(&mut s, t, |r| {
        r.url = "{{baseUrl}}/echo".to_string();
        r.params.clear();
        r.asserts.clear();
        r.scripts.post = "pm.test('ok', () => {});\n\
                          pm.test.skip('later', () => {});\n\
                          while (true) {}"
            .to_string();
    });
    send(&mut s, t);
    wait_done(&mut s, t);
    select(&mut s, DockTab::Tests);
    assert_eq!(
        label(s.vcx, "tests-summary").as_deref(),
        Some("1 passed · 0 failed")
    );
    assert_eq!(
        labels(s.vcx, "script-error"),
        ["Post-response script (request) timed out after 100 ms"]
    );
    assert_eq!(labels(s.vcx, "test-row"), ["✓ ok", "○ later (skipped)"]);
}

/// Just the Headers tab, over `headers`.
struct HeadersOnly(Vec<(String, String)>);

impl gpui_kit::Render for HeadersOnly {
    fn render(
        &mut self,
        _: &mut gpui_kit::Window,
        cx: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        use gpui_kit::{ParentElement as _, Styled as _};
        gpui_kit::div()
            .size_full()
            .child(zinne_app::response::headers::render(&self.0, cx))
    }
}

#[gpui_kit::test]
fn no_headers_says_so(cx: &mut TestAppContext) {
    init(cx);
    let (_, vcx) = cx.add_window_view(|_, _| HeadersOnly(Vec::new()));
    assert_eq!(label(vcx, "headers-empty").as_deref(), Some("No headers"));
}

#[gpui_kit::test]
fn method_colors_fall_back_without_a_theme_block(cx: &mut TestAppContext) {
    init(cx);
    cx.update(|cx| {
        let theme = cx.theme().clone();
        assert_eq!(method_color("GET", cx), theme.success);
        assert_eq!(method_color("POST", cx), theme.warning);
        assert_eq!(method_color("PUT", cx), theme.info);
        assert_eq!(method_color("PATCH", cx), theme.primary);
        assert_eq!(method_color("DELETE", cx), theme.danger);
        assert_eq!(method_color("HEAD", cx), theme.muted_foreground);
    });
}

/// Two shared list rows, the first selected.
struct TwoRows;

impl gpui_kit::Render for TwoRows {
    fn render(
        &mut self,
        _: &mut gpui_kit::Window,
        cx: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        use gpui_kit::{ParentElement as _, Styled as _};
        use zinne_app::ui::list_row::list_row;
        gpui_kit::div()
            .w(px(300.))
            .child(list_row("row-a", true, cx).child("A"))
            .child(list_row("row-b", false, cx).child("B"))
    }
}

#[gpui_kit::test]
fn list_row_marks_the_selected_one(cx: &mut TestAppContext) {
    init(cx);
    let (_, vcx) = cx.add_window_view(|_, _| TwoRows);
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("row-a").bounds().size.height, px(26.));
        assert!(window.within("row-a").try_find("row-accent").is_some());
        assert!(window.within("row-b").try_find("row-accent").is_none());
    });
}

/// Two method badges side by side.
struct Badges;

impl gpui_kit::Render for Badges {
    fn render(
        &mut self,
        _: &mut gpui_kit::Window,
        cx: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        use gpui_kit::component::h_flex;
        use gpui_kit::{InteractiveElement as _, ParentElement as _, TestSupportExt as _};
        use zinne_app::ui::badge::method_badge;
        // In flex rows, as the sidebar tree draws them.
        gpui_kit::div()
            .child(
                h_flex()
                    .id("get")
                    .test_support()
                    .child(method_badge("GET", cx)),
            )
            .child(
                h_flex()
                    .id("options")
                    .test_support()
                    .child(method_badge("OPTIONS", cx)),
            )
    }
}

#[gpui_kit::test]
fn method_badge_grows_for_long_methods(cx: &mut TestAppContext) {
    init(cx);
    let (_, vcx) = cx.add_window_view(|_, _| Badges);
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let get = window
            .within("get")
            .find("method-badge")
            .bounds()
            .size
            .width;
        let options = window
            .within("options")
            .find("method-badge")
            .bounds()
            .size
            .width;
        assert_eq!(get, px(42.), "short methods share one column");
        assert!(
            options > get,
            "OPTIONS needs more than 42px, got {options:?}"
        );
    });
}

/// A response result with `body` and no checks.
fn result_with_body(body: &str) -> Arc<RunResult> {
    Arc::new(RunResult {
        unresolved: Vec::new(),
        sent: None,
        response: Ok(HttpResponse {
            status: 200,
            reason: "OK".to_string(),
            headers: vec![("Content-Type".to_string(), "application/json".to_string())],
            body: Bytes::from(body.to_string()),
            elapsed: Duration::from_millis(42),
            final_url: "http://localhost/".to_string(),
            redirects: Vec::new(),
        }),
        asserts: Vec::new(),
        captures: Vec::new(),
        scripts: Default::default(),
        runtime_ops: Vec::new(),
        secret_values: Vec::new(),
        next_request: None,
    })
}

/// A window holding only a detached dock over a workspace with the sample
/// collection and a test server.
#[allow(clippy::type_complexity)]
fn detached_open(
    cx: &mut TestAppContext,
) -> (
    TempDir,
    Entity<WorkspaceModel>,
    Entity<ResponseDock>,
    &mut VisualTestContext,
    (TestServer, Arc<Runner>),
    CollectionId,
) {
    init(cx);
    let dir = TempDir::new().unwrap();
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../zinne-core/tests/fixtures/sample-api");
    copy_dir(&fixture, dir.path());
    let runner = Arc::new(Runner::new().unwrap());
    let server = runner.handle().block_on(zinne_testserver::spawn());
    for (rel, url) in [
        ("collection.toml", "https://api.example.com"),
        ("environments/local.toml", "http://localhost:8080"),
    ] {
        rewrite(dir.path(), rel, url, &server.base_url);
    }
    rewrite(dir.path(), "auth/login.toml", "/auth/login", "/login");
    cx.executor().allow_parking();
    cx.update(|cx| cx.set_global(RunnerGlobal(Arc::clone(&runner))));
    let mut settings = Settings::default();
    settings.http.proxy = ProxyPref::Off;
    let mut ws = Workspace::new(settings);
    let c = ws.open_collection(dir.path()).unwrap();
    ws.set_active_env(c, Some("local".to_string()));
    let model = cx.new(|_| WorkspaceModel::new(ws, None));
    let dock_model = model.clone();
    let (root, vcx) = cx.add_window_view(move |window, cx| {
        let dock = cx.new(|cx| ResponseDock::detached(dock_model, window, cx));
        Root::new(dock, window, cx)
    });
    let dock = vcx.update(|_, cx| {
        root.read(cx)
            .view()
            .clone()
            .downcast::<ResponseDock>()
            .unwrap()
    });
    vcx.run_until_parked();
    (dir, model, dock, vcx, (server, runner), c)
}

fn show(
    vcx: &mut VisualTestContext,
    dock: &Entity<ResponseDock>,
    shown: Option<(Arc<RunResult>, bool)>,
) {
    let shown = shown.map(|(r, d)| (r, Arc::new(SentMask::default()), d));
    dock.update(vcx, |d, cx| d.show(shown, cx));
    vcx.run_until_parked();
}

#[gpui_kit::test]
fn detached_shows_given_result(cx: &mut TestAppContext) {
    let (_dir, _model, dock, vcx, _keep, _c) = detached_open(cx);
    assert!(exists(vcx, "response-empty"));
    show(vcx, &dock, Some((result_with_body("{\"a\":1}"), false)));
    assert_eq!(
        label(vcx, "response-status").as_deref(),
        Some("200 OK · 42 ms · 7 B")
    );
    let rows = labels(vcx, "body-row").join("\n");
    assert!(rows.contains("\"a\""), "{rows}");
    show(vcx, &dock, None);
    assert!(exists(vcx, "response-empty"));
}

#[gpui_kit::test]
fn detached_has_no_history_tab(cx: &mut TestAppContext) {
    let (_dir, _model, dock, vcx, _keep, _c) = detached_open(cx);
    show(vcx, &dock, Some((result_with_body("{}"), false)));
    assert_eq!(
        dock.read_with(vcx, |d, cx| d.tab_labels(cx)),
        ["Body", "Headers", "Tests", "Timeline", "Console"]
    );
    assert!(!exists(vcx, "history-list"));
    dock.update(vcx, |d, cx| d.select(DockTab::History, cx));
    assert_eq!(dock.read_with(vcx, |d, _| d.active()), DockTab::Body);
}

#[gpui_kit::test]
fn detached_body_dropped_note(cx: &mut TestAppContext) {
    let (_dir, _model, dock, vcx, _keep, _c) = detached_open(cx);
    show(vcx, &dock, Some((result_with_body("{\"a\":1}"), true)));
    assert_eq!(
        label(vcx, "response-body-dropped").as_deref(),
        Some(
            "Body not kept: this run keeps the newest 200 MB of responses. The sidebar's Recent list has a copy (up to 1 MB)."
        )
    );
    assert!(!exists(vcx, ("body-row", 0usize)));
    // Status and headers still show.
    assert_eq!(
        label(vcx, "response-status").as_deref(),
        Some("200 OK · 42 ms · 7 B")
    );
    dock.update(vcx, |d, cx| d.select(DockTab::Headers, cx));
    assert!(!exists(vcx, "response-body-dropped"));
}

#[gpui_kit::test]
fn detached_ignores_active_tab(cx: &mut TestAppContext) {
    let (_dir, model, dock, vcx, _keep, c) = detached_open(cx);
    show(vcx, &dock, Some((result_with_body("{\"a\":1}"), false)));
    let t = model.update(vcx, |m, cx| {
        let t = m.ws.open_request(c, &p("auth/login.toml")).unwrap();
        m.send(t, cx);
        t
    });
    let start = Instant::now();
    loop {
        vcx.run_until_parked();
        let done = model.read_with(vcx, |m, _| {
            matches!(m.ws.tab(t).unwrap().run, RunState::Done(_))
        });
        if done {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(5));
    }
    vcx.run_until_parked();
    assert_eq!(
        label(vcx, "response-status").as_deref(),
        Some("200 OK · 42 ms · 7 B")
    );
    let rows = labels(vcx, "body-row").join("\n");
    assert!(rows.contains("\"a\""), "{rows}");
}

#[gpui_kit::test]
fn docked_runner_tab_shows_empty_state(cx: &mut TestAppContext) {
    let s = open(cx);
    let c = s.c;
    s.model.update(s.vcx, |m, cx| {
        m.ws.open_runner(c, p(""));
        cx.notify();
    });
    s.vcx.run_until_parked();
    assert!(exists(s.vcx, "response-empty"));
}

#[gpui_kit::test]
fn waiting_for_sign_in_while_the_browser_is_open(cx: &mut TestAppContext) {
    use zinne_core::model::{OAuth2, OAuth2Grant};

    let mut s = open(cx);
    // A browser nobody signs in with: the send waits on the sign-in.
    s.model.update(s.vcx, |m, _| {
        m.ws.set_browser_opener(Arc::new(|_: &str| Ok(())))
    });
    let t = open_tab(&mut s, "users/list.toml");
    edit(&mut s, t, |r| {
        r.auth = Auth::OAuth2(OAuth2 {
            grant: OAuth2Grant::AuthorizationCode {
                auth_url: "{{baseUrl}}/authorize".into(),
                redirect_uri: String::new(),
                pkce: true,
            },
            token_url: "{{baseUrl}}/token".into(),
            client_id: "public".into(),
            ..OAuth2::default()
        });
    });
    send(&mut s, t);
    let waiting = "Waiting for sign-in in your browser…";
    let start = Instant::now();
    loop {
        s.vcx.run_until_parked();
        if label(s.vcx, "response-status").as_deref() == Some(waiting) {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "status {:?}",
            label(s.vcx, "response-status")
        );
        std::thread::sleep(Duration::from_millis(20));
        // The dock's tick, which reads the token status again.
        s.vcx.executor().advance_clock(Duration::from_millis(100));
    }
    assert!(exists(s.vcx, "response-spinner"));

    // Cancel ends the wait.
    s.model.update(s.vcx, |m, cx| {
        m.ws.cancel_run(t);
        cx.notify();
    });
    wait_done(&mut s, t);
    assert_ne!(label(s.vcx, "response-status").as_deref(), Some(waiting));
}

// --- Text selection -------------------------------------------------------

/// The bounds of row `ix`'s selectable text.
fn text_bounds(vcx: &mut VisualTestContext, ix: usize) -> gpui_kit::Bounds<gpui_kit::Pixels> {
    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find(("body-text", ix)).bounds()
    })
}

/// A point on row `ix`, `chars` glyphs in from the left of its text (which
/// is `len` glyphs long; the test font is monospaced), vertically centred.
fn at(
    vcx: &mut VisualTestContext,
    ix: usize,
    chars: f32,
    len: f32,
) -> gpui_kit::Point<gpui_kit::Pixels> {
    let b = text_bounds(vcx, ix);
    gpui_kit::point(b.left() + b.size.width * (chars / len), b.center().y)
}

fn drag(
    vcx: &mut VisualTestContext,
    from: gpui_kit::Point<gpui_kit::Pixels>,
    to: gpui_kit::Point<gpui_kit::Pixels>,
) {
    use gpui_kit::{Modifiers, MouseButton};
    vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
    vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
}

fn selected(vcx: &mut VisualTestContext) -> String {
    vcx.update(|window, cx| {
        window.render_frame(cx);
        gpui_kit::base::TextSelection::selected_text(window, cx)
    })
}

fn show_body(view: &Entity<BodyView>, vcx: &mut VisualTestContext, body: &str, ty: &str) {
    let body = Bytes::from(body.to_string());
    view.update(vcx, |v, cx| v.set_body(body, Some(ty.into()), cx));
    vcx.run_until_parked();
}

#[gpui_kit::test]
fn drag_selects_across_rows(cx: &mut TestAppContext) {
    let (view, vcx) = body_window(cx);
    show_body(&view, vcx, "alpha\nbravo\ncharlie\n", "text/plain");
    let (from, to) = (at(vcx, 0, 0.1, 5.), at(vcx, 1, 3.1, 5.));
    drag(vcx, from, to);
    assert_eq!(selected(vcx), "alpha\nbra");
    vcx.simulate_keystrokes("secondary-c");
    let copied = vcx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(copied.as_deref(), Some("alpha\nbra"));
}

#[gpui_kit::test]
fn selection_survives_scrolling_its_start_away(cx: &mut TestAppContext) {
    let (view, vcx) = body_window(cx);
    let text: String = (0..10_000).map(|i| format!("line {i}\n")).collect();
    show_body(&view, vcx, &text, "text/plain");
    let (from, to) = (at(vcx, 0, 0.1, 6.), at(vcx, 2, 5.9, 6.));
    drag(vcx, from, to);
    assert_eq!(selected(vcx), "line 0\nline 1\nline 2");
    let center = text_bounds(vcx, 1).center();
    vcx.simulate_event(gpui_kit::ScrollWheelEvent {
        position: center,
        delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-50_000.))),
        modifiers: gpui_kit::Modifiers::none(),
        touch_phase: gpui_kit::TouchPhase::Moved,
    });
    vcx.run_until_parked();
    assert!(!exists(vcx, ("body-row", 0usize)), "row 0 scrolled away");
    assert_eq!(selected(vcx), "line 0\nline 1\nline 2");
}

#[gpui_kit::test]
fn selection_clears_on_new_body_and_filter(cx: &mut TestAppContext) {
    let (view, vcx) = body_window(cx);
    let body = r#"{"a": 1, "b": 2}"#;
    show_body(&view, vcx, body, "application/json");
    let (from, to) = (at(vcx, 0, 0.1, 1.), at(vcx, 1, 2.0, 8.));
    drag(vcx, from, to);
    assert!(!selected(vcx).is_empty());
    show_body(&view, vcx, body, "application/json");
    assert_eq!(selected(vcx), "");

    let (from, to) = (at(vcx, 0, 0.1, 1.), at(vcx, 1, 2.0, 8.));
    drag(vcx, from, to);
    assert!(!selected(vcx).is_empty());
    type_filter(vcx, "$.a");
    assert_eq!(selected(vcx), "");
}

#[gpui_kit::test]
fn selection_copies_multibyte_text_whole(cx: &mut TestAppContext) {
    let (view, vcx) = body_window(cx);
    show_body(&view, vcx, r#"{"名前":"café"}"#, "application/json");
    let line = view.read_with(vcx, |v, _| {
        v.text().unwrap().lines().nth(1).unwrap().to_string()
    });
    let len = line.chars().count() as f32;
    let (from, to) = (at(vcx, 1, 0.01, len), at(vcx, 1, len - 0.01, len));
    drag(vcx, from, to);
    assert_eq!(selected(vcx), line);
}

#[gpui_kit::test]
fn selection_across_crlf_lines_keeps_the_line_break(cx: &mut TestAppContext) {
    let (view, vcx) = body_window(cx);
    show_body(&view, vcx, "one\r\ntwo\r\n", "text/plain");
    let (from, to) = (at(vcx, 0, 0.1, 3.), at(vcx, 1, 2.9, 3.));
    drag(vcx, from, to);
    assert_eq!(selected(vcx), "one\r\ntwo");
}

#[gpui_kit::test]
fn drag_below_the_last_row_selects_to_the_end(cx: &mut TestAppContext) {
    let (view, vcx) = body_window(cx);
    show_body(&view, vcx, "alpha\nbravo\ncharlie", "text/plain");
    let from = at(vcx, 1, 2.1, 5.);
    let below = text_bounds(vcx, 2).bottom_left() + gpui_kit::point(px(1.), px(200.));
    drag(vcx, from, below);
    assert_eq!(selected(vcx), "avo\ncharlie");
}

#[test]
fn selection_layers_under_marks_over_syntax() {
    use zinne_app::response::selection::with_selection;
    let (red, yellow, blue) = (
        hsla(0., 1., 0.5, 1.),
        hsla(0.15, 1., 0.5, 1.),
        hsla(0.6, 1., 0.5, 1.),
    );
    let styled = |bg| HighlightStyle {
        color: Some(red),
        background_color: Some(bg),
        ..Default::default()
    };
    let plain = HighlightStyle {
        color: Some(red),
        ..Default::default()
    };
    let selected = HighlightStyle {
        background_color: Some(blue),
        ..plain
    };
    // A search mark (a background) stays visible over the selection; text
    // colours are kept under it.
    let input = vec![(0..2, plain), (2..4, styled(yellow)), (4..8, plain)];
    assert_eq!(with_selection(input.clone(), None, blue), input);
    assert_eq!(
        with_selection(input, Some(1..6), blue),
        vec![
            (0..1, plain),
            (1..2, selected),
            (2..4, styled(yellow)),
            (4..6, selected),
            (6..8, plain)
        ]
    );
}

fn multi_click(vcx: &mut VisualTestContext, at: gpui_kit::Point<gpui_kit::Pixels>, count: usize) {
    use gpui_kit::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent};
    for click_count in 1..=count {
        vcx.simulate_event(MouseDownEvent {
            position: at,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count,
            first_mouse: false,
        });
        vcx.simulate_event(MouseUpEvent {
            position: at,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count,
        });
    }
    vcx.run_until_parked();
}

#[gpui_kit::test]
fn double_click_selects_word(cx: &mut TestAppContext) {
    let (view, vcx) = body_window(cx);
    show_body(&view, vcx, r#"{"user_name": "ada"}"#, "application/json");
    // Row 1 is `  "user_name": "ada"`: glyph 5 is inside `user_name`.
    let len = view.read_with(vcx, |v, _| v.text().unwrap().lines().nth(1).unwrap().len());
    let point = at(vcx, 1, 5.5, len as f32);
    multi_click(vcx, point, 2);
    assert_eq!(selected(vcx), "user_name");
}

#[gpui_kit::test]
fn triple_click_selects_line(cx: &mut TestAppContext) {
    let (view, vcx) = body_window(cx);
    show_body(&view, vcx, r#"{"user_name": "ada"}"#, "application/json");
    let line = view.read_with(vcx, |v, _| {
        v.text().unwrap().lines().nth(1).unwrap().to_string()
    });
    let point = at(vcx, 1, 5.5, line.len() as f32);
    multi_click(vcx, point, 3);
    assert_eq!(selected(vcx), line);
}

fn focus_body(view: &Entity<BodyView>, vcx: &mut VisualTestContext) {
    vcx.update(|window, cx| {
        let focus = view.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    });
}

#[gpui_kit::test]
fn select_all_copies_whole_body(cx: &mut TestAppContext) {
    let (view, vcx) = body_window(cx);
    let text: String = (0..10_000).map(|i| format!("line {i}\n")).collect();
    show_body(&view, vcx, &text, "text/plain");
    focus_body(&view, vcx);
    vcx.simulate_keystrokes("secondary-a secondary-c");
    let copied = vcx
        .read_from_clipboard()
        .and_then(|c| c.text())
        .unwrap_or_default();
    let text = view.read_with(vcx, |v, _| v.text()).unwrap();
    assert!(
        copied == text,
        "copied {} bytes, ending {:?}",
        copied.len(),
        &copied[copied.len().saturating_sub(20)..]
    );
}

#[gpui_kit::test]
fn drag_after_select_all_replaces_it(cx: &mut TestAppContext) {
    let (view, vcx) = body_window(cx);
    show_body(&view, vcx, "alpha\nbravo\n", "text/plain");
    focus_body(&view, vcx);
    vcx.simulate_keystrokes("secondary-a");
    let (from, to) = (at(vcx, 0, 0.1, 5.), at(vcx, 0, 2.9, 5.));
    drag(vcx, from, to);
    assert_eq!(selected(vcx), "alp");
    assert_eq!(
        view.read_with(vcx, |v, cx| v.selected_range(cx)),
        Some(0..3)
    );
}

#[gpui_kit::test]
fn select_all_in_search_field_stays_in_the_field(cx: &mut TestAppContext) {
    let (view, vcx) = body_window(cx);
    show_body(&view, vcx, "alpha\nbravo\nx\n", "text/plain");
    let (from, to) = (at(vcx, 0, 0.1, 5.), at(vcx, 0, 2.9, 5.));
    drag(vcx, from, to);
    focus_body(&view, vcx);
    vcx.simulate_keystrokes("secondary-f");
    vcx.simulate_input("abc");
    vcx.simulate_keystrokes("secondary-a");
    vcx.simulate_input("x");
    vcx.run_until_parked();
    assert_ne!(
        view.read_with(vcx, |v, cx| v.selected_range(cx)),
        Some(0..14),
        "⌘A in the search field doesn't select the body"
    );
    assert_eq!(
        label(vcx, "match-count").as_deref(),
        Some("1 / 1"),
        "query is `x`"
    );
}

#[gpui_kit::test]
fn copy_keeps_leading_indentation(cx: &mut TestAppContext) {
    let (view, vcx) = body_window(cx);
    show_body(&view, vcx, r#"{"a": 1, "b": 2}"#, "application/json");
    // Rows 1 and 2 are `  "a": 1,` and `  "b": 2`.
    let (from, to) = (at(vcx, 1, 0.01, 9.), at(vcx, 2, 7.99, 8.));
    drag(vcx, from, to);
    vcx.simulate_keystrokes("secondary-c");
    let copied = vcx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(copied.as_deref(), Some("  \"a\": 1,\n  \"b\": 2"));
}

#[gpui_kit::test]
fn drag_ends_at_the_nearest_character_edge(cx: &mut TestAppContext) {
    let (view, vcx) = body_window(cx);
    show_body(&view, vcx, "alpha\n", "text/plain");
    // Past the middle of the last `a`: it is in; before the middle of `l`'s
    // successor `p`, `p` is out.
    let (from, to) = (at(vcx, 0, 0.4, 5.), at(vcx, 0, 4.6, 5.));
    drag(vcx, from, to);
    assert_eq!(selected(vcx), "alpha");
    let (from, to) = (at(vcx, 0, 0.4, 5.), at(vcx, 0, 2.4, 5.));
    drag(vcx, from, to);
    assert_eq!(selected(vcx), "al");
}

#[test]
fn selection_offsets_snap_to_whole_characters() {
    use zinne_app::response::selection::snap_to_chars;
    // `é` is bytes 1..3 of "aéz".
    assert_eq!(snap_to_chars("aéz", 2..3), 1..3);
    assert_eq!(snap_to_chars("aéz", 0..2), 0..3);
    assert_eq!(snap_to_chars("aéz", 0..99), 0..4);
}

fn gutter_bounds(vcx: &mut VisualTestContext, ix: usize) -> gpui_kit::Bounds<gpui_kit::Pixels> {
    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find(("body-gutter", ix)).bounds()
    })
}

#[gpui_kit::test]
fn rows_show_line_numbers(cx: &mut TestAppContext) {
    let (view, vcx) = body_window(cx);
    show_body(&view, vcx, "alpha\nbravo\ncharlie\n", "text/plain");
    assert_eq!(labels(vcx, "body-gutter"), ["1", "2", "3"]);
}

#[gpui_kit::test]
fn line_numbers_keep_text_aligned_across_digit_counts(cx: &mut TestAppContext) {
    let (view, vcx) = body_window(cx);
    let text: String = (0..12).map(|i| format!("l{i}\n")).collect();
    show_body(&view, vcx, &text, "text/plain");
    assert_eq!(label(vcx, ("body-gutter", 8usize)).as_deref(), Some("9"));
    assert_eq!(label(vcx, ("body-gutter", 9usize)).as_deref(), Some("10"));
    let (g8, g9) = (gutter_bounds(vcx, 8), gutter_bounds(vcx, 9));
    assert_eq!(g8.size.width, g9.size.width);
    assert_eq!(text_bounds(vcx, 8).origin.x, text_bounds(vcx, 9).origin.x);
    // Two digits fit: the gutter is wider than in a one-digit body.
    let two = g9.size.width;
    show_body(&view, vcx, "a\nb\n", "text/plain");
    assert!(gutter_bounds(vcx, 0).size.width < two);
}

#[gpui_kit::test]
fn filtered_view_numbers_its_own_lines(cx: &mut TestAppContext) {
    let (view, vcx) = body_window(cx);
    let body = json!({"items": [{"id": 7, "name": "a"}, {"id": 8, "name": "b"}], "total": 2});
    show_body(
        &view,
        vcx,
        &serde_json::to_string(&body).unwrap(),
        "application/json",
    );
    let whole = view.read_with(vcx, |v, _| v.line_count()).unwrap();
    type_filter(vcx, "items[*].id");
    assert_eq!(labels(vcx, "body-gutter"), ["1", "2", "3", "4"]);
    type_filter(vcx, "");
    let shown = labels(vcx, "body-gutter");
    assert_eq!(shown.first().map(String::as_str), Some("1"));
    assert_eq!(shown.len(), whole);
}

#[gpui_kit::test]
fn drag_from_the_gutter_selects_whole_lines_without_numbers(cx: &mut TestAppContext) {
    let (view, vcx) = body_window(cx);
    show_body(&view, vcx, "alpha\nbravo\n", "text/plain");
    let from = gutter_bounds(vcx, 0).center();
    let to = at(vcx, 1, 2.9, 5.);
    drag(vcx, from, to);
    assert_eq!(selected(vcx), "alpha\nbra");
    vcx.simulate_keystrokes("secondary-c");
    let copied = vcx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(copied.as_deref(), Some("alpha\nbra"));
}

#[gpui_kit::test]
fn dock_side_button_toggles(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_tab(&mut s, "users/list.toml");
    send(&mut s, t);
    wait_done(&mut s, t);
    let dock = |s: &mut Setup| s.model.read_with(s.vcx, |m, _| m.ws.settings().dock);
    assert_eq!(dock(&mut s), DockSide::Right);
    assert_eq!(
        label(s.vcx, "dock-side").as_deref(),
        Some("Move Response Below")
    );
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window.click("dock-side", cx)
    });
    s.vcx.run_until_parked();
    assert_eq!(dock(&mut s), DockSide::Bottom);
    assert_eq!(
        label(s.vcx, "dock-side").as_deref(),
        Some("Move Response Right")
    );
}

#[gpui_kit::test]
fn long_lines_scroll_sideways(cx: &mut TestAppContext) {
    let (view, vcx) = body_window(cx);
    let long = format!("short\n{}\n", "x".repeat(1500));
    show_body(&view, vcx, &long, "text/plain");
    let list = vcx.update(|window, cx| {
        window.render_frame(cx);
        gpui_kit::Bounds::new(gpui_kit::Point::default(), window.viewport_size())
    });
    // The long line is laid out whole, wider than the list.
    let wide = text_bounds(vcx, 1);
    assert!(wide.size.width > list.size.width, "{wide:?} in {list:?}");
    let before = text_bounds(vcx, 1).left();
    vcx.simulate_event(gpui_kit::ScrollWheelEvent {
        position: list.center(),
        delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(-300.), px(0.))),
        modifiers: gpui_kit::Modifiers::none(),
        touch_phase: gpui_kit::TouchPhase::Moved,
    });
    vcx.run_until_parked();
    let after = text_bounds(vcx, 1).left();
    assert!(after < before, "scrolled from {before:?} to {after:?}");
}

#[gpui_kit::test]
fn wrap_splits_long_lines_into_rows(cx: &mut TestAppContext) {
    let (view, vcx) = body_window(cx);
    let long = "abcdefghij".repeat(150);
    show_body(&view, vcx, &format!("short\n{long}\nend\n"), "text/plain");
    assert!(exists(vcx, "body-wrap"));
    assert!(!view.read_with(vcx, |v, _| v.wraps()));

    vcx.update(|window, cx| {
        use gpui_kit::Focusable as _;
        view.read(cx).focus_handle(cx).focus(window, cx)
    });
    vcx.simulate_keystrokes("alt-z");
    vcx.run_until_parked();
    assert!(view.read_with(vcx, |v, _| v.wraps()));
    // Width settles over a frame; then the long line spans several rows.
    let rows = labels(vcx, "body-row");
    assert!(rows.len() > 4, "{rows:?}");
    assert_eq!(rows[0], "short");
    assert_eq!(rows.last().map(String::as_str), Some("end"));
    let middle = &rows[1..rows.len() - 1];
    assert_eq!(middle.concat(), long, "the rows join into the line");
    let list = vcx.update(|window, cx| {
        window.render_frame(cx);
        gpui_kit::Bounds::new(gpui_kit::Point::default(), window.viewport_size())
    });
    for ix in 1..rows.len() - 1 {
        let b = text_bounds(vcx, ix);
        assert!(b.right() <= list.right(), "row {ix} {b:?} past {list:?}");
    }
    // Only a line's first row is numbered.
    assert_eq!(label(vcx, ("body-gutter", 1usize)).as_deref(), Some("2"));
    assert_eq!(label(vcx, ("body-gutter", 2usize)), None);
    assert_eq!(
        label(vcx, ("body-gutter", rows.len() - 1)).as_deref(),
        Some("3")
    );

    // A drag across a wrapped line's rows selects its text in order.
    let n = middle[0].len() as f32;
    let (from, to) = (at(vcx, 1, 0.1, n), at(vcx, 2, 2.1, n));
    drag(vcx, from, to);
    let expected = format!("{}{}", middle[0], &middle[1][..2]);
    assert_eq!(selected(vcx), expected);

    vcx.simulate_keystrokes("alt-z");
    vcx.run_until_parked();
    assert_eq!(labels(vcx, "body-row"), vec!["short", long.as_str(), "end"]);
}
