//! A segmented control: two to five mutually exclusive scopes in one track,
//! the chosen one raised. Content tabs use the underline TabBar instead.

use gpui_kit::base::ObservedElement;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Selectable as _, Sizable as _, h_flex};
use gpui_kit::{
    App, Div, ElementId, InteractiveElement as _, SharedString, Stateful, Styled as _,
    TestSupportExt as _, px,
};

/// The track the segments sit in, with the id `id`.
pub fn segmented(id: impl Into<ElementId>, cx: &App) -> ObservedElement<Stateful<Div>> {
    h_flex()
        .id(id)
        .test_support()
        .flex_none()
        .p(px(2.))
        .gap(px(2.))
        .rounded(cx.theme().radius)
        .bg(cx.theme().secondary)
}

/// The selected segment's fill: lighter than the track in every flavour. In
/// a light theme that's the background; in a dark one the background is
/// darker than the track (and is the dialog's own surface), so it's the
/// raised secondary instead.
pub fn segment_fill(cx: &App) -> gpui_kit::Hsla {
    let theme = cx.theme();
    if theme.mode.is_dark() {
        theme.secondary_active
    } else {
        theme.background
    }
}

/// One segment: raised on the background colour when `selected`, flat and
/// muted otherwise.
pub fn segment(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    cx: &App,
) -> Button {
    let theme = cx.theme();
    let style = if selected {
        ButtonCustomVariant::new(cx)
            .color(segment_fill(cx))
            .foreground(theme.foreground)
            .hover(segment_fill(cx))
            .active(segment_fill(cx))
            .shadow(true)
    } else {
        ButtonCustomVariant::new(cx)
            .foreground(theme.muted_foreground)
            .hover(theme.secondary_hover)
            .active(theme.secondary_active)
    };
    Button::new(id)
        .small()
        .label(label)
        .selected(selected)
        .custom(style)
}
