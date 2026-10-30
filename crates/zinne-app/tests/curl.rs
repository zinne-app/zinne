//! cURL in the app: pasting a command into the URL bar, "New Request from
//! cURL…", and "Copy as cURL" with its once-per-session secret prompt.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui_kit::base::Root;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, ClipboardItem, Entity, Focusable as _, TestAppContext, VisualTestContext,
};
use tempfile::TempDir;
use zinne_app::actions::{CopyAsCurl, default_key, keymap};
use zinne_app::model::WorkspaceModel;
use zinne_app::palette::{PaletteRow, Situation, applies};
use zinne_app::shell::Shell;
use zinne_app::theme::load_themes;
use zinne_core::collection::RelPath;
use zinne_core::model::{Body, Method};
use zinne_workspace::commands::{COMMANDS, CommandId};
use zinne_workspace::settings::Settings;
use zinne_workspace::workspace::{CollectionId, TabId, Workspace};

struct Setup<'a> {
    _dir: TempDir,
    c: CollectionId,
    model: Entity<WorkspaceModel>,
    shell: Entity<Shell>,
    vcx: &'a mut VisualTestContext,
}

fn copy_dir(from: &Path, to: &Path) {
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            fs::create_dir_all(&target).unwrap();
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// A window showing the shell over a copy of the `sample-api` fixture, with
/// no environment active (so `baseUrl` is `https://api.example.com`).
fn open(cx: &mut TestAppContext) -> Setup<'_> {
    cx.update(|cx| {
        gpui_kit::init(cx);
        load_themes(cx);
        cx.bind_keys(keymap());
    });
    let dir = TempDir::new().unwrap();
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../zinne-core/tests/fixtures/sample-api");
    copy_dir(&fixture, dir.path());
    let mut ws = Workspace::new(Settings::default());
    let c = ws.open_collection(dir.path()).unwrap();
    ws.set_active_env(c, None);
    let model = cx.new(|_| WorkspaceModel::new(ws, None));
    let shell_model = model.clone();
    let (root, vcx) = cx.add_window_view(move |window, cx| {
        let shell = cx.new(|cx| Shell::new(shell_model, window, cx));
        Root::new(shell, window, cx)
    });
    let shell = vcx.update(|_, cx| root.read(cx).view().clone().downcast::<Shell>().unwrap());
    vcx.run_until_parked();
    Setup {
        _dir: dir,
        c,
        model,
        shell,
        vcx,
    }
}

/// Press the command's default key on this OS.
fn press(s: &mut Setup, id: CommandId) {
    let info = COMMANDS.iter().find(|c| c.id == id).unwrap();
    s.vcx.simulate_keystrokes(default_key(info).unwrap());
    s.vcx.run_until_parked();
}

fn paste_key() -> &'static str {
    if cfg!(target_os = "macos") {
        "cmd-v"
    } else {
        "ctrl-v"
    }
}

fn open_tab(s: &mut Setup, path: &str) -> TabId {
    let c = s.c;
    let t = s.model.update(s.vcx, |m, cx| {
        let t = m.ws.open_request(c, &RelPath::from(path)).unwrap();
        cx.notify();
        t
    });
    s.vcx.run_until_parked();
    t
}

fn active(s: &mut Setup) -> Option<TabId> {
    s.model.read_with(s.vcx, |m, _| m.ws.active_tab())
}

fn dialog_open(s: &mut Setup) -> bool {
    s.vcx.update(|window, cx| window.has_active_dialog(cx))
}

fn label(s: &mut Setup, id: impl Into<gpui_kit::ElementId>) -> Option<String> {
    let id = id.into();
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window
            .try_find(id)
            .and_then(|e| e.label().map(str::to_string))
    })
}

/// The label of the open popup menu's item `ix`.
fn menu_label(s: &mut Setup, ix: usize) -> Option<String> {
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window
            .within("popup-menu")
            .try_find(ix)
            .and_then(|e| e.label().map(str::to_string))
    })
}

/// Let dialog and notification animations finish.
fn settle(s: &mut Setup) {
    s.vcx.executor().advance_clock(Duration::from_secs(1));
    s.vcx.run_until_parked();
}

