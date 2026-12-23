// Release builds on Windows open no console window next to the app.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::sync::Arc;
use std::time::Instant;

use gpui_kit::component::WindowExt as _;
use gpui_kit::{
    App, AppContext as _, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};
use zinne_app::actions::{Quit, keymap};
use zinne_app::browser::system_browser;
use zinne_app::model::{RunnerGlobal, WorkspaceModel};
use zinne_app::shell::Shell;
use zinne_app::startup::{StartupEnv, StartupProbe, startup_settings};
use zinne_app::theme::load_themes;
use zinne_app::ui::dialog::error_note;
use zinne_history::HistoryHandle;
use zinne_workspace::runs::Runner;
use zinne_workspace::settings::{Settings, default_history_path};
use zinne_workspace::workspace::Workspace;

fn main() {
    let started = Instant::now();
    let env = StartupEnv::from_env();
    let start = startup_settings(&env, Settings::default_path());
    let runner = Arc::new(Runner::new().expect("failed to start the HTTP runtime"));
    let app_runner = Arc::clone(&runner);

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
            load_themes(cx);
            cx.bind_keys(keymap());
            cx.bind_keys(zinne_app::sidebar::key_bindings());
            cx.bind_keys(zinne_app::env::list::key_bindings());
            cx.bind_keys(zinne_app::history::panel::key_bindings());
            cx.bind_keys(zinne_app::request::graphql_assist::key_bindings());
            cx.bind_keys(zinne_app::response::history_tab::key_bindings());
            cx.bind_keys(zinne_app::response::body_view::key_bindings());
            cx.bind_keys(zinne_app::openapi::sync_key_bindings());
            cx.bind_keys(zinne_app::postman::key_bindings());
            cx.set_global(RunnerGlobal(app_runner));

            let recent = env.collection_to_open(&start.settings);
            if env.measure {
                // Only `ZINNE_OPEN` is waited for: a remembered collection is
                // not part of a cold start.
                cx.set_global(StartupProbe::new(started, env.open.is_some()));
            }
            let mut workspace = Workspace::new(start.settings);
            workspace.set_browser_opener(system_browser());
            // Only the path is wired here: the file is opened on first use,
            // after the first frame.
            if let Some(path) = default_history_path() {
                workspace.set_history(HistoryHandle::new(path));
            }
            let model = cx.new(|_| WorkspaceModel::new(workspace, start.path));
            let bounds = Bounds::centered(None, size(px(1200.), px(800.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Zinne".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let shell_model = model.clone();
            let (window, shell) = gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| Shell::new(shell_model, window, cx))
            })
            .expect("failed to open the window");
            cx.activate(true);
            // The shell handles Quit while it holds the focus; this catches it
            // anywhere else. Either way unsaved changes are asked about first.
            cx.on_action(move |_: &Quit, cx| {
                window
                    .update(cx, |_, window, cx| {
                        shell.update(cx, |shell, cx| shell.request_quit(window, cx))
                    })
                    .ok();
            });

            if let Some(message) = start.error {
                window
                    .update(cx, |_, window, cx| {
                        window.push_notification(error_note(message).autohide(false), cx)
                    })
                    .ok();
            }

            if let Some(root) = recent {
                let open = model.update(cx, |m, cx| m.open_in_background(root, cx));
                let measured = env.measure && env.open.is_some();
                cx.spawn(async move |cx| {
                    let result = open.await;
                    if measured && !matches!(result, Ok(Some(_))) {
                        // Nothing will become interactive: say so and stop.
                        println!("startup_error=could not open the collection");
                        cx.update(|cx| cx.quit());
                        return;
                    }
                    if let Err(e) = result {
                        let note = error_note(format!("Couldn't reopen collection: {e}"));
                        cx.update_window(window, |_, window, cx| {
                            window.push_notification(note, cx)
                        })
                        .ok();
                    }
                })
                .detach();
            }
        });

    // Reached where `run` returns after quitting: GPUI and its tasks are gone,
    // so the tokio runtime can shut down.
    drop(runner);
}
