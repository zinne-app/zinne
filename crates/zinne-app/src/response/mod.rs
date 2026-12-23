//! The response dock for the active tab: a status line, then the Body,
//! Headers, Tests, Timeline, Console and History tabs over the tab's last result.

pub mod body_view;
pub mod console;
pub mod headers;
pub mod history_tab;
pub mod messages;
pub mod selection;
pub mod tests_tab;
pub mod timeline;

use gpui_kit::component::IconName;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::button::Button;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tab::{Tab as DockTabItem, TabBar as DockTabBar};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, TestSupportExt as _, Window,
    div, prelude::FluentBuilder as _,
};
use zinne_runner::{RunResult, TestOutcome, TokenStatus, token_generation};
use zinne_workspace::body::status_line;
use zinne_workspace::commands::CommandId;
use zinne_workspace::history::SessionSend;
use zinne_workspace::sent_mask::SentMask;
use zinne_workspace::settings::DockSide;
use zinne_workspace::websocket::{WsStatus, stays_open};
use zinne_workspace::workspace::{RunState, TabId};

use crate::actions::ToggleDockSide;
use crate::model::WorkspaceModel;
use crate::ui::TabTitle;
use crate::ui::badge::{status_badge, status_color};
use crate::ui::buttons::icon_button;
use crate::ui::empty::{EmptyHint, empty_state};
use body_view::BodyView;
use console::ConsoleView;
use history_tab::{HistoryList, format_time};
use messages::MessagesView;

/// How often the elapsed time of a running request is redrawn.
const TICK: Duration = Duration::from_millis(100);

/// What a run in flight shows while its OAuth 2.0 browser sign-in is under
/// way (spec §4.2).
pub const WAITING_FOR_SIGN_IN: &str = "Waiting for sign-in in your browser…";

/// The copy shown in place of a body the runner no longer keeps (§5.5a).
pub const BODY_NOT_KEPT: &str = "Body not kept: this run keeps the newest 200 MB of responses. The sidebar's Recent list has a copy (up to 1 MB).";

/// Whether the dock follows the active request tab, or shows what it is
/// given (a runner step).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DockMode {
    Docked,
    Detached,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DockTab {
    /// What went over a WebSocket or an event stream.
    Messages,
    Body,
    Headers,
    Tests,
    Timeline,
    Console,
    History,
}

impl DockTab {
    pub const ALL: [DockTab; 6] = [
        DockTab::Body,
        DockTab::Headers,
        DockTab::Tests,
        DockTab::Timeline,
        DockTab::Console,
        DockTab::History,
    ];

    /// The tabs of a WebSocket request that connected.
    pub const WEBSOCKET: [DockTab; 6] = [
        DockTab::Messages,
        DockTab::Headers,
        DockTab::Tests,
        DockTab::Timeline,
        DockTab::Console,
        DockTab::History,
    ];

    /// The tabs of an event stream while it is open.
    pub const STREAMING: [DockTab; 3] = [DockTab::Messages, DockTab::Headers, DockTab::History];

    /// The tabs of an event stream that ended, and of a WebSocket request the
    /// server refused, whose answer may have a body.
    pub const WITH_BODY: [DockTab; 7] = [
        DockTab::Messages,
        DockTab::Body,
        DockTab::Headers,
        DockTab::Tests,
        DockTab::Timeline,
        DockTab::Console,
        DockTab::History,
    ];

    /// The tabs a detached dock has: all but History.
    pub const DETACHED: [DockTab; 5] = [
        DockTab::Body,
        DockTab::Headers,
        DockTab::Tests,
        DockTab::Timeline,
        DockTab::Console,
    ];

