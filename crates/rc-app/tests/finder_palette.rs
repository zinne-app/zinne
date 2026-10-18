use std::fs;
use std::path::{Path, PathBuf};

use gpui_kit::base::Root;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::kbd::Kbd;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, Keystroke, TestAppContext, VisualTestContext};
use rc_app::actions::{default_key, keymap};
use rc_app::finder::bold_ranges;
use rc_app::model::WorkspaceModel;
use rc_app::palette::{PaletteRow, Situation, applies};
use rc_app::shell::Shell;
use rc_app::theme::load_themes;
use rc_core::collection::RelPath;
use rc_workspace::commands::{COMMANDS, CommandId};
use rc_workspace::finder::FinderHit;
use rc_workspace::settings::Settings;
use rc_workspace::workspace::{CollectionId, Workspace};
use tempfile::TempDir;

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
/// `users/get-by-id` renamed to "Get by id" so `gbi` hits it.
fn open(cx: &mut TestAppContext) -> Setup<'_> {
    cx.update(|cx| {
        gpui_kit::init(cx);
        load_themes(cx);
        cx.bind_keys(keymap());
    });
    let dir = TempDir::new().unwrap();
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../rc-core/tests/fixtures/sample-api");
    copy_dir(&fixture, dir.path());
    let file = RelPath::from("users/get-by-id.toml").to_path(dir.path());
    let text = fs::read_to_string(&file).unwrap();
    fs::write(&file, text.replace("Get user", "Get by id")).unwrap();
    let mut ws = Workspace::new(Settings::default());
    let c = ws.open_collection(dir.path()).unwrap();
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

fn hits(s: &mut Setup) -> Vec<FinderHit> {
    let shell = s.shell.clone();
    s.vcx.update(|_, cx| {
        let finder = shell.read(cx).finder().expect("finder open");
        finder.read(cx).hits().to_vec()
    })
}

fn rows(s: &mut Setup) -> Vec<PaletteRow> {
    let shell = s.shell.clone();
    s.vcx.update(|_, cx| {
        let palette = shell.read(cx).palette().expect("palette open");
        palette.read(cx).rows(cx)
    })
}

fn sidebar_visible(s: &mut Setup) -> bool {
    s.model
        .read_with(s.vcx, |m, _| m.ws.settings().sidebar_visible)
}

#[gpui_kit::test]
fn cmd_p_opens_finder_and_enter_opens_request(cx: &mut TestAppContext) {
    let mut s = open(cx);
    assert!(!dialog_open(&mut s));
    press(&mut s, CommandId::FindRequest);
    assert!(dialog_open(&mut s));

    // An empty query lists every request.
    let all = hits(&mut s).len();
    assert_eq!(all, 5);

    s.vcx.simulate_input("gbi");
    s.vcx.run_until_parked();
    let first = hits(&mut s)[0].clone();
    assert_eq!(first.path.as_str(), "users/get-by-id.toml");
    assert_eq!(
        label(&mut s, ("finder-hit", 0usize)).as_deref(),
        Some("GET  users · Get by id")
    );

    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert!(!dialog_open(&mut s));
    let c = s.c;
    let active = s.model.read_with(s.vcx, |m, _| {
        let t = m.ws.tab(m.ws.active_tab().unwrap()).unwrap();
        (t.collection, t.location.clone())
    });
    assert_eq!(active, (c, Some(RelPath::from("users/get-by-id.toml"))));
}

#[test]
fn finder_bolds_matched_chars() {
    // Char indices become byte ranges, adjacent ones merged; `·` is 2 bytes.
    let label = "users · Get by id";
    assert_eq!(
        bold_ranges(label, &[0, 1, 8, 12, 15]),
        [0..2, 9..10, 13..14, 16..17]
    );
    assert_eq!(bold_ranges("é·x", &[1, 2]), vec![2..5]);
    assert!(bold_ranges(label, &[]).is_empty());
    // Out-of-range indices are ignored.
    assert_eq!(bold_ranges("ab", &[1, 9]), vec![1..2]);
}

