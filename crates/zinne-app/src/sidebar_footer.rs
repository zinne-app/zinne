//! The bar under the left column: a chip that counts the files that failed
//! to load, with their full messages in a popover, and app-wide commands.

use std::path::PathBuf;

use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    Action, Anchor, AnyElement, App, ClipboardItem, Context, Entity, FocusHandle, Focusable,
    FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, TestSupportExt as _, Window, div,
    px,
};
use zinne_workspace::settings::ThemeChoice;
use zinne_workspace::workspace::Workspace;

use crate::actions::{
    CommandPalette, EditEnvironment, ShowCookies, ThemeFrappe, ThemeLatte, ThemeMacchiato,
    ThemeMocha, ThemeSystem, ToggleHistory,
};
use crate::model::WorkspaceModel;
use crate::ui::buttons::icon_button;

/// The footer's height.
const FOOTER_HEIGHT: f32 = 32.;
/// The problems popover's width.
const POPOVER_WIDTH: f32 = 360.;

/// One file that failed to load.
#[derive(Clone, Debug, PartialEq)]
pub struct ProblemLine {
    /// Relative to the collection root, e.g. `broken/bad.toml`.
    pub path: String,
    /// 1-based, when known.
    pub line: Option<usize>,
    pub message: String,
    pub abs: PathBuf,
}

impl ProblemLine {
    /// `broken/bad.toml:2`, or the path alone.
    pub fn place(&self) -> String {
        match self.line {
            Some(n) => format!("{}:{n}", self.path),
            None => self.path.clone(),
        }
    }
}

/// The open collections' load problems, by collection name; collections
/// without problems are left out.
pub fn problem_lines(ws: &Workspace) -> Vec<(String, Vec<ProblemLine>)> {
    ws.collections()
        .iter()
        .filter(|o| !o.collection.problems.is_empty())
        .map(|o| {
            let col = &o.collection;
            let lines = col
                .problems
                .iter()
                .map(|p| ProblemLine {
                    path: p.path.as_str().to_string(),
                    line: p.error.line,
                    message: p.error.message.clone(),
                    abs: col.root.join(p.path.as_str()),
                })
                .collect();
            (col.meta.name.clone(), lines)
        })
        .collect()
}

/// `1 problem`, `3 problems`.
fn count_text(n: usize) -> String {
    if n == 1 {
        "1 problem".to_string()
    } else {
        format!("{n} problems")
    }
}

pub struct SidebarFooter {
    model: Entity<WorkspaceModel>,
    /// Menu commands are dispatched from here, so they reach the shell.
    focus: FocusHandle,
    _observe: Subscription,
}

impl SidebarFooter {
    pub fn new(model: Entity<WorkspaceModel>, cx: &mut Context<Self>) -> Self {
        let observe = cx.observe(&model, |_, _, cx| cx.notify());
        SidebarFooter {
            model,
            focus: cx.focus_handle(),
            _observe: observe,
        }
    }

    /// The ⚙ menu: app-wide commands that have no other button.
    fn render_settings(&self) -> impl IntoElement {
        let focus = self.focus.clone();
        let model = self.model.clone();
        icon_button("footer-settings", IconName::Settings, "Settings").dropdown_menu(
            move |menu, window, cx| {
                let current = model.read(cx).ws.settings().theme;
                menu.action_context(focus.clone())
                    .menu("Environments…", Box::new(EditEnvironment))
                    .menu("Cookies…", Box::new(ShowCookies))
                    .separator()
                    .submenu("Theme", window, cx, move |menu, _, _| {
                        let item = |menu: PopupMenu, label, choice, action: Box<dyn Action>| {
                            menu.menu_with_check(label, current == choice, action)
                        };
                        let menu = item(menu, "System", ThemeChoice::System, Box::new(ThemeSystem));
                        let menu = item(menu, "Latte", ThemeChoice::Latte, Box::new(ThemeLatte));
                        let menu = item(menu, "Frappé", ThemeChoice::Frappe, Box::new(ThemeFrappe));
                        let menu = item(
                            menu,
                            "Macchiato",
                            ThemeChoice::Macchiato,
                            Box::new(ThemeMacchiato),
                        );
                        item(menu, "Mocha", ThemeChoice::Mocha, Box::new(ThemeMocha))
                    })
                    .menu("Toggle History", Box::new(ToggleHistory))
                    .separator()
                    .menu("All Commands…", Box::new(CommandPalette))
            },
        )
    }

