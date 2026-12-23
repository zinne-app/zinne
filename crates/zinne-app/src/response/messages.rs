//! The Messages tab of a WebSocket, an event stream or a gRPC call: what went over it as a
//! filtered virtual list, newest last, and the selected message in full.

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::Arc;

use bytes::Bytes;
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, TestSupportExt as _, UniformListScrollHandle, Window, div,
    prelude::FluentBuilder as _, px, uniform_list,
};
use zinne_http::WsPayload;
use zinne_workspace::body::format_size;
use zinne_workspace::websocket::{LogEntry, LogKind, MessageLog, close_text};
use zinne_workspace::workspace::TabId;

use super::body_view::BodyView;
use super::history_tab::format_time;
use crate::model::WorkspaceModel;
use crate::ui::buttons::icon_button;
use crate::ui::empty::{EmptyHint, empty_state};

/// A row shows at most this much of its message.
const MAX_ROW_BYTES: usize = 2000;

/// The text of `entry`: the message, or what happened.
fn entry_text(entry: &LogEntry) -> String {
    match &entry.kind {
        LogKind::Connected => "Connected".into(),
        LogKind::Refused(status) => format!("The server didn't open a WebSocket: {status}"),
        LogKind::Sent { payload, .. } | LogKind::Received(payload) => match payload {
            WsPayload::Text(text) => text.clone(),
            WsPayload::Binary(bytes) => format!("Binary, {}", format_size(bytes.len())),
        },
        LogKind::Event {
            data: WsPayload::Text(text),
            ..
        } => text.clone(),
        LogKind::Event { name, .. } => name.clone(),
        LogKind::Finished => "No more messages to send".into(),
        LogKind::Completed => "Completed by the server".into(),
        LogKind::Closed(close) => close_text(close),
        LogKind::Failed(error) => format!("Connection failed: {error}"),
    }
}

/// The start of `entry`'s text on one line.
fn one_line(entry: &LogEntry) -> String {
    let clip = |text: &str| {
        let end = text.floor_char_boundary(MAX_ROW_BYTES);
        // An indented JSON message as compactly as one that isn't.
        let mut line = String::new();
        for word in text[..end].split_whitespace() {
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        if end < text.len() {
            line.push('…');
        }
        line
    };
    // Without copying a large message first.
    match entry.payload() {
        Some(WsPayload::Text(text)) => clip(text),
        _ => clip(&entry_text(entry)),
    }
}

/// The type a server-sent event names.
fn event_name(entry: &LogEntry) -> Option<&str> {
    match &entry.kind {
        LogKind::Event { name, .. } if !name.is_empty() => Some(name),
        _ => None,
    }
}

/// What a row reads as, e.g. `Sent 12:01:02: hello`.
fn row_label(entry: &LogEntry) -> String {
    let at = format_time(entry.at);
    let text = one_line(entry);
    match &entry.kind {
        LogKind::Sent { unresolved, .. } if !unresolved.is_empty() => {
            format!("Sent {at}: {text} (unresolved: {})", unresolved.join(", "))
        }
        LogKind::Sent { .. } => format!("Sent {at}: {text}"),
        LogKind::Received(_) => format!("Received {at}: {text}"),
        LogKind::Event { name, .. } if !name.is_empty() => {
            format!("Received {at}: {name}: {text}")
        }
        LogKind::Event { .. } => format!("Received {at}: {text}"),
        _ => format!("{at}: {text}"),
    }
}

/// How the body view is to read a text.
fn text_type(text: &str) -> &'static str {
    if text.trim_start().starts_with(['{', '[']) {
        "application/json"
    } else {
        "text/plain"
    }
}

