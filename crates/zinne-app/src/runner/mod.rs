//! The runner tab (§4.2): on the left its header, options, Run and Cancel,
//! the Problems line, the summary and the result list; on the right a
//! detached response dock with the selected step. The shell keeps one
//! `RunnerView` and shows it for whichever runner tab is active; what each
//! tab's view remembers (selection, folded rows) is kept per tab.

mod data;
mod header;
mod rows;

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, IconName, h_resizable, resizable_panel, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Render, ScrollStrategy,
    Styled as _, Subscription, TestSupportExt as _, UniformListScrollHandle, Window, div, px,
    uniform_list,
};
use zinne_core::data_file::DataFile;
use zinne_core::vars::VarContext;
use zinne_workspace::commands::CommandId;
use zinne_workspace::runner::{RunOptions, RunStep, RunSteps, RunnerState, RunnerTab};
use zinne_workspace::workspace::{TabId, Workspace};

use crate::model::WorkspaceModel;
use crate::response::ResponseDock;
use crate::ui::empty::{EmptyHint, empty_state};
use data::data_hint;
use header::{Shown, parse_delay, parse_iterations};
use rows::{detail_row, failure_count, failure_lines, iteration_row, step_row};

/// The left part's starting width; the split is resizable.
const LEFT_WIDTH: f32 = 440.;

/// One line of the result list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Item {
    /// The header over iteration `iteration` (0-based), whose first step
    /// is `first`.
    Iteration { iteration: usize, first: usize },
    /// The row of step `.0`.
    Step(usize),
    /// Failure line `.1` of step `.0`.
    Detail(usize, usize),
}

/// The step the dock shows: the pinned one, else the newest; with
/// `failed_only`, only a failed step (a pinned step the filter hides counts as
/// unpinned).
fn shown_index(steps: &[RunStep], selected: Option<usize>, failed_only: bool) -> Option<usize> {
    let shown = |ix: usize| !failed_only || !steps[ix].passed;
    selected
        .filter(|&ix| ix < steps.len() && shown(ix))
        .or_else(|| (0..steps.len()).rev().find(|&ix| shown(ix)))
}

/// The list's lines for `steps`: each step, and under a failed one that isn't
/// `folded`, its failure lines; with `grouped`, a header before each
/// iteration. With `failed_only`, only failed steps, and only the headers of
/// iterations that have one. A header's `first` is always the iteration's
/// first step in `steps`, kept or not.
fn items_for(
    steps: &[RunStep],
    grouped: bool,
    folded: Option<&HashSet<usize>>,
    failed_only: bool,
) -> Vec<Item> {
    let mut items = Vec::with_capacity(steps.len());
    // The current iteration, its first step, and whether its header is out.
    let mut iteration: Option<(usize, usize, bool)> = None;
    for (ix, step) in steps.iter().enumerate() {
        if iteration.is_none_or(|(n, _, _)| n != step.iteration) {
            iteration = Some((step.iteration, ix, false));
        }
        if failed_only && step.passed {
            continue;
        }
        if let Some((n, first, shown)) = iteration.as_mut()
            && grouped
            && !*shown
        {
            *shown = true;
            items.push(Item::Iteration {
                iteration: *n,
                first: *first,
            });
        }
        items.push(Item::Step(ix));
        if folded.is_some_and(|f| f.contains(&ix)) {
            continue;
        }
        items.extend((0..failure_count(step)).map(|line| Item::Detail(ix, line)));
    }
    items
}

/// What the view remembers of one runner tab while it is open.
#[derive(Default)]
struct TabView {
    /// The step the dock shows; `None` follows the newest.
    selected: Option<usize>,
    /// Failed steps whose failure lines are folded away.
    folded: HashSet<usize>,
    /// The run these belong to: a new run clears them.
    run: Option<u64>,
    problems_open: bool,
    /// The list shows failed steps only.
    failed_only: bool,
    /// The setup form was unfolded at the last frame.
    was_open: bool,
    /// The data file the current run used and its secret columns, taken when
    /// the run started, so its results keep their labels whatever is chosen
    /// later.
    run_data: Option<(Arc<DataFile>, Vec<String>)>,
    /// The setup form is unfolded (`Some(true)`) or folded by hand; `None`
    /// unfolds it until the tab has results, then folds it.
    setup_open: Option<bool>,
    /// The data file's preview is unfolded.
    preview_open: bool,
    scroll: UniformListScrollHandle,
    /// The list's length when it last scrolled to the newest step.
    followed: usize,
}

