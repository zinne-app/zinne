//! The top of a runner tab's left part: the header line, the options, Run
//! and Cancel, the Problems line and the summary.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, App, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, div, px,
};
use zinne_core::collection::LoadProblem;
use zinne_core::run_plan::plan;
use zinne_runner::RunEndReason;
use zinne_workspace::runner::{RunOptions, RunSteps, RunnerState, RunnerTab};
use zinne_workspace::workspace::{TabId, Workspace};

use super::data::DataShown;
use super::{RunnerView, steps_of};

/// The width of the Iterations and Delay (ms) fields.
const NUMBER_FIELD_WIDTH: f32 = 72.;

/// The Iterations field's number: at least 1, and 1 for empty or
/// non-numeric text.
pub(super) fn parse_iterations(text: &str) -> u64 {
    text.trim()
        .parse::<u64>()
        .ok()
        .filter(|&n| n > 0)
        .unwrap_or(1)
}

/// The Delay (ms) field's number: 0 for empty or non-numeric text.
pub(super) fn parse_delay(text: &str) -> u64 {
    text.trim().parse().unwrap_or(0)
}

/// `{f} failed · {p} passed · {t} tests`.
fn counts(steps: &RunSteps) -> String {
    format!(
        "{} failed · {} passed · {} tests",
        steps.failed(),
        steps.passed(),
        steps.tests()
    )
}

/// The summary's lines: while running, the progress and (once a step is
/// in) the counts; when done, the counts with the time, why it stopped
/// early and any environment whose changes were dropped.
fn summary_lines(state: &RunnerState) -> Vec<String> {
    match state {
        RunnerState::Idle => Vec::new(),
        RunnerState::Running { steps, total, .. } => {
            let done = steps.steps().len();
            let mut lines = vec![format!("Running {} of {total}…", (done + 1).min(*total))];
            if done > 0 {
                lines.push(counts(steps));
            }
            lines
        }
        RunnerState::Done { steps, end, .. } => {
            let mut lines = vec![format!(
                "{} · {} ms",
                counts(steps),
                end.elapsed.as_millis()
            )];
            let reason = match &end.reason {
                RunEndReason::Finished => None,
                RunEndReason::Cancelled => {
                    Some(format!("Cancelled after {} requests", steps.steps().len()))
                }
                RunEndReason::StoppedByScript => {
                    Some("Stopped by pm.setNextRequest(null)".to_string())
                }
                RunEndReason::StoppedOnFailure => Some("Stopped on first failure".to_string()),
                RunEndReason::UnknownNext(name) => Some(format!(
                    "setNextRequest: no request named \"{name}\" in this run"
                )),
            };
            lines.extend(reason);
            lines.extend(end.env_dropped.as_ref().map(|env| {
                format!(
                    "Variable changes for \"{env}\" were not kept: the environment no longer exists"
                )
            }));
            lines
        }
    }
}

/// What the left part shows of the active runner tab, read once per frame.
pub(super) struct Shown {
    pub(super) tab: TabId,
    header: String,
    options: RunOptions,
    pub(super) running: bool,
    /// The plan has no requests (only known when not running).
    pub(super) empty: bool,
    pub(super) has_steps: bool,
    skipped: Vec<LoadProblem>,
    summary: Vec<String>,
    /// The chosen data file, if any.
    data: Option<DataShown>,
}

impl Shown {
    /// Run works when nothing runs, the plan has requests and any chosen
    /// data file can be used.
    pub(super) fn run_enabled(&self) -> bool {
        !self.running && !self.empty && self.data.as_ref().is_none_or(|d| d.error.is_none())
    }

    /// Cancel works while a run is going.
    pub(super) fn cancel_enabled(&self) -> bool {
        self.running
    }

