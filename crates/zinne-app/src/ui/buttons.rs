//! Icon-only buttons. Each one has a tooltip, and the tooltip is also its
//! accessible name.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{IconName, Sizable as _};
use gpui_kit::{
    AnyElement, App, ClickEvent, ElementId, InteractiveElement as _, IntoElement,
    ParentElement as _, Styled as _, TestSupportExt as _, Window, div, px,
};

/// A ghost, extra-small icon button with `tooltip` as its tooltip and name.
pub fn icon_button(id: impl Into<ElementId>, icon: IconName, tooltip: &'static str) -> Button {
    Button::new(id)
        .icon(icon)
        .ghost()
        .xsmall()
        .tooltip(tooltip)
        .accessibility_label(tooltip)
}

/// The delete button of row `ix`, or a spacer of its width on the blank row.
pub fn delete_button(
    id: &'static str,
    ix: usize,
    blank: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    if blank {
        return div().w(px(24.)).flex_none().into_any_element();
    }
    div()
        .id((id, ix))
        .test_support()
        .flex_none()
        .child(icon_button("button", IconName::Close, "Remove Row").on_click(on_click))
        .into_any_element()
}