pub struct RunnerView {
    model: Entity<WorkspaceModel>,
    dock: Entity<ResponseDock>,
    focus: FocusHandle,
    views: HashMap<TabId, TabView>,
    /// The active tab's list lines, as last rendered.
    items: Vec<Item>,
    /// The Iterations and Delay (ms) fields, shared by every runner tab.
    iterations: Entity<InputState>,
    delay: Entity<InputState>,
    /// The tab whose options the two fields show.
    fields_tab: Option<TabId>,
    _subscriptions: Vec<Subscription>,
}

/// The active tab, when it is a runner tab.
fn active_runner(ws: &Workspace) -> Option<(TabId, &RunnerTab)> {
    let tab = ws.active_tab()?;
    Some((tab, ws.runner(tab)?))
}

fn steps_of(state: &RunnerState) -> Option<&RunSteps> {
    match state {
        RunnerState::Idle => None,
        RunnerState::Running { steps, .. } | RunnerState::Done { steps, .. } => Some(steps),
    }
}

/// How many iterations the run has: taken at Run, so later option changes
/// don't count. `None` before the first run.
fn run_iterations(state: &RunnerState) -> Option<usize> {
    let n = match state {
        RunnerState::Idle => return None,
        RunnerState::Running { snapshot, .. } => snapshot.options().iterations,
        RunnerState::Done { end, .. } => end.iterations,
    };
    Some(n.max(1))
}

impl RunnerView {
    pub fn new(model: Entity<WorkspaceModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let dock = cx.new(|cx| ResponseDock::detached(model.clone(), window, cx));
        let iterations = cx.new(|cx| InputState::new(window, cx));
        let delay = cx.new(|cx| InputState::new(window, cx));
        let subscriptions = vec![
            cx.observe_in(&model, window, |this, _, window, cx| {
                this.sync(cx);
                this.sync_fields(window, cx);
                cx.notify();
            }),
            cx.subscribe_in(&iterations, window, |this, field, event, window, cx| {
                this.on_field_event(field, event, window, cx)
            }),
            cx.subscribe_in(&delay, window, |this, field, event, window, cx| {
                this.on_field_event(field, event, window, cx)
            }),
        ];
        let mut view = RunnerView {
            model,
            dock,
            focus: cx.focus_handle(),
            views: HashMap::new(),
            items: Vec::new(),
            iterations,
            delay,
            fields_tab: None,
            _subscriptions: subscriptions,
        };
        view.sync(cx);
        view.sync_fields(window, cx);
        view
    }

    /// The step detail.
    pub fn dock(&self) -> &Entity<ResponseDock> {
        &self.dock
    }

    /// Whether **▶ Run** and **Cancel** are enabled for the active runner
    /// tab, as rendered. (The buttons don't expose their disabled state to
    /// accessibility, so tests read it here.)
    pub fn buttons_enabled(&self, cx: &App) -> Option<(bool, bool)> {
        let ws = &self.model.read(cx).ws;
        let (tab, runner) = active_runner(ws)?;
        let shown = Shown::of(ws, tab, runner);
        Some((shown.run_enabled(), shown.cancel_enabled()))
    }

