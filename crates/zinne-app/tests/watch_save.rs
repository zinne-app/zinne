use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui_kit::base::Root;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use tempfile::TempDir;
use zinne_app::actions::{default_key, keymap};
use zinne_app::dialogs::{SaveAsDialog, unsaved_requests};
use zinne_app::model::WorkspaceModel;
use zinne_app::palette::{Situation, applies, routes_to_sidebar};
use zinne_app::shell::Shell;
use zinne_app::theme::load_themes;
use zinne_core::collection::RelPath;
use zinne_workspace::commands::{COMMANDS, CommandId};
use zinne_workspace::settings::Settings;
use zinne_workspace::workspace::{CollectionId, Conflict, TabId, Workspace};

fn p(s: &str) -> RelPath {
    RelPath::from(s)
}

struct Setup<'a> {
    dir: TempDir,
    /// Holds `settings.toml`, outside the collection.
    config: TempDir,
    c: CollectionId,
    model: Entity<WorkspaceModel>,
    shell: Entity<Shell>,
    vcx: &'a mut VisualTestContext,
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

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../zinne-core/tests/fixtures/sample-api")
}

/// A window showing the shell over a copy of the `sample-api` fixture, with
/// settings saved to a file of their own.
fn open(cx: &mut TestAppContext) -> Setup<'_> {
    cx.update(|cx| {
        gpui_kit::init(cx);
        load_themes(cx);
        cx.bind_keys(keymap());
    });
    let dir = TempDir::new().unwrap();
    copy_dir(&fixture(), dir.path());
    let config = TempDir::new().unwrap();
    let mut ws = Workspace::new(Settings::default());
    let c = ws.open_collection(dir.path()).unwrap();
    let settings_path = config.path().join("settings.toml");
    let model = cx.new(|_| WorkspaceModel::new(ws, Some(settings_path)));
    let shell_model = model.clone();
    let (root, vcx) = cx.add_window_view(move |window, cx| {
        let shell = cx.new(|cx| Shell::new(shell_model, window, cx));
        Root::new(shell, window, cx)
    });
    let shell = vcx.update(|_, cx| root.read(cx).view().clone().downcast::<Shell>().unwrap());
    vcx.update(|window, _| window.activate_window());
    vcx.run_until_parked();
    Setup {
        dir,
        config,
        c,
        model,
        shell,
        vcx,
    }
}

fn file(s: &Setup, rel: &str) -> PathBuf {
    p(rel).to_path(s.dir.path())
}

fn read(s: &Setup, rel: &str) -> String {
    fs::read_to_string(file(s, rel)).unwrap_or_default()
}

/// Let the disk watcher poll once.
fn tick(s: &mut Setup) {
    s.vcx.executor().advance_clock(Duration::from_secs(2));
    s.vcx.run_until_parked();
}

fn open_tab(s: &mut Setup, rel: &str) -> TabId {
    let c = s.c;
    let t = s.model.update(s.vcx, |m, cx| {
        let t = m.ws.open_request(c, &p(rel)).unwrap();
        cx.notify();
        t
    });
    s.vcx.run_until_parked();
    t
}

fn edit_url(s: &mut Setup, t: TabId, url: &str) {
    s.model.update(s.vcx, |m, cx| {
        m.ws.update_draft(t, |r| r.url = url.to_string());
        cx.notify();
    });
    s.vcx.run_until_parked();
}

fn url(s: &mut Setup, t: TabId) -> String {
    s.model
        .read_with(s.vcx, |m, _| m.ws.tab(t).unwrap().draft.url.clone())
}

fn dirty(s: &mut Setup, t: TabId) -> bool {
    s.model
        .read_with(s.vcx, |m, _| m.ws.tab(t).unwrap().is_dirty())
}

fn conflict(s: &mut Setup, t: TabId) -> Option<Conflict> {
    s.model
        .read_with(s.vcx, |m, _| m.ws.tab(t).unwrap().conflict.clone())
}