fn clear_notes(s: &mut Setup) {
    s.vcx.update(|window, cx| window.clear_notifications(cx));
    settle(s);
}

/// Click `id` once it stays put: a dialog slides in over real time.
fn click(s: &mut Setup, id: impl Into<gpui_kit::ElementId>) {
    let id = id.into();
    let start = Instant::now();
    let mut last = None;
    loop {
        let bounds = s.vcx.update(|window, cx| {
            window.render_frame(cx);
            window.try_find(id.clone()).map(|e| e.bounds())
        });
        if bounds.is_some() && bounds == last {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{id:?} keeps moving"
        );
        last = bounds;
        std::thread::sleep(Duration::from_millis(20));
    }
    s.vcx.update(|window, cx| window.click(id, cx));
    // A closing dialog gives focus back once its animation ends.
    settle(s);
}

fn clipboard(s: &mut Setup) -> Option<String> {
    s.vcx.read_from_clipboard().and_then(|c| c.text())
}

fn expected_copy(s: &mut Setup, t: TabId) -> String {
    s.model
        .read_with(s.vcx, |m, _| m.ws.copy_as_curl(t).unwrap().text)
}

fn rows(s: &mut Setup) -> Vec<PaletteRow> {
    let shell = s.shell.clone();
    s.vcx.update(|_, cx| {
        let palette = shell.read(cx).palette().expect("palette open");
        palette.read(cx).rows(cx)
    })
}

/// Run `title` from the palette (typed, then Enter on the top row).
fn run_from_palette(s: &mut Setup, title: &str, id: CommandId) {
    press(s, CommandId::CommandPalette);
    s.vcx.simulate_input(title);
    s.vcx.run_until_parked();
    assert_eq!(rows(s)[0].id, id);
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
}

const POST_USERS: &str = "curl -X POST https://api.example.com/users \\\n  -H 'Content-Type: application/json' \\\n  --data-raw '{\"a\":1}'";

#[gpui_kit::test]
fn paste_curl_into_url_bar_converts_draft(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_tab(&mut s, "users/list.toml");
    s.vcx
        .write_to_clipboard(ClipboardItem::new_string(POST_USERS.into()));
    press(&mut s, CommandId::FocusUrl);
    s.vcx.simulate_keystrokes(paste_key());
    s.vcx.run_until_parked();

    let (draft, location, dirty) = s.model.read_with(s.vcx, |m, _| {
        let tab = m.ws.tab(t).unwrap();
        (tab.draft.clone(), tab.location.clone(), tab.is_dirty())
    });
    assert_eq!(draft.method, Method::Post);
    assert_eq!(draft.url, "{{baseUrl}}/users");
    assert!(matches!(draft.body, Body::Json(_)), "{:?}", draft.body);
    assert!(dirty);
    assert_eq!(location, Some(RelPath::from("users/list.toml")));
    assert_eq!(active(&mut s), Some(t));
    // The URL field shows the new URL, not the pasted command.
    let shown = s.vcx.update(|_, cx| {
        let bar = s.shell.read(cx).url_bar().clone();
        bar.read(cx).url_text(cx)
    });
    assert_eq!(shown, "{{baseUrl}}/users");
    // The base URL was replaced: an info notice says so.
    let note = label(&mut s, "notification-message").unwrap();
    assert!(note.contains("{{baseUrl}}"), "{note}");
    clear_notes(&mut s);

    // An unsaved draft stays a draft.
    let c = s.c;
    let d = s.model.update(s.vcx, |m, cx| {
        let d = m.ws.new_draft(c);
        cx.notify();
        d
    });
    s.vcx.run_until_parked();
    press(&mut s, CommandId::FocusUrl);
    s.vcx.simulate_keystrokes(paste_key());
    s.vcx.run_until_parked();
    let (draft, location) = s.model.read_with(s.vcx, |m, _| {
        let tab = m.ws.tab(d).unwrap();
        (tab.draft.clone(), tab.location.clone())
    });
    assert_eq!(draft.method, Method::Post);
    assert_eq!(location, None);
    assert_eq!(s.model.read_with(s.vcx, |m, _| m.ws.tabs().len()), 2);

    // A command that doesn't parse leaves the draft alone and says why.
    clear_notes(&mut s);
    s.vcx
        .write_to_clipboard(ClipboardItem::new_string("curl 'https://x".into()));
    press(&mut s, CommandId::FocusUrl);
    s.vcx.simulate_keystrokes(paste_key());
    s.vcx.run_until_parked();
    assert_eq!(
        label(&mut s, "notification-message").as_deref(),
        Some("Not a valid cURL command: unterminated ' quote")
    );
    let url = s
        .model
        .read_with(s.vcx, |m, _| m.ws.tab(d).unwrap().draft.url.clone());
    assert_eq!(url, "{{baseUrl}}/users");
}

