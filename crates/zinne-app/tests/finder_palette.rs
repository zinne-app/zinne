use std::fs;
use std::path::{Path, PathBuf};

use gpui_kit::base::Root;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::kbd::Kbd;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, Keystroke, TestAppContext, VisualTestContext};
use tempfile::TempDir;
use zinne_app::actions::{default_key, keymap};
use zinne_app::finder::bold_ranges;
use zinne_app::model::WorkspaceModel;
use zinne_app::palette::{PaletteRow, Selected, Situation, applies, routes_to_sidebar};
use zinne_app::shell::Shell;
use zinne_app::sidebar::RowKey;
use zinne_app::theme::load_themes;
use zinne_core::collection::RelPath;
use zinne_workspace::commands::{COMMANDS, CommandId};
use zinne_workspace::finder::{FinderHit, find_requests};
use zinne_workspace::settings::{DockSide, Settings};
use zinne_workspace::workspace::{CollectionId, FileOp, Workspace};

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
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../zinne-core/tests/fixtures/sample-api");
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
        // Only the environment commands name a target.
        let env_command = matches!(
            info.id,
            CommandId::RenameEnvironment
                | CommandId::DuplicateEnvironment
                | CommandId::DeleteEnvironment
        );
        if !env_command {
            assert_eq!(row.detail, None, "{}", info.title);
        }
    }

    // No tab is open: Send is listed but disabled.
    let enabled = |id: CommandId| rows.iter().find(|r| r.id == id).unwrap().enabled;
    assert!(!enabled(CommandId::Send));
    assert!(!enabled(CommandId::Cancel));
    assert!(!enabled(CommandId::CloseTab));
    assert!(enabled(CommandId::ToggleSidebar));
    assert!(enabled(CommandId::ReloadFromDisk));
    // Nothing is selected in the sidebar: Close Collection falls back to
    // the current collection, Duplicate has nothing to act on.
    assert!(enabled(CommandId::CloseCollection));
    assert!(enabled(CommandId::NewCollection));
    assert!(!enabled(CommandId::DuplicateItem));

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
        selected: Selected::Nothing,
        request_tab: false,
        has_openapi: false,
        viewing_send: false,
        read_only: false,
        runner_tab: false,
        history_row: false,
        connected: false,
        folder_gone: false,
        env_target: None,
    };
    let running = Situation {
        running: true,
        ..tab.clone()
    };
    let collection = Situation {
        has_collection: true,
        ..none.clone()
    };
    let at = |selected| Situation {
        selected,
        ..collection.clone()
    };
    for id in [
        CommandId::Send,
        CommandId::Save,
        CommandId::SaveAs,
        CommandId::CloseTab,
    ] {
        assert!(!applies(id, &none), "{id:?}");
        assert!(!applies(id, &collection), "{id:?}");
        assert!(applies(id, &tab), "{id:?}");
    }
    assert!(!applies(CommandId::Cancel, &tab));
    assert!(applies(CommandId::Cancel, &running));
    assert!(!applies(CommandId::Disconnect, &tab));
    let connected = Situation {
        connected: true,
        ..tab.clone()
    };
    assert!(applies(CommandId::Disconnect, &connected));
    assert!(!applies(CommandId::ReloadFromDisk, &none));
    assert!(applies(CommandId::ReloadFromDisk, &collection));

    // R16b: New Request outside the sidebar opens a draft, so it only
    // needs a collection.
    assert!(!routes_to_sidebar(CommandId::NewRequest));
    assert!(!applies(CommandId::NewRequest, &none));
    assert!(applies(CommandId::NewRequest, &collection));

    // Sidebar commands act on its selection.
    assert!(routes_to_sidebar(CommandId::NewFolder));
    assert!(!applies(CommandId::NewFolder, &collection));
    for selected in [Selected::Collection, Selected::Folder, Selected::Request] {
        assert!(applies(CommandId::NewFolder, &at(selected)), "{selected:?}");
    }
    // Close Collection: the selected row's collection, else the current one.
    assert!(routes_to_sidebar(CommandId::CloseCollection));
    assert!(!applies(CommandId::CloseCollection, &none));
    assert!(applies(CommandId::CloseCollection, &collection));
    // New Collection needs nothing open.
    assert!(!routes_to_sidebar(CommandId::NewCollection));
    assert!(applies(CommandId::NewCollection, &none));
    for id in [
        CommandId::RenameItem,
        CommandId::DeleteItem,
        CommandId::MoveItemUp,
        CommandId::MoveItemDown,
    ] {
        assert!(routes_to_sidebar(id), "{id:?}");
        assert!(!applies(id, &at(Selected::Nothing)), "{id:?}");
        assert!(!applies(id, &at(Selected::Collection)), "{id:?}");
        assert!(applies(id, &at(Selected::Folder)), "{id:?}");
        assert!(applies(id, &at(Selected::Request)), "{id:?}");
    }
    assert!(routes_to_sidebar(CommandId::DuplicateItem));
    assert!(!applies(CommandId::DuplicateItem, &at(Selected::Folder)));
    assert!(applies(CommandId::DuplicateItem, &at(Selected::Request)));
    assert!(!routes_to_sidebar(CommandId::ToggleSidebar));
    assert!(!routes_to_sidebar(CommandId::Send));

    for id in [
        CommandId::OpenCollection,
        CommandId::ToggleSidebar,
        CommandId::CommandPalette,
        CommandId::ThemeMocha,
        CommandId::Quit,
    ] {
        assert!(applies(id, &none), "{id:?}");
    }
}

