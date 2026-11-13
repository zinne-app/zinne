//! The top of a runner tab's left part: the header line, the options, Run
//! and Cancel, the Problems line and the summary.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, ClickEvent, Context, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, div, prelude::FluentBuilder as _, px, relative,
};
use zinne_core::collection::{LoadProblem, RelPath};
use zinne_core::run_plan::plan;
use zinne_core::vars::VarContext;
use zinne_runner::RunEndReason;
use zinne_workspace::runner::{RunOptions, RunStep, RunSteps, RunnerState, RunnerTab};
use zinne_workspace::workspace::{TabId, Workspace};

use super::data::DataShown;
use super::{RunnerView, run_iterations, steps_of};
use crate::ui::segmented::{segment, segmented};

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

/// ` · {n} iterations` when there is more than one, else nothing.
fn iterations_suffix(iterations: usize) -> String {
    if iterations > 1 {
        format!(" · {iterations} iterations")
    } else {
        String::new()
    }
}

/// `{folder} · {n} requests · env: {env}`, with the iterations suffix.
fn header_line(name: &str, requests: usize, env: &str, iterations: usize) -> String {
    format!(
        "{name} · {requests} requests · env: {env}{}",
        iterations_suffix(iterations)
    )
}

/// Whether `step` was its iteration's last, the way the run decides it: a
/// script ended the iteration, or the step is the plan's `last` request
/// and asked for no jump.
fn ends_iteration(step: &RunStep, last: Option<&RelPath>) -> bool {
    step.ended_iteration.is_some()
        || (step.result.next_request.is_none() && last == Some(&step.location))
}

/// The progress line: `Running {i} of {m}…`, where `i` is the steps run so
/// far plus the one in flight, capped at the plan's `m` (`setNextRequest`
/// can repeat requests). With more than one iteration, `i` counts within
/// the current iteration and the line starts `Iteration {k} of {n} · `;
/// `last` is the plan's last request, used to tell an iteration is over.
fn running_line(
    steps: &[RunStep],
    total: usize,
    iterations: usize,
    last: Option<&RelPath>,
) -> String {
    if iterations <= 1 {
        return format!("Running {} of {total}…", (steps.len() + 1).min(total));
    }
    let (iteration, done) = match steps.last() {
        None => (0, 0),
        Some(step) => {
            let done = steps
                .iter()
                .rev()
                .take_while(|s| s.iteration == step.iteration)
                .count();
            if ends_iteration(step, last) && step.iteration + 1 < iterations {
                (step.iteration + 1, 0)
            } else {
                (step.iteration, done)
            }
        }
    };
    format!(
        "Iteration {} of {iterations} · Running {} of {total}…",
        iteration + 1,
        (done + 1).min(total)
    )
}