/// Press the command's default key on this OS, then draw. Key presses are
/// moments apart, so a dialog closed before has given the focus back.
fn press(s: &mut Setup, id: CommandId) {
    s.vcx.executor().advance_clock(Duration::from_millis(500));
    s.vcx.run_until_parked();
    let info = COMMANDS.iter().find(|c| c.id == id).unwrap();
    s.vcx.simulate_keystrokes(default_key(info).unwrap());
    s.vcx.run_until_parked();
    s.vcx.update(|window, cx| window.render_frame(cx));
    s.vcx.run_until_parked();
}

/// Run `title` from the command palette, with the focus in the shell.
fn palette(s: &mut Setup, title: &str) {
    press(s, CommandId::CommandPalette);
    s.vcx.simulate_input(title);
    s.vcx.run_until_parked();
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    s.vcx.update(|window, cx| window.render_frame(cx));
    s.vcx.run_until_parked();
}

fn dialog_open(s: &mut Setup) -> bool {
    s.vcx.update(|window, cx| window.has_active_dialog(cx))
}

/// The open dialog's width.
fn dialog_width(s: &mut Setup) -> gpui_kit::Pixels {
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window.within("dialog").find(0usize).bounds().size.width
    })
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

/// Click `id` once it stays put: a dialog slides in over real time.
fn click(s: &mut Setup, id: impl Into<gpui_kit::ElementId>) {
    let id = id.into();
    wait_still(s, id.clone());
    s.vcx.update(|window, cx| window.click(id, cx));
    s.vcx.run_until_parked();
}

/// Wait until `id` is on screen and stays put. A dialog slides in over real
/// time, so a click before then can land where the button isn't yet.
fn wait_still(s: &mut Setup, id: impl Into<gpui_kit::ElementId>) {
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
}

fn notifications(s: &mut Setup) -> usize {
    s.vcx.update(|window, cx| window.notifications(cx).len())
}

fn quitting(s: &mut Setup) -> bool {
    s.model.read_with(s.vcx, |m, _| m.quitting())
}

fn save_as(s: &mut Setup) -> Entity<SaveAsDialog> {
    let shell = s.shell.clone();
    s.vcx
        .update(|_, cx| shell.read(cx).save_as_dialog().expect("save as open"))
}

#[gpui_kit::test]
fn external_edit_reloads_clean_tab(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_tab(&mut s, "users/list.toml");
    let text = read(&s, "users/list.toml").replace("/users", "/people");
    fs::write(file(&s, "users/list.toml"), text).unwrap();
    // Nothing happens before the watcher polls.
    s.vcx.run_until_parked();
    assert_eq!(url(&mut s, t), "{{baseUrl}}/users");

    tick(&mut s);
    assert_eq!(url(&mut s, t), "{{baseUrl}}/people");
    assert!(!dirty(&mut s, t));
    assert!(conflict(&mut s, t).is_none());
    assert!(label(&mut s, "conflict-banner").is_none());

    // A new file shows up in the collection.
    fs::write(
        file(&s, "users/new.toml"),
        "name = \"New one\"\nurl = \"https://x\"\n",
    )
    .unwrap();
    tick(&mut s);
    let c = s.c;
    assert!(s.model.read_with(s.vcx, |m, _| {
        m.ws.collection(c)
            .unwrap()
            .collection
            .request(&p("users/new.toml"))
            .is_some()
    }));
}

