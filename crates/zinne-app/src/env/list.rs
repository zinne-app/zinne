//! The Environments dialog's left pane: `Collection`, a separator, then the
//! environments in order, with a dot on the active one and a ⋯ on the
//! selected or hovered environment. `＋ New Environment` is pinned below the
//! scrolling rows.

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Context, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, div, prelude::FluentBuilder as _, px,
};
use zinne_workspace::env_edit::VarScope;

use crate::env::editor::EnvEditor;
use crate::ui::buttons::icon_button;
use crate::ui::list_row::list_row;

/// The list's key context.
pub const CONTEXT: &str = "EnvList";

/// A row of the list as shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvListRow {
    pub scope: VarScope,
    /// The collection's active environment (the dot).
    pub active: bool,
    /// Its variables are the ones on the right.
    pub selected: bool,
}

impl EnvEditor {
    /// The list's rows, top to bottom.
    pub fn list_rows(&self, cx: &App) -> Vec<EnvListRow> {
        let active = self
            .model
            .read(cx)
            .ws
            .collection(self.c)
            .and_then(|o| o.active_env.as_deref());
        self.scopes
            .iter()
            .enumerate()
            .map(|(ix, scope)| EnvListRow {
                scope: scope.clone(),
                active: matches!(scope, VarScope::Environment(e) if Some(e.as_str()) == active),
                selected: ix == self.scope,
            })
            .collect()
    }

    pub(super) fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (border, muted, hover) = (theme.border, theme.muted_foreground, theme.secondary);
        let (bg, fg) = (theme.sidebar, theme.sidebar_foreground);
        let mut rows: Vec<AnyElement> = Vec::new();
        for (ix, row) in self.list_rows(cx).into_iter().enumerate() {
            rows.push(self.render_list_row(ix, row, cx));
            if ix == 0 {
                rows.push(div().h(px(1.)).mx_1().my_1().bg(border).into_any_element());
            }
        }
        if self.scopes.len() == 1 {
            rows.push(
                div()
                    .id("env-list-empty")
                    .aria_label("No environments yet")
                    .test_support()
                    .px_2()
                    .py_1()
                    .text_sm()
                    .italic()
                    .text_color(muted)
                    .child("No environments yet")
                    .into_any_element(),
            );
        }
        let add = h_flex()
            .id("env-add-env")
            .aria_label("New Environment")
            .test_support()
            .flex_none()
            .h(px(32.))
            .px_3()
            .gap_1p5()
            .border_t_1()
            .border_color(border)
            .text_sm()
            .cursor_pointer()
            .hover(move |s| s.bg(hover.opacity(0.55)))
            .child(Icon::new(IconName::Plus).small().text_color(muted))
            .child("New Environment");
        v_flex()
            .id("env-list")
            .key_context(CONTEXT)
            .aria_label("Environments")
            .test_support()
            .track_focus(&self.list_focus)
            .w(px(200.))
            .flex_none()
            .h_full()
            .bg(bg)
            .text_color(fg)
            .border_r_1()
            .border_color(border)
            .child(
                v_flex()
                    .id("env-list-rows")
                    .flex_1()
                    .min_h_0()
                    .py_1()
                    .overflow_y_scroll()
                    .children(rows),
            )
            .child(add)
    }

    fn render_list_row(&self, ix: usize, row: EnvListRow, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let name: SharedString = match &row.scope {
            VarScope::Collection => "Collection".into(),
            VarScope::Environment(env) => env.clone().into(),
        };
        let is_env = matches!(row.scope, VarScope::Environment(_));
        let label_color = if row.selected {
            theme.sidebar_accent_foreground
        } else {
            theme.sidebar_foreground
        };
        let dot = div()
            .size(px(7.))
            .flex_none()
            .rounded_full()
            .when(row.active, |el| el.bg(theme.success));
        let more = (is_env && (row.selected || self.hovered == Some(ix))).then(|| {
            div()
                .id(("env-row-more", ix))
                .aria_label("Environment Actions")
                .test_support()
                .flex_none()
                .child(icon_button(
                    "more",
                    IconName::Ellipsis,
                    "Environment Actions",
                ))
        });
        list_row(("env-row", ix), row.selected, cx)
            .aria_label(name.clone())
            .w_full()
            .when(is_env, |el| {
                let name = name.clone();
                el.tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx))
            })
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered || this.hovered == Some(ix) {
                    this.hovered = hovered.then_some(ix);
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    if let Some(scope) = this.scopes.get(ix).cloned()
                        && this.select(&scope, window, cx)
                    {
                        this.list_focus.focus(window, cx);
                    }
                }),
            )
            .child(dot)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .text_color(label_color)
                    .text_ellipsis()
                    .child(name),
            )
            .children(more)
            .into_any_element()
    }
}