    /// Forget closed tabs, start over on a new run, and hand the dock the
    /// selected (or newest) step of the active runner tab.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let ws = &self.model.read(cx).ws;
        self.views.retain(|t, _| ws.runner(*t).is_some());
        let Some((tab, runner)) = active_runner(ws) else {
            return;
        };
        let view = self.views.entry(tab).or_default();
        if let RunnerState::Running {
            run_id, snapshot, ..
        } = &runner.state
            && view.run != Some(*run_id)
        {
            view.run = Some(*run_id);
            view.selected = None;
            view.folded.clear();
            view.followed = 0;
            view.run_data = snapshot.data().map(|file| {
                let open = ws.tab(tab).and_then(|t| ws.collection(t.collection));
                let secret = open
                    .map(|o| {
                        let vars = VarContext::new(&o.collection, snapshot.env(), &o.runtime);
                        file.columns
                            .iter()
                            .filter(|c| vars.is_secret(c))
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default();
                (Arc::clone(file), secret)
            });
        }
        let failed_only = view.failed_only;
        let shown = steps_of(&runner.state).and_then(|steps| {
            let steps = steps.steps();
            let ix = shown_index(steps, view.selected, failed_only)?;
            let step = &steps[ix];
            Some((step.result.clone(), step.mask.clone(), step.body_dropped))
        });
        self.dock.update(cx, |dock, cx| dock.show(shown, cx));
    }

    /// The step the dock shows for the active tab, if any.
    fn shown_step(&self, cx: &App) -> Option<usize> {
        let (tab, runner) = active_runner(&self.model.read(cx).ws)?;
        let steps = steps_of(&runner.state)?.steps();
        let view = self.views.get(&tab);
        shown_index(
            steps,
            view.and_then(|v| v.selected),
            view.is_some_and(|v| v.failed_only),
        )
    }

    fn active_view(&mut self, cx: &App) -> Option<&mut TabView> {
        let tab = self.model.read(cx).ws.active_tab()?;
        self.views.get_mut(&tab)
    }

    /// Pin the dock to step `ix`.
    fn select(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.active_view(cx) {
            view.selected = Some(ix);
        }
        self.focus.focus(window, cx);
        self.sync(cx);
        cx.notify();
    }

    fn toggle_fold(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(view) = self.active_view(cx)
            && !view.folded.remove(&ix)
        {
            view.folded.insert(ix);
        }
        cx.notify();
    }

    fn toggle_problems(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = self.active_view(cx) {
            view.problems_open = !view.problems_open;
        }
        cx.notify();
    }

    fn set_options(&mut self, tab: TabId, edit: impl FnOnce(&mut RunOptions), cx: &mut App) {
        self.model.update(cx, |m, cx| {
            if let Some(mut options) = m.ws.runner(tab).map(|r| r.options) {
                edit(&mut options);
                m.ws.set_run_options(tab, options);
                cx.notify();
            }
        });
    }

    /// Show the active runner tab's iterations and delay in the two fields:
    /// all over on a tab switch, otherwise only where the text doesn't
    /// already stand for the stored number (so typing is left alone).
    fn sync_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((tab, options)) =
            active_runner(&self.model.read(cx).ws).map(|(t, r)| (t, r.options))
        else {
            return;
        };
        let switched = self.fields_tab != Some(tab);
        self.fields_tab = Some(tab);
        let fields = [
            (
                &self.iterations,
                options.iterations as u64,
                parse_iterations as fn(&str) -> u64,
            ),
            (&self.delay, options.delay_ms, parse_delay),
        ];
        for (field, value, parse) in fields {
            field.update(cx, |s, cx| {
                if switched || parse(&s.value()) != value {
                    s.set_value(value.to_string(), window, cx);
                }
            });
        }
    }

    /// Typing in a field stores its number for the tab it shows (empty or
    /// non-numeric text stores the minimum); leaving it shows that number.
    fn on_field_event(
        &mut self,
        field: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.fields_tab else {
            return;
        };
        match event {
            InputEvent::Change => {
                let text = field.read(cx).value();
                if field == &self.iterations {
                    let iterations = parse_iterations(&text) as usize;
                    self.set_options(tab, |o| o.iterations = iterations, cx);
                } else {
                    let delay_ms = parse_delay(&text);
                    self.set_options(tab, |o| o.delay_ms = delay_ms, cx);
                }
            }
            InputEvent::Blur => {
                // Show the stored number again, in this field only (the
                // other one may be getting the caret).
                let Some(options) = active_runner(&self.model.read(cx).ws).map(|(_, r)| r.options)
                else {
                    return;
                };
                let stored = if field == &self.iterations {
                    options.iterations as u64
                } else {
                    options.delay_ms
                }
                .to_string();
                field.update(cx, |s, cx| {
                    if s.value() != stored {
                        s.set_value(stored, window, cx);
                    }
                });
            }
            _ => {}
        }
    }

    /// The list's lines for the active tab: each step, and under a failed
    /// one that isn't folded, its failure lines. With more than one
    /// iteration, a header comes before each iteration's first step.
    fn list_items(&self, cx: &App) -> Vec<Item> {
        let ws = &self.model.read(cx).ws;
        let Some((tab, runner)) = active_runner(ws) else {
            return Vec::new();
        };
        let Some(steps) = steps_of(&runner.state) else {
            return Vec::new();
        };
        let view = self.views.get(&tab);
        let grouped = run_iterations(&runner.state).is_some_and(|n| n > 1);
        items_for(
            steps.steps(),
            grouped,
            view.map(|v| &v.folded),
            view.is_some_and(|v| v.failed_only),
        )
    }