#[gpui_kit::test]
fn paste_plain_text_inserts_normally(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_tab(&mut s, "users/list.toml");
    s.vcx
        .write_to_clipboard(ClipboardItem::new_string("/extra".into()));
    press(&mut s, CommandId::FocusUrl);
    s.vcx.simulate_keystrokes("end");
    s.vcx.simulate_keystrokes(paste_key());
    s.vcx.run_until_parked();
    let draft = s
        .model
        .read_with(s.vcx, |m, _| m.ws.tab(t).unwrap().draft.clone());
    assert_eq!(draft.url, "{{baseUrl}}/users/extra");
    assert_eq!(draft.method, Method::Get);
}

#[gpui_kit::test]
fn palette_new_request_from_curl_opens_dialog_and_creates_draft(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let before = open_tab(&mut s, "users/list.toml");
    run_from_palette(
        &mut s,
        "New Request from cURL",
        CommandId::NewRequestFromCurl,
    );
    assert!(dialog_open(&mut s));
    assert!(
        s.vcx
            .update(|_, cx| s.shell.read(cx).curl_dialog().is_some())
    );

    s.vcx
        .simulate_input("curl -X DELETE https://api.example.com/users/7 --http2");
    s.vcx.run_until_parked();
    click(&mut s, "curl-create");

    assert!(!dialog_open(&mut s));
    let t = active(&mut s).unwrap();
    assert_ne!(t, before);
    let (draft, location, c) = s.model.read_with(s.vcx, |m, _| {
        let tab = m.ws.tab(t).unwrap();
        (tab.draft.clone(), tab.location.clone(), tab.collection)
    });
    assert_eq!(c, s.c);
    assert_eq!(location, None);
    assert_eq!(draft.method, Method::Delete);
    assert_eq!(draft.url, "{{baseUrl}}/users/7");
    // The notices become an info notification.
    let note = label(&mut s, "notification-message").unwrap();
    assert!(note.contains("Ignored --http2."), "{note}");
}

#[gpui_kit::test]
fn curl_dialog_enter_creates_shift_enter_adds_line(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let before = open_tab(&mut s, "users/list.toml");
    run_from_palette(
        &mut s,
        "New Request from cURL",
        CommandId::NewRequestFromCurl,
    );
    settle(&mut s);
    assert!(dialog_open(&mut s));

    s.vcx.simulate_input("curl https://api.example.com/users/7");
    s.vcx.simulate_keystrokes("shift-enter");
    s.vcx.simulate_input("-X DELETE");
    s.vcx.run_until_parked();
    // Shift-Enter added a line; the dialog is still open.
    assert!(dialog_open(&mut s));
    let value = s.vcx.update(|_, cx| {
        let dialog = s.shell.read(cx).curl_dialog().unwrap();
        dialog.read(cx).value(cx)
    });
    assert_eq!(value, "curl https://api.example.com/users/7\n-X DELETE");

    // Enter creates the draft from the whole command.
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    settle(&mut s);
    assert!(!dialog_open(&mut s));
    let t = active(&mut s).unwrap();
    assert_ne!(t, before);
    let draft = s
        .model
        .read_with(s.vcx, |m, _| m.ws.tab(t).unwrap().draft.clone());
    assert_eq!(draft.method, Method::Delete);
    assert_eq!(draft.url, "{{baseUrl}}/users/7");
}

