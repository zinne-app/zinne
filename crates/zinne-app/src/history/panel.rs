//! The Global History panel: every saved send, newest first, under the
//! sidebar's tree. Rows are listed on the history worker and awaited off the
//! UI thread; the first listing happens when the panel is first shown (never
//! before the first frame), and again whenever the history changes.

use crate::ui::empty::empty_state;
use gpui_kit::component::IconName;
use std::ops::Range;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use gpui_kit::base::actions::{Confirm, SelectDown, SelectUp};
use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, WindowExt as _, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, KeyBinding, ParentElement as _, Render, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, TestSupportExt as _,
    UniformListScrollHandle, Window, div, prelude::FluentBuilder as _, uniform_list,
};
use zinne_history::{Owner, SendSummary};
use zinne_workspace::history::ago;

use crate::history::display_path;
use crate::model::{ModelEvent, WorkspaceModel};
use crate::ui::badge::{method_badge, status_badge, status_badge_failed};
use crate::ui::buttons::icon_button;
use crate::ui::dialog::{DialogSize, confirm_footer, message_element};
use crate::ui::header::panel_header;
use crate::ui::list_row::list_row;

/// Key context of the focused list.
pub const CONTEXT: &str = "HistoryPanel";
/// Key context of the focused error message.
const ERROR_CONTEXT: &str = "HistoryPanelError";
/// The confirmation shown before Clear All.
pub const CLEAR_ALL_MESSAGE: &str =
    "Clear all history? This removes every saved send and every request's History tab.";
/// The most rows listed: the saved history's own cap.
const LIST_LIMIT: usize = zinne_history::MAX_SENDS;

/// Up, down and Enter on the focused list. Enter only opens the row.
pub fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("up", SelectUp, Some(CONTEXT)),
        KeyBinding::new("down", SelectDown, Some(CONTEXT)),
        KeyBinding::new("enter", Confirm { secondary: false }, Some(CONTEXT)),
        KeyBinding::new("enter", Confirm { secondary: false }, Some(ERROR_CONTEXT)),
    ]
}

/// Ask whether to clear all history; `Clear` does it.
pub fn confirm_clear_all(model: Entity<WorkspaceModel>, window: &mut Window, cx: &mut App) {
    window.open_dialog(cx, move |dialog, _, _| {
        let model = model.clone();
        dialog
            .w(DialogSize::S.width())
            .title("Clear All History")
            .child(message_element(
                "clear-all-message",
                CLEAR_ALL_MESSAGE.into(),
            ))
            .footer(confirm_footer("Clear"))
            .on_ok(move |_, _, cx| {
                model.update(cx, |m, cx| m.clear_all_history(cx));
                true
            })
    });
}

/// When `send` went out.
fn at_of(send: &SendSummary) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_millis(u64::try_from(send.meta.at_ms).unwrap_or(0))
}

/// `{method} {url} · {status or error} · {ago} · {collection}`, plus
/// ` · deleted request` and ` · truncated`.
fn row_label(send: &SendSummary, now: SystemTime) -> String {
    let m = &send.meta;
    let outcome = match (&m.error, m.status) {
        (Some(e), _) => format!("Error: {e}"),
        (None, Some(code)) => code.to_string(),
        (None, None) => "no response".to_string(),
    };
    let at = at_of(send);
    let mut label = format!(
        "{} {} · {outcome} · {} · {}",
        m.method,
        m.url,
        ago(now, at),
        m.collection_name
    );
    if matches!(m.owner, Owner::Deleted(_)) {
        label.push_str(" · deleted request");
    }
    if m.truncated {
        label.push_str(" · truncated");
    }
    label
}

struct Row {
    id: i64,
    label: SharedString,
    method: SharedString,
    path: SharedString,
    /// The status code; `None` when the send failed or got no response.
    status: Option<u16>,
    time: SharedString,
    root: PathBuf,
    owner: Owner,
}