    /// The tab's name and count. Tests counts passed of its checks (asserts
    /// and script tests), red when any failed; Console its lines; History
    /// the request's session sends (`history`). The dock counts Messages.
    pub fn title(self, result: Option<&RunResult>, history: usize) -> TabTitle {
        match self {
            DockTab::Messages => TabTitle::counted("Messages", 0),
            DockTab::Body => TabTitle::counted("Body", 0),
            DockTab::Headers => TabTitle::counted("Headers", 0),
            DockTab::Tests => result.map_or(TabTitle::counted("Tests", 0), tests_title),
            DockTab::Timeline => TabTitle::counted("Timeline", 0),
            DockTab::Console => {
                TabTitle::counted("Console", result.map_or(0, |r| r.scripts.console.len()))
            }
            DockTab::History => TabTitle::counted("History", history),
        }
    }

    /// What the tab reads as, e.g. `Tests, 2/3`.
    pub fn label(self, result: Option<&RunResult>, history: usize) -> String {
        self.title(result, history).aria()
    }
}

/// The Tests tab's pill: `{passed}/{checks}` over asserts and script tests,
/// failing when one failed or a script did; with no checks, the row count.
fn tests_title(result: &RunResult) -> TabTitle {
    let tests = &result.scripts.tests;
    let checks = result.asserts.len() + tests.len();
    let passed = result.asserts.iter().filter(|a| a.passed).count()
        + tests
            .iter()
            .filter(|t| t.outcome == TestOutcome::Passed)
            .count();
    let failed = result.asserts.iter().any(|a| !a.passed)
        || tests
            .iter()
            .any(|t| matches!(t.outcome, TestOutcome::Failed(_)))
        || !result.scripts.failures.is_empty();
    if checks == 0 {
        let mut title = TabTitle::counted("Tests", tests_tab::row_count(result));
        title.failing = failed;
        return title;
    }
    TabTitle {
        name: "Tests",
        count: Some(format!("{passed}/{checks}")),
        failing: failed,
    }
}

/// The status line of a result and its colour: `200 OK · 42 ms · 1.2 KB`,
/// or the (masked) `Error: …` line in the danger colour.
fn status_view(shown: &Shown, cx: &App) -> (String, Hsla) {
    match &shown.result.response {
        Ok(resp) => (
            status_line(resp.status, &resp.reason, resp.elapsed, resp.body.len()),
            status_color(resp.status, cx),
        ),
        Err(_) => (shown.error_line.clone(), cx.theme().danger),
    }
}

/// What `set_shown` takes: the request tab, result, mask and viewed send.
type Target = (
    Option<TabId>,
    Arc<RunResult>,
    Arc<SentMask>,
    Option<(u64, String)>,
);

/// The result the dock shows, with the texts that need the run's mask
/// worked out once when it landed, not per frame (Ruling T15a).
struct Shown {
    /// The request tab the result belongs to; `None` in a detached dock.
    tab: Option<TabId>,
    result: Arc<RunResult>,
    /// `Error: …` with the run's secret values masked; empty for a response.
    error_line: String,
    /// The capture rows' labels, masked.
    captures: Vec<String>,
    /// The mask the result is shown with: the run's own, or the viewed
    /// send's.
    mask: Arc<SentMask>,
    /// The id and time (`HH:MM:SS`) of the older send being viewed.
    viewing: Option<(u64, String)>,
    /// The runner emptied the response body and console to stay in budget.
    body_dropped: bool,
}

impl Shown {
    fn new(
        tab: Option<TabId>,
        result: Arc<RunResult>,
        mask: Arc<SentMask>,
        viewing: Option<(u64, String)>,
        body_dropped: bool,
    ) -> Shown {
        let error_line = match &result.response {
            Ok(_) => String::new(),
            Err(e) => mask.text(&format!("Error: {e}")),
        };
        let captures = result
            .captures
            .iter()
            .map(|c| tests_tab::masked_capture_label(c, mask.is_secret_capture(&c.var), &mask))
            .collect();
        Shown {
            tab,
            result,
            error_line,
            captures,
            mask,
            viewing,
            body_dropped,
        }
    }
}

