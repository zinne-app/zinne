//! Layout C: a top bar (tab strip, environment slot), a hideable sidebar next
//! to the main area, and the request editor with the response dock on the
//! right or at the bottom.

use gpui_kit::component::notification::Notification;
use gpui_kit::component::{
    ActiveTheme as _, WindowExt as _, h_flex, h_resizable, resizable_panel, v_flex, v_resizable,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled as _, Subscription, TestSupportExt as _, WeakEntity,
    Window, div, px,
};
use rc_workspace::commands::CommandId;
use rc_workspace::env_edit::EnvEdit;
use rc_workspace::settings::{DockSide, Settings, ThemeChoice};
use rc_workspace::workspace::{RunState, TabId};

use crate::actions::{
    Cancel, ClearCookies, ClearRuntimeValues, CloseTab, CommandPalette, EditEnvironment,
    FindRequest, FocusUrl, NextTab, PrevTab, Send, ShowCookies, SwitchEnvironment, ThemeFrappe,
    ThemeLatte, ThemeMacchiato, ThemeMocha, ThemeSystem, ToggleDockSide, ToggleSidebar, key_label,
};
use crate::cookies::{CookiesView, clear_cookies};
use crate::env::current_collection;
use crate::env::editor::EnvEditor;
use crate::env::switcher::EnvSwitcher;
use crate::finder::Finder;
use crate::model::WorkspaceModel;
use crate::palette::Palette;
use crate::request::url_bar::UrlBar;
use crate::request::{RequestEditor, TabBar, cycle_tab};
use crate::response::ResponseDock;
use crate::sidebar::Sidebar;
use crate::theme::apply_theme;

const SIDEBAR_WIDTH: f32 = 240.;

