//! The Console tab: the script output of the shown result, as a virtual
//! list filtered on each keystroke (R25). The texts arrive already masked
//! (R7); nothing here masks again.

use crate::ui::empty::{EmptyHint, empty_state};
use gpui_kit::component::IconName;
use std::ops::Range;

use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, TestSupportExt as _,
    UniformListScrollHandle, Window, div, uniform_list,
};
use zinne_runner::{ConsoleEntry, ConsoleLevel, Phase};

/// A row shows at most this much of its text, so a 64 KiB entry can't stall
/// a frame. The filter still sees the whole text.
const MAX_ROW_BYTES: usize = 2000;

struct Row {
    /// `[pre · collection]`.
    prefix: SharedString,
    /// The whole text: the row's label and what `rows()` reports.
    text: SharedString,
    /// The text as drawn: one line, clipped.
    shown: SharedString,
    level: ConsoleLevel,
}

impl Row {
    fn new(entry: &ConsoleEntry) -> Row {
        let phase = match entry.phase {
            Phase::Pre => "pre",
            Phase::Post => "post",
        };
        let mut shown = entry.text.replace('\n', " ⏎ ");
        if shown.len() > MAX_ROW_BYTES {
            let mut end = MAX_ROW_BYTES;
            while !shown.is_char_boundary(end) {
                end -= 1;
            }
            shown.truncate(end);
            shown.push('…');
        }
        Row {
            prefix: format!("[{phase} · {}]", entry.origin).into(),
            text: entry.text.clone().into(),
            shown: shown.into(),
            level: entry.level,
        }
    }
}

/// The indices of the `lowered` texts containing `query`, case-insensitively
/// (R25). An empty query matches everything.
pub fn filter_rows(lowered: &[String], query: &str) -> Vec<usize> {
    if query.is_empty() {
        return (0..lowered.len()).collect();
    }
    let query = query.to_lowercase();
    lowered
        .iter()
        .enumerate()
        .filter(|(_, text)| text.contains(query.as_str()))
        .map(|(ix, _)| ix)
        .collect()
}

pub struct ConsoleView {
    filter: Entity<InputState>,
    /// Where Escape in the filter sends focus: the response dock.
    leave_to: FocusHandle,
    rows: Vec<Row>,
    lowered: Vec<String>,
    /// Indices into `rows` of the entries the filter lets through.
    matches: Vec<usize>,
    scroll: UniformListScrollHandle,
    /// How many rows the list built in its last frame.
    rows_built: usize,
    _subscriptions: Vec<Subscription>,
}

impl ConsoleView {
    /// `leave_to` takes focus when Escape leaves the filter.
    pub fn new(leave_to: FocusHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
        let subscriptions = vec![cx.subscribe_in(&filter, window, |this, _, event, _, cx| {
            if let InputEvent::Change = event {
                this.refilter(cx);
            }
        })];
        ConsoleView {
            filter,
            leave_to,
            rows: Vec::new(),
            lowered: Vec::new(),
            matches: Vec::new(),
            scroll: UniformListScrollHandle::new(),
            rows_built: 0,
            _subscriptions: subscriptions,
        }
    }

    /// Show a new result's entries. The filter keeps its text; its matches
    /// are worked out again for the new entries.
    pub fn set_entries(&mut self, entries: &[ConsoleEntry], cx: &mut Context<Self>) {
        self.rows = entries.iter().map(Row::new).collect();
        // Lower-cased once when the result lands, not per keystroke.
        self.lowered = entries.iter().map(|e| e.text.to_lowercase()).collect();
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.refilter(cx);
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        let query = self.filter.read(cx).value();
        self.matches = filter_rows(&self.lowered, &query);
        cx.notify();
    }

    /// The texts of the rows the filter lets through, in order.
    pub fn rows(&self) -> Vec<String> {
        self.matches
            .iter()
            .map(|ix| self.rows[*ix].text.to_string())
            .collect()
    }

    /// How many rows the list built in its last frame.
    pub fn rows_built(&self) -> usize {
        self.rows_built
    }

    /// Whether the filter input has focus.
    pub fn filter_focused(&self, window: &Window, cx: &App) -> bool {
        self.filter.focus_handle(cx).is_focused(window)
    }

    /// The filter's text.
    pub fn filter_text(&self, cx: &App) -> String {
        self.filter.read(cx).value().to_string()
    }

    pub fn focus_filter(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter.focus_handle(cx).focus(window, cx);
    }

    fn render_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let range = range.start.min(self.matches.len())..range.end.min(self.matches.len());
        self.rows_built = range.len();
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        range
            .map(|ix| {
                let row = &self.rows[self.matches[ix]];
                let color = match row.level {
                    ConsoleLevel::Warn => theme.warning,
                    ConsoleLevel::Error => theme.danger,
                    _ => theme.foreground,
                };
                h_flex()
                    .id(("console-row", ix))
                    .aria_label(row.text.clone())
                    .test_support()
                    .gap_2()
                    .px_2()
                    .whitespace_nowrap()
                    .child(div().text_color(muted).child(row.prefix.clone()))
                    .child(div().text_color(color).child(row.shown.clone()))
                    .into_any_element()
            })
            .collect()
    }
}

impl Render for ConsoleView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, mono) = (theme.muted_foreground, theme.mono_font_family.clone());
        let message = |id: &'static str, text: &'static str| {
            div()
                .id(id)
                .aria_label(text)
                .test_support()
                .p_2()
                .text_color(muted)
                .child(text)
                .into_any_element()
        };
        let content = if self.rows.is_empty() {
            self.rows_built = 0;
            empty_state(
                "console-empty",
                IconName::Info,
                "No console output",
                Some(EmptyHint::Text(
                    "Lines from console.log in your scripts show here".into(),
                )),
                cx,
            )
        } else if self.matches.is_empty() {
            self.rows_built = 0;
            message("console-no-match", "No matching messages")
        } else {
            uniform_list(
                "console-rows",
                self.matches.len(),
                cx.processor(|this, range: Range<usize>, _, cx| this.render_rows(range, cx)),
            )
            .track_scroll(&self.scroll)
            .size_full()
            .font_family(mono)
            .text_sm()
            .into_any_element()
        };
        v_flex()
            .id("console")
            .size_full()
            .child(
                h_flex().px_2().py_1().child(
                    div()
                        .id("console-filter")
                        .test_support()
                        // The input passes Escape on (it doesn't clear on
                        // Escape): leave the filter, keeping its text.
                        .on_action(cx.listener(|this, _: &Escape, window, cx| {
                            this.leave_to.focus(window, cx);
                        }))
                        .w_64()
                        .child(Input::new(&self.filter).small()),
                ),
            )
            .child(div().flex_1().min_h_0().child(content))
    }
}