pub struct ResponseDock {
    model: Entity<WorkspaceModel>,
    mode: DockMode,
    focus: FocusHandle,
    body: Entity<BodyView>,
    console: Entity<ConsoleView>,
    messages: Entity<MessagesView>,
    active: DockTab,
    /// The result whose body the body view and console hold.
    shown: Option<Shown>,
    /// The History tab's list for the active request.
    history: HistoryList,
    /// The older send the whole dock shows, with the tab it was opened on.
    viewing: Option<(TabId, u64)>,
    /// The active tab's latest result as last seen: a new one ends viewing.
    latest: Option<(TabId, Arc<RunResult>)>,
    /// When each running tab's current run started.
    starts: HashMap<TabId, (u64, Instant)>,
    /// Redraws the elapsed time while the active tab's run is in flight.
    ticker: Option<Task<()>>,
    /// The active tab, when its run is in flight and waiting on a browser
    /// sign-in, as of the token cache's `generation`.
    signing_in: Option<TabId>,
    generation: u64,
    /// The latest run whose event stream this dock turned to.
    stream: u64,
    _subscriptions: Vec<Subscription>,
}

impl ResponseDock {
    pub fn new(model: Entity<WorkspaceModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(model, DockMode::Docked, window, cx)
    }

    /// A dock that never follows the active tab and has no History tab; it
    /// shows what `show` gives it.
    pub fn detached(
        model: Entity<WorkspaceModel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(model, DockMode::Detached, window, cx)
    }

    fn build(
        model: Entity<WorkspaceModel>,
        mode: DockMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let body = cx.new(|cx| BodyView::new(window, cx));
        let focus = cx.focus_handle();
        let leave_to = focus.clone();
        let console = cx.new(|cx| ConsoleView::new(leave_to, window, cx));
        let messages = cx.new(|cx| MessagesView::new(model.clone(), focus.clone(), window, cx));
        let detail = messages.read(cx).detail().clone();
        // The body wraps as the settings say, in either mode.
        let wrap = model.read(cx).ws.settings().wrap_response;
        body.update(cx, |b, cx| b.set_wrap(wrap, cx));
        detail.update(cx, |b, cx| b.set_wrap(wrap, cx));
        let follow_wrap = cx.observe(&model, move |this: &mut Self, model, cx| {
            let wrap = model.read(cx).ws.settings().wrap_response;
            this.body.update(cx, |b, cx| b.set_wrap(wrap, cx));
            detail.update(cx, |b, cx| b.set_wrap(wrap, cx));
        });
        let subscriptions = match mode {
            DockMode::Docked => vec![follow_wrap, cx.observe(&model, |this, _, cx| this.sync(cx))],
            DockMode::Detached => vec![follow_wrap],
        };
        let mut dock = ResponseDock {
            model,
            mode,
            focus,
            body,
            console,
            messages,
            active: DockTab::Body,
            shown: None,
            history: HistoryList::new(cx),
            viewing: None,
            latest: None,
            starts: HashMap::new(),
            ticker: None,
            signing_in: None,
            generation: 0,
            stream: 0,
            _subscriptions: subscriptions,
        };
        if mode == DockMode::Docked {
            dock.sync(cx);
        }
        dock
    }

    /// Show this step's result with its mask (`None` → the empty state).
    /// `body_dropped` swaps the body for a note. Only for a detached dock.
    pub fn show(
        &mut self,
        shown: Option<(Arc<RunResult>, Arc<SentMask>, bool)>,
        cx: &mut Context<Self>,
    ) {
        debug_assert_eq!(self.mode, DockMode::Detached, "show on a docked dock");
        if self.mode != DockMode::Detached {
            return;
        }
        let unchanged = match (&shown, &self.shown) {
            (Some((r, _, d)), Some(s)) => Arc::ptr_eq(r, &s.result) && *d == s.body_dropped,
            (None, None) => true,
            _ => false,
        };
        if !unchanged {
            let dropped = shown.as_ref().is_some_and(|(_, _, d)| *d);
            let target = shown.map(|(r, m, _)| (None, r, m, None));
            self.set_shown(target, dropped, cx);
        }
        cx.notify();
    }