#[gpui_kit::test]
fn curl_dialog_shows_parse_error(cx: &mut TestAppContext) {
    let mut s = open(cx);
    run_from_palette(
        &mut s,
        "New Request from cURL",
        CommandId::NewRequestFromCurl,
    );
    assert!(dialog_open(&mut s));
    let tabs = s.model.read_with(s.vcx, |m, _| m.ws.tabs().len());

    s.vcx.simulate_input("wget https://example.com");
    s.vcx.run_until_parked();
    click(&mut s, "curl-create");
    assert!(dialog_open(&mut s));
    assert_eq!(
        label(&mut s, "curl-error").as_deref(),
        Some("Not a valid cURL command: not a curl command")
    );
    assert_eq!(s.model.read_with(s.vcx, |m, _| m.ws.tabs().len()), tabs);
}

#[gpui_kit::test]
fn copy_as_curl_writes_clipboard(cx: &mut TestAppContext) {
    let mut s = open(cx);
    // `{{id}}` resolves nowhere.
    let t = open_tab(&mut s, "users/get-by-id.toml");
    let expected = expected_copy(&mut s, t);
    run_from_palette(&mut s, "Copy as cURL", CommandId::CopyAsCurl);
    assert!(!dialog_open(&mut s));
    assert_eq!(clipboard(&mut s), Some(expected.clone()));
    assert!(expected.starts_with("curl "), "{expected}");
    assert_eq!(
        label(&mut s, "notification-message").as_deref(),
        Some("Copied as cURL · Unresolved: id")
    );

    // Without unresolved names the notification is just the confirmation.
    clear_notes(&mut s);
    let t = open_tab(&mut s, "users/list.toml");
    let expected = expected_copy(&mut s, t);
    run_from_palette(&mut s, "Copy as cURL", CommandId::CopyAsCurl);
    assert_eq!(clipboard(&mut s), Some(expected));
    assert_eq!(
        label(&mut s, "notification-message").as_deref(),
        Some("Copied as cURL")
    );
}

#[gpui_kit::test]
fn copy_with_secret_confirms_once(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let c = s.c;
    s.model.update(s.vcx, |m, cx| {
        m.ws.set_active_env(c, Some("local".to_string()));
        cx.notify();
    });
    // The body sends `{{password}}`, a secret of `local`.
    let t = open_tab(&mut s, "auth/login.toml");
    let expected = expected_copy(&mut s, t);
    assert!(expected.contains("hunter2"), "{expected}");
    s.vcx
        .write_to_clipboard(ClipboardItem::new_string("before".into()));

    run_from_palette(&mut s, "Copy as cURL", CommandId::CopyAsCurl);
    assert!(dialog_open(&mut s));
    assert_eq!(
        label(&mut s, "copy-secret-title").as_deref(),
        Some("Copy Secret Values?")
    );
    assert_eq!(
        label(&mut s, "copy-secret-message").as_deref(),
        Some("This copies secret values in plain text.")
    );
    // Nothing is copied until confirmed.
    assert_eq!(clipboard(&mut s).as_deref(), Some("before"));
    assert!(!s.model.read_with(s.vcx, |m, _| m.secret_copy_confirmed));
    click(&mut s, "copy-secret-confirm");
    assert!(!dialog_open(&mut s));
    assert_eq!(clipboard(&mut s), Some(expected.clone()));
    assert!(s.model.read_with(s.vcx, |m, _| m.secret_copy_confirmed));

    // The second copy goes straight to the clipboard.
    s.vcx
        .write_to_clipboard(ClipboardItem::new_string("again".into()));
    run_from_palette(&mut s, "Copy as cURL", CommandId::CopyAsCurl);
    assert!(!dialog_open(&mut s));
    assert_eq!(clipboard(&mut s), Some(expected));
}

#[gpui_kit::test]
fn repeated_copy_with_secret_opens_one_prompt(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let c = s.c;
    s.model.update(s.vcx, |m, cx| {
        m.ws.set_active_env(c, Some("local".to_string()));
        cx.notify();
    });
    open_tab(&mut s, "auth/login.toml");
    s.vcx
        .write_to_clipboard(ClipboardItem::new_string("before".into()));
    run_from_palette(&mut s, "Copy as cURL", CommandId::CopyAsCurl);
    settle(&mut s);
    assert!(dialog_open(&mut s));
    // Copy as cURL again while the prompt is up (a key binding, the tab menu).
    let shell = s.shell.clone();
    s.vcx.update(|window, cx| {
        let sidebar = shell.read(cx).sidebar().focus_handle(cx);
        sidebar.dispatch_action(&CopyAsCurl, window, cx);
    });
    s.vcx.run_until_parked();
    settle(&mut s);
    // One Escape closes the only prompt.
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    settle(&mut s);
    assert!(!dialog_open(&mut s));
    assert_eq!(clipboard(&mut s).as_deref(), Some("before"));
}

