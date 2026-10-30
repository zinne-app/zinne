//! How a request is recognised at a glance: its method as coloured text, its
//! status as a filled badge. The two shapes keep them apart where hues are
//! close.

use gpui_kit::base::ObservedElement;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    App, Div, FontWeight, Hsla, InteractiveElement as _, ParentElement as _, SharedString,
    Stateful, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, div, px,
};

/// The colour of `method`; custom ones are muted.
pub fn method_color(method: &str, cx: &App) -> Hsla {
    let theme = cx.theme();
    match method {
        "GET" => theme.success,
        "POST" => theme.warning,
        "PUT" => theme.info,
        "PATCH" => theme.primary,
        "DELETE" => theme.danger,
        _ => theme.muted_foreground,
    }
}

/// The colour of a status class.
pub fn status_color(status: u16, cx: &App) -> Hsla {
    let theme = cx.theme();
    match status {
        200..=299 => theme.success,
        300..=399 => theme.accent,
        400..=499 => theme.warning,
        _ => theme.danger,
    }
}

/// `method` in bold mono, in a column at least 42px wide so the usual names
/// line up; a longer one (`OPTIONS`) widens it rather than overlap. Its id is
/// `method-badge` and its label the method.
pub fn method_badge(method: impl Into<SharedString>, cx: &App) -> ObservedElement<Stateful<Div>> {
    let method = method.into();
    div()
        .id("method-badge")
        .aria_label(method.clone())
        .test_support()
        .flex_none()
        .min_w(px(42.))
        .text_xs()
        .font_family(cx.theme().mono_font_family.clone())
        .font_weight(FontWeight::BOLD)
        .text_color(method_color(&method, cx))
        .child(method)
}

fn filled(text: SharedString, bg: Hsla, fg: Hsla) -> ObservedElement<Stateful<Div>> {
    div()
        .id("status-badge")
        .aria_label(text.clone())
        .test_support()
        .flex_none()
        .px(px(7.))
        .py(px(1.))
        .rounded(px(4.))
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .bg(bg)
        .text_color(fg)
        .child(text)
}

/// `text` (e.g. `200 OK`) on a fill in `status`'s colour.
pub fn status_badge(
    status: u16,
    text: impl Into<SharedString>,
    cx: &App,
) -> ObservedElement<Stateful<Div>> {
    filled(text.into(), status_color(status, cx), cx.theme().background)
}

/// A send that got no response.
pub fn status_badge_failed(cx: &App) -> ObservedElement<Stateful<Div>> {
    let theme = cx.theme();
    filled("Failed".into(), theme.secondary, theme.foreground)
}