    /// The tabs this dock has.
    fn dock_tabs(&self, cx: &App) -> &'static [DockTab] {
        if self.mode == DockMode::Detached {
            return &DockTab::DETACHED;
        }
        // A saved or older send shows as any response: its messages aren't
        // kept.
        let ws = &self.model.read(cx).ws;
        let tab = self.followed_tab(cx).and_then(|t| ws.tab(t));
        let tab = tab.filter(|t| t.history_entry.is_none());
        if let Some(t) = tab
            && t.ws.streamed().is_some()
            && self.viewing.is_none()
        {
            return if t.ws.is_connected() {
                &DockTab::STREAMING
            } else {
                &DockTab::WITH_BODY
            };
        }
        let websocket = tab.is_some_and(|t| stays_open(&t.draft) || t.ws.is_connected());
        if !websocket || self.viewing.is_some() {
            return &DockTab::ALL;
        }
        let answer = self.shown.as_ref().map(|s| &s.result.response);
        match answer {
            Some(Ok(r)) if r.status != 101 => &DockTab::WITH_BODY,
            _ => &DockTab::WEBSOCKET,
        }
    }

    pub fn messages(&self) -> &Entity<MessagesView> {
        &self.messages
    }

    /// The request tab the docked dock follows: the active tab unless it is
    /// a runner tab, which has no request result.
    fn followed_tab(&self, cx: &App) -> Option<TabId> {
        let ws = &self.model.read(cx).ws;
        ws.active_tab()
            .and_then(|t| ws.tab(t))
            .filter(|t| t.runner.is_none())
            .map(|t| t.id)
    }

    pub fn body_view(&self) -> &Entity<BodyView> {
        &self.body
    }

    pub fn console(&self) -> &Entity<ConsoleView> {
        &self.console
    }

    /// The tab shown: the one last picked, or the first when this dock
    /// doesn't have that one now.
    pub fn active(&self, cx: &App) -> DockTab {
        let tabs = self.dock_tabs(cx);
        if tabs.contains(&self.active) {
            self.active
        } else {
            tabs[0]
        }
    }

    pub fn select(&mut self, tab: DockTab, cx: &mut Context<Self>) {
        if !self.dock_tabs(cx).contains(&tab) {
            return;
        }
        self.active = tab;
        cx.notify();
    }

    /// "Show Console": select the Console tab and focus its filter.
    pub fn show_console(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.select(DockTab::Console, cx);
        self.console
            .update(cx, |console, cx| console.focus_filter(window, cx));
    }

    /// The id of the older send the dock shows, if any.
    pub fn viewing(&self) -> Option<u64> {
        self.viewing.map(|(_, id)| id)
    }

    /// Show the active request's session send `id` in every tab.
    pub fn view_send(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(tab) = self.followed_tab(cx) else {
            return;
        };
        let ws = &self.model.read(cx).ws;
        let Some(key) = ws.history_key(tab) else {
            return;
        };
        if ws.session().get(&key, id).is_none() {
            return;
        }
        self.viewing = Some((tab, id));
        self.sync(cx);
        self.history.select_id(id);
    }

    /// Return to the tab's latest result.
    pub fn back_to_latest(&mut self, cx: &mut Context<Self>) {
        if self.viewing.take().is_some() {
            self.sync(cx);
        }
    }

    /// "Show Request History": select the tab and focus its list.
    pub fn show_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.select(DockTab::History, cx);
        if let Some(id) = self.viewing() {
            self.history.select_id(id);
        }
        self.history.focus.focus(window, cx);
    }

    /// Forget every send of the active request: its session list and its
    /// saved sends.
    pub fn clear_history(&mut self, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| {
            let tab =
                m.ws.active_tab()
                    .and_then(|t| m.ws.tab(t))
                    .filter(|t| t.runner.is_none())
                    .map(|t| t.id);
            if let Some(key) = tab.and_then(|t| m.ws.history_key(t)) {
                m.ws.clear_request_history(&key);
                m.history_changed(cx);
                cx.notify();
            }
        });
    }

    fn click_history_row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.history.select_index(ix);
        self.history.focus.focus(window, cx);
        if let Some(id) = self.history.id_at(ix) {
            self.view_send(id, cx);
        }
        cx.notify();
    }

    fn step_history(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.history.step(delta);
        cx.notify();
    }

    /// Enter on the list opens the selected send and does nothing else.
    fn open_selected_send(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.history.selected_id() {
            self.view_send(id, cx);
        }
    }

    pub fn tab_labels(&self, cx: &App) -> Vec<String> {
        let result = self.shown.as_ref().map(|s| s.result.as_ref());
        let history = self.history.len();
        self.dock_tabs(cx)
            .iter()
            .map(|t| self.title(*t, result, history, cx).aria())
            .collect()
    }

    fn title(
        &self,
        tab: DockTab,
        result: Option<&RunResult>,
        history: usize,
        cx: &App,
    ) -> TabTitle {
        if tab != DockTab::Messages {
            return tab.title(result, history);
        }
        let ws = &self.model.read(cx).ws;
        let count = self
            .followed_tab(cx)
            .and_then(|t| ws.tab(t))
            .map_or(0, |t| t.ws.log.messages());
        TabTitle::counted("Messages", count)
    }

    /// The colour of the status line of the shown result.
    pub fn status_color(&self, cx: &App) -> Option<Hsla> {
        self.shown.as_ref().map(|s| status_view(s, cx).1)
    }

    /// Follow the active tab: note run start times, tick while it runs, and
    /// hand a new result's body to the body view.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let ws = &self.model.read(cx).ws;
        self.starts.retain(|t, (id, _)| {
            matches!(ws.tab(*t).map(|t| &t.run), Some(RunState::Running { run_id, .. }) if run_id == id)
        });
        for tab in ws.tabs() {
            if let RunState::Running { run_id, .. } = tab.run {
                self.starts
                    .entry(tab.id)
                    .or_insert_with(|| (run_id, Instant::now()));
            }
        }
        let active = ws
            .active_tab()
            .and_then(|t| ws.tab(t))
            .filter(|t| t.runner.is_none());
        let active_id = active.map(|t| t.id);
        // Its events are what to look at first, instead of a body.
        if let Some(run) = active.and_then(|t| t.ws.streamed())
            && run > self.stream
        {
            self.stream = run;
            if self.active == DockTab::Body {
                self.active = DockTab::Messages;
            }
        }
        let running = active.is_some_and(|t| matches!(t.run, RunState::Running { .. }));
        let done = active.and_then(|t| match &t.run {
            RunState::Done(result) => Some((t.id, Arc::clone(result), Arc::clone(&t.sent_mask))),
            _ => None,
        });
        let key = active_id.and_then(|t| ws.history_key(t));
        let sends: Vec<Arc<SessionSend>> = key
            .as_ref()
            .map(|k| ws.session().sends(k))
            .unwrap_or_default();

        // A new result for the tab, a run in flight, another tab or a send
        // that is gone end viewing.
        let latest = done.as_ref().map(|(t, r, _)| (*t, Arc::clone(r)));
        let latest_changed = match (&latest, &self.latest) {
            (Some((t, r)), Some((lt, lr))) => t != lt || !Arc::ptr_eq(r, lr),
            (None, None) => false,
            _ => true,
        };
        if let Some((tab, id)) = self.viewing
            && (Some(tab) != active_id
                || running
                || latest_changed
                || !sends.iter().any(|s| s.id == id))
        {
            self.viewing = None;
        }
        self.latest = latest;
        let viewed = self
            .viewing
            .and_then(|(_, id)| sends.iter().find(|s| s.id == id).cloned());
        let target = match (&viewed, &done) {
            (Some(v), _) => active_id.map(|t| {
                (
                    t,
                    Arc::clone(&v.result),
                    Arc::clone(&v.mask),
                    Some((v.id, format_time(v.at))),
                )
            }),
            (None, Some((t, r, m))) => Some((*t, Arc::clone(r), Arc::clone(m), None)),
            (None, None) => None,
        };
        self.history.refresh(key, sends);

        self.messages.update(cx, |m, cx| m.sync(active_id, cx));

        self.read_signing_in(cx);
        if !running {
            self.ticker = None;
        } else if self.ticker.is_none() {
            self.ticker = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(TICK).await;
                    let ticked = this.update(cx, |this, cx| {
                        if token_generation() != this.generation {
                            this.read_signing_in(cx);
                        }
                        cx.notify();
                    });
                    if ticked.is_err() {
                        break;
                    }
                }
            }));
        }

        let unchanged = match (&target, &self.shown) {
            (Some((t, r, _, v)), Some(s)) => {
                Some(*t) == s.tab
                    && Arc::ptr_eq(r, &s.result)
                    && v.as_ref().map(|v| v.0) == s.viewing.as_ref().map(|v| v.0)
            }
            (None, None) => true,
            _ => false,
        };
        if !unchanged {
            let target = target.map(|(t, r, m, v)| (Some(t), r, m, v));
            self.set_shown(target, false, cx);
        }
        cx.notify();
    }

    /// Note whether the active tab's run waits on a browser sign-in.
    fn read_signing_in(&mut self, cx: &App) {
        self.generation = token_generation();
        let ws = &self.model.read(cx).ws;
        self.signing_in = ws.active_tab().filter(|t| {
            matches!(ws.tab(*t).map(|t| &t.run), Some(RunState::Running { .. }))
                && ws.oauth_status(*t) == Some(TokenStatus::SigningIn)
        });
    }

    /// Hand `target` to the body view and console and keep it as shown.
    fn set_shown(&mut self, target: Option<Target>, body_dropped: bool, cx: &mut Context<Self>) {
        let body = target
            .as_ref()
            .and_then(|(_, r, _, _)| r.response.as_ref().ok())
            .filter(|_| !body_dropped);
        let body = body.map(|resp| {
            let content_type = resp
                .headers
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case("content-type"))
                // A gRPC message shows as JSON.
                .map(|(_, v)| match v.starts_with("application/grpc") {
                    true => "application/json".into(),
                    false => v.clone(),
                });
            (resp.body.clone(), content_type)
        });
        self.body.update(cx, |view, cx| match body {
            Some((bytes, content_type)) => view.set_body(bytes, content_type, cx),
            None => view.clear(cx),
        });
        let entries = target
            .as_ref()
            .filter(|_| !body_dropped)
            .map_or(&[][..], |(_, r, _, _)| &r.scripts.console[..]);
        self.console
            .update(cx, |console, cx| console.set_entries(entries, cx));
        self.shown = target.map(|(t, r, m, v)| Shown::new(t, r, m, v, body_dropped));
    }

    fn render_status(&self, tab: Option<TabId>, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let row = h_flex().gap_2().px_2().py_1().text_sm();
        let ws = &self.model.read(cx).ws;
        if let Some(head) = tab.and_then(|t| ws.tab(t)?.ws.stream_head())
            && let Some(state) = self.socket_text(tab, cx)
        {
            // A gRPC call has its status at the end.
            let status = (head.status != 0).then(|| format!("{} {}", head.status, head.reason));
            let label = match &status {
                Some(status) => format!("{status} · {state}"),
                None => state.clone(),
            };
            return row
                .child(
                    h_flex()
                        .id("response-status")
                        .aria_label(SharedString::from(label))
                        .test_support()
                        .gap_2()
                        .children(status.map(|s| status_badge(head.status, s, cx)))
                        .child(div().text_color(theme.muted_foreground).child(state)),
                )
                .into_any_element();
        }
        if let Some((_, start)) = tab.and_then(|t| self.starts.get(&t)) {
            let text = if tab.is_some() && tab == self.signing_in {
                WAITING_FOR_SIGN_IN.to_string()
            } else {
                format!("Running · {:.1} s", start.elapsed().as_secs_f32())
            };
            return row
                .child(
                    div()
                        .id("response-spinner")
                        .test_support()
                        .child(Spinner::new().small()),
                )
                .child(
                    div()
                        .id("response-status")
                        .aria_label(text.clone())
                        .test_support()
                        .text_color(theme.muted_foreground)
                        .child(text),
                )
                .into_any_element();
        }
        let Some(shown) = &self.shown else {
            return row.into_any_element();
        };
        let result = &shown.result;
        let (mut text, color) = status_view(shown, cx);
        // The size of a handshake says nothing; whether it still holds does.
        if let (Ok(r), Some(state)) = (&result.response, self.socket_text(tab, cx))
            && r.status == 101
            && let Some((start, _size)) = text.rsplit_once(" · ")
        {
            text = format!("{start} · {state}");
        }
        let unresolved = (!result.unresolved.is_empty())
            .then(|| format!("Unresolved: {}", result.unresolved.join(", ")));
        let warning = cx.theme().warning;
        let muted = cx.theme().muted_foreground;
        let viewing = shown.viewing.as_ref().map(|(_, time)| {
            let text = format!("Viewing send from {time} · Back to Latest");
            h_flex()
                .id("history-viewing")
                .aria_label(SharedString::from(text))
                .test_support()
                .gap_1()
                .px_2()
                .text_sm()
                .text_color(muted)
                .child(format!("Viewing send from {time} ·"))
                .child(
                    div().id("history-back").test_support().child(
                        Button::new("history-back-button")
                            .label("Back to Latest")
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| this.back_to_latest(cx))),
                    ),
                )
        });
        v_flex()
            .when_some(viewing, |el, line| el.child(line))
            .child(
                row.child(
                    h_flex()
                        .id("response-status")
                        .aria_label(SharedString::from(text.clone()))
                        .test_support()
                        .gap_2()
                        .map(|el| match &result.response {
                            // The status as a badge; time and size muted.
                            Ok(resp) => {
                                let (status, rest) =
                                    text.split_once(" · ").unwrap_or((text.as_str(), ""));
                                el.child(status_badge(resp.status, status.to_string(), cx))
                                    .child(
                                        div()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(rest.to_string()),
                                    )
                            }
                            Err(_) => el.text_color(color).child(text.clone()),
                        }),
                ),
            )
            .when_some(unresolved, |el, text| {
                el.child(
                    div()
                        .id("response-unresolved")
                        .aria_label(SharedString::from(text.clone()))
                        .test_support()
                        .px_2()
                        .text_sm()
                        .text_color(warning)
                        .child(text),
                )
            })
            .into_any_element()
    }

    /// Whether the WebSocket behind the shown handshake is open; `None` for
    /// an older send.
    fn socket_text(&self, tab: Option<TabId>, cx: &App) -> Option<String> {
        if self.viewing.is_some() {
            return None;
        }
        let tab = self.model.read(cx).ws.tab(tab?)?;
        if tab.history_entry.is_some() {
            return None;
        }
        Some(match tab.ws.status() {
            WsStatus::Open { since } => format!("Connected since {}", format_time(since)),
            WsStatus::Closing => "Disconnecting…".into(),
            WsStatus::Closed => "Disconnected".into(),
        })
    }

    fn render_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let active = self.active(cx);
        if active == DockTab::Messages {
            return div()
                .size_full()
                .child(self.messages.clone())
                .into_any_element();
        }
        let console = || {
            div()
                .size_full()
                .child(self.console.clone())
                .into_any_element()
        };
        let Some(shown) = &self.shown else {
            let ws = &self.model.read(cx).ws;
            let tab = self.followed_tab(cx).and_then(|t| ws.tab(t));
            // Running or never sent: only the Console has something to show,
            // and an open event stream its headers.
            return match active {
                DockTab::Headers if let Some(head) = tab.and_then(|t| t.ws.stream_head()) => div()
                    .id("dock-content")
                    .size_full()
                    .overflow_y_scroll()
                    .p_2()
                    .child(headers::render(&head.headers, cx))
                    .into_any_element(),
                DockTab::Console => console(),
                DockTab::History if self.mode == DockMode::Docked => self.history.render(cx),
                _ => div().into_any_element(),
            };
        };
        let result = &shown.result;
        let scrolled = |content: AnyElement| {
            div()
                .id("dock-content")
                .size_full()
                .overflow_y_scroll()
                .p_2()
                .child(content)
                .into_any_element()
        };
        match active {
            DockTab::Messages => unreachable!("shown above"),
            DockTab::Body if shown.body_dropped => empty_state(
                "response-body-dropped",
                IconName::Inbox,
                BODY_NOT_KEPT,
                None,
                cx,
            ),
            DockTab::Body => div()
                .size_full()
                .child(self.body.clone())
                .into_any_element(),
            DockTab::Headers => {
                let headers = result.response.as_ref().map_or(&[][..], |r| &r.headers);
                scrolled(headers::render(headers, cx))
            }
            DockTab::Tests => scrolled(tests_tab::render(result, &shown.captures, cx)),
            DockTab::Timeline => scrolled(timeline::render(result, &shown.mask, cx)),
            DockTab::Console => console(),
            DockTab::History => self.history.render(cx),
        }
    }
}

