use std::fs;
use std::path::PathBuf;

use gpui_kit::base::Root;
use gpui_kit::component::{ActiveTheme as _, Theme, ThemeRegistry};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Entity, Hsla, KeyBindingContextPredicate, TestAppContext, VisualTestContext,
    WindowAppearance,
};
use tempfile::TempDir;
use zinne_app::actions::{self, action_for, keymap};
use zinne_app::model::WorkspaceModel;
use zinne_app::shell::Shell;
use zinne_app::theme::{apply_theme_for, load_themes, parse_zinne_colors, theme_for, zinne_colors};
use zinne_app::ui::badge::{contrast, method_color, on_fill, status_color};
use zinne_app::ui::segmented::segment_fill;
use zinne_workspace::commands::{COMMANDS, CommandId};
use zinne_workspace::settings::{DockSide, Settings, ThemeChoice};
use zinne_workspace::workspace::Workspace;

const FLAVOURS: [(&str, bool, &str); 4] = [
    ("Catppuccin Latte", false, "#eff1f5"),
    ("Catppuccin Frappé", true, "#303446"),
    ("Catppuccin Macchiato", true, "#24273a"),
    ("Catppuccin Mocha", true, "#1e1e2e"),
];

fn hex(color: Hsla) -> String {
    let c = color.to_rgb();
    let byte = |v: f32| (v * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", byte(c.r), byte(c.g), byte(c.b))
}

fn init(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        load_themes(cx);
        cx.bind_keys(keymap());
    });
}

/// A window showing the shell over an empty workspace.
fn open_shell(
    cx: &mut TestAppContext,
    settings_path: Option<PathBuf>,
) -> (Entity<WorkspaceModel>, &mut VisualTestContext) {
    init(cx);
    let model = cx.new(|_| WorkspaceModel::new(Workspace::new(Settings::default()), settings_path));
    let shell_model = model.clone();
    let (_root, vcx) = cx.add_window_view(move |window, cx| {
        let shell = cx.new(|cx| Shell::new(shell_model, window, cx));
        Root::new(shell, window, cx)
    });
    vcx.run_until_parked();
    (model, vcx)
}

fn theme_name(vcx: &mut VisualTestContext) -> String {
    vcx.update(|_, cx| Theme::global(cx).theme_name().to_string())
}

fn theme_background(vcx: &mut VisualTestContext) -> String {
    vcx.update(|_, cx| hex(cx.theme().background))
}

#[gpui_kit::test]
fn themes_load_four_catppuccin(cx: &mut TestAppContext) {
    init(cx);
    cx.update(|cx| {
        for (name, dark, background) in FLAVOURS {
            let config = ThemeRegistry::global(cx)
                .themes()
                .get(name)
                .unwrap_or_else(|| panic!("{name} not registered"))
                .clone();
            assert_eq!(config.mode.is_dark(), dark, "{name}");
            assert_eq!(config.colors.background.as_deref(), Some(background));
            Theme::update(cx, |t| t.apply_config(&config));
            assert_eq!(Theme::global(cx).theme_name().as_ref(), name);
            assert_eq!(hex(cx.theme().background), background, "{name}");
        }
    });
}

#[gpui_kit::test]
fn system_theme_follows_appearance(cx: &mut TestAppContext) {
    assert_eq!(
        theme_for(ThemeChoice::System, WindowAppearance::Dark),
        "Catppuccin Mocha"
    );
    assert_eq!(
        theme_for(ThemeChoice::System, WindowAppearance::VibrantDark),
        "Catppuccin Mocha"
    );
    assert_eq!(
        theme_for(ThemeChoice::System, WindowAppearance::Light),
        "Catppuccin Latte"
    );

    let (_model, vcx) = open_shell(cx, None);
    // The headless test window is light, so the shell opens on Latte.
    assert_eq!(theme_name(vcx), "Catppuccin Latte");

    // The harness can't flip a window's appearance from outside gpui, so drive
    // the same path the shell's appearance observer takes.
    vcx.update(|_, cx| apply_theme_for(ThemeChoice::System, WindowAppearance::Dark, cx));
    assert_eq!(theme_name(vcx), "Catppuccin Mocha");
    assert_eq!(theme_background(vcx), "#1e1e2e");
    vcx.update(|_, cx| apply_theme_for(ThemeChoice::System, WindowAppearance::Light, cx));
    assert_eq!(theme_name(vcx), "Catppuccin Latte");
    assert_eq!(theme_background(vcx), "#eff1f5");
}