#[gpui_kit::test]
fn external_edit_on_dirty_tab_shows_banner(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_tab(&mut s, "users/list.toml");
    edit_url(&mut s, t, "{{baseUrl}}/mine");
    let text = read(&s, "users/list.toml").replace("/users", "/theirs");
    fs::write(file(&s, "users/list.toml"), text).unwrap();
    tick(&mut s);
    assert_eq!(url(&mut s, t), "{{baseUrl}}/mine");
    assert!(matches!(
        conflict(&mut s, t),
        Some(Conflict::Changed { .. })
    ));
    assert_eq!(
        label(&mut s, "conflict-banner").as_deref(),
        Some("This file changed on disk.")
    );
    assert_eq!(label(&mut s, "conflict-keep").as_deref(), Some("Keep Mine"));
    assert_eq!(label(&mut s, "conflict-take").as_deref(), Some("Take Disk"));

    // Saving is refused until it is resolved, with a notification.
    let before = notifications(&mut s);
    press(&mut s, CommandId::Save);
    assert!(read(&s, "users/list.toml").contains("/theirs"));
    assert_eq!(notifications(&mut s), before + 1);
    let note = label(&mut s, "notification-message").unwrap();
    assert!(note.contains("resolve the conflict first"), "{note}");

    // A deleted file: Keep mine or Close.
    let me = open_tab(&mut s, "auth/me.toml");
    edit_url(&mut s, me, "{{baseUrl}}/me2");
    fs::remove_file(file(&s, "auth/me.toml")).unwrap();
    tick(&mut s);
    assert!(matches!(conflict(&mut s, me), Some(Conflict::Deleted)));
    assert_eq!(
        label(&mut s, "conflict-banner").as_deref(),
        Some("This file was deleted on disk.")
    );
    assert_eq!(label(&mut s, "conflict-keep").as_deref(), Some("Keep Mine"));
    assert_eq!(label(&mut s, "conflict-close").as_deref(), Some("Close"));
    assert!(label(&mut s, "conflict-take").is_none());
    click(&mut s, "conflict-close");
    assert!(s.model.read_with(s.vcx, |m, _| m.ws.tab(me).is_none()));
}

#[gpui_kit::test]
fn keep_mine_then_save_writes(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_tab(&mut s, "users/list.toml");
    edit_url(&mut s, t, "{{baseUrl}}/mine");
    let original = read(&s, "users/list.toml");
    fs::write(
        file(&s, "users/list.toml"),
        original.replace("/users", "/theirs"),
    )
    .unwrap();
    tick(&mut s);
    click(&mut s, "conflict-keep");
    assert!(conflict(&mut s, t).is_none());
    assert!(label(&mut s, "conflict-banner").is_none());
    assert!(dirty(&mut s, t));

    // R8b: the disk changes again before saving; a fresh conflict, nothing written.
    fs::write(
        file(&s, "users/list.toml"),
        original.replace("/users", "/theirs-again"),
    )
    .unwrap();
    tick(&mut s);
    assert!(matches!(
        conflict(&mut s, t),
        Some(Conflict::Changed { .. })
    ));
    click(&mut s, "conflict-keep");

    press(&mut s, CommandId::Save);
    assert!(read(&s, "users/list.toml").contains("{{baseUrl}}/mine"));
    assert!(!dirty(&mut s, t));

    // Our own write is seen by the watcher, but changes nothing, and once
    // reloaded the watcher settles: no more reloads.
    tick(&mut s);
    tick(&mut s);
    let revision = s.model.read_with(s.vcx, |m, _| m.ws.collections_revision());
    tick(&mut s);
    tick(&mut s);
    assert_eq!(
        s.model.read_with(s.vcx, |m, _| m.ws.collections_revision()),
        revision
    );
    assert!(conflict(&mut s, t).is_none());
    assert!(!dirty(&mut s, t));
    assert_eq!(url(&mut s, t), "{{baseUrl}}/mine");
    assert!(read(&s, "users/list.toml").contains("{{baseUrl}}/mine"));
}

#[gpui_kit::test]
fn take_disk_replaces(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_tab(&mut s, "users/list.toml");
    edit_url(&mut s, t, "{{baseUrl}}/mine");
    let text = read(&s, "users/list.toml").replace("/users", "/theirs");
    fs::write(file(&s, "users/list.toml"), text).unwrap();
    tick(&mut s);
    click(&mut s, "conflict-take");
    assert_eq!(url(&mut s, t), "{{baseUrl}}/theirs");
    assert!(!dirty(&mut s, t));
    assert!(conflict(&mut s, t).is_none());
    assert!(label(&mut s, "conflict-banner").is_none());
}