    pub(super) fn of(ws: &Workspace, tab: TabId, runner: &RunnerTab) -> Shown {
        let open = ws.tab(tab).and_then(|t| ws.collection(t.collection));
        let name = ws
            .tab(tab)
            .map(|t| t.draft.name.clone())
            .unwrap_or_default();
        let (n, env, skipped, empty) = match &runner.state {
            RunnerState::Running {
                total,
                skipped,
                snapshot,
                ..
            } => (
                *total,
                snapshot.env().map(str::to_string),
                skipped.clone(),
                false,
            ),
            state => {
                let planned = open.map(|o| plan(&o.collection, &runner.folder));
                let n = planned.as_ref().map_or(0, |p| p.requests.len());
                let skipped = match state {
                    RunnerState::Done { skipped, .. } => skipped.clone(),
                    _ => planned.map(|p| p.skipped).unwrap_or_default(),
                };
                (n, open.and_then(|o| o.active_env.clone()), skipped, n == 0)
            }
        };
        let env = env.unwrap_or_else(|| "No environment".to_string());
        Shown {
            tab,
            header: format!("{name} · {n} requests · env: {env}"),
            options: runner.options,
            running: matches!(runner.state, RunnerState::Running { .. }),
            empty,
            has_steps: steps_of(&runner.state).is_some_and(|s| !s.steps().is_empty()),
            skipped,
            summary: summary_lines(&runner.state),
            data: runner.data.as_ref().map(DataShown::of),
        }
    }
}

/// `label` and a small number field after it.
fn number_field(
    label: &'static str,
    id: &'static str,
    state: &gpui_kit::Entity<gpui_kit::component::input::InputState>,
) -> impl IntoElement {
    h_flex().gap_2().child(label).child(
        div()
            .w(px(NUMBER_FIELD_WIDTH))
            .child(Input::new(state).id(id).small().aria_label(label)),
    )
}

