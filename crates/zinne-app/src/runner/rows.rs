//! A runner tab's result rows: one per step, then, under a failed step that
//! is unfolded, one per failed test, assert and script failure. Every row is
//! one `list_row` high, so the list can stay a `uniform_list`.

use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex};
use gpui_kit::{
    AnyElement, App, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, div, px,
};
use zinne_core::collection::RelPath;
use zinne_http::HttpError;
use zinne_runner::{IterationStop, RunError, RunResult, TestOutcome};
use zinne_workspace::runner::RunStep;

use super::RunnerView;
use crate::model::parent_of;
use crate::response::tests_tab::{assert_label, failure_label, test_label};
use crate::ui::badge::{method_badge, status_badge};
use crate::ui::list_row::{ROW_HEIGHT, list_row};

/// The width of the fold chevron's slot, kept on every row so they line up.
const CHEVRON_SLOT: f32 = 16.;

/// The short name of why a step got no response.
pub(super) fn error_kind(e: &RunError) -> &'static str {
    match e {
        RunError::Prepare(_) => "Prepare",
        RunError::Auth(_) => "Auth",
        RunError::Http(HttpError::Timeout) => "Timeout",
        RunError::Http(HttpError::Tls(_)) => "TLS",
        RunError::Http(HttpError::Cancelled) => "Cancelled",
        RunError::Http(HttpError::InvalidRequest(_)) => "Prepare",
        RunError::Http(HttpError::Connect(_) | HttpError::Io(_) | HttpError::TooManyRedirects) => {
            "Connect"
        }
        RunError::NoWebSocket { .. } => "Refused",
        RunError::Grpc(_) => "gRPC",
    }
}

/// `{passed}/{total}` over the step's script tests and asserts; `None`
/// when it has neither.
fn tests_count(r: &RunResult) -> Option<(usize, usize)> {
    let total = r.asserts.len() + r.scripts.tests.len();
    let passed = r.asserts.iter().filter(|a| a.passed).count()
        + r.scripts
            .tests
            .iter()
            .filter(|t| t.outcome == TestOutcome::Passed)
            .count();
    (total > 0).then_some((passed, total))
}

/// The step's folder relative to the run folder, as `users/`; `None` when
/// the request is directly in the run folder.
pub(super) fn subfolder(location: &RelPath, folder: &RelPath) -> Option<String> {
    let parent = parent_of(location);
    if &parent == folder {
        return None;
    }
    let rel = if folder.is_root() {
        parent.as_str()
    } else {
        parent
            .as_str()
            .strip_prefix(folder.as_str())
            .and_then(|rest| rest.strip_prefix('/'))
            .unwrap_or(parent.as_str())
    };
    Some(format!("{rel}/"))
}

/// What the step's unfolded row lists: each script failure, failed test and
/// failed assert, masked with the step's own mask.
pub(super) fn failure_lines(step: &RunStep) -> Vec<String> {
    let r = &step.result;
    let failures = r.scripts.failures.iter().map(failure_label);
    let tests = r
        .scripts
        .tests
        .iter()
        .filter(|t| matches!(t.outcome, TestOutcome::Failed(_)))
        .map(test_label);
    let asserts = r.asserts.iter().filter(|a| !a.passed).map(assert_label);
    failures
        .chain(tests)
        .chain(asserts)
        .map(|line| step.mask.text(&line))
        .collect()
}

/// How many lines [`failure_lines`] gives, without building them.
pub(super) fn failure_count(step: &RunStep) -> usize {
    let r = &step.result;
    r.scripts.failures.len()
        + r.scripts
            .tests
            .iter()
            .filter(|t| matches!(t.outcome, TestOutcome::Failed(_)))
            .count()
        + r.asserts.iter().filter(|a| !a.passed).count()
}

/// The row's accessible label: everything it shows, in order, e.g.
/// `Passed · GET · List users · users/ · 200 · 12 ms · 1/1 tests`.
pub(super) fn row_label(step: &RunStep, folder: &RelPath) -> String {
    let r = &step.result;
    let mut parts = vec![
        if step.passed { "Passed" } else { "Failed" }.to_string(),
        step.method.as_str().to_string(),
        step.name.clone(),
    ];
    parts.extend(subfolder(&step.location, folder));
    match &r.response {
        Ok(resp) => {
            parts.push(resp.status.to_string());
            parts.push(format!("{} ms", resp.elapsed.as_millis()));
        }
        Err(e) => parts.push(error_kind(e).to_string()),
    }
    if let Some((passed, total)) = tests_count(r) {
        parts.push(format!("{passed}/{total} tests"));
    }
    if !r.unresolved.is_empty() {
        parts.push(format!("Unresolved: {}", r.unresolved.join(", ")));
    }
    parts.join(" · ")
}