#[gpui_kit::test]
fn save_error_shown_as_notification(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_tab(&mut s, "users/list.toml");
    edit_url(&mut s, t, "{{baseUrl}}/mine");
    let bad = "<<<<<<< HEAD\nname = \"List users\"\n=======\n";
    fs::write(file(&s, "users/list.toml"), bad).unwrap();
    tick(&mut s);
    // A malformed file is a load problem; the tab is left alone.
    assert!(conflict(&mut s, t).is_none());

    let before = notifications(&mut s);
    press(&mut s, CommandId::Save);
    assert_eq!(read(&s, "users/list.toml"), bad);
    assert!(dirty(&mut s, t));
    assert_eq!(notifications(&mut s), before + 1);
    let note = label(&mut s, "notification-message").unwrap();
    assert!(note.contains("malformed, not overwriting"), "{note}");
}

#[gpui_kit::test]
fn save_draft_as(cx: &mut TestAppContext) {
    let mut s = open(cx);
    // ⌘N with the focus in the shell opens a draft in the collection.
    press(&mut s, CommandId::NewRequest);
    let t = s
        .model
        .read_with(s.vcx, |m, _| m.ws.active_tab())
        .expect("a draft");
    let c = s.c;
    s.model.read_with(s.vcx, |m, _| {
        let tab = m.ws.tab(t).unwrap();
        assert_eq!(tab.collection, c);
        assert!(tab.location.is_none());
    });
    edit_url(&mut s, t, "https://example.com/users");

    // Save on a draft asks where.
    press(&mut s, CommandId::Save);
    assert!(dialog_open(&mut s));
    let dialog = save_as(&mut s);
    let folders = s.vcx.update(|_, cx| dialog.read(cx).folders());
    assert_eq!(folders, ["/", "auth", "broken", "users"]);
    s.vcx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.select_folder("users", window, cx);
            d.focus_name(window, cx);
        })
    });
    s.vcx.update(|window, cx| window.render_frame(cx));
    s.vcx.simulate_keystrokes("secondary-a");
    s.vcx.simulate_input("Create user!");
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert!(!dialog_open(&mut s));

    let written = read(&s, "users/create-user.toml");
    assert!(written.contains("https://example.com/users"), "{written}");
    assert!(written.contains("name = \"Create user!\""), "{written}");
    s.model.read_with(s.vcx, |m, _| {
        let tab = m.ws.tab(t).unwrap();
        assert_eq!(tab.location, Some(p("users/create-user.toml")));
        assert!(!tab.is_dirty());
    });

    // Save As never writes over an existing file: an error notification.
    let before = notifications(&mut s);
    press(&mut s, CommandId::SaveAs);
    let dialog = save_as(&mut s);
    s.vcx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.select_folder("users", window, cx);
            d.focus_name(window, cx);
        })
    });
    s.vcx.update(|window, cx| window.render_frame(cx));
    s.vcx.simulate_keystrokes("secondary-a");
    s.vcx.simulate_input("List");
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert_eq!(notifications(&mut s), before + 1);
    let note = label(&mut s, "notification-message").unwrap();
    assert!(note.contains("already exists"), "{note}");
    assert!(read(&s, "users/list.toml").contains("List users"));
}

