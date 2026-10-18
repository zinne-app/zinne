//! Layout C: a top bar (tab strip, environment slot), a hideable sidebar next
//! to the main area, and the request editor with the response dock on the
//! right or at the bottom.

use gpui_kit::component::notification::Notification;
use gpui_kit::component::{
    ActiveTheme as _, WindowExt as _, h_flex, h_resizable, resizable_panel, v_flex, v_resizable,
};
use gpui_kit::{
    AnyElement, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, TestSupportExt as _, Window, div, px,
};
use rc_workspace::commands::CommandId;
use rc_workspace::settings::{DockSide, Settings, ThemeChoice};

use crate::actions::{
    ThemeFrappe, ThemeLatte, ThemeMacchiato, ThemeMocha, ThemeSystem, ToggleDockSide,
    ToggleSidebar, key_label,
};
use crate::model::WorkspaceModel;
use crate::theme::apply_theme;

const SIDEBAR_WIDTH: f32 = 240.;

/// The window's root view, inside gpui-kit's `Root`.
pub struct Shell {
    model: Entity<WorkspaceModel>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl Shell {
    /// Applies the theme from settings and keeps following the system
    /// appearance while the choice is `System`.
    pub fn new(model: Entity<WorkspaceModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        apply_theme(model.read(cx).ws.settings().theme, window, cx);
        let subscriptions = vec![
            cx.observe(&model, |_, _, cx| cx.notify()),
            cx.observe_window_appearance(window, |this, window, cx| {
                let choice = this.model.read(cx).ws.settings().theme;
                apply_theme(choice, window, cx);
            }),
        ];
        Shell {
            model,
            focus,
            _subscriptions: subscriptions,
        }
    }

    /// Change the settings, then save them off the UI thread, reporting a
    /// failed save as a notification.
    fn update_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut Settings),
    ) {
        let save = self.model.update(cx, |m, cx| {
            edit(m.ws.settings_mut());
            cx.notify();
            m.save_settings(cx)
        });
        cx.spawn_in(window, async move |_, cx| {
            if let Err(e) = save.await {
                let note = Notification::error(format!("Could not save settings: {e}"));
                cx.update(|window, cx| window.push_notification(note, cx))
                    .ok();
            }
        })
        .detach();
    }

    fn set_theme(&mut self, choice: ThemeChoice, window: &mut Window, cx: &mut Context<Self>) {
        self.update_settings(window, cx, |s| s.theme = choice);
        apply_theme(choice, window, cx);
    }

    fn toggle_sidebar(&mut self, _: &ToggleSidebar, window: &mut Window, cx: &mut Context<Self>) {
        self.update_settings(window, cx, |s| s.sidebar_visible = !s.sidebar_visible);
    }

    fn toggle_dock_side(
        &mut self,
        _: &ToggleDockSide,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.update_settings(window, cx, |s| {
            s.dock = match s.dock {
                DockSide::Right => DockSide::Bottom,
                DockSide::Bottom => DockSide::Right,
            }
        });
    }

    fn render_top_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        h_flex()
            .h(px(36.))
            .flex_none()
            .bg(theme.title_bar)
            .border_b_1()
            .border_color(theme.title_bar_border)
            .child(div().id("tab-bar").test_support().flex_1().h_full())
            .child(div().id("env-switcher").test_support().w(px(200.)).h_full())
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let names: Vec<SharedString> = self
            .model
            .read(cx)
            .ws
            .collections()
            .iter()
            .map(|c| {
                c.collection
                    .root
                    .file_name()
                    .unwrap_or(c.collection.root.as_os_str())
                    .to_string_lossy()
                    .into_owned()
                    .into()
            })
            .collect();
        let body: AnyElement = if names.is_empty() {
            empty_state(
                "empty-collection",
                format!("Open a collection ({})", hint(CommandId::OpenCollection)),
                cx,
            )
        } else {
            v_flex()
                .p_2()
                .gap_1()
                .children(names.into_iter().map(|n| div().child(n)))
                .into_any_element()
        };
        let theme = cx.theme();
        div()
            .id("sidebar")
            .key_context("Sidebar")
            .test_support()
            .size_full()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(body)
    }

    fn render_main(&self, cx: &mut Context<Self>) -> AnyElement {
        let ws = &self.model.read(cx).ws;
        if ws.active_tab().is_none() {
            return empty_state(
                "empty-request",
                format!("No request open ({})", hint(CommandId::NewRequest)),
                cx,
            );
        }
        let editor = div()
            .id("request-editor")
            .key_context("RequestTab")
            .test_support()
            .size_full();
        let dock = div().id("response-dock").test_support().size_full();
        match ws.settings().dock {
            DockSide::Right => h_resizable("editor-dock")
                .child(resizable_panel().child(editor))
                .child(resizable_panel().child(dock))
                .into_any_element(),
            DockSide::Bottom => v_resizable("editor-dock")
                .child(resizable_panel().child(editor))
                .child(resizable_panel().child(dock))
                .into_any_element(),
        }
    }
}

fn hint(id: CommandId) -> String {
    key_label(id).unwrap_or_default()
}

fn empty_state(id: &'static str, text: String, cx: &mut Context<Shell>) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    div()
        .id(id)
        .aria_label(text.clone())
        .test_support()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_color(muted)
        .child(text)
        .into_any_element()
}

impl Render for Shell {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sidebar_visible = self.model.read(cx).ws.settings().sidebar_visible;
        let theme = cx.theme();
        let (background, foreground) = (theme.background, theme.foreground);
        v_flex()
            .id("shell")
            .key_context("Workspace")
            .track_focus(&self.focus)
            .size_full()
            .bg(background)
            .text_color(foreground)
            .on_action(cx.listener(Self::toggle_sidebar))
            .on_action(cx.listener(Self::toggle_dock_side))
            .on_action(cx.listener(|this, _: &ThemeSystem, window, cx| {
                this.set_theme(ThemeChoice::System, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ThemeLatte, window, cx| {
                this.set_theme(ThemeChoice::Latte, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ThemeFrappe, window, cx| {
                this.set_theme(ThemeChoice::Frappe, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ThemeMacchiato, window, cx| {
                this.set_theme(ThemeChoice::Macchiato, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ThemeMocha, window, cx| {
                this.set_theme(ThemeChoice::Mocha, window, cx)
            }))
            .child(self.render_top_bar(cx))
            .child(
                div().flex_1().min_h_0().child(
                    h_resizable("main")
                        .child(
                            resizable_panel()
                                .size(px(SIDEBAR_WIDTH))
                                .visible(sidebar_visible)
                                .child(self.render_sidebar(cx)),
                        )
                        .child(resizable_panel().child(self.render_main(cx))),
                ),
            )
    }
}