/// Step `ix`'s row. `fold` is `Some(unfolded)` for a step with failure
/// lines, which gets a chevron that folds them.
pub(super) fn step_row(
    step: &RunStep,
    ix: usize,
    folder: &RelPath,
    selected: bool,
    fold: Option<bool>,
    cx: &mut Context<RunnerView>,
) -> AnyElement {
    let theme = cx.theme();
    let (muted, success, danger, warning) = (
        theme.muted_foreground,
        theme.success,
        theme.danger,
        theme.warning,
    );
    let r = &step.result;
    let chevron = match fold {
        Some(open) => div()
            .id(("runner-row-toggle", ix))
            .aria_label(if open { "Fold" } else { "Unfold" })
            .test_support()
            .flex_none()
            .w(px(CHEVRON_SLOT))
            .cursor_pointer()
            .child(
                Icon::new(if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .xsmall()
                .text_color(muted),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_fold(ix, cx);
            }))
            .into_any_element(),
        None => div().flex_none().w(px(CHEVRON_SLOT)).into_any_element(),
    };
    let (icon, icon_color) = if step.passed {
        (IconName::CircleCheck, success)
    } else {
        (IconName::CircleX, danger)
    };
    let outcome: AnyElement = match &r.response {
        Ok(resp) => status_badge(resp.status, resp.status.to_string(), cx).into_any_element(),
        Err(e) => div()
            .flex_none()
            .text_xs()
            .text_color(danger)
            .child(error_kind(e))
            .into_any_element(),
    };
    let time = r
        .response
        .as_ref()
        .ok()
        .map(|resp| format!("{} ms", resp.elapsed.as_millis()));
    let small_muted = |text: String| div().flex_none().text_xs().text_color(muted).child(text);
    list_row(("runner-row", ix), selected, cx)
        .aria_label(SharedString::from(row_label(step, folder)))
        .w_full()
        .text_sm()
        .cursor_pointer()
        .on_click(cx.listener(move |this, _, window, cx| this.select(ix, window, cx)))
        .child(chevron)
        .child(Icon::new(icon).small().text_color(icon_color))
        .child(method_badge(step.method.as_str().to_string(), cx))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .child(SharedString::from(step.name.clone())),
        )
        .children(subfolder(&step.location, folder).map(small_muted))
        .child(div().flex_1())
        .children((!r.unresolved.is_empty()).then(|| {
            div()
                .flex_none()
                .px(px(5.))
                .rounded(px(4.))
                .border_1()
                .border_color(warning)
                .text_xs()
                .text_color(warning)
                .child(format!("Unresolved: {}", r.unresolved.join(", ")))
        }))
        .child(outcome)
        .children(time.map(small_muted))
        .children(tests_count(r).map(|(passed, total)| small_muted(format!("{passed}/{total}"))))
        .into_any_element()
}

/// Failure line `line` of step `ix`, under its row. Its id is
/// `runner-detail-{ix}-{line}`.
pub(super) fn detail_row(ix: usize, line: usize, text: String, cx: &App) -> AnyElement {
    let danger = cx.theme().danger;
    let text = SharedString::from(text);
    list_row(
        SharedString::from(format!("runner-detail-{ix}-{line}")),
        false,
        cx,
    )
    .aria_label(text.clone())
    .w_full()
    .pl(px(CHEVRON_SLOT + 28.))
    .text_xs()
    .text_color(danger)
    .child(
        div()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .child(text),
    )
    .into_any_element()
}

/// The header row's text: `Iteration {k}` (1-based) and, when a script
/// ended the iteration, why.
pub(super) fn iteration_label(iteration: usize, stop: Option<&IterationStop>) -> String {
    let k = iteration + 1;
    match stop {
        None => format!("Iteration {k}"),
        Some(IterationStop::ByScript) => {
            format!("Iteration {k} · stopped by pm.setNextRequest(null)")
        }
        Some(IterationStop::UnknownNext(name)) => {
            format!("Iteration {k} · setNextRequest: no request named \"{name}\" in this run")
        }
    }
}

/// The header over iteration `iteration` (0-based), before its first step.
/// One list row high, but plain: no hover, no click, never selected. Its id
/// is `("runner-iteration", iteration)`.
pub(super) fn iteration_row(
    iteration: usize,
    stop: Option<&IterationStop>,
    data: Option<&str>,
    cx: &App,
) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let mut text = iteration_label(iteration, stop);
    if let Some(data) = data {
        text.push_str(" · ");
        text.push_str(data);
    }
    let text = SharedString::from(text);
    h_flex()
        .id(("runner-iteration", iteration))
        .aria_label(text.clone())
        .test_support()
        .flex_none()
        .w_full()
        .h(px(ROW_HEIGHT))
        // The same side padding as `list_row`; the text sits at the bottom
        // so the row keeps its height and has room above.
        .px_2()
        .pb_1()
        .items_end()
        .whitespace_nowrap()
        .overflow_hidden()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(muted)
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .child(text),
        )
        .into_any_element()
}