#[gpui_kit::test]
fn picked_flavour_overrides_system(cx: &mut TestAppContext) {
    for appearance in [WindowAppearance::Light, WindowAppearance::Dark] {
        assert_eq!(
            theme_for(ThemeChoice::Frappe, appearance),
            "Catppuccin Frappé"
        );
        assert_eq!(
            theme_for(ThemeChoice::Latte, appearance),
            "Catppuccin Latte"
        );
        assert_eq!(
            theme_for(ThemeChoice::Macchiato, appearance),
            "Catppuccin Macchiato"
        );
        assert_eq!(
            theme_for(ThemeChoice::Mocha, appearance),
            "Catppuccin Mocha"
        );
    }

    let dir = TempDir::new().unwrap();
    let path = dir.path().join("settings.toml");
    let (model, vcx) = open_shell(cx, Some(path.clone()));
    vcx.dispatch_action(actions::ThemeFrappe);
    vcx.run_until_parked();
    assert_eq!(
        model.read_with(vcx, |m, _| m.ws.settings().theme),
        ThemeChoice::Frappe
    );
    assert_eq!(theme_name(vcx), "Catppuccin Frappé");
    assert_eq!(theme_background(vcx), "#303446");
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("theme = \"frappe\"")
    );

    // A system appearance change keeps the picked flavour.
    vcx.update(|_, cx| apply_theme_for(ThemeChoice::Frappe, WindowAppearance::Light, cx));
    assert_eq!(theme_name(vcx), "Catppuccin Frappé");

    vcx.dispatch_action(actions::ThemeSystem);
    vcx.run_until_parked();
    assert_eq!(theme_name(vcx), "Catppuccin Latte");
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("theme = \"system\"")
    );
}

#[gpui_kit::test]
fn keymap_matches_commands_table(_cx: &mut TestAppContext) {
    let bindings = keymap();
    let mut keyed = 0;
    for c in COMMANDS {
        let key = if cfg!(target_os = "macos") {
            c.key_mac
        } else {
            c.key_linux
        };
        let Some(key) = key else { continue };
        keyed += 1;
        let action = action_for(c.id);
        let context = c
            .context
            .map(|s| KeyBindingContextPredicate::parse(s).unwrap());
        let found = bindings.iter().any(|b| {
            let keys: Vec<String> = b.keystrokes().iter().map(|k| k.unparse()).collect();
            keys.join(" ") == key
                && b.action().partial_eq(action.as_ref())
                && b.predicate().map(|p| (*p).clone()) == context
        });
        assert!(found, "no binding {key} for {:?}", c.id);
    }
    assert_eq!(bindings.len(), keyed);

    for id in CommandId::ALL {
        assert_eq!(action_for(id).name(), format!("rc::{id:?}"));
    }
}

#[gpui_kit::test]
fn toggle_dock_side_flips_and_persists(cx: &mut TestAppContext) {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("settings.toml");
    let (model, vcx) = open_shell(cx, Some(path.clone()));
    assert_eq!(
        model.read_with(vcx, |m, _| m.ws.settings().dock),
        DockSide::Right
    );

    vcx.dispatch_action(actions::ToggleDockSide);
    vcx.run_until_parked();
    assert_eq!(
        model.read_with(vcx, |m, _| m.ws.settings().dock),
        DockSide::Bottom
    );
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("dock = \"bottom\"")
    );
    assert_eq!(Settings::load(&path).unwrap().dock, DockSide::Bottom);

    vcx.dispatch_action(actions::ToggleDockSide);
    vcx.run_until_parked();
    assert_eq!(Settings::load(&path).unwrap().dock, DockSide::Right);
}

#[gpui_kit::test]
fn toggle_sidebar(cx: &mut TestAppContext) {
    let (model, vcx) = open_shell(cx, None);
    let sidebar_shown = |vcx: &mut VisualTestContext| {
        vcx.update(|window, cx| {
            window.render_frame(cx);
            window.try_find("sidebar").is_some_and(|s| s.visible())
        })
    };
    assert!(sidebar_shown(vcx));

    // Through the default key binding, as the user would.
    let key = if cfg!(target_os = "macos") {
        "cmd-b"
    } else {
        "ctrl-b"
    };
    vcx.simulate_keystrokes(key);
    vcx.run_until_parked();
    assert!(!model.read_with(vcx, |m, _| m.ws.settings().sidebar_visible));
    assert!(!sidebar_shown(vcx));

    vcx.dispatch_action(actions::ToggleSidebar);
    vcx.run_until_parked();
    assert!(model.read_with(vcx, |m, _| m.ws.settings().sidebar_visible));
    assert!(sidebar_shown(vcx));
}