impl RunnerView {
    pub(super) fn render_controls(
        &self,
        shown: &Shown,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tab = shown.tab;
        let theme = cx.theme();
        let fg = theme.foreground;
        let options = shown.options;
        v_flex()
            .flex_none()
            .gap_2()
            .p_3()
            .child(
                div()
                    .id("runner-header")
                    .aria_label(SharedString::from(shown.header.clone()))
                    .test_support()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(fg)
                    .truncate()
                    .child(shown.header.clone()),
            )
            .child(
                h_flex()
                    .gap_4()
                    .text_sm()
                    .child(
                        Checkbox::new("runner-keep")
                            .small()
                            .label("Keep variable values")
                            .checked(options.keep_values)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                this.set_options(tab, |o| o.keep_values = *checked, cx)
                            })),
                    )
                    .child(
                        Checkbox::new("runner-stop-on-failure")
                            .small()
                            .label("Stop on first failure")
                            .checked(options.stop_on_failure)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                this.set_options(tab, |o| o.stop_on_failure = *checked, cx)
                            })),
                    ),
            )
            .child(self.render_data(tab, shown.data.as_ref(), cx))
            .child(
                h_flex()
                    .gap_4()
                    .text_sm()
                    .child(number_field(
                        "Iterations",
                        "runner-iterations",
                        &self.iterations,
                    ))
                    .child(number_field("Delay (ms)", "runner-delay", &self.delay)),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("runner-run")
                            .primary()
                            .small()
                            .icon(IconName::Play)
                            .label("Run")
                            .disabled(!shown.run_enabled())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.focus.focus(window, cx);
                                this.model.update(cx, |m, cx| m.run_collection(tab, cx));
                            })),
                    )
                    .child(
                        Button::new("runner-cancel")
                            .small()
                            .label("Cancel")
                            .disabled(!shown.cancel_enabled())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.model
                                    .update(cx, |m, cx| m.cancel_collection_run(tab, cx));
                            })),
                    ),
            )
    }

    /// `Skipped {n} files with errors`, unfolding to each file and its error.
    pub(super) fn render_problems(
        &self,
        shown: &Shown,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if shown.skipped.is_empty() {
            return None;
        }
        let open = self.views.get(&shown.tab).is_some_and(|v| v.problems_open);
        let theme = cx.theme();
        let (warning, muted) = (theme.warning, theme.muted_foreground);
        let text: SharedString =
            format!("Skipped {} files with errors", shown.skipped.len()).into();
        let list = open.then(|| {
            shown.skipped.iter().enumerate().map(move |(ix, p)| {
                let line: SharedString = format!("{}: {}", p.path.as_str(), p.error).into();
                div()
                    .id(("runner-problem", ix))
                    .aria_label(line.clone())
                    .test_support()
                    .pl_5()
                    .text_xs()
                    .text_color(muted)
                    .truncate()
                    .child(line)
            })
        });
        Some(
            v_flex()
                .flex_none()
                .px_3()
                .pb_2()
                .text_sm()
                .child(
                    h_flex()
                        .id("runner-problems")
                        .aria_label(text.clone())
                        .aria_expanded(open)
                        .test_support()
                        .gap_1()
                        .cursor_pointer()
                        .text_color(warning)
                        .child(
                            Icon::new(if open {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .xsmall(),
                        )
                        .child(Icon::new(IconName::TriangleAlert).xsmall())
                        .child(text)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_problems(cx))),
                )
                .children(list.into_iter().flatten())
                .into_any_element(),
        )
    }

    pub(super) fn render_summary(&self, shown: &Shown, cx: &App) -> Option<AnyElement> {
        if shown.summary.is_empty() {
            return None;
        }
        let theme = cx.theme();
        Some(
            v_flex()
                .id("runner-summary")
                .aria_label(SharedString::from(shown.summary.join("\n")))
                .test_support()
                .flex_none()
                .px_3()
                .py_1p5()
                .border_t_1()
                .border_color(theme.border)
                .text_sm()
                .children(
                    shown
                        .summary
                        .iter()
                        .map(|line| div().child(SharedString::from(line.clone()))),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use zinne_core::collection::RelPath;
    use zinne_core::model::Method;
    use zinne_http::HttpError;
    use zinne_runner::{RunError, RunResult};
    use zinne_workspace::runner::{RunStep, RunSummary};
    use zinne_workspace::sent_mask::SentMask;

    use super::*;

    fn failed_step(index: usize) -> RunStep {
        RunStep {
            index,
            location: RelPath::from("a.toml"),
            name: "A".to_string(),
            method: Method::default(),
            result: Arc::new(RunResult {
                unresolved: Vec::new(),
                sent: None,
                response: Err(RunError::Http(HttpError::Timeout)),
                asserts: Vec::new(),
                captures: Vec::new(),
                scripts: Default::default(),
                runtime_ops: Vec::new(),
                secret_values: Vec::new(),
                next_request: None,
            }),
            mask: Arc::new(SentMask::default()),
            passed: false,
            body_dropped: false,
            iteration: 0,
            ended_iteration: None,
        }
    }

    fn done(reason: RunEndReason, steps: usize, env_dropped: Option<&str>) -> Vec<String> {
        let mut run_steps = RunSteps::default();
        for ix in 0..steps {
            run_steps.push(failed_step(ix));
        }
        summary_lines(&RunnerState::Done {
            steps: run_steps,
            skipped: Vec::new(),
            end: RunSummary {
                reason,
                elapsed: Duration::from_millis(42),
                env_dropped: env_dropped.map(str::to_string),
            },
        })
    }

    #[test]
    fn finished_has_only_the_counts() {
        assert_eq!(
            done(RunEndReason::Finished, 2, None),
            ["2 failed · 0 passed · 0 tests · 42 ms"]
        );
    }

    #[test]
    fn reason_lines_are_verbatim() {
        let reason = |r| done(r, 3, None).pop().unwrap();
        assert_eq!(
            reason(RunEndReason::Cancelled),
            "Cancelled after 3 requests"
        );
        assert_eq!(
            reason(RunEndReason::StoppedByScript),
            "Stopped by pm.setNextRequest(null)"
        );
        assert_eq!(
            reason(RunEndReason::StoppedOnFailure),
            "Stopped on first failure"
        );
        assert_eq!(
            reason(RunEndReason::UnknownNext("Login".to_string())),
            "setNextRequest: no request named \"Login\" in this run"
        );
    }

    #[test]
    fn env_dropped_line_comes_last() {
        assert_eq!(
            done(RunEndReason::StoppedOnFailure, 1, Some("staging")),
            [
                "1 failed · 0 passed · 0 tests · 42 ms",
                "Stopped on first failure",
                "Variable changes for \"staging\" were not kept: the environment no longer exists",
            ]
        );
    }

    #[test]
    fn idle_has_no_summary() {
        assert!(summary_lines(&RunnerState::Idle).is_empty());
    }
}
