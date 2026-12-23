//! How a request is recognised at a glance: its method as coloured text, its
//! status as a filled badge. The two shapes keep them apart where hues are
//! close.

use gpui_kit::base::ObservedElement;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    App, Div, FontWeight, Hsla, InteractiveElement as _, ParentElement as _, SharedString,
    Stateful, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, div, px,
};

use crate::theme::zinne_colors;

/// The colour of `method`, from the theme's `zinne` block: each method has
/// a hue no status uses. Custom ones are muted. Without the block, the
/// semantic colours.
pub fn method_color(method: &str, cx: &App) -> Hsla {
    if let Some(c) = zinne_colors(cx) {
        return match method {
            "GET" => c.method_get,
            "POST" => c.method_post,
            "PUT" => c.method_put,
            "PATCH" => c.method_patch,
            "DELETE" => c.method_delete,
            // The colour of a switched connection, which no method has.
            "WS" | "GRPC" => c.status_3xx,
            _ => c.method_other,
        };
    }
    let theme = cx.theme();
    match method {
        "GET" => theme.success,
        "POST" => theme.warning,
        "PUT" => theme.info,
        "PATCH" => theme.primary,
        "DELETE" => theme.danger,
        "WS" | "GRPC" => theme.info,
        _ => theme.muted_foreground,
    }
}

/// The colour of a status class: 1xx and 2xx green, 3xx teal, 4xx yellow, 5xx red
/// from the theme's `zinne` block, or the semantic colours without it. Below
/// 100 it is a gRPC status: 0 is green, any other red.
pub fn status_color(status: u16, cx: &App) -> Hsla {
    if let Some(c) = zinne_colors(cx) {
        return match status {
            0 | 100..=299 => c.status_2xx,
            300..=399 => c.status_3xx,
            400..=499 => c.status_4xx,
            _ => c.status_5xx,
        };
    }
    let theme = cx.theme();
    match status {
        0 | 100..=299 => theme.success,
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
    let fill = status_color(status, cx);
    filled(text.into(), fill, on_fill(fill, cx))
}

/// A send that got no response.
pub fn status_badge_failed(cx: &App) -> ObservedElement<Stateful<Div>> {
    let theme = cx.theme();
    filled("Failed".into(), theme.secondary, theme.foreground)
}

/// The WCAG contrast ratio of two colours, 1 to 21.
pub fn contrast(a: Hsla, b: Hsla) -> f32 {
    fn luminance(c: Hsla) -> f32 {
        let c = c.to_rgb();
        let lin = |v: f32| {
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
    }
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// The text colour for a `fill`: the theme's background or foreground,
/// whichever stands out more. Latte's mid-tone fills need the dark text.
pub fn on_fill(fill: Hsla, cx: &App) -> Hsla {
    let theme = cx.theme();
    let (light, dark) = (theme.background, theme.foreground);
    if contrast(light, fill) >= contrast(dark, fill) {
        light
    } else {
        dark
    }
}