#[gpui_kit::test]
fn empty_states_render(cx: &mut TestAppContext) {
    let (_model, vcx) = open_shell(cx, None);
    let (open, new) = if cfg!(target_os = "macos") {
        ("⌘O", "⌘N")
    } else {
        ("Ctrl+O", "Ctrl+N")
    };
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let collection = window.find("empty-collection");
        assert!(collection.visible());
        assert_eq!(
            collection.label(),
            Some(format!("No collection open. Press {open} to open one").as_str())
        );
        let request = window.find("empty-request");
        assert!(request.visible());
        assert_eq!(
            request.label(),
            Some(format!("No request open. Press {new} to create one").as_str())
        );
        // With no collection, the first way to start is opening one.
        assert_eq!(
            window.find(("empty-action", 0usize)).label(),
            Some(format!("Open Collection… {open}").as_str())
        );
        // Then starting an empty one.
        assert_eq!(
            window.find(("empty-action", 1usize)).label(),
            Some("New Collection…")
        );
        // Layout C: the top bar holds the tab strip and the environment slot.
        assert!(window.find("tab-bar").visible());
        assert!(window.find("env-switcher").visible());
    });
}

#[gpui_kit::test]
fn invalid_settings_file_runs_on_defaults_without_saving(_cx: &mut TestAppContext) {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("settings.toml");
    fs::write(&path, "theme = [unclosed\n").unwrap();
    let start = zinne_app::model::load_settings(Some(path.clone()));
    assert_eq!(start.settings, Settings::default());
    assert_eq!(start.path, None);
    let message = start.error.expect("an error message");
    assert!(
        message.starts_with("Settings file is invalid: "),
        "{message}"
    );
    assert!(message.ends_with("; changes won't be saved"), "{message}");
    assert_eq!(fs::read_to_string(&path).unwrap(), "theme = [unclosed\n");

    let ok = zinne_app::model::load_settings(Some(dir.path().join("missing.toml")));
    assert_eq!(ok.settings, Settings::default());
    assert_eq!(ok.path, Some(dir.path().join("missing.toml")));
    assert!(ok.error.is_none());
}

#[gpui_kit::test]
async fn reopen_recent_collection_off_thread(cx: &mut TestAppContext) {
    let dir = TempDir::new().unwrap();
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../zinne-core/tests/fixtures/sample-api");
    copy_dir(&fixture, dir.path());
    let model = cx.new(|_| WorkspaceModel::new(Workspace::new(Settings::default()), None));

    let missing = dir.path().join("gone");
    let task = model.update(cx, |m, cx| m.open_in_background(missing, cx));
    assert!(task.await.unwrap().is_none());
    assert!(model.read_with(cx, |m, _| m.ws.collections().is_empty()));

    let root = dir.path().to_path_buf();
    let task = model.update(cx, |m, cx| m.open_in_background(root, cx));
    let id = task.await.unwrap().expect("opened");
    model.read_with(cx, |m, _| {
        assert!(m.ws.collection(id).is_some());
        assert_eq!(m.ws.settings().recent_collections[0], dir.path());
    });
}

fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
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

const CHOICES: [(ThemeChoice, &str, &str); 4] = [
    // (flavour, POST = peach, 3xx = teal)
    (ThemeChoice::Latte, "#fe640b", "#179299"),
    (ThemeChoice::Frappe, "#ef9f76", "#81c8be"),
    (ThemeChoice::Macchiato, "#f5a97f", "#8bd5ca"),
    (ThemeChoice::Mocha, "#fab387", "#94e2d5"),
];

#[gpui_kit::test]
fn post_and_4xx_differ(cx: &mut TestAppContext) {
    init(cx);
    cx.update(|cx| {
        for (choice, post, redirect) in CHOICES {
            apply_theme_for(choice, WindowAppearance::Light, cx);
            assert!(zinne_colors(cx).is_some(), "{choice:?} has a zinne block");
            assert_ne!(
                method_color("POST", cx),
                status_color(404, cx),
                "{choice:?}"
            );
            assert_ne!(
                method_color("PATCH", cx),
                status_color(302, cx),
                "{choice:?}"
            );
            assert_eq!(hex(method_color("POST", cx)), post, "{choice:?}");
            assert_eq!(hex(status_color(302, cx)), redirect, "{choice:?}");
        }
    });
}