impl Focusable for ResponseDock {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ResponseDock {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // With the Console selected ("Show Console"), its filter and empty
        // state show even before the first send.
        let active = self.active(cx);
        let console = active == DockTab::Console;
        // The same for History, which lists sends of a request not yet
        // sent in this tab.
        let history = active == DockTab::History;
        let detached = self.mode == DockMode::Detached;
        let tab = if detached {
            self.shown.as_ref().map(|_| None)
        } else {
            let ws = &self.model.read(cx).ws;
            self.followed_tab(cx)
                .and_then(|t| ws.tab(t))
                .filter(|t| console || history || !matches!(t.run, RunState::Idle))
                .map(|t| Some(t.id))
        };
        let websocket = self.dock_tabs(cx)[0] == DockTab::Messages;
        let (title, after) = if websocket {
            ("Not connected", " to connect")
        } else {
            ("No response yet", " to send")
        };
        let Some(tab) = tab else {
            return div()
                .size_full()
                .track_focus(&self.focus)
                .child(empty_state(
                    "response-empty",
                    IconName::Inbox,
                    title,
                    (!detached).then_some(EmptyHint::Key {
                        before: "Press",
                        command: CommandId::Send,
                        after,
                    }),
                    cx,
                ))
                .into_any_element();
        };
        let dock_tabs = self.dock_tabs(cx);
        let selected = dock_tabs.iter().position(|t| *t == active).unwrap_or(0);
        let result = self.shown.as_ref().map(|s| s.result.as_ref());
        let history_len = self.history.len();
        // The runner's detached dock has no side to move to.
        let side = (!detached).then(|| dock_side_button(self.model.read(cx).ws.settings().dock));
        let tabs: Vec<_> = dock_tabs
            .iter()
            .enumerate()
            .map(|(ix, t)| {
                let title = self.title(*t, result, history_len, cx);
                DockTabItem::new()
                    .label(title.name)
                    .aria_label(title.aria())
                    .when_some(title.pill(ix == selected, cx), |item, pill| {
                        item.suffix(pill)
                    })
            })
            .collect();
        v_flex()
            .id("response")
            .track_focus(&self.focus)
            .size_full()
            .child(self.render_status(tab, cx))
            .when(
                self.shown.is_some() || console || history || websocket,
                |el| {
                    el.child(
                        DockTabBar::new("dock-tabs")
                            .underline()
                            .px_2()
                            .when_some(side, |bar, button| bar.suffix(button))
                            .selected_index(selected)
                            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                                this.select(dock_tabs[*ix], cx)
                            }))
                            .children(tabs),
                    )
                    .child(div().flex_1().min_h_0().child(self.render_content(cx)))
                },
            )
            .into_any_element()
    }
}

/// The button that moves the response between the right and the bottom.
fn dock_side_button(side: DockSide) -> impl IntoElement {
    let (icon, tooltip) = match side {
        DockSide::Right => (IconName::PanelBottom, "Move Response Below"),
        DockSide::Bottom => (IconName::PanelRight, "Move Response Right"),
    };
    div()
        .id("dock-side")
        .test_support()
        .aria_label(tooltip)
        .child(
            icon_button("dock-side-button", icon, tooltip)
                .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleDockSide), cx)),
        )
}
