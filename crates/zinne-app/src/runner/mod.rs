//! The runner tab (§4.2): on the left its header, options, Run and Cancel,
//! the Problems line, the summary and the result list; on the right a
//! detached response dock with the selected step. The shell keeps one
//! `RunnerView` and shows it for whichever runner tab is active; what each
//! tab's view remembers (selection, folded rows) is kept per tab.

mod header;
mod rows;

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use gpui_kit::component::{ActiveTheme as _, IconName, h_resizable, resizable_panel, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Render, ScrollStrategy,
    Styled as _, Subscription, TestSupportExt as _, UniformListScrollHandle, Window, div, px,
    uniform_list,
};
use zinne_workspace::commands::CommandId;
use zinne_workspace::runner::{RunOptions, RunSteps, RunnerState, RunnerTab};
use zinne_workspace::workspace::{TabId, Workspace};

use crate::model::WorkspaceModel;
use crate::response::ResponseDock;
use crate::ui::empty::{EmptyHint, empty_state};
use header::Shown;
use rows::{detail_row, failure_count, failure_lines, step_row};

/// The left part's starting width; the split is resizable.
const LEFT_WIDTH: f32 = 440.;

/// One line of the result list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Item {
    /// The row of step `.0`.
    Step(usize),
    /// Failure line `.1` of step `.0`.
    Detail(usize, usize),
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

impl RunnerView {
    pub fn new(model: Entity<WorkspaceModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let dock = cx.new(|cx| ResponseDock::detached(model.clone(), window, cx));
        let subscriptions = vec![cx.observe(&model, |this, _, cx| {
            this.sync(cx);
            cx.notify();
        })];
        let mut view = RunnerView {
            model,
            dock,
            focus: cx.focus_handle(),
            views: HashMap::new(),
            items: Vec::new(),
            _subscriptions: subscriptions,
        };
        view.sync(cx);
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
        if let RunnerState::Running { run_id, .. } = runner.state
            && view.run != Some(run_id)
        {
            view.run = Some(run_id);
            view.selected = None;
            view.folded.clear();
            view.followed = 0;
        }
        let shown = steps_of(&runner.state).and_then(|steps| {
            let steps = steps.steps();
            let ix = view
                .selected
                .filter(|&ix| ix < steps.len())
                .or(steps.len().checked_sub(1))?;
            let step = &steps[ix];
            Some((step.result.clone(), step.mask.clone(), step.body_dropped))
        });
        self.dock.update(cx, |dock, cx| dock.show(shown, cx));
    }

    /// The step the dock shows for the active tab, if any.
    fn shown_step(&self, cx: &App) -> Option<usize> {
        let (tab, runner) = active_runner(&self.model.read(cx).ws)?;
        let len = steps_of(&runner.state)?.steps().len();
        let selected = self.views.get(&tab).and_then(|v| v.selected);
        selected.filter(|&ix| ix < len).or(len.checked_sub(1))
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

    /// The list's lines for the active tab: each step, and under a failed
    /// one that isn't folded, its failure lines.
    fn list_items(&self, cx: &App) -> Vec<Item> {
        let ws = &self.model.read(cx).ws;
        let Some((tab, runner)) = active_runner(ws) else {
            return Vec::new();
        };
        let Some(steps) = steps_of(&runner.state) else {
            return Vec::new();
        };
        let folded = self.views.get(&tab).map(|v| &v.folded);
        let mut items = Vec::with_capacity(steps.steps().len());
        for (ix, step) in steps.steps().iter().enumerate() {
            items.push(Item::Step(ix));
            if folded.is_some_and(|f| f.contains(&ix)) {
                continue;
            }
            items.extend((0..failure_count(step)).map(|line| Item::Detail(ix, line)));
        }
        items
    }

    fn render_item(&self, item: Item, cx: &mut Context<Self>) -> AnyElement {
        let ws = &self.model.read(cx).ws;
        let Some((tab, runner)) = active_runner(ws) else {
            return div().into_any_element();
        };
        let Some(step) = steps_of(&runner.state).and_then(|s| s.steps().get(item_step(item)))
        else {
            return div().into_any_element();
        };
        let step = step.clone();
        let folder = runner.folder.clone();
        match item {
            Item::Step(ix) => {
                let fold = (failure_count(&step) > 0)
                    .then(|| !self.views.get(&tab).is_some_and(|v| v.folded.contains(&ix)));
                let selected = self.shown_step(cx) == Some(ix);
                step_row(&step, ix, &folder, selected, fold, cx)
            }
            Item::Detail(ix, line) => {
                let text = failure_lines(&step)
                    .into_iter()
                    .nth(line)
                    .unwrap_or_default();
                detail_row(ix, line, text, cx)
            }
        }
    }

    fn render_list(&self, shown: &Shown, cx: &mut Context<Self>) -> AnyElement {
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

fn item_step(item: Item) -> usize {
    match item {
        Item::Step(ix) | Item::Detail(ix, _) => ix,
    }
}

impl Focusable for RunnerView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for RunnerView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
        let theme = cx.theme();
        let border = theme.border;
        let left = v_flex()
            .size_full()
            .border_r_1()
            .border_color(border)
            .child(self.render_controls(&shown, cx))
            .children(self.render_problems(&shown, cx))
            .children(self.render_summary(&shown, cx))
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