#[gpui_kit::test]
fn enter_on_folder_select_does_not_save(cx: &mut TestAppContext) {
    let mut s = open(cx);
    press(&mut s, CommandId::NewRequest);
    press(&mut s, CommandId::Save);
    assert!(dialog_open(&mut s));
    wait_still(&mut s, "save-as");
    let t = s
        .model
        .read_with(s.vcx, |m, _| m.ws.active_tab())
        .expect("a draft");

    // The name has the focus; Shift-Tab moves it to the folder select.
    // Enter opens its menu, it doesn't confirm the dialog.
    s.vcx.simulate_keystrokes("shift-tab");
    s.vcx.run_until_parked();
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    s.vcx.update(|window, cx| window.render_frame(cx));
    assert!(dialog_open(&mut s), "Enter on the select saved");

    // Enter again picks the highlighted folder in the open menu; still no
    // save.
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    s.vcx.update(|window, cx| window.render_frame(cx));
    assert!(dialog_open(&mut s), "Enter in the menu saved");
    s.vcx.executor().advance_clock(Duration::from_millis(500));
    s.vcx.run_until_parked();
    let location = s
        .model
        .read_with(s.vcx, |m, _| m.ws.tab(t).unwrap().location.clone());
    assert_eq!(location, None, "nothing written");
}

#[gpui_kit::test]
fn open_non_collection_dir_errors(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let plain = TempDir::new().unwrap();
    let before = notifications(&mut s);
    press(&mut s, CommandId::OpenCollection);
    assert!(s.vcx.did_prompt_for_paths());
    let picked = plain.path().to_path_buf();
    s.vcx.simulate_path_prompt_response(move |options| {
        assert!(options.directories && !options.files && !options.multiple);
        Some(vec![picked])
    });
    s.vcx.run_until_parked();
    assert_eq!(s.model.read_with(s.vcx, |m, _| m.ws.collections().len()), 1);
    assert_eq!(notifications(&mut s), before + 1);
    assert_eq!(
        label(&mut s, "notification-message").as_deref(),
        Some("Not a collection (no collection.toml)")
    );
}

#[gpui_kit::test]
fn open_collection_saves_recents_and_lists_them(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let other = TempDir::new().unwrap();
    copy_dir(&fixture(), other.path());
    press(&mut s, CommandId::OpenCollection);
    let picked = other.path().to_path_buf();
    s.vcx
        .simulate_path_prompt_response(move |_| Some(vec![picked]));
    s.vcx.run_until_parked();
    assert_eq!(s.model.read_with(s.vcx, |m, _| m.ws.collections().len()), 2);
    let saved = Settings::load(&s.config.path().join("settings.toml")).unwrap();
    assert_eq!(saved.recent_collections[0], other.path());
    assert_eq!(saved.recent_collections[1], s.dir.path());

    // With nothing open, the empty state lists the recent collections.
    let ids: Vec<CollectionId> = s.model.read_with(s.vcx, |m, _| {
        m.ws.collections().iter().map(|c| c.id).collect()
    });
    s.model.update(s.vcx, |m, cx| {
        for c in ids {
            m.ws.force_close_collection(c);
        }
        cx.notify();
    });
    s.vcx.run_until_parked();
    let shown = other.path().display().to_string();
    assert_eq!(label(&mut s, ("recent", 0usize)), Some(shown));
    let shown = s.dir.path().display().to_string();
    assert_eq!(label(&mut s, ("recent", 1usize)), Some(shown));
    assert!(label(&mut s, ("recent", 2usize)).is_none());
    click(&mut s, ("recent", 1usize));
    s.model.read_with(s.vcx, |m, _| {
        let open = m.ws.collections();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].collection.root, s.dir.path());
    });
}

