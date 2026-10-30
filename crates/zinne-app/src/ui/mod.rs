//! The building blocks every panel shares, so the same thing looks the same
//! everywhere: badges, headings, list rows, dialog pieces, empty states and
//! buttons.

pub mod badge;
pub mod buttons;
pub mod dialog;
pub mod empty;
pub mod header;
pub mod list_row;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{App, Div, ParentElement as _, SharedString, Styled as _, div, px};

/// A count next to a tab's name, e.g. `2` or `2/2`. On the active tab it
/// takes a tint of the accent.
pub fn count_pill(n: impl Into<SharedString>, active: bool, cx: &App) -> Div {
    let theme = cx.theme();
    let (bg, fg) = if active {
        (theme.primary.opacity(0.25), theme.foreground)
    } else {
        (theme.secondary, theme.muted_foreground)
    };
    div()
        .ml_1()
        .px(px(6.))
        .rounded_full()
        .text_xs()
        .bg(bg)
        .text_color(fg)
        .child(n.into())
}
