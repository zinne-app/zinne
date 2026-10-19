use std::sync::Arc;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::{
    App, AppContext as _, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};
use rc_app::actions::{Quit, keymap};
use rc_app::model::{RunnerGlobal, WorkspaceModel, load_settings};
use rc_app::shell::Shell;
use rc_app::theme::load_themes;
use rc_workspace::runs::Runner;
use rc_workspace::settings::Settings;
use rc_workspace::workspace::Workspace;

fn main() {
    let start = load_settings(Settings::default_path());
    let runner = Arc::new(Runner::new().expect("failed to start the HTTP runtime"));
    let app_runner = Arc::clone(&runner);

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
            load_themes(cx);
            cx.bind_keys(keymap());
            cx.bind_keys(rc_app::sidebar::key_bindings());
            cx.set_global(RunnerGlobal(app_runner));

            let recent = start.settings.recent_collections.first().cloned();
            let model = cx.new(|_| WorkspaceModel::new(Workspace::new(start.settings), start.path));
            let bounds = Bounds::centered(None, size(px(1200.), px(800.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("rest-client".into()),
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
                        window.push_notification(Notification::error(message).autohide(false), cx)
                    })
                    .ok();
            }

            if let Some(root) = recent {
                let open = model.update(cx, |m, cx| m.open_in_background(root, cx));
                cx.spawn(async move |cx| {
                    if let Err(e) = open.await {
                        let note = Notification::error(format!("Could not reopen collection: {e}"));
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