/// The summary's lines: while running, the progress and (once a step is
/// in) the counts; when done, the counts with the time, why it stopped
/// early and any environment whose changes were dropped.
fn summary_lines(state: &RunnerState) -> Vec<String> {
    match state {
        RunnerState::Idle => Vec::new(),
        RunnerState::Running {
            steps,
            total,
            snapshot,
            ..
        } => {
            let iterations = run_iterations(state).unwrap_or(1);
            let mut lines = vec![running_line(
                steps.steps(),
                *total,
                iterations,
                snapshot.last_request(),
            )];
            if !steps.steps().is_empty() {
                lines.push(counts(steps));
            }
            lines
        }
        RunnerState::Done { steps, end, .. } => {
            let mut lines = vec![format!(
                "{} · {} ms{}",
                counts(steps),
                end.elapsed.as_millis(),
                iterations_suffix(end.iterations)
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

/// The pass/fail bar's height.
const BAR_HEIGHT: f32 = 6.;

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
    /// Steps so far that failed, and that passed.
    failed: usize,
    passed: usize,
    /// The run has ended.
    done: bool,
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
        // A running run's own count; otherwise the live options.
        let iterations = match &runner.state {
            RunnerState::Running { .. } => run_iterations(&runner.state),
            _ => None,
        }
        .unwrap_or_else(|| runner.options.iterations.max(1));
        let vars =
            open.map(|o| VarContext::new(&o.collection, o.active_env.as_deref(), &o.runtime));
        Shown {
            tab,
            header: header_line(&name, n, &env, iterations),
            options: runner.options,
            running: matches!(runner.state, RunnerState::Running { .. }),
            empty,
            has_steps: steps_of(&runner.state).is_some_and(|s| !s.steps().is_empty()),
            skipped,
            summary: summary_lines(&runner.state),
            failed: steps_of(&runner.state).map_or(0, RunSteps::failed),
            passed: steps_of(&runner.state).map_or(0, RunSteps::passed),
            done: matches!(runner.state, RunnerState::Done { .. }),
            data: runner
                .data
                .as_ref()
                .map(|d| DataShown::of(d, vars.as_ref())),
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
    /// The Run and Cancel buttons, and, once the tab has results, the button
    /// that folds or unfolds the setup.
    fn render_run_buttons(&self, shown: &Shown, open: bool, cx: &mut Context<Self>) -> AnyElement {
        let tab = shown.tab;
        h_flex()
            .flex_none()
            .gap_2()
            .when(shown.has_steps, |row| {
                row.child(
                    Button::new("runner-edit")
                        .small()
                        .ghost()
                        .label(if open { "Hide Setup" } else { "Edit Run" })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.views.entry(tab).or_default().setup_open = Some(!open);
                            cx.notify();
                        })),
                )
            })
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
            )
            .into_any_element()
    }

    /// The setup: the run's header line, options, data file, iterations and
    /// delay, and the buttons. Folded (`open` false), one line: what will
    /// run, and the buttons.
    pub(super) fn render_controls(
        &self,
        shown: &Shown,
        open: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tab = shown.tab;
        let theme = cx.theme();
        let fg = theme.foreground;
        let options = shown.options;
        if !open {
            let mut line = shown.header.clone();
            if let Some(data) = &shown.data {
                line.push_str(" · ");
                line.push_str(data.name());
            }
            return h_flex()
                .flex_none()
                .gap_2()
                .px_3()
                .py_2()
                .child(
                    h_flex()
                        .id("runner-setup-line")
                        .aria_label(SharedString::from(line))
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .text_sm()
                        .text_color(fg)
                        .child(
                            div()
                                .id("runner-header")
                                .aria_label(SharedString::from(shown.header.clone()))
                                .test_support()
                                .min_w_0()
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate()
                                .child(shown.header.clone()),
                        )
                        .children(shown.data.as_ref().map(|data| {
                            div()
                                .flex_none()
                                .text_color(cx.theme().muted_foreground)
                                .child(format!("· {}", data.name()))
                        })),
                )
                .child(self.render_run_buttons(shown, open, cx))
                .into_any_element();
        }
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
            .child(self.render_run_buttons(shown, open, cx))
            .into_any_element()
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

    /// The summary lines, the first one coloured by how the run went; then,
    /// once there are results, a passed/failed bar and the All/Failed filter.
    pub(super) fn render_summary(
        &self,
        shown: &Shown,
        failed_only: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if shown.summary.is_empty() {
            return None;
        }
        let tab = shown.tab;
        let pick = |failed_only: bool| {
            cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                this.views.entry(tab).or_default().failed_only = failed_only;
                // The dock follows the list.
                this.sync(cx);
                cx.notify();
            })
        };
        let (pick_all, pick_failed) = (pick(false), pick(true));
        let theme = cx.theme();
        let (first_color, first_weight) = if shown.failed > 0 {
            (theme.danger, FontWeight::SEMIBOLD)
        } else if shown.done {
            (theme.success, FontWeight::NORMAL)
        } else {
            (theme.foreground, FontWeight::NORMAL)
        };
        let (failed, passed) = (shown.failed, shown.passed);
        let total = failed + passed;
        let bar = (total > 0).then(|| {
            let share = |n: usize| relative(n as f32 / total as f32);
            h_flex()
                .id("runner-bar")
                .aria_label(SharedString::from(format!(
                    "{failed} failed, {passed} passed"
                )))
                .test_support()
                .h(px(BAR_HEIGHT))
                .w_full()
                .rounded(px(BAR_HEIGHT / 2.))
                .overflow_hidden()
                .bg(theme.secondary)
                .child(div().h_full().w(share(passed)).bg(theme.success))
                .child(div().h_full().w(share(failed)).bg(theme.danger))
        });
        let filter = (total > 0).then(|| {
            segmented("runner-filter", cx)
                .child(
                    segment(
                        "runner-filter-all",
                        format!("All {total}"),
                        !failed_only,
                        cx,
                    )
                    .on_click(pick_all),
                )
                .child(
                    segment(
                        "runner-filter-failed",
                        format!("Failed {failed}"),
                        failed_only,
                        cx,
                    )
                    .on_click(pick_failed),
                )
        });
        let mut lines = shown.summary.iter();
        let first = lines.next().cloned().unwrap_or_default();
        Some(
            v_flex()
                .flex_none()
                .gap_1p5()
                .px_3()
                .py_1p5()
                .border_t_1()
                .border_color(theme.border)
                .text_sm()
                .child(
                    v_flex()
                        .id("runner-summary")
                        .aria_label(SharedString::from(shown.summary.join("\n")))
                        .test_support()
                        .child(
                            div()
                                .text_color(first_color)
                                .font_weight(first_weight)
                                .child(SharedString::from(first)),
                        )
                        .children(lines.map(|line| div().child(SharedString::from(line.clone())))),
                )
                .children(bar)
                .children(filter.map(|f| h_flex().child(f)))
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
    use zinne_runner::{IterationStop, NextRequest, RunError, RunResult};
    use zinne_workspace::runner::{RunStep, RunSummary};
    use zinne_workspace::sent_mask::SentMask;

    use super::*;

    fn failed_step(index: usize) -> RunStep {
        step_in(index, 0, None)
    }

    fn step_in(index: usize, iteration: usize, ended: Option<IterationStop>) -> RunStep {
        step_at(index, iteration, "a", None, ended)
    }

    /// A step of request `{name}.toml`; `jump` is what it asked
    /// `setNextRequest` for.
    fn step_at(
        index: usize,
        iteration: usize,
        name: &str,
        jump: Option<&str>,
        ended: Option<IterationStop>,
    ) -> RunStep {
        RunStep {
            index,
            location: RelPath::from(format!("{name}.toml").as_str()),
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
                next_request: jump.map(|n| NextRequest::Name(n.to_string())),
            }),
            mask: Arc::new(SentMask::default()),
            passed: false,
            body_dropped: false,
            iteration,
            ended_iteration: ended,
        }
    }

    fn done(reason: RunEndReason, steps: usize, env_dropped: Option<&str>) -> Vec<String> {
        done_with(reason, steps, env_dropped, 1)
    }

    fn done_with(
        reason: RunEndReason,
        steps: usize,
        env_dropped: Option<&str>,
        iterations: usize,
    ) -> Vec<String> {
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
                iterations,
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

    #[test]
    fn header_suffix_only_for_more_than_one_iteration() {
        assert_eq!(
            header_line("users", 2, "local", 3),
            "users · 2 requests · env: local · 3 iterations"
        );
        assert_eq!(
            header_line("users", 2, "local", 1),
            "users · 2 requests · env: local"
        );
    }

    #[test]
    fn running_line_counts_within_the_iteration() {
        let line = |steps: &[RunStep], total, iterations, last: &str| {
            let last = RelPath::from(format!("{last}.toml").as_str());
            running_line(steps, total, iterations, Some(&last))
        };
        let a = |ix, it| step_at(ix, it, "a", None, None);
        let b = |ix, it| step_at(ix, it, "b", None, None);
        // One iteration: the existing copy.
        assert_eq!(line(&[], 2, 1, "b"), "Running 1 of 2…");
        assert_eq!(line(&[a(0, 0)], 2, 1, "b"), "Running 2 of 2…");
        assert_eq!(line(&[], 2, 3, "b"), "Iteration 1 of 3 · Running 1 of 2…");
        assert_eq!(
            line(&[a(0, 0)], 2, 3, "b"),
            "Iteration 1 of 3 · Running 2 of 2…"
        );
        // Iteration 1 done: iteration 2, step 1 of 2.
        assert_eq!(
            line(&[a(0, 0), b(1, 0)], 2, 3, "b"),
            "Iteration 2 of 3 · Running 1 of 2…"
        );
        assert_eq!(
            line(&[a(0, 0), b(1, 0), a(2, 1)], 2, 3, "b"),
            "Iteration 2 of 3 · Running 2 of 2…"
        );
        // A script ended iteration 1 after its first step.
        let stopped = [step_in(0, 0, Some(IterationStop::ByScript))];
        assert_eq!(
            line(&stopped, 2, 3, "b"),
            "Iteration 2 of 3 · Running 1 of 2…"
        );
        // The last iteration's last step is in: it stays there.
        assert_eq!(
            line(&[a(0, 1), b(1, 1)], 2, 2, "b"),
            "Iteration 2 of 2 · Running 2 of 2…"
        );
    }

    #[test]
    fn running_line_follows_jumps() {
        let line = |steps: &[RunStep]| {
            let last = RelPath::from("c.toml");
            running_line(steps, 3, 2, Some(&last))
        };
        // A, B, C with A → setNextRequest("C"): iteration 1 is A, C.
        let a_to_c = step_at(0, 0, "a", Some("C"), None);
        assert_eq!(
            line(std::slice::from_ref(&a_to_c)),
            "Iteration 1 of 2 · Running 2 of 3…"
        );
        let c = step_at(1, 0, "c", None, None);
        assert_eq!(line(&[a_to_c, c]), "Iteration 2 of 2 · Running 1 of 3…");
        // C → setNextRequest("A") once: iteration 1 goes on with A again.
        let steps = [
            step_at(0, 0, "a", None, None),
            step_at(1, 0, "b", None, None),
            step_at(2, 0, "c", Some("A"), None),
        ];
        assert_eq!(line(&steps), "Iteration 1 of 2 · Running 3 of 3…");
        let mut more = steps.to_vec();
        more.push(step_at(3, 0, "a", None, None));
        // More steps than the plan: `i` stays at `m`.
        assert_eq!(line(&more), "Iteration 1 of 2 · Running 3 of 3…");
        more.push(step_at(4, 0, "b", None, None));
        more.push(step_at(5, 0, "c", None, None));
        assert_eq!(line(&more), "Iteration 2 of 2 · Running 1 of 3…");
    }

    #[test]
    fn finished_summary_names_the_iterations() {
        assert_eq!(
            done_with(RunEndReason::Finished, 6, None, 3),
            ["6 failed · 0 passed · 0 tests · 42 ms · 3 iterations"]
        );
        assert_eq!(
            done_with(RunEndReason::Finished, 2, None, 1),
            ["2 failed · 0 passed · 0 tests · 42 ms"]
        );
    }

    #[test]
    fn items_failed_only() {
        use crate::runner::{Item, items_for};
        let mut pass0 = step_in(0, 0, None);
        pass0.passed = true;
        let fail1 = step_in(1, 0, None);
        let mut pass2 = step_in(2, 1, None);
        pass2.passed = true;
        let steps = vec![pass0, fail1, pass2];
        let details = super::super::rows::failure_count(&steps[1]);
        let mut want = vec![
            Item::Iteration {
                iteration: 0,
                first: 0,
            },
            Item::Step(1),
        ];
        want.extend((0..details).map(|line| Item::Detail(1, line)));
        assert_eq!(items_for(&steps, true, None, true), want);
        // All steps without the filter.
        let all = items_for(&steps, true, None, false);
        assert_eq!(all.iter().filter(|i| matches!(i, Item::Step(_))).count(), 3);
    }
}