#[gpui_kit::test]
fn palette_lists_all_commands(cx: &mut TestAppContext) {
    let mut s = open(cx);
    press(&mut s, CommandId::CommandPalette);
    assert!(dialog_open(&mut s));
    let rows = rows(&mut s);
    let titles: Vec<&str> = rows.iter().map(|r| r.title).collect();
    let expected: Vec<&str> = COMMANDS.iter().map(|c| c.title).collect();
    assert_eq!(titles, expected);
    for (row, info) in rows.iter().zip(COMMANDS) {
        let key = default_key(info).map(|k| Kbd::format(&Keystroke::parse(k).unwrap()));
        assert_eq!(row.key, key, "{}", info.title);
    }

    // No tab is open: Send is listed but disabled.
    let enabled = |id: CommandId| rows.iter().find(|r| r.id == id).unwrap().enabled;
    assert!(!enabled(CommandId::Send));
    assert!(!enabled(CommandId::Cancel));
    assert!(!enabled(CommandId::CloseTab));
    assert!(enabled(CommandId::ToggleSidebar));
    assert!(enabled(CommandId::CloseCollection));

    // The first rows are rendered with their title, and Kbd hints painted.
    assert_eq!(
        label(&mut s, ("palette-row", 0usize)).as_deref(),
        Some("Send Request")
    );
    let stroke = Keystroke::parse(default_key(&COMMANDS[0]).unwrap()).unwrap();
    let selector: &'static str = format!("kbd:{}", stroke.unparse()).leak();
    s.vcx.update(|window, cx| window.render_frame(cx));
    let painted = s.vcx.debug_bounds(selector).is_some();
    assert!(painted, "no Kbd painted for {}", stroke.unparse());
}

#[gpui_kit::test]
fn palette_enter_dispatches_action(cx: &mut TestAppContext) {
    let mut s = open(cx);
    assert!(sidebar_visible(&mut s));
    press(&mut s, CommandId::CommandPalette);
    s.vcx.simulate_input("Toggle Sidebar");
    s.vcx.run_until_parked();
    let first = rows(&mut s)[0].id;
    assert_eq!(first, CommandId::ToggleSidebar);
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert!(!dialog_open(&mut s));
    assert!(!sidebar_visible(&mut s));

    // Focus went back to the shell, so its keys work again.
    press(&mut s, CommandId::ToggleSidebar);
    assert!(sidebar_visible(&mut s));
}

#[gpui_kit::test]
fn escape_closes(cx: &mut TestAppContext) {
    let mut s = open(cx);
    press(&mut s, CommandId::FindRequest);
    s.vcx.simulate_input("us");
    s.vcx.run_until_parked();
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    assert!(!dialog_open(&mut s));
    let shell = s.shell.clone();
    assert!(s.vcx.update(|_, cx| shell.read(cx).finder()).is_none());
    // Nothing was opened.
    assert!(s.model.read_with(s.vcx, |m, _| m.ws.active_tab()).is_none());

    press(&mut s, CommandId::CommandPalette);
    assert!(dialog_open(&mut s));
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    assert!(!dialog_open(&mut s));

    // Focus is back in the shell.
    press(&mut s, CommandId::ToggleSidebar);
    assert!(!sidebar_visible(&mut s));
}

#[test]
fn applicability_rule() {
    let none = Situation::default();
    let tab = Situation {
        has_collection: true,
        has_tab: true,
        running: false,
    };
    let running = Situation {
        running: true,
        ..tab
    };
    let collection = Situation {
        has_collection: true,
        ..none
    };
    for id in [
        CommandId::Send,
        CommandId::Save,
        CommandId::SaveAs,
        CommandId::CloseTab,
    ] {
        assert!(!applies(id, none), "{id:?}");
        assert!(!applies(id, collection), "{id:?}");
        assert!(applies(id, tab), "{id:?}");
    }
    assert!(!applies(CommandId::Cancel, tab));
    assert!(applies(CommandId::Cancel, running));
    for id in [CommandId::CloseCollection, CommandId::ReloadFromDisk] {
        assert!(!applies(id, none), "{id:?}");
        assert!(applies(id, collection), "{id:?}");
    }
    for id in [
        CommandId::OpenCollection,
        CommandId::ToggleSidebar,
        CommandId::CommandPalette,
        CommandId::ThemeMocha,
        CommandId::Quit,
    ] {
        assert!(applies(id, none), "{id:?}");
    }
}
