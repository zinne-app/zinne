//! The Tests tab (R28): a summary, script failures, `pm.test` results,
//! assert results, then capture results.

use crate::ui::empty::empty_state;
use gpui_kit::component::IconName;
use gpui_kit::component::{ActiveTheme as _, v_flex};
use gpui_kit::{
    AnyElement, App, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, div,
};
use zinne_runner::{
    AssertResult, CaptureResult, FailureKind, Phase, RunResult, ScriptFailure, TestOutcome,
    TestResult,
};
use zinne_workspace::sent_mask::{MASK, SentMask};

/// `2 passed · 1 failed`, over asserts and script tests; skipped tests
/// are not counted.
pub fn summary(asserts: &[AssertResult], tests: &[TestResult]) -> String {
    let passed = asserts.iter().filter(|a| a.passed).count()
        + tests
            .iter()
            .filter(|t| t.outcome == TestOutcome::Passed)
            .count();
    let failed = asserts.iter().filter(|a| !a.passed).count()
        + tests
            .iter()
            .filter(|t| matches!(t.outcome, TestOutcome::Failed(_)))
            .count();
    format!("{passed} passed · {failed} failed")
}

/// How many rows the tab lists: script failures, tests, asserts and captures.
pub fn row_count(result: &RunResult) -> usize {
    result.scripts.failures.len()
        + result.scripts.tests.len()
        + result.asserts.len()
        + result.captures.len()
}

/// `✓ message` or `✗ message`.
pub fn assert_label(a: &AssertResult) -> String {
    format!("{} {}", if a.passed { "✓" } else { "✗" }, a.message)
}

/// `✓ name`, `✗ name — message` or `○ name (skipped)`.
pub fn test_label(t: &TestResult) -> String {
    match &t.outcome {
        TestOutcome::Passed => format!("✓ {}", t.name),
        TestOutcome::Failed(message) => format!("✗ {} — {message}", t.name),
        TestOutcome::Skipped => format!("○ {} (skipped)", t.name),
    }
}

/// `Pre-request script (request) failed: Error: boom`, or
/// `Post-response script (request) timed out after 5 s`. Only the
/// message's first line; the stack lines are shown under it.
pub fn failure_label(f: &ScriptFailure) -> String {
    let phase = match f.phase {
        Phase::Pre => "Pre-request",
        Phase::Post => "Post-response",
    };
    let message = f.message.lines().next().unwrap_or_default();
    match f.kind {
        FailureKind::Error | FailureKind::OutOfMemory => {
            format!("{phase} script ({}) failed: {message}", f.origin)
        }
        FailureKind::Timeout | FailureKind::Cancelled | FailureKind::Skipped => {
            format!("{phase} script ({}) {message}", f.origin)
        }
    }
}

/// `var ← value`, or `var: error`.
pub fn capture_label(c: &CaptureResult) -> String {
    match (&c.value, &c.error) {
        (_, Some(error)) => format!("{}: {error}", c.var),
        (Some(value), None) => format!("{} ← {value}", c.var),
        (None, None) => format!("{} ← (nothing)", c.var),
    }
}

/// A capture row as shown (Ruling T15a): `var ← ••••••` when `secret` (the
/// active environment declares the variable secret), else the label with
/// the run's secret values masked.
pub fn masked_capture_label(c: &CaptureResult, secret: bool, mask: &SentMask) -> String {
    match (&c.value, &c.error) {
        (Some(_), None) if secret => format!("{} ← {MASK}", c.var),
        _ => mask.text(&capture_label(c)),
    }
}

/// `captures` are the capture rows' labels, already masked.
pub fn render(result: &RunResult, captures: &[String], cx: &App) -> AnyElement {
    let theme = cx.theme();
    let (success, danger, muted) = (theme.success, theme.danger, theme.muted_foreground);
    let row = |id: (&'static str, usize), text: String, color: Hsla| {
        let text = SharedString::from(text);
        div()
            .id(id)
            .aria_label(text.clone())
            .test_support()
            .text_color(color)
            .child(text)
    };
    let ok = |passed: bool| if passed { success } else { danger };
    debug_assert_eq!(captures.len(), result.captures.len());
    if row_count(result) == 0 {
        return empty_state(
            "tests-empty",
            IconName::CircleCheck,
            "No tests, asserts or captures",
            None,
            cx,
        );
    }
    let scripts = &result.scripts;
    let summary = SharedString::from(summary(&result.asserts, &scripts.tests));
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
        .children(scripts.failures.iter().enumerate().map(|(ix, f)| {
            let stack: Vec<&str> = f.message.lines().skip(1).collect();
            v_flex()
                .child(row(("script-error", ix), failure_label(f), danger))
                .children(
                    stack
                        .into_iter()
                        .map(|line| div().pl_4().text_color(muted).child(line.to_string())),
                )
        }))
        .children(scripts.tests.iter().enumerate().map(|(ix, t)| {
            let color = match t.outcome {
                TestOutcome::Passed => success,
                TestOutcome::Failed(_) => danger,
                TestOutcome::Skipped => muted,
            };
            row(("test-row", ix), test_label(t), color)
        }))
        .children(
            result
                .asserts
                .iter()
                .enumerate()
                .map(|(ix, a)| row(("assert-row", ix), assert_label(a), ok(a.passed))),
        )
        .children(
            result
                .captures
                .iter()
                .zip(captures)
                .enumerate()
                .map(|(ix, (c, label))| {
                    row(("capture-row", ix), label.clone(), ok(c.error.is_none()))
                }),
        )
        .into_any_element()
}
