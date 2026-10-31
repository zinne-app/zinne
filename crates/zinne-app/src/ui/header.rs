//! The two heading styles: a section header inside a panel, and a panel
//! header over a whole panel. Both use the same small uppercase type.

use gpui_kit::base::ObservedElement;
use gpui_kit::component::{ActiveTheme as _, h_flex};
use gpui_kit::{
    App, Div, ElementId, FontWeight, InteractiveElement as _, ParentElement as _, SharedString,
    Stateful, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, div, px,
};

fn heading(
    id: impl Into<ElementId>,
    title: SharedString,
    cx: &App,
) -> ObservedElement<Stateful<Div>> {
    h_flex()
        .id(id)
        .aria_label(title.clone())
        .test_support()
        .justify_between()
        .gap_2()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        // On the title only: a menu opened from the header's buttons would
        // take the weight too.
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font_weight(FontWeight::SEMIBOLD)
                .child(SharedString::from(title.to_uppercase())),
        )
}

/// A section's title, with `meta` (e.g. `Inherited from auth`) on the right
/// in normal case. Its label is the title as written.
pub fn section_header(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    meta: Option<SharedString>,
    cx: &App,
) -> ObservedElement<Stateful<Div>> {
    heading(id, title.into(), cx)
        .pt_2()
        .pb_1()
        .children(meta.map(|m| div().child(m)))
}

/// A panel's 28px title bar. Callers add their icon buttons as children; they
/// sit on the right.
pub fn panel_header(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    cx: &App,
) -> ObservedElement<Stateful<Div>> {
    heading(id, title.into(), cx)
        .flex_none()
        .h(px(28.))
        .pl_2p5()
        .pr_1p5()
}
