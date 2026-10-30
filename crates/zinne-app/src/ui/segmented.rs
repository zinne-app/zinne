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
            .color(theme.background)
            .foreground(theme.foreground)
            .hover(theme.background)
            .active(theme.background)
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