#[gpui_kit::test]
fn copy_with_secret_cancel_copies_nothing(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let c = s.c;
    s.model.update(s.vcx, |m, cx| {
        m.ws.set_active_env(c, Some("local".to_string()));
        cx.notify();
    });
    open_tab(&mut s, "auth/login.toml");
    s.vcx
        .write_to_clipboard(ClipboardItem::new_string("before".into()));
    run_from_palette(&mut s, "Copy as cURL", CommandId::CopyAsCurl);
    assert!(dialog_open(&mut s));
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    assert!(!dialog_open(&mut s));
    assert_eq!(clipboard(&mut s).as_deref(), Some("before"));
    assert!(!s.model.read_with(s.vcx, |m, _| m.secret_copy_confirmed));
}

#[gpui_kit::test]
fn tab_menu_copy_as_curl(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let first = open_tab(&mut s, "users/get-by-id.toml");
    let second = open_tab(&mut s, "users/list.toml");
    assert_eq!(active(&mut s), Some(second));
    let expected = expected_copy(&mut s, first);

    s.vcx
        .update(|window, cx| window.right_click(("tab", first.0), cx));
    s.vcx.run_until_parked();
    // Right-click activates the tab (R21).
    assert_eq!(active(&mut s), Some(first));
    assert_eq!(menu_label(&mut s, 0), Some("Copy as cURL".into()));
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window.within("popup-menu").click(0usize, cx)
    });
    s.vcx.run_until_parked();
    assert_eq!(clipboard(&mut s), Some(expected));

    // The second item closes the tab.
    s.vcx
        .update(|window, cx| window.right_click(("tab", first.0), cx));
    s.vcx.run_until_parked();
    assert_eq!(menu_label(&mut s, 1), Some("Close Tab".into()));
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window.within("popup-menu").click(1usize, cx)
    });
    s.vcx.run_until_parked();
    let open: Vec<TabId> = s
        .model
        .read_with(s.vcx, |m, _| m.ws.tabs().iter().map(|t| t.id).collect());
    assert_eq!(open, vec![second]);
}

#[gpui_kit::test]
fn palette_dispatches_new_curl_commands(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let enabled = |rows: &[PaletteRow], id: CommandId| {
        rows.iter().find(|r| r.id == id).expect("listed").enabled
    };

    // No tab: New Request from cURL works, Copy as cURL is listed disabled.
    press(&mut s, CommandId::CommandPalette);
    let listed = rows(&mut s);
    assert_eq!(
        listed
            .iter()
            .find(|r| r.id == CommandId::NewRequestFromCurl)
            .unwrap()
            .title,
        "New Request from cURL…"
    );
    assert!(enabled(&listed, CommandId::NewRequestFromCurl));
    assert!(!enabled(&listed, CommandId::CopyAsCurl));
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();

    // With a tab open both are enabled.
    open_tab(&mut s, "users/list.toml");
    press(&mut s, CommandId::CommandPalette);
    let listed = rows(&mut s);
    assert!(enabled(&listed, CommandId::NewRequestFromCurl));
    assert!(enabled(&listed, CommandId::CopyAsCurl));
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();

    // Neither has a default key.
    for id in [CommandId::NewRequestFromCurl, CommandId::CopyAsCurl] {
        let info = COMMANDS.iter().find(|c| c.id == id).unwrap();
        assert_eq!(default_key(info), None, "{id:?}");
    }

    // The applicability rule.
    let none = Situation::default();
    let collection = Situation {
        has_collection: true,
        ..none.clone()
    };
    let tab = Situation {
        has_tab: true,
        ..collection.clone()
    };
    assert!(!applies(CommandId::NewRequestFromCurl, &none));
    assert!(applies(CommandId::NewRequestFromCurl, &collection));
    assert!(!applies(CommandId::CopyAsCurl, &collection));
    assert!(applies(CommandId::CopyAsCurl, &tab));
}