#[gpui_kit::test]
fn quit_with_dirty_tabs_prompts(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_tab(&mut s, "users/list.toml");
    edit_url(&mut s, t, "{{baseUrl}}/mine");
    let me = open_tab(&mut s, "auth/me.toml");
    edit_url(&mut s, me, "{{baseUrl}}/me2");

    press(&mut s, CommandId::Quit);
    assert_eq!(dialog_width(&mut s), gpui_kit::px(480.), "confirms are S");
    assert_eq!(
        label(&mut s, "quit-title").as_deref(),
        Some("Save Changes Before Quitting?")
    );
    assert_eq!(
        label(&mut s, "quit-discard-button").as_deref(),
        Some("Don't Save")
    );
    assert_eq!(
        label(&mut s, "quit-message").as_deref(),
        Some("2 requests have unsaved changes. Your changes will be lost if you don't save them.")
    );
    assert!(!quitting(&mut s));
    // Cancel keeps everything.
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    assert!(!dialog_open(&mut s));
    assert!(!quitting(&mut s));

    // The window's close button asks too.
    assert!(!s.vcx.simulate_close());
    s.vcx.run_until_parked();
    assert_eq!(
        label(&mut s, "quit-message").as_deref(),
        Some("2 requests have unsaved changes. Your changes will be lost if you don't save them.")
    );

    // Save All writes both, then quits and saves the settings.
    click(&mut s, "quit-save-all");
    assert!(read(&s, "users/list.toml").contains("{{baseUrl}}/mine"));
    assert!(read(&s, "auth/me.toml").contains("{{baseUrl}}/me2"));
    assert!(quitting(&mut s));
    assert!(s.config.path().join("settings.toml").exists());
}

#[gpui_kit::test]
fn quit_save_all_stops_on_a_failed_save(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_tab(&mut s, "users/list.toml");
    edit_url(&mut s, t, "{{baseUrl}}/mine");
    let text = read(&s, "users/list.toml").replace("/users", "/theirs");
    fs::write(file(&s, "users/list.toml"), text).unwrap();
    tick(&mut s);
    press(&mut s, CommandId::Quit);
    click(&mut s, "quit-save-all");
    // The conflict refuses the save: no quitting.
    assert!(!quitting(&mut s));
    assert!(read(&s, "users/list.toml").contains("/theirs"));

    // An unsaved draft: Save All asks where to save it, and doesn't quit.
    click(&mut s, "conflict-take");
    press(&mut s, CommandId::NewRequest);
    press(&mut s, CommandId::Quit);
    assert_eq!(
        label(&mut s, "quit-message").as_deref(),
        Some("1 request has unsaved changes. Your changes will be lost if you don't save them.")
    );
    click(&mut s, "quit-save-all");
    assert!(!quitting(&mut s));
    assert!(
        s.vcx
            .update(|_, cx| s.shell.read(cx).save_as_dialog().is_some())
    );

    // Discard quits without writing.
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    press(&mut s, CommandId::Quit);
    click(&mut s, "quit-discard");
    assert!(quitting(&mut s));
}

#[gpui_kit::test]
fn quit_without_changes_saves_settings(cx: &mut TestAppContext) {
    let mut s = open(cx);
    open_tab(&mut s, "users/list.toml");
    let settings = s.config.path().join("settings.toml");
    assert!(!settings.exists());
    press(&mut s, CommandId::Quit);
    assert!(!dialog_open(&mut s));
    assert!(quitting(&mut s));
    assert!(settings.exists());
}

#[gpui_kit::test]
fn reload_from_disk_reloads_now(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_tab(&mut s, "users/list.toml");
    let text = read(&s, "users/list.toml").replace("/users", "/people");
    fs::write(file(&s, "users/list.toml"), text).unwrap();
    palette(&mut s, "Reload From Disk");
    assert_eq!(url(&mut s, t), "{{baseUrl}}/people");
}