fn selected(s: &mut Setup) -> Option<usize> {
    let shell = s.shell.clone();
    s.vcx.update(|_, cx| {
        let shell = shell.read(cx);
        match (shell.palette(), shell.finder()) {
            (Some(p), _) => p.read(cx).selected(cx),
            (_, Some(f)) => f.read(cx).selected(cx),
            _ => panic!("nothing open"),
        }
    })
}

fn typed(s: &mut Setup, text: &str) {
    s.vcx.simulate_input(text);
    s.vcx.run_until_parked();
}

fn dock(s: &mut Setup) -> DockSide {
    s.model.read_with(s.vcx, |m, _| m.ws.settings().dock)
}

#[gpui_kit::test]
fn palette_enter_runs_the_top_match(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let dock_before = dock(&mut s);
    press(&mut s, CommandId::CommandPalette);
    typed(&mut s, "t");
    assert_eq!(rows(&mut s)[0].id, CommandId::ToggleSidebar);
    assert_eq!(selected(&mut s), Some(0));
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert!(!dialog_open(&mut s));
    assert!(!sidebar_visible(&mut s));
    assert_eq!(dock(&mut s), dock_before);
}

#[gpui_kit::test]
fn palette_selects_top_row_or_nothing(cx: &mut TestAppContext) {
    let mut s = open(cx);
    press(&mut s, CommandId::CommandPalette);
    // The empty list starts with Send Request, disabled with no tab.
    assert_eq!(rows(&mut s)[0].id, CommandId::Send);
    assert_eq!(selected(&mut s), None);
    for text in ["t", "o", "g"] {
        typed(&mut s, text);
        assert!(rows(&mut s)[0].enabled);
        assert_eq!(selected(&mut s), Some(0), "after {text}");
    }
    s.vcx.simulate_keystrokes("backspace");
    s.vcx.run_until_parked();
    assert_eq!(selected(&mut s), Some(0));

    // Every single-letter query: the top row when it is enabled, else none.
    // gpui-kit alone would keep a row picked from the previous list.
    let mut disabled_tops = 0;
    for letter in 'a'..='z' {
        s.vcx.simulate_keystrokes("secondary-a backspace");
        typed(&mut s, &letter.to_string());
        let rows = rows(&mut s);
        let Some(top) = rows.first() else { continue };
        let want = top.enabled.then_some(0);
        if !top.enabled && rows.iter().any(|r| r.enabled) {
            disabled_tops += 1;
        }
        assert_eq!(selected(&mut s), want, "query {letter}: top {:?}", top.id);
    }
    assert!(
        disabled_tops > 0,
        "no query had a disabled top over enabled rows"
    );

    // A disabled top match: Enter does nothing.
    s.vcx.simulate_keystrokes("secondary-a backspace");
    typed(&mut s, "Send Request");
    let top = rows(&mut s)[0].clone();
    assert_eq!((top.id, top.enabled), (CommandId::Send, false));
    assert_eq!(selected(&mut s), None);
    let dock_before = dock(&mut s);
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert!(dialog_open(&mut s));
    assert!(sidebar_visible(&mut s));
    assert_eq!(dock(&mut s), dock_before);
    assert!(s.model.read_with(s.vcx, |m, _| m.ws.active_tab()).is_none());
}