#[gpui_kit::test]
fn missing_block_falls_back(cx: &mut TestAppContext) {
    // A theme set without a `zinne` block has no Zinne colours...
    let plain = r#"{"name": "X", "themes": [{"name": "Plain", "mode": "dark", "colors": {}}]}"#;
    assert!(parse_zinne_colors(plain).is_empty());
    // ...and with none applied, the badges use the semantic colours.
    init(cx);
    cx.update(|cx| {
        assert!(zinne_colors(cx).is_none());
        assert_eq!(method_color("GET", cx), cx.theme().success);
        assert_eq!(status_color(503, cx), cx.theme().danger);
    });
}

/// Every Zinne colour of every flavour, as the plan's table pins them:
/// GET, POST, PUT, PATCH, DELETE, other, 2xx, 3xx, 4xx, 5xx. A custom method
/// is subtext0, the muted text colour, so it stays readable on the sidebar.
const ZINNE_TABLE: [(ThemeChoice, [&str; 10]); 4] = [
    (
        ThemeChoice::Latte,
        [
            "#40a02b", "#fe640b", "#209fb5", "#8839ef", "#d20f39", "#5c5f77", "#40a02b", "#179299",
            "#df8e1d", "#d20f39",
        ],
    ),
    (
        ThemeChoice::Frappe,
        [
            "#a6d189", "#ef9f76", "#85c1dc", "#ca9ee6", "#e78284", "#a5adce", "#a6d189", "#81c8be",
            "#e5c890", "#e78284",
        ],
    ),
    (
        ThemeChoice::Macchiato,
        [
            "#a6da95", "#f5a97f", "#7dc4e4", "#c6a0f6", "#ed8796", "#a5adcb", "#a6da95", "#8bd5ca",
            "#eed49f", "#ed8796",
        ],
    ),
    (
        ThemeChoice::Mocha,
        [
            "#a6e3a1", "#fab387", "#74c7ec", "#cba6f7", "#f38ba8", "#a6adc8", "#a6e3a1", "#94e2d5",
            "#f9e2af", "#f38ba8",
        ],
    ),
];

#[gpui_kit::test]
fn zinne_colors_match_the_table(cx: &mut TestAppContext) {
    init(cx);
    cx.update(|cx| {
        for (choice, want) in ZINNE_TABLE {
            apply_theme_for(choice, WindowAppearance::Light, cx);
            let got = [
                method_color("GET", cx),
                method_color("POST", cx),
                method_color("PUT", cx),
                method_color("PATCH", cx),
                method_color("DELETE", cx),
                method_color("OPTIONS", cx),
                status_color(200, cx),
                status_color(302, cx),
                status_color(404, cx),
                status_color(503, cx),
            ]
            .map(hex);
            assert_eq!(got, want, "{choice:?}");
            // Custom methods keep the muted text colour they had before.
            assert_eq!(
                hex(method_color("OPTIONS", cx)),
                hex(cx.theme().muted_foreground)
            );
        }
    });
}

#[gpui_kit::test]
fn status_badge_text_is_readable_in_every_flavour(cx: &mut TestAppContext) {
    init(cx);
    cx.update(|cx| {
        for (choice, _) in ZINNE_TABLE {
            apply_theme_for(choice, WindowAppearance::Light, cx);
            for code in [200, 302, 404, 503] {
                let fill = status_color(code, cx);
                let ratio = contrast(on_fill(fill, cx), fill);
                assert!(ratio >= 2.8, "{choice:?} {code}: {ratio:.2}:1");
            }
        }
    });
}

/// gpui-component fills a select's highlighted row with `accent` and keeps
/// the plain text colour, while menus pair `accent` with `accent_foreground`.
#[gpui_kit::test]
fn accent_highlight_is_readable_in_every_flavour(cx: &mut TestAppContext) {
    init(cx);
    cx.update(|cx| {
        for (choice, _) in ZINNE_TABLE {
            apply_theme_for(choice, WindowAppearance::Light, cx);
            let theme = cx.theme();
            for (what, text) in [
                ("foreground", theme.foreground),
                ("accent_foreground", theme.accent_foreground),
            ] {
                let ratio = contrast(text, theme.accent);
                assert!(ratio >= 4.0, "{choice:?} {what}: {ratio:.2}:1");
            }
        }
    });
}