#[gpui_kit::test]
fn palette_dispatches_file_commands(cx: &mut TestAppContext) {
    let mut s = open(cx);
    // New Request from the palette opens a draft, not a sidebar edit.
    palette(&mut s, "New Request");
    let t = s.model.read_with(s.vcx, |m, _| m.ws.active_tab()).unwrap();
    assert!(
        s.model
            .read_with(s.vcx, |m, _| m.ws.tab(t).unwrap().location.is_none())
    );

    // Save on the draft opens Save As; so does Save As.
    palette(&mut s, "Save");
    assert!(
        s.vcx
            .update(|_, cx| s.shell.read(cx).save_as_dialog().is_some())
    );
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    assert!(!dialog_open(&mut s));
    palette(&mut s, "Save As…");
    assert!(dialog_open(&mut s));
    assert_eq!(dialog_width(&mut s), gpui_kit::px(480.), "Save As is S");
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();

    // Save writes a tab with a file.
    let list = open_tab(&mut s, "users/list.toml");
    edit_url(&mut s, list, "{{baseUrl}}/saved");
    palette(&mut s, "Save");
    assert!(read(&s, "users/list.toml").contains("{{baseUrl}}/saved"));

    // Open Collection prompts for a directory.
    palette(&mut s, "Open Collection…");
    assert!(s.vcx.did_prompt_for_paths());
    s.vcx.simulate_path_prompt_response(|_| None);
    s.vcx.run_until_parked();

    // Quit asks about the draft.
    palette(&mut s, "Quit");
    assert_eq!(
        label(&mut s, "quit-message").as_deref(),
        Some("1 request has unsaved changes. Your changes will be lost if you don't save them.")
    );
    assert!(!quitting(&mut s));
}

#[test]
fn new_request_applies_with_a_collection() {
    let none = Situation::default();
    let collection = Situation {
        has_collection: true,
        ..none.clone()
    };
    assert!(!applies(CommandId::NewRequest, &none));
    assert!(applies(CommandId::NewRequest, &collection));
    assert!(!routes_to_sidebar(CommandId::NewRequest));
}

#[test]
fn unsaved_requests_is_pluralised() {
    assert_eq!(unsaved_requests(1), "1 request has unsaved changes.");
    assert_eq!(unsaved_requests(3), "3 requests have unsaved changes.");
}

#[gpui_kit::test]
fn quit_prompt_shows_once(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_tab(&mut s, "users/list.toml");
    edit_url(&mut s, t, "{{baseUrl}}/mine");
    press(&mut s, CommandId::Quit);
    press(&mut s, CommandId::Quit);
    assert!(!s.vcx.simulate_close());
    s.vcx.run_until_parked();
    // One Escape closes the only prompt.
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    assert!(!dialog_open(&mut s));
    assert!(!quitting(&mut s));
    // Cancelled, it can be asked again.
    press(&mut s, CommandId::Quit);
    assert_eq!(
        label(&mut s, "quit-message").as_deref(),
        Some("1 request has unsaved changes. Your changes will be lost if you don't save them.")
    );
}

#[gpui_kit::test]
fn edit_during_save_all_asks_again(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_tab(&mut s, "users/list.toml");
    edit_url(&mut s, t, "{{baseUrl}}/mine");
    press(&mut s, CommandId::Quit);
    // Click without running until parked: the save must still be under way.
    wait_still(&mut s, "quit-save-all");
    s.vcx.update(|window, cx| window.click("quit-save-all", cx));
    // The save has started; the user edits again before it lands.
    s.model.update(s.vcx, |m, cx| {
        m.ws.update_draft(t, |r| r.url = "{{baseUrl}}/later".into());
        cx.notify();
    });
    s.vcx.run_until_parked();
    assert!(read(&s, "users/list.toml").contains("{{baseUrl}}/mine"));
    assert!(dirty(&mut s, t));
    assert!(!quitting(&mut s));
    assert_eq!(
        label(&mut s, "quit-message").as_deref(),
        Some("1 request has unsaved changes. Your changes will be lost if you don't save them.")
    );
}

#[gpui_kit::test]
fn save_all_ignores_tabs_closed_meanwhile(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_tab(&mut s, "users/list.toml");
    edit_url(&mut s, t, "{{baseUrl}}/mine");
    let me = open_tab(&mut s, "auth/me.toml");
    edit_url(&mut s, me, "{{baseUrl}}/me2");
    press(&mut s, CommandId::Quit);
    // Click without running until parked: the save must still be under way.
    wait_still(&mut s, "quit-save-all");
    s.vcx.update(|window, cx| window.click("quit-save-all", cx));
    // The second save waits behind the first; its tab closes before it starts.
    s.model.update(s.vcx, |m, cx| {
        m.ws.force_close_tab(me);
        cx.notify();
    });
    s.vcx.run_until_parked();
    assert!(read(&s, "users/list.toml").contains("{{baseUrl}}/mine"));
    assert!(!read(&s, "auth/me.toml").contains("/me2"));
    assert!(quitting(&mut s));
}

