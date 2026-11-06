//! The one list row: the sidebar tree, both history lists, the sync list and
//! the recent collections. One height, one hover, one selection.

use gpui_kit::base::ObservedElement;
use gpui_kit::component::{ActiveTheme as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Div, ElementId, InteractiveElement as _, ParentElement as _, Stateful, Styled as _,
    TestSupportExt as _, div, px,
};

/// The height of every list row.
pub const ROW_HEIGHT: f32 = 26.;

/// A [`ROW_HEIGHT`] row. Hover tints an unselected row; a selected one keeps the
/// surface colour and a 2px accent bar (id `row-accent`) on its left edge.
pub fn list_row(
    id: impl Into<ElementId>,
    selected: bool,
    cx: &App,
) -> ObservedElement<Stateful<Div>> {
    let theme = cx.theme();
    let (surface, accent) = (theme.secondary, theme.primary);
    h_flex()
        .id(id)
        .test_support()
        .relative()
        .flex_none()
        .h(px(ROW_HEIGHT))
        .px_2()
        .gap_1p5()
        .whitespace_nowrap()
        .overflow_hidden()
        .when(!selected, |el| {
            el.hover(move |s| s.bg(surface.opacity(0.55)))
        })
        .when(selected, |el| {
            el.bg(surface).child(
                div()
                    .id("row-accent")
                    .test_support()
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(px(2.))
                    .bg(accent),
            )
        })
}
