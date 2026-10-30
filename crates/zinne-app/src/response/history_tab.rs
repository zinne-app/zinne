//! The History tab: this request's sends in the session, newest first.
//! Opening a row (click, or Enter on the focused list) shows that send in
//! every dock tab. The row texts are worked out when the list changes, not
//! per frame (Ruling T15a); each uses its own send's mask.

use crate::ui::empty::{EmptyHint, empty_state};
use gpui_kit::component::IconName;
use std::sync::Arc;
use std::time::SystemTime;

use gpui_kit::base::actions::{Confirm, SelectDown, SelectUp};
use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Context, FocusHandle, InteractiveElement as _, IntoElement, KeyBinding,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, div, prelude::FluentBuilder as _,
};
use zinne_workspace::body::status_line;
use zinne_workspace::history::{HistoryKey, SessionSend};

use super::ResponseDock;
use crate::ui::badge::status_color;

/// Key context of the focused list.
pub const CONTEXT: &str = "DockHistory";

/// Up, down and Enter on the focused list. Enter only opens the row.
pub fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("up", SelectUp, Some(CONTEXT)),
        KeyBinding::new("down", SelectDown, Some(CONTEXT)),
        KeyBinding::new("enter", Confirm { secondary: false }, Some(CONTEXT)),
    ]
}

/// `HH:MM:SS` in local time.
pub fn format_time(at: SystemTime) -> String {
    chrono::DateTime::<chrono::Local>::from(at)
        .format("%H:%M:%S")
        .to_string()
}

struct Row {
    id: u64,
    /// `{HH:MM:SS} · {status line or Error: …} · {env or "no environment"}`,
    /// plus ` · body no longer kept`.
    label: SharedString,
    time: SharedString,
    status: SharedString,
    /// `None` for an error, which draws in the danger colour.
    code: Option<u16>,
    env: SharedString,
    dropped: bool,
}

impl Row {
    fn new(send: &SessionSend) -> Row {
        let (status, code) = match &send.result.response {
            Ok(r) => (
                status_line(r.status, &r.reason, r.elapsed, send.body_size),
                Some(r.status),
            ),
            Err(e) => (send.mask.text(&format!("Error: {e}")), None),
        };
        let time = format_time(send.at);
        let env = send
            .env
            .clone()
            .unwrap_or_else(|| "no environment".to_string());
        let mut label = format!("{time} · {status} · {env}");
        if send.body_dropped {
            label.push_str(" · body no longer kept");
        }
        Row {
            id: send.id,
            label: label.into(),
            time: time.into(),
            status: status.into(),
            code,
            env: env.into(),
            dropped: send.body_dropped,
        }
    }
}

/// The aria label of `send`'s row.
pub fn row_label(send: &SessionSend) -> String {
    Row::new(send).label.to_string()
}

pub struct HistoryList {
    key: Option<HistoryKey>,
    sends: Vec<Arc<SessionSend>>,
    rows: Vec<Row>,
    selected: usize,
    pub(super) focus: FocusHandle,
}

impl HistoryList {
    pub(super) fn new(cx: &mut Context<ResponseDock>) -> HistoryList {
        HistoryList {
            key: None,
            sends: Vec::new(),
            rows: Vec::new(),
            selected: 0,
            focus: cx.focus_handle(),
        }
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Follow the active request's sends; the rows are rebuilt only when the
    /// list changed.
    pub(super) fn refresh(&mut self, key: Option<HistoryKey>, sends: Vec<Arc<SessionSend>>) {
        let same = self.key == key
            && self.sends.len() == sends.len()
            && self
                .sends
                .iter()
                .zip(&sends)
                .all(|(a, b)| Arc::ptr_eq(a, b));
        if same {
            return;
        }
        self.key = key;
        self.rows = sends.iter().map(|s| Row::new(s)).collect();
        self.sends = sends;
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
    }

    pub(super) fn id_at(&self, ix: usize) -> Option<u64> {
        self.rows.get(ix).map(|r| r.id)
    }

    pub(super) fn selected_id(&self) -> Option<u64> {
        self.id_at(self.selected)
    }

    pub(super) fn select_index(&mut self, ix: usize) {
        self.selected = ix.min(self.rows.len().saturating_sub(1));
    }

    pub(super) fn select_id(&mut self, id: u64) {
        if let Some(ix) = self.rows.iter().position(|r| r.id == id) {
            self.selected = ix;
        }
    }

    pub(super) fn step(&mut self, delta: isize) {
        self.selected = self
            .selected
            .saturating_add_signed(delta)
            .min(self.rows.len().saturating_sub(1));
    }

    pub(super) fn render(&self, cx: &mut Context<ResponseDock>) -> AnyElement {
        let theme = cx.theme();
        let (muted, accent) = (theme.muted_foreground, theme.accent);
        let content = if self.rows.is_empty() {
            empty_state(
                "history-empty",
                IconName::RefreshCw,
                "No history yet",
                Some(EmptyHint::Text(
                    "Each send of this request is kept here for the session".into(),
                )),
                cx,
            )
        } else {
            v_flex()
                .id("history-rows")
                .size_full()
                .overflow_y_scroll()
                .text_sm()
                .children(self.rows.iter().enumerate().map(|(ix, row)| {
                    let color = match row.code {
                        Some(code) => status_color(code, cx),
                        None => cx.theme().danger,
                    };
                    h_flex()
                        .id(("history-row", ix))
                        .aria_label(row.label.clone())
                        .test_support()
                        .gap_3()
                        .px_2()
                        .py_0p5()
                        .when_selected(ix == self.selected, accent)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.click_history_row(ix, window, cx)
                        }))
                        .child(div().text_color(muted).child(row.time.clone()))
                        .child(div().text_color(color).child(row.status.clone()))
                        .child(div().text_color(muted).child(row.env.clone()))
                        .when(row.dropped, |el| {
                            el.child(div().text_color(muted).child("body no longer kept"))
                        })
                }))
                .into_any_element()
        };
        v_flex()
            .id("history")
            .size_full()
            .child(
                h_flex().justify_end().px_2().py_1().child(
                    div().id("history-clear").test_support().child(
                        Button::new("history-clear-button")
                            .label("Clear")
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| this.clear_history(cx))),
                    ),
                ),
            )
            .child(
                // The key context holds only the rows: Enter on the Clear
                // button presses the button and never reaches the list.
                div()
                    .id("history-list")
                    .key_context(CONTEXT)
                    .track_focus(&self.focus)
                    .flex_1()
                    .min_h_0()
                    .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.step_history(-1, cx)))
                    .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.step_history(1, cx)))
                    .on_action(cx.listener(|this, _: &Confirm, _, cx| this.open_selected_send(cx)))
                    .child(content),
            )
            .into_any_element()
    }
}

/// `when` helper: a tinted background on the selected row.
trait SelectedExt: gpui_kit::Styled + Sized {
    fn when_selected(self, selected: bool, accent: gpui_kit::Hsla) -> Self {
        if selected {
            self.bg(accent.opacity(0.25))
        } else {
            self
        }
    }
}

impl<T: gpui_kit::Styled + Sized> SelectedExt for T {}