/// Secondary text (menu shortcuts, hints, inactive tabs) is small, so it
/// needs the full 4.5:1 on every surface it is drawn on.
#[gpui_kit::test]
fn secondary_text_is_readable_in_every_flavour(cx: &mut TestAppContext) {
    init(cx);
    cx.update(|cx| {
        for (choice, _) in ZINNE_TABLE {
            apply_theme_for(choice, WindowAppearance::Light, cx);
            let theme = cx.theme();
            for (what, text, surface) in [
                (
                    "muted on background",
                    theme.muted_foreground,
                    theme.background,
                ),
                ("muted on popover", theme.muted_foreground, theme.popover),
                ("muted on sidebar", theme.muted_foreground, theme.sidebar),
                ("tab on tab bar", theme.tab_foreground, theme.tab_bar),
            ] {
                let ratio = contrast(text, surface);
                assert!(ratio >= 4.5, "{choice:?} {what}: {ratio:.2}:1");
            }
        }
    });
}

#[gpui_kit::test]
fn selected_segment_is_raised_in_every_flavour(cx: &mut TestAppContext) {
    init(cx);
    cx.update(|cx| {
        for (choice, _) in ZINNE_TABLE {
            apply_theme_for(choice, WindowAppearance::Light, cx);
            let (fill, track) = (segment_fill(cx), cx.theme().secondary);
            // Lighter than its track, and never the dialog's own surface.
            assert!(
                fill.l > track.l,
                "{choice:?}: {fill:?} sits below {track:?}"
            );
            if cx.theme().mode.is_dark() {
                assert_ne!(fill, cx.theme().background, "{choice:?}");
            }
        }
    });
}

/// A view holding two action rows; it counts the New Request actions that
/// reach it.
struct ActionRows {
    focus: gpui_kit::FocusHandle,
    new_requests: usize,
}

impl gpui_kit::Render for ActionRows {
    fn render(
        &mut self,
        _: &mut gpui_kit::Window,
        cx: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        use gpui_kit::{InteractiveElement as _, ParentElement as _, Styled as _};
        gpui_kit::div()
            .size_full()
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &actions::NewRequest, _, _| this.new_requests += 1))
            .child(zinne_app::ui::empty::action_row(
                "row-new",
                "New Request",
                CommandId::NewRequest,
                cx,
            ))
            .child(zinne_app::ui::empty::action_row(
                "row-import",
                "Import OpenAPI…",
                CommandId::ImportOpenApi,
                cx,
            ))
    }
}

#[gpui_kit::test]
fn action_row_labels_and_dispatches(cx: &mut TestAppContext) {
    init(cx);
    let (view, vcx) = cx.add_window_view(|_, cx| ActionRows {
        focus: cx.focus_handle(),
        new_requests: 0,
    });
    vcx.update(|window, cx| view.read(cx).focus.clone().focus(window, cx));
    let new = if cfg!(target_os = "macos") {
        "⌘N"
    } else {
        "Ctrl+N"
    };
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("row-new").label(),
            Some(format!("New Request {new}").as_str())
        );
        assert_eq!(window.find("row-import").label(), Some("Import OpenAPI…"));
        window.click("row-new", cx);
    });
    vcx.run_until_parked();
    assert_eq!(view.read_with(vcx, |v, _| v.new_requests), 1);
}

#[gpui_kit::test]
fn empty_state_lists_actions(cx: &mut TestAppContext) {
    init(cx);
    let dir = TempDir::new().unwrap();
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../zinne-core/tests/fixtures/sample-api");
    copy_dir(&fixture, dir.path());
    let mut ws = Workspace::new(Settings::default());
    ws.open_collection(dir.path()).unwrap();
    let model = cx.new(|_| WorkspaceModel::new(ws, None));
    let (_root, vcx) = cx.add_window_view(move |window, cx| {
        let shell = cx.new(|cx| Shell::new(model, window, cx));
        Root::new(shell, window, cx)
    });
    vcx.run_until_parked();
    let mac = cfg!(target_os = "macos");
    let key = |m: &str, o: &str| if mac { m.to_string() } else { o.to_string() };
    let expected = [
        format!("New Request {}", key("⌘N", "Ctrl+N")),
        format!("Find Request {}", key("⌘P", "Ctrl+P")),
        "New Request From cURL…".to_string(),
        "Import OpenAPI…".to_string(),
        "Import Postman Collection…".to_string(),
        "Run Collection…".to_string(),
    ];
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find("empty-request").visible());
        for (ix, label) in expected.iter().enumerate() {
            assert_eq!(
                window.find(("empty-action", ix)).label(),
                Some(label.as_str()),
                "row {ix}"
            );
        }
        assert!(window.try_find(("empty-action", expected.len())).is_none());
    });
}
