//! The Tests tab: assert results, capture results and a summary.

use gpui_kit::component::{ActiveTheme as _, v_flex};
use gpui_kit::{
    AnyElement, App, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, div,
};
use rc_runner::{AssertResult, CaptureResult, RunResult};

/// `2 passed · 1 failed`.
pub fn summary(asserts: &[AssertResult]) -> String {
    let passed = asserts.iter().filter(|a| a.passed).count();
    format!("{passed} passed · {} failed", asserts.len() - passed)
}

/// `✓ message` or `✗ message`.
pub fn assert_label(a: &AssertResult) -> String {
    format!("{} {}", if a.passed { "✓" } else { "✗" }, a.message)
}

/// `var ← value`, or `var: error`.
pub fn capture_label(c: &CaptureResult) -> String {
    match (&c.value, &c.error) {
        (_, Some(error)) => format!("{}: {error}", c.var),
        (Some(value), None) => format!("{} ← {value}", c.var),
        (None, None) => format!("{} ← (nothing)", c.var),
    }
}

pub fn render(result: &RunResult, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let (success, danger, muted) = (theme.success, theme.danger, theme.muted_foreground);
    let row = |id: (&'static str, usize), text: String, ok: bool| {
        let text = SharedString::from(text);
        div()
            .id(id)
            .aria_label(text.clone())
            .test_support()
            .text_color(if ok { success } else { danger })
            .child(text)
    };
    if result.asserts.is_empty() && result.captures.is_empty() {
        return div()
            .id("tests-empty")
            .text_color(muted)
            .child("No asserts or captures")
            .into_any_element();
    }
    let summary = SharedString::from(summary(&result.asserts));
    v_flex()
        .id("tests")
        .gap_1()
        .text_sm()
        .child(
            div()
                .id("tests-summary")
                .aria_label(summary.clone())
                .test_support()
                .pb_1()
                .child(summary),
        )
        .children(
            result
                .asserts
                .iter()
                .enumerate()
                .map(|(ix, a)| row(("assert-row", ix), assert_label(a), a.passed)),
        )
        .children(
            result
                .captures
                .iter()
                .enumerate()
                .map(|(ix, c)| row(("capture-row", ix), capture_label(c), c.error.is_none())),
        )
        .into_any_element()
}