    fn render_item(&self, item: Item, cx: &mut Context<Self>) -> AnyElement {
        let ws = &self.model.read(cx).ws;
        let Some((tab, runner)) = active_runner(ws) else {
            return div().into_any_element();
        };
        let Some(steps) = steps_of(&runner.state).map(RunSteps::steps) else {
            return div().into_any_element();
        };
        let folder = runner.folder.clone();
        match item {
            Item::Iteration { iteration, first } => {
                // Why the iteration ended early, if a script ended it.
                let stop = steps
                    .get(first..)
                    .unwrap_or_default()
                    .iter()
                    .take_while(|s| s.iteration == iteration)
                    .find_map(|s| s.ended_iteration.clone());
                let hint = self
                    .views
                    .get(&tab)
                    .and_then(|v| v.run_data.as_ref())
                    .and_then(|(file, secret)| data_hint(file, iteration, secret));
                iteration_row(iteration, stop.as_ref(), hint.as_deref(), cx)
            }
            Item::Step(ix) => {
                let Some(step) = steps.get(ix).cloned() else {
                    return div().into_any_element();
                };
                let fold = (failure_count(&step) > 0)
                    .then(|| !self.views.get(&tab).is_some_and(|v| v.folded.contains(&ix)));
                let selected = self.shown_step(cx) == Some(ix);
                step_row(&step, ix, &folder, selected, fold, cx)
            }
            Item::Detail(ix, line) => {
                let text = steps
                    .get(ix)
                    .and_then(|step| failure_lines(step).into_iter().nth(line))
                    .unwrap_or_default();
                detail_row(ix, line, text, cx)
            }
        }
    }

    fn render_list(&self, shown: &Shown, cx: &mut Context<Self>) -> AnyElement {
        if shown.has_steps && self.items.is_empty() {
            // The Failed filter, with nothing failed.
            return empty_state(
                "runner-no-failures",
                IconName::CircleCheck,
                "No failed requests",
                None,
                cx,
            );
        }
        if !shown.has_steps {
            if shown.running {
                return div().into_any_element();
            }
            if shown.empty {
                return empty_state(
                    "runner-empty",
                    IconName::Inbox,
                    "No requests in this folder",
                    None,
                    cx,
                );
            }
            return empty_state(
                "runner-idle",
                IconName::Play,
                "Not run yet",
                Some(EmptyHint::Key {
                    before: "Press",
                    command: CommandId::Send,
                    after: " to run",
                }),
                cx,
            );
        }
        let scroll = self
            .views
            .get(&shown.tab)
            .map(|v| v.scroll.clone())
            .unwrap_or_default();
        uniform_list(
            "runner-rows",
            self.items.len(),
            cx.processor(|this, range: Range<usize>, _, cx| {
                range
                    .filter_map(|ix| this.items.get(ix).copied())
                    .map(|item| this.render_item(item, cx))
                    .collect()
            }),
        )
        .track_scroll(&scroll)
        .size_full()
        .into_any_element()
    }
}

impl Focusable for RunnerView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for RunnerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = {
            let ws = &self.model.read(cx).ws;
            active_runner(ws).map(|(tab, runner)| Shown::of(ws, tab, runner))
        };
        let Some(shown) = shown else {
            return div().id("runner-view").into_any_element();
        };
        self.items = self.list_items(cx);
        // While following the newest step, keep it in view as steps land.
        let len = self.items.len();
        let view = self.views.entry(shown.tab).or_default();
        if view.selected.is_none() && len > view.followed {
            view.scroll.scroll_to_item(len - 1, ScrollStrategy::Nearest);
        }
        view.followed = len;
        let failed_only = view.failed_only;
        let setup_open = view.setup_open.unwrap_or(!shown.has_steps);
        let folding = view.was_open && !setup_open;
        view.was_open = setup_open;
        // A field that folds away must not keep the focus: the runner's keys
        // (Escape to cancel) and the shell's would stop working.
        if folding
            && (self
                .iterations
                .focus_handle(cx)
                .contains_focused(window, cx)
                || self.delay.focus_handle(cx).contains_focused(window, cx))
        {
            self.focus.focus(window, cx);
        }
        let theme = cx.theme();
        let border = theme.border;
        let left = v_flex()
            .size_full()
            .border_r_1()
            .border_color(border)
            .child(self.render_controls(&shown, setup_open, cx))
            .children(self.render_problems(&shown, cx))
            .children(self.render_summary(&shown, failed_only, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .border_t_1()
                    .border_color(border)
                    .child(self.render_list(&shown, cx)),
            );
        // Escape cancels a run as on a request tab: the `RequestTab` key
        // context carries Cancel's binding.
        div()
            .id("runner-view")
            .key_context("RequestTab")
            .track_focus(&self.focus)
            .size_full()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if !this.focus.contains_focused(window, cx) {
                        this.focus.focus(window, cx);
                    }
                }),
            )
            .child(
                h_resizable("runner-split")
                    .child(resizable_panel().size(px(LEFT_WIDTH)).child(left))
                    .child(
                        resizable_panel().child(
                            div()
                                .id("runner-dock")
                                .test_support()
                                .size_full()
                                .child(self.dock.clone()),
                        ),
                    ),
            )
            .into_any_element()
    }
}