#[cfg(unix)]
#[gpui_kit::test]
fn failed_reload_is_retried_and_reported_once(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt as _;

    let mut s = open(cx);
    let t = open_tab(&mut s, "users/list.toml");
    let text = read(&s, "users/list.toml").replace("/users", "/people");
    fs::write(file(&s, "users/list.toml"), text).unwrap();
    // The collection can't be read for a moment (a checkout, say). Changing
    // permissions leaves the scanned modification times and sizes alone.
    let collection = file(&s, "collection.toml");
    fs::set_permissions(&collection, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read(&collection).is_ok() {
        // Running as root: permissions don't stop the read.
        fs::set_permissions(&collection, fs::Permissions::from_mode(0o644)).unwrap();
        return;
    }
    let before = notifications(&mut s);
    tick(&mut s);
    assert_eq!(url(&mut s, t), "{{baseUrl}}/users");
    assert_eq!(notifications(&mut s), before + 1);
    // Still failing: tried again, not reported again.
    tick(&mut s);
    assert_eq!(notifications(&mut s), before + 1);

    // Readable again without any other change: the next poll reloads.
    fs::set_permissions(&collection, fs::Permissions::from_mode(0o644)).unwrap();
    tick(&mut s);
    assert_eq!(url(&mut s, t), "{{baseUrl}}/people");
}

#[gpui_kit::test]
fn file_op_over_an_external_order_edit_is_refused_and_reloads(cx: &mut TestAppContext) {
    let s = open(cx);
    // Another editor reorders `auth`; the watcher hasn't polled yet.
    let external = read(&s, "auth/_folder.toml").replace(
        r#"order = ["login", "refresh"]"#,
        r#"order = ["refresh", "login"]"#,
    );
    fs::write(file(&s, "auth/_folder.toml"), &external).unwrap();
    let c = s.c;
    s.model.update(s.vcx, |m, cx| {
        let op = zinne_workspace::workspace::FileOp::Reorder {
            folder: p("auth"),
            order: vec!["me".into()],
        };
        m.queue_file_op(c, op, cx);
    });
    s.vcx.run_until_parked();
    assert_eq!(read(&s, "auth/_folder.toml"), external);
    let order = s.model.read_with(s.vcx, |m, _| {
        let col = &m.ws.collection(c).unwrap().collection;
        col.folder_chain(&p("auth/x.toml"))[1].meta.order.clone()
    });
    assert_eq!(order, ["refresh", "login"]);
}

#[gpui_kit::test]
fn quit_again_during_save_all_reopens_the_prompt(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = open_tab(&mut s, "users/list.toml");
    edit_url(&mut s, t, "{{baseUrl}}/mine");
    press(&mut s, CommandId::Quit);
    // Click without running until parked: the save must still be under way.
    wait_still(&mut s, "quit-save-all");
    s.vcx.update(|window, cx| window.click("quit-save-all", cx));
    assert!(!dialog_open(&mut s));
    // The save is still under way; asking to quit again offers Discard.
    let shell = s.shell.clone();
    s.vcx
        .update(|window, cx| shell.update(cx, |shell, cx| shell.request_quit(window, cx)));
    assert!(dialog_open(&mut s));
    assert_eq!(
        label(&mut s, "quit-message").as_deref(),
        Some("1 request has unsaved changes. Your changes will be lost if you don't save them.")
    );
    click(&mut s, "quit-discard");
    assert!(quitting(&mut s));
}