#[gpui_kit::test]
fn finder_selects_top_row(cx: &mut TestAppContext) {
    let mut s = open(cx);
    press(&mut s, CommandId::FindRequest);
    assert_eq!(selected(&mut s), Some(0));
    for text in ["u", "s", "e"] {
        typed(&mut s, text);
        assert_eq!(selected(&mut s), Some(0), "after {text}");
    }
    typed(&mut s, "zzzz");
    assert_eq!(selected(&mut s), None);
}

#[gpui_kit::test]
fn finder_lists_more_and_follows_changes(cx: &mut TestAppContext) {
    let mut s = open(cx);
    // 60 more requests, 65 in all.
    let root = s._dir.path().join("bulk");
    fs::create_dir_all(&root).unwrap();
    for i in 0..60 {
        fs::write(
            root.join(format!("r{i}.toml")),
            format!("name = \"Bulk {i}\"\nurl = \"https://x/{i}\"\n"),
        )
        .unwrap();
    }
    let c = s.c;
    s.model
        .update(s.vcx, |m, cx| m.queue_reload(c, Vec::new(), cx));
    s.vcx.run_until_parked();

    press(&mut s, CommandId::FindRequest);
    let more = |s: &mut Setup| {
        let shell = s.shell.clone();
        s.vcx
            .update(|_, cx| shell.read(cx).finder().unwrap().read(cx).more())
    };
    assert_eq!(hits(&mut s).len(), 50);
    assert_eq!(more(&mut s), 15);

    // A file operation while the finder is open shows up in it.
    s.model.update(s.vcx, |m, cx| {
        let path = RelPath::from("users/list.toml");
        m.queue_file_op(c, FileOp::Duplicate { path }, cx)
    });
    s.vcx.run_until_parked();
    assert_eq!(more(&mut s), 16);

    // Typing narrows; the trailer goes away.
    typed(&mut s, "Bulk 7");
    assert_eq!(more(&mut s), 0);
    assert!(hits(&mut s).len() < 50);
}

#[gpui_kit::test]
fn palette_routes_sidebar_commands(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let c = s.c;
    let path = RelPath::from("users/list.toml");
    s.model.update(s.vcx, |m, cx| {
        m.ws.open_request(c, &path);
        cx.notify();
    });
    let sidebar = s.vcx.update(|_, cx| s.shell.read(cx).sidebar().clone());
    s.vcx.update(|_, cx| {
        sidebar.update(cx, |sb, cx| {
            sb.select(
                RowKey::Node {
                    collection: c,
                    path: path.clone(),
                },
                cx,
            )
        })
    });
    // Focus is in the URL field, not the sidebar.
    press(&mut s, CommandId::FocusUrl);
    let before = s
        .model
        .read_with(s.vcx, |m, _| find_requests(&m.ws, "", 100).len());

    press(&mut s, CommandId::CommandPalette);
    typed(&mut s, "Duplicate");
    let top = rows(&mut s)[0].clone();
    assert_eq!((top.id, top.enabled), (CommandId::DuplicateItem, true));
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert!(!dialog_open(&mut s));
    let after = s
        .model
        .read_with(s.vcx, |m, _| find_requests(&m.ws, "", 100).len());
    assert_eq!(after, before + 1);
}

#[gpui_kit::test]
fn palette_toggles_word_wrap(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let shell = s.shell.clone();
    let body = s
        .vcx
        .update(|_, cx| shell.read(cx).response_dock().read(cx).body_view().clone());
    let wraps = |s: &mut Setup| body.read_with(s.vcx, |b, _| b.wraps());
    let saved = |s: &mut Setup| {
        s.model
            .read_with(s.vcx, |m, _| m.ws.settings().wrap_response)
    };
    assert!(!wraps(&mut s) && !saved(&mut s));

    press(&mut s, CommandId::CommandPalette);
    s.vcx.simulate_input("Toggle Word Wrap");
    s.vcx.run_until_parked();
    let top = rows(&mut s)[0].clone();
    assert_eq!(top.id, CommandId::ToggleWordWrap);
    assert!(top.enabled, "available with no response shown");
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert!(saved(&mut s), "the setting is on");
    assert!(wraps(&mut s), "the body follows the setting");

    press(&mut s, CommandId::CommandPalette);
    s.vcx.simulate_input("Toggle Word Wrap");
    s.vcx.run_until_parked();
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert!(!saved(&mut s) && !wraps(&mut s));
}