pub struct MessagesView {
    model: Entity<WorkspaceModel>,
    filter: Entity<InputState>,
    /// Where Escape in the filter sends focus: the response dock.
    leave_to: FocusHandle,
    /// The tab whose log is shown.
    tab: Option<TabId>,
    /// The entries the filter lets through.
    rows: VecDeque<Arc<LogEntry>>,
    /// The id of the first log entry not looked at yet.
    seen: u64,
    /// Whether the log has any entry, let through or not.
    any: bool,
    selected: Option<Arc<LogEntry>>,
    detail: Entity<BodyView>,
    scroll: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl MessagesView {
    pub fn new(
        model: Entity<WorkspaceModel>,
        leave_to: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
        let detail = cx.new(|cx| BodyView::new(window, cx));
        let subscriptions = vec![cx.subscribe_in(&filter, window, |this, _, event, _, cx| {
            if let InputEvent::Change = event {
                this.rebuild(cx);
            }
        })];
        MessagesView {
            model,
            filter,
            leave_to,
            tab: None,
            rows: VecDeque::new(),
            seen: 0,
            any: false,
            selected: None,
            detail,
            scroll: UniformListScrollHandle::new(),
            _subscriptions: subscriptions,
        }
    }

    pub fn detail(&self) -> &Entity<BodyView> {
        &self.detail
    }

    /// The labels of the rows the filter lets through, oldest first.
    pub fn rows(&self) -> Vec<String> {
        self.rows.iter().map(|e| row_label(e)).collect()
    }

    /// Look at the log of `tab` as it is now.
    pub fn sync(&mut self, tab: Option<TabId>, cx: &mut Context<Self>) {
        if self.tab != tab {
            self.tab = tab;
            self.select(None, cx);
            self.rebuild(cx);
        } else {
            self.follow(cx);
        }
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        self.rows.clear();
        self.seen = 0;
        self.follow(cx);
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    /// Take in what the log gained and lost. The list keeps to the end only
    /// when it was there.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let model = self.model.clone();
        let log: Option<&MessageLog> = self
            .tab
            .and_then(|t| model.read(cx).ws.tab(t))
            .map(|t| &t.ws.log);
        let Some(log) = log else {
            self.rows.clear();
            self.any = false;
            return;
        };
        let at_end = self.scroll.is_scrolled_to_end().unwrap_or(true);
        let first = log.entries().front().map_or(log.next_id(), |e| e.id);
        while self.rows.front().is_some_and(|e| e.id < first) {
            self.rows.pop_front();
        }
        self.any = !log.entries().is_empty();
        let query = self.filter.read(cx).value().to_lowercase();
        let before = self.rows.len();
        self.rows.extend(
            log.since(self.seen)
                .filter(|e| {
                    query.is_empty()
                        || entry_text(e).to_lowercase().contains(&query)
                        || event_name(e).is_some_and(|n| n.to_lowercase().contains(&query))
                })
                .cloned(),
        );
        self.seen = log.next_id();
        if self.rows.len() > before && at_end {
            self.scroll.scroll_to_bottom();
        }
        cx.notify();
    }

    /// Show `entry` in full below the list, or nothing.
    fn select(&mut self, entry: Option<Arc<LogEntry>>, cx: &mut Context<Self>) {
        self.detail.update(cx, |view, cx| {
            let Some(entry) = &entry else {
                return view.clear(cx);
            };
            let (bytes, kind) = match entry.payload() {
                Some(WsPayload::Binary(bytes)) => (bytes.clone(), "application/octet-stream"),
                _ => {
                    let text = entry_text(entry);
                    let kind = text_type(&text);
                    (Bytes::from(text), kind)
                }
            };
            view.set_body(bytes, Some(kind.into()), cx);
        });
        self.selected = entry;
        cx.notify();
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tab else {
            return;
        };
        self.select(None, cx);
        self.model.update(cx, |m, cx| m.clear_messages(tab, cx));
    }

    fn render_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme();
        let (muted, fg, warning) = (theme.muted_foreground, theme.foreground, theme.warning);
        let (danger, sent, received) = (theme.danger, theme.info, theme.success);
        let (active, hover) = (theme.list_active, theme.list_hover);
        let selected = self.selected.as_ref().map(|e| e.id);
        let mono = theme.mono_font_family.clone();
        range
            .filter_map(|ix| Some((ix, Arc::clone(self.rows.get(ix)?))))
            .map(|(ix, entry)| {
                let (mark, mark_color, color) = match &entry.kind {
                    LogKind::Sent { unresolved, .. } => {
                        let color = if unresolved.is_empty() { fg } else { warning };
                        ("↑", sent, color)
                    }
                    LogKind::Received(_) | LogKind::Event { .. } => ("↓", received, fg),
                    LogKind::Failed(_) | LogKind::Refused(_) => ("×", danger, danger),
                    LogKind::Connected
                    | LogKind::Finished
                    | LogKind::Completed
                    | LogKind::Closed(_) => ("·", muted, muted),
                };
                let size = entry.payload().map(|p| format_size(p.len()));
                let on = selected == Some(entry.id);
                h_flex()
                    .id(("ws-row", ix))
                    .aria_label(SharedString::from(row_label(&entry)))
                    .test_support()
                    .w_full()
                    .h(px(24.))
                    .gap_2()
                    .px_2()
                    .whitespace_nowrap()
                    .when(on, |el| el.bg(active))
                    .child(
                        div()
                            .flex_none()
                            .w(px(12.))
                            .text_color(mark_color)
                            .child(mark),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(muted)
                            .child(format_time(entry.at)),
                    )
                    .children(event_name(&entry).map(|name| {
                        div()
                            .flex_none()
                            .max_w(px(160.))
                            .truncate()
                            .text_color(sent)
                            .child(name.to_string())
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(mono.clone())
                            .text_color(color)
                            .child(one_line(&entry)),
                    )
                    .children(size.map(|s| div().flex_none().text_color(muted).child(s)))
                    .cursor_pointer()
                    .when(!on, |el| el.hover(|s| s.bg(hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let same = this.selected.as_ref().is_some_and(|e| e.id == entry.id);
                        this.select((!same).then(|| Arc::clone(&entry)), cx)
                    }))
                    .into_any_element()
            })
            .collect()
    }

    fn render_detail(&self, entry: &LogEntry, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, border, warning) = (theme.muted_foreground, theme.border, theme.warning);
        let (what, unresolved) = match &entry.kind {
            LogKind::Sent { unresolved, .. } => ("Sent", unresolved.join(", ")),
            LogKind::Received(_) | LogKind::Event { .. } => ("Received", String::new()),
            _ => ("Connection", String::new()),
        };
        let mut title = format!("{what} at {}", format_time(entry.at));
        if let LogKind::Event { name, id, .. } = &entry.kind {
            if !name.is_empty() {
                title.push_str(&format!(" · {name}"));
            }
            if let Some(id) = id {
                title.push_str(&format!(" · id {id}"));
            }
        }
        let title = SharedString::from(title);
        v_flex()
            .id("ws-detail")
            .flex_1()
            .min_h_0()
            .border_t_1()
            .border_color(border)
            .child(
                h_flex()
                    .px_2()
                    .py_1()
                    .gap_2()
                    .text_sm()
                    .text_color(muted)
                    .child(
                        div()
                            .id("ws-detail-title")
                            .aria_label(title.clone())
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(title),
                    )
                    .when(!unresolved.is_empty(), |el| {
                        el.child(
                            div()
                                .text_color(warning)
                                .child(format!("Unresolved: {unresolved}")),
                        )
                    })
                    .child(
                        div().id("ws-detail-close").test_support().child(
                            icon_button("button", IconName::Close, "Close Message")
                                .on_click(cx.listener(|this, _, _, cx| this.select(None, cx))),
                        ),
                    ),
            )
            .child(div().flex_1().min_h_0().child(self.detail.clone()))
    }
}

impl Render for MessagesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let list = if !self.any {
            empty_state(
                "ws-empty",
                IconName::Inbox,
                "No messages",
                Some(EmptyHint::Text(
                    "Messages sent and received show here".into(),
                )),
                cx,
            )
        } else if self.rows.is_empty() {
            div()
                .id("ws-no-match")
                .test_support()
                .p_2()
                .text_color(muted)
                .child("No matching messages")
                .into_any_element()
        } else {
            uniform_list(
                "ws-rows",
                self.rows.len(),
                cx.processor(|this, range: Range<usize>, _, cx| this.render_rows(range, cx)),
            )
            .track_scroll(&self.scroll)
            .size_full()
            .text_sm()
            .into_any_element()
        };
        let detail = self.selected.clone();
        v_flex()
            .id("ws-messages")
            .size_full()
            .child(
                h_flex()
                    .px_2()
                    .py_1()
                    .gap_2()
                    .child(
                        div()
                            .id("ws-filter")
                            .test_support()
                            .on_action(cx.listener(|this, _: &Escape, window, cx| {
                                this.leave_to.focus(window, cx);
                            }))
                            .w_64()
                            .child(Input::new(&self.filter).small()),
                    )
                    .child(
                        div().id("ws-clear").test_support().child(
                            icon_button("button", IconName::Delete, "Clear Messages")
                                .on_click(cx.listener(|this, _, _, cx| this.clear(cx))),
                        ),
                    ),
            )
            .child(div().flex_1().min_h_0().child(list))
            .when_some(detail, |el, entry| el.child(self.render_detail(&entry, cx)))
    }
}