    fn render_chip(&self, count: usize, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let text = count_text(count);
        let style = ButtonCustomVariant::new(cx)
            .foreground(theme.danger)
            .hover(theme.secondary_hover)
            .active(theme.secondary_active);
        let model = self.model.clone();
        Popover::new("problems-popover")
            .anchor(Anchor::BottomLeft)
            .trigger(
                Button::new("problems-chip")
                    .small()
                    .icon(IconName::CircleAlert)
                    .label(text.clone())
                    .accessibility_label(SharedString::from(text))
                    .custom(style),
            )
            .content(move |_, _, cx| problems_content(&model, cx))
            .into_any_element()
    }
}

/// The popover: every problem's place and full message, with ways to act.
fn problems_content(model: &Entity<WorkspaceModel>, cx: &App) -> AnyElement {
    let groups = problem_lines(&model.read(cx).ws);
    let total: usize = groups.iter().map(|(_, lines)| lines.len()).sum();
    // Name each group whenever more than one collection is open, even if
    // only one of them has problems.
    let several = model.read(cx).ws.collections().len() > 1;
    let theme = cx.theme();
    let (muted, danger) = (theme.muted_foreground, theme.danger);
    let title = if total == 1 {
        "1 file could not be loaded".to_string()
    } else {
        format!("{total} files could not be loaded")
    };
    let mut list = v_flex().gap_3();
    let mut ix = 0usize;
    for (gix, (name, lines)) in groups.into_iter().enumerate() {
        if several {
            list = list.child(
                div()
                    .id(("problem-group", gix))
                    .aria_label(SharedString::from(name.clone()))
                    .test_support()
                    .text_xs()
                    .text_color(muted)
                    .child(name),
            );
        }
        for line in lines {
            let place = line.place();
            let label = SharedString::from(format!("{place} {}", line.message));
            let (open, copy) = (line.abs.clone(), line.abs.clone());
            list = list.child(
                v_flex()
                    .id(("problem", ix))
                    .aria_label(label)
                    .test_support()
                    .gap_1()
                    .child(
                        div()
                            .font_family(theme.mono_font_family.clone())
                            .text_xs()
                            .child(place),
                    )
                    .child(div().text_sm().text_color(danger).child(line.message))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new(("problem-open", ix))
                                    .small()
                                    .label("Open in Editor")
                                    .on_click(move |_, _, cx| cx.open_with_system(&open)),
                            )
                            .child(
                                Button::new(("problem-copy", ix))
                                    .small()
                                    .label("Copy Path")
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy.display().to_string(),
                                        ))
                                    }),
                            ),
                    ),
            );
            ix += 1;
        }
    }
    let reload_model = model.clone();
    v_flex()
        .id("problems-content")
        .w(px(POPOVER_WIDTH))
        .max_h(px(420.))
        .overflow_y_scroll()
        .gap_3()
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_sm()
                .child(title),
        )
        .child(list)
        .child(
            h_flex().justify_end().child(
                Button::new("problems-reload")
                    .small()
                    .ghost()
                    .label("Reload From Disk")
                    .on_click(move |_, _, cx| {
                        reload_model.update(cx, |m, cx| m.reload_all(cx));
                    }),
            ),
        )
        .into_any_element()
}

impl Focusable for SidebarFooter {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SidebarFooter {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count: usize = self
            .model
            .read(cx)
            .ws
            .collections()
            .iter()
            .map(|o| o.collection.problems.len())
            .sum();
        let theme = cx.theme();
        h_flex()
            .id("sidebar-footer")
            .test_support()
            .flex_none()
            .h(px(FOOTER_HEIGHT))
            .px_1p5()
            .gap_1()
            .bg(theme.sidebar)
            .border_t_1()
            .border_r_1()
            .border_color(theme.sidebar_border)
            .track_focus(&self.focus)
            .children((count > 0).then(|| self.render_chip(count, cx)))
            .child(div().flex_1())
            .child(self.render_settings())
    }
}