/// The window's root view, inside gpui-kit's `Root`.
pub struct Shell {
    model: Entity<WorkspaceModel>,
    sidebar: Entity<Sidebar>,
    tab_bar: Entity<TabBar>,
    url_bar: Entity<UrlBar>,
    request_editor: Entity<RequestEditor>,
    response_dock: Entity<ResponseDock>,
    env_switcher: Entity<EnvSwitcher>,
    finder: Option<WeakEntity<Finder>>,
    palette: Option<WeakEntity<Palette>>,
    env_editor: Option<WeakEntity<EnvEditor>>,
    cookies: Option<WeakEntity<CookiesView>>,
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
        let sidebar = cx.new(|cx| Sidebar::new(model.clone(), window, cx));
        let tab_bar = cx.new(|cx| TabBar::new(model.clone(), window, cx));
        let url_bar = cx.new(|cx| UrlBar::new(model.clone(), window, cx));
        let request_editor = cx.new(|cx| RequestEditor::new(model.clone(), window, cx));
        let response_dock = cx.new(|cx| ResponseDock::new(model.clone(), window, cx));
        let env_switcher = cx.new(|cx| EnvSwitcher::new(model.clone(), window, cx));
        let subscriptions = vec![
            cx.observe(&model, |_, _, cx| cx.notify()),
            cx.observe_window_appearance(window, |this, window, cx| {
                let choice = this.model.read(cx).ws.settings().theme;
                apply_theme(choice, window, cx);
            }),
        ];
        Shell {
            model,
            sidebar,
            tab_bar,
            url_bar,
            request_editor,
            response_dock,
            env_switcher,
            finder: None,
            palette: None,
            env_editor: None,
            cookies: None,
            focus,
            _subscriptions: subscriptions,
        }
    }

    pub fn sidebar(&self) -> &Entity<Sidebar> {
        &self.sidebar
    }

    pub fn url_bar(&self) -> &Entity<UrlBar> {
        &self.url_bar
    }

    pub fn request_editor(&self) -> &Entity<RequestEditor> {
        &self.request_editor
    }

    pub fn response_dock(&self) -> &Entity<ResponseDock> {
        &self.response_dock
    }

    pub fn env_switcher(&self) -> &Entity<EnvSwitcher> {
        &self.env_switcher
    }

    /// The open variables editor, if any.
    pub fn env_editor(&self) -> Option<Entity<EnvEditor>> {
        self.env_editor.as_ref()?.upgrade()
    }

    /// The open cookies dialog, if any.
    pub fn cookies(&self) -> Option<Entity<CookiesView>> {
        self.cookies.as_ref()?.upgrade()
    }

    /// The open request finder, if any.
    pub fn finder(&self) -> Option<Entity<Finder>> {
        self.finder.as_ref()?.upgrade()
    }

    /// The open command palette, if any.
    pub fn palette(&self) -> Option<Entity<Palette>> {
        self.palette.as_ref()?.upgrade()
    }

    fn find_request(&mut self, _: &FindRequest, window: &mut Window, cx: &mut Context<Self>) {
        let finder = Finder::open(self.model.clone(), self.focus.clone(), window, cx);
        self.finder = Some(finder.downgrade());
    }

    fn command_palette(&mut self, _: &CommandPalette, window: &mut Window, cx: &mut Context<Self>) {
        let palette = Palette::open(
            self.model.clone(),
            self.sidebar.clone(),
            self.focus.clone(),
            window,
            cx,
        );
        self.palette = Some(palette.downgrade());
    }

    fn switch_environment(
        &mut self,
        _: &SwitchEnvironment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if current_collection(&self.model.read(cx).ws).is_some() {
            self.env_switcher
                .update(cx, |switcher, cx| switcher.open(window, cx));
        }
    }

    fn edit_environment(
        &mut self,
        _: &EditEnvironment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = EnvEditor::open(self.model.clone(), window, cx);
        self.env_editor = editor.map(|e| e.downgrade());
    }

    /// Clears the runtime values of the current collection's active
    /// environment, or its collection-wide ones under "No environment".
    fn clear_runtime_values(
        &mut self,
        _: &ClearRuntimeValues,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model.update(cx, |m, cx| {
            let Some(c) = current_collection(&m.ws) else {
                return;
            };
            let env = m.ws.collection(c).and_then(|o| o.active_env.clone());
            m.queue_env_edit(c, EnvEdit::ClearRuntime { env }, cx);
        });
    }

    fn show_cookies(&mut self, _: &ShowCookies, window: &mut Window, cx: &mut Context<Self>) {
        let view = CookiesView::open(self.model.clone(), window, cx);
        self.cookies = view.map(|v| v.downgrade());
    }

    fn clear_cookies(&mut self, _: &ClearCookies, _: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| {
            clear_cookies(&m.ws);
            cx.notify();
        });
    }

    fn active_tab(&self, cx: &App) -> Option<TabId> {
        self.model.read(cx).ws.active_tab()
    }

    fn send(&mut self, _: &Send, _: &mut Window, cx: &mut Context<Self>) {
        match self.active_tab(cx) {
            Some(tab) => self.model.update(cx, |m, cx| m.send(tab, cx)),
            None => cx.propagate(),
        }
    }

    /// Cancels the active tab's run; with nothing running, Escape goes on.
    fn cancel(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<Self>) {
        let ws = &self.model.read(cx).ws;
        let running = self.active_tab(cx).filter(|t| {
            ws.tab(*t)
                .is_some_and(|t| matches!(t.run, RunState::Running { .. }))
        });
        match running {
            Some(tab) => self.model.update(cx, |m, cx| {
                m.ws.cancel_run(tab);
                cx.notify();
            }),
            None => cx.propagate(),
        }
    }

    fn close_tab(&mut self, _: &CloseTab, window: &mut Window, cx: &mut Context<Self>) {
        match self.active_tab(cx) {
            Some(tab) => self
                .tab_bar
                .update(cx, |bar, cx| bar.close_tab(tab, window, cx)),
            None => cx.propagate(),
        }
    }

    fn step_tab(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| {
            cycle_tab(&mut m.ws, delta);
            cx.notify();
        });
    }

    fn focus_url(&mut self, _: &FocusUrl, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_tab(cx).is_some() {
            self.url_bar.update(cx, |bar, cx| bar.focus_url(window, cx));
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
        // Hiding the focused sidebar would leave nothing focused, and the
        // shell's keys would stop working.
        if self.sidebar.focus_handle(cx).contains_focused(window, cx) {
            self.focus.focus(window, cx);
        }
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
            .child(
                div()
                    .id("tab-bar")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(self.tab_bar.clone()),
            )
            .child(
                div()
                    .id("env-switcher")
                    .test_support()
                    .w(px(200.))
                    .flex_none()
                    .px_2()
                    .child(self.env_switcher.clone()),
            )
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
        let editor = v_flex()
            .id("request-editor")
            .key_context("RequestTab")
            .test_support()
            .size_full()
            .child(self.url_bar.clone())
            .child(div().flex_1().min_h_0().child(self.request_editor.clone()));
        let dock = div()
            .id("response-dock")
            .test_support()
            .size_full()
            .child(self.response_dock.clone());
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

pub(crate) fn hint(id: CommandId) -> String {
    key_label(id).unwrap_or_default()
}

pub(crate) fn empty_state(id: &'static str, text: String, cx: &App) -> AnyElement {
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
            .on_action(cx.listener(Self::send))
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::close_tab))
            .on_action(cx.listener(|this, _: &NextTab, _, cx| this.step_tab(1, cx)))
            .on_action(cx.listener(|this, _: &PrevTab, _, cx| this.step_tab(-1, cx)))
            .on_action(cx.listener(Self::focus_url))
            .on_action(cx.listener(Self::find_request))
            .on_action(cx.listener(Self::command_palette))
            .on_action(cx.listener(Self::switch_environment))
            .on_action(cx.listener(Self::edit_environment))
            .on_action(cx.listener(Self::clear_runtime_values))
            .on_action(cx.listener(Self::show_cookies))
            .on_action(cx.listener(Self::clear_cookies))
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
                                .child(self.sidebar.clone()),
                        )
                        .child(resizable_panel().child(self.render_main(cx))),
                ),
            )
    }
}
