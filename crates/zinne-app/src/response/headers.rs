//! The Headers tab: one row per response header, repeated names included.

use crate::ui::empty::empty_state;
use gpui_kit::component::IconName;
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, div, px,
};

pub fn render(headers: &[(String, String)], cx: &App) -> AnyElement {
    if headers.is_empty() {
        return empty_state("headers-empty", IconName::Inbox, "No headers", None, cx);
    }
    let muted = cx.theme().muted_foreground;
    v_flex()
        .id("headers")
        .gap_1()
        .text_sm()
        .children(headers.iter().enumerate().map(|(ix, (name, value))| {
            h_flex()
                .id(("header-row", ix))
                .aria_label(SharedString::from(format!("{name}: {value}")))
                .test_support()
                .gap_2()
                .items_start()
                .child(
                    div()
                        .w(px(180.))
                        .flex_none()
                        .overflow_hidden()
                        .text_color(muted)
                        .child(name.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family(cx.theme().mono_font_family.clone())
                        .child(value.clone()),
                )
        }))
        .into_any_element()
}