pub struct HistoryPanel {
    model: Entity<WorkspaceModel>,
    rows: Vec<Row>,
    selected: usize,
    /// Why the file can't be read, when it can't.
    error: Option<String>,
    /// The panel is on screen: only then is the history read.
    visible: bool,
    /// A listing has been started at least once.
    listed: bool,
    /// The history changed while the panel was hidden.
    stale: bool,
    /// Tells a listing that was overtaken by a newer one to drop its answer.
    generation: u64,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    _subscription: Subscription,
}

impl HistoryPanel {
    pub fn new(model: Entity<WorkspaceModel>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.subscribe(&model, |this, _, event, cx| {
            if matches!(event, ModelEvent::HistoryChanged) {
                this.changed(cx);
            }
        });
        HistoryPanel {
            model,
            rows: Vec::new(),
            selected: 0,
            error: None,
            visible: false,
            listed: false,
            stale: false,
            generation: 0,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle().tab_stop(true),
            _subscription: subscription,
        }
    }

    /// The row labels, newest first.
    pub fn labels(&self) -> Vec<String> {
        self.rows.iter().map(|r| r.label.to_string()).collect()
    }

    pub fn selected(&self) -> Option<usize> {
        (!self.rows.is_empty()).then_some(self.selected)
    }

    /// `Couldn't read history: …` when the file can't be read.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus.focus(window, cx);
    }

    /// Whether focus is in the panel's list.
    pub fn is_focused(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
    }

    /// The panel was shown or hidden. The first time it is shown (and after
    /// the history changed while it was hidden) the history is listed, from a
    /// task, so never inside the frame that shows it.
    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if visible && (!self.listed || self.stale) {
            cx.spawn(async move |this, cx| {
                this.update(cx, |this, cx| {
                    if this.visible {
                        this.refresh(cx);
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        if self.visible {
            self.refresh(cx);
        } else if self.listed {
            self.stale = true;
        }
    }

    /// List the saved history on its worker and show the answer when it
    /// arrives.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.listed = true;
        self.stale = false;
        self.generation += 1;
        let generation = self.generation;
        let Some(history) = self.model.read(cx).ws.history().cloned() else {
            self.rows.clear();
            self.error = None;
            cx.notify();
            return;
        };
        let rx = history.list(LIST_LIMIT);
        cx.spawn(async move |this, cx| {
            let listed = cx.background_spawn(async move { rx.recv() }).await;
            this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.apply(listed, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn apply(
        &mut self,
        listed: Result<Result<Vec<SendSummary>, String>, std::sync::mpsc::RecvError>,
        cx: &mut Context<Self>,
    ) {
        match listed {
            Ok(Ok(sends)) => {
                let keep = self.rows.get(self.selected).map(|r| r.id);
                let now = SystemTime::now();
                self.rows = sends
                    .iter()
                    .map(|s| Row {
                        id: s.id,
                        label: row_label(s, now).into(),
                        method: s.meta.method.clone().into(),
                        path: display_path(&s.meta.url).into(),
                        status: s.meta.status.filter(|_| s.meta.error.is_none()),
                        time: ago(now, at_of(s)).into(),
                        root: s.meta.collection_root.clone(),
                        owner: s.meta.owner.clone(),
                    })
                    .collect();
                self.selected = keep
                    .and_then(|id| self.rows.iter().position(|r| r.id == id))
                    .unwrap_or(0);
                self.error = None;
            }
            Ok(Err(e)) => {
                self.rows.clear();
                self.error = Some(e);
            }
            Err(_) => {
                self.rows.clear();
                self.error = Some("the history worker stopped".to_string());
            }
        }
        cx.notify();
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.selected = self
            .selected
            .saturating_add_signed(delta)
            .min(self.rows.len().saturating_sub(1));
        self.scroll
            .scroll_to_item(self.selected, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn open_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.rows.get(self.selected).map(|r| r.id) {
            self.model.update(cx, |m, cx| m.open_history_entry(id, cx));
        }
    }

    /// Clear the selected row's request: its saved sends, and its session
    /// list when its collection is open.
    pub fn clear_selected(&mut self, cx: &mut Context<Self>) {
        let Some((root, owner)) = self
            .rows
            .get(self.selected)
            .map(|r| (r.root.clone(), r.owner.clone()))
        else {
            return;
        };
        self.model
            .update(cx, |m, cx| m.clear_history_of(root, owner, cx));
    }

    fn click_row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = ix.min(self.rows.len().saturating_sub(1));
        self.focus.focus(window, cx);
        self.open_selected(cx);
        cx.notify();
    }

    fn render_row(&self, ix: usize, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let row = &self.rows[ix];
        let muted = cx.theme().muted_foreground;
        let status = match row.status {
            Some(code) => status_badge(code, code.to_string(), cx),
            None => status_badge_failed(cx),
        };
        list_row(("global-history-row", ix), ix == self.selected, cx)
            .aria_label(row.label.clone())
            .w_full()
            .text_sm()
            .on_click(cx.listener(move |this, _, window, cx| this.click_row(ix, window, cx)))
            .child(method_badge(row.method.clone(), cx))
            .child(
                div()
                    .id("row-path")
                    .aria_label(row.path.clone())
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_xs()
                    .child(row.path.clone()),
            )
            .child(status)
            .child(
                div()
                    .id("row-time")
                    .aria_label(row.time.clone())
                    .test_support()
                    .flex_none()
                    .text_xs()
                    .text_color(muted)
                    .child(row.time.clone()),
            )
            .into_any_element()
    }
}

impl Focusable for HistoryPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for HistoryPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (bg, fg, border, danger) = (
            theme.sidebar,
            theme.sidebar_foreground,
            theme.sidebar_border,
            theme.danger,
        );
        let body = if let Some(error) = &self.error {
            let message: SharedString = format!("Couldn't read history: {error}").into();
            v_flex()
                .gap_2()
                .p_2()
                .child(
                    // Holds the focus in this state, so the shell's keys keep
                    // working from the panel. Enter here asks to clear all;
                    // Tab reaches the button below, which Enter presses alone
                    // (it is outside this key context).
                    div()
                        .id("history-panel-error")
                        .aria_label(message.clone())
                        .test_support()
                        .key_context(ERROR_CONTEXT)
                        .track_focus(&self.focus)
                        .on_action(cx.listener(|this, _: &Confirm, window, cx| {
                            confirm_clear_all(this.model.clone(), window, cx)
                        }))
                        .text_sm()
                        .text_color(danger)
                        .child(message),
                )
                .child(
                    div().id("history-clear-all").test_support().child(
                        Button::new("history-clear-all-button")
                            .label("Clear All History…")
                            .small()
                            .on_click(cx.listener(|this, _, window, cx| {
                                confirm_clear_all(this.model.clone(), window, cx)
                            })),
                    ),
                )
                .into_any_element()
        } else {
            let content = if self.rows.is_empty() {
                empty_state(
                    "history-panel-empty",
                    IconName::RefreshCw,
                    "No history yet",
                    None,
                    cx,
                )
            } else {
                uniform_list(
                    "global-history-rows",
                    self.rows.len(),
                    cx.processor(|this, range: Range<usize>, _, cx| {
                        range.map(|ix| this.render_row(ix, cx)).collect()
                    }),
                )
                .track_scroll(&self.scroll)
                .size_full()
                .into_any_element()
            };
            // The key context holds only the rows (and the empty note): Enter
            // on a button never reaches the list.
            div()
                .id("history-panel-list")
                .key_context(CONTEXT)
                .track_focus(&self.focus)
                .flex_1()
                .min_h_0()
                .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.step(-1, cx)))
                .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.step(1, cx)))
                .on_action(cx.listener(|this, _: &Confirm, _, cx| this.open_selected(cx)))
                .child(content)
                .into_any_element()
        };
        v_flex()
            .id("history-panel")
            .test_support()
            .size_full()
            .bg(bg)
            .text_color(fg)
            .border_r_1()
            .border_t_1()
            .border_color(border)
            .child(panel_header("history-panel-header", "History", cx).when(
                self.error.is_none() && !self.rows.is_empty(),
                |el| {
                    el.child(
                        icon_button(
                            "history-panel-clear",
                            IconName::CircleX,
                            "Clear All History…",
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            confirm_clear_all(this.model.clone(), window, cx)
                        })),
                    )
                },
            ))
            .child(body)
    }
}
