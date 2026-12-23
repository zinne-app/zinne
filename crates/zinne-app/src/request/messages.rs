//! The Messages sub-tab of a WebSocket or gRPC request: the saved messages,
//! and an editor for the selected one with its Send button.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, Input, InputEvent, InputState};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, IndexPath, Sizable as _, h_flex, v_flex,
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, TestSupportExt as _, Window, div, prelude::FluentBuilder as _, px,
};
use zinne_core::model::{Message, MessageKind};
use zinne_workspace::grpc::CallKind;

use super::choice::{Choice, label_of};
use crate::ui::buttons::icon_button;

/// The message types: the id the file stores and the name the select shows.
pub const MESSAGE_KINDS: [Choice; 3] = [
    Choice::new("text", "Text"),
    Choice::new("json", "JSON"),
    Choice::new("binary", "Binary (Base64)"),
];

#[derive(Clone, Debug, PartialEq)]
pub enum MessagesEvent {
    Changed(Vec<Message>),
    Select(usize),
    /// Send the selected message.
    Send,
    /// There are no more messages for the gRPC call.
    Finish,
}

/// What the messages are for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MessageUse {
    #[default]
    WebSocket,
    /// A gRPC method; `None` until it is known which.
    Grpc(Option<CallKind>),
}

/// What message `ix` is called: its name, or its number.
pub fn message_title(message: &Message, ix: usize) -> String {
    match message.name.trim() {
        "" => format!("Message {}", ix + 1),
        name => name.to_string(),
    }
}

pub struct MessagesEditor {
    messages: Vec<Message>,
    selected: usize,
    /// Messages can be sent now.
    connected: bool,
    used: MessageUse,
    /// The last example filled in.
    example: Option<String>,
    name: Entity<InputState>,
    kind: Entity<SelectState<Vec<Choice>>>,
    editor: Entity<EditorState>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<MessagesEvent> for MessagesEditor {}

impl MessagesEditor {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name (optional)"));
        let kind = cx.new(|cx| {
            let first = Some(IndexPath::default());
            SelectState::new(MESSAGE_KINDS.to_vec(), first, window, cx)
        });
        let editor = cx.new(|cx| EditorState::new(window, cx).soft_wrap(true));
        let subscriptions = vec![
            cx.subscribe_in(&name, window, |this, name, event, _, cx| {
                if let InputEvent::Change = event {
                    let name = name.read(cx).value().to_string();
                    this.edit(cx, |m| m.name = name);
                }
            }),
            cx.subscribe_in(&kind, window, |this, _, event, _, cx| {
                let SelectEvent::Confirm(Some(id)) = event else {
                    return;
                };
                if let Some(kind) = MessageKind::from_id(id) {
                    this.choose_kind(kind, cx);
                }
            }),
            cx.subscribe_in(&editor, window, |this, editor, event, _, cx| {
                if let InputEvent::Change = event {
                    let text = editor.read(cx).value().to_string();
                    this.edit(cx, |m| m.content = text);
                }
            }),
        ];
        MessagesEditor {
            messages: Vec::new(),
            selected: 0,
            connected: false,
            used: MessageUse::default(),
            example: None,
            name,
            kind,
            editor,
            _subscriptions: subscriptions,
        }
    }

    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    /// The text of the message editor.
    pub fn text(&self, cx: &App) -> String {
        self.editor.read(cx).value().to_string()
    }

    /// Write messages for `used` from now on.
    pub fn set_use(&mut self, used: MessageUse, cx: &mut Context<Self>) {
        if self.used != used {
            self.used = used;
            self.highlight(self.current().kind, cx);
            cx.notify();
        }
    }

    /// Fill in `json`: into the selected message, or a new one. With
    /// `only_untouched`, only when it is blank or an example itself.
    pub fn use_example(
        &mut self,
        json: String,
        only_untouched: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let content = self.current().content;
        let untouched = matches!(content.trim(), "" | "{}")
            || self.example.as_ref().is_some_and(|e| *e == content);
        if only_untouched && !untouched {
            return;
        }
        self.example = Some(json.clone());
        self.edit(cx, |m| m.content = json);
        self.fill(window, cx);
    }

    pub fn set_connected(&mut self, connected: bool, cx: &mut Context<Self>) {
        if self.connected != connected {
            self.connected = connected;
            cx.notify();
        }
    }

    /// Show `messages` with the one at `selected` in the editor. Emits
    /// nothing.
    pub fn set(
        &mut self,
        messages: &[Message],
        selected: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.messages = messages.to_vec();
        self.selected = selected;
        self.fill(window, cx);
    }

    /// Put the selected message in the inputs. With no message they are
    /// blank, and typing makes the first one.
    fn fill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let message = self.current();
        self.name
            .update(cx, |s, cx| s.set_value(message.name, window, cx));
        self.kind.update(cx, |s, cx| {
            s.set_selected_value(&message.kind.id(), window, cx)
        });
        self.highlight(message.kind, cx);
        self.editor
            .update(cx, |s, cx| s.set_value(message.content, window, cx));
        cx.notify();
    }

    fn highlight(&self, kind: MessageKind, cx: &mut Context<Self>) {
        let language = match kind {
            _ if self.used != MessageUse::WebSocket => "json",
            MessageKind::Json => "json",
            MessageKind::Text | MessageKind::Binary => "plain",
        };
        self.editor
            .update(cx, |s, cx| s.set_highlighter(language, cx));
    }

    fn current(&self) -> Message {
        self.messages
            .get(self.selected)
            .cloned()
            .unwrap_or_else(|| Message {
                kind: match self.used {
                    MessageUse::WebSocket => MessageKind::default(),
                    MessageUse::Grpc(_) => MessageKind::Json,
                },
                ..Message::default()
            })
    }

    /// Change the selected message, making it when there is none.
    fn edit(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Message)) {
        let mut message = self.current();
        f(&mut message);
        if message == self.current() {
            return;
        }
        match self.messages.get_mut(self.selected) {
            Some(m) => *m = message,
            None => {
                self.messages.push(message);
                self.selected = self.messages.len() - 1;
            }
        }
        self.changed(cx);
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(MessagesEvent::Changed(self.messages.clone()));
        cx.notify();
    }

    /// Change the selected message's type, keeping its text.
    pub fn choose_kind(&mut self, kind: MessageKind, cx: &mut Context<Self>) {
        self.highlight(kind, cx);
        self.edit(cx, |m| m.kind = kind);
    }

    pub fn select(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix == self.selected || ix >= self.messages.len() {
            return;
        }
        self.selected = ix;
        cx.emit(MessagesEvent::Select(ix));
        self.fill(window, cx);
    }

    /// Add a message of the selected one's type and select it.
    pub fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let kind = self.current().kind;
        self.messages.push(Message {
            kind,
            ..Message::default()
        });
        self.changed(cx);
        self.selected = self.messages.len() - 1;
        cx.emit(MessagesEvent::Select(self.selected));
        self.fill(window, cx);
    }

    /// Delete the selected message and select the one that takes its place.
    pub fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected >= self.messages.len() {
            return;
        }
        self.messages.remove(self.selected);
        self.changed(cx);
        self.selected = self.selected.min(self.messages.len().saturating_sub(1));
        cx.emit(MessagesEvent::Select(self.selected));
        self.fill(window, cx);
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (active, border) = (theme.list_active, theme.border);
        let (fg, muted, hover) = (theme.foreground, theme.muted_foreground, theme.list_hover);
        let items: Vec<_> = self
            .messages
            .iter()
            .enumerate()
            .map(|(ix, m)| {
                let title = SharedString::from(message_title(m, ix));
                let on = ix == self.selected;
                div()
                    .id(("message", ix))
                    .aria_label(title.clone())
                    .test_support()
                    .max_w(px(200.))
                    .truncate()
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .border_1()
                    .border_color(border)
                    .text_sm()
                    .text_color(if on { fg } else { muted })
                    .when(on, |el| el.bg(active))
                    .when(!on, |el| el.hover(|s| s.bg(hover)))
                    .cursor_pointer()
                    .child(title)
                    .on_click(cx.listener(move |this, _, window, cx| this.select(ix, window, cx)))
            })
            .collect();
        h_flex()
            .id("messages-list")
            .flex_wrap()
            .gap_1()
            .children(items)
            .child(
                div().id("message-add").test_support().child(
                    icon_button("button", IconName::Plus, "Add Message")
                        .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                ),
            )
    }
}

impl Render for MessagesEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let has_message = self.selected < self.messages.len();
        let can_send = self.connected && has_message;
        let kind = self.current().kind;
        let muted = cx.theme().muted_foreground;
        let websocket = self.used == MessageUse::WebSocket;
        let call = match self.used {
            MessageUse::Grpc(call) => call,
            MessageUse::WebSocket => None,
        };
        let one = call.is_some_and(|c| !c.client_streams());
        let by_hand = websocket || call.is_some_and(|c| c.client_streams());
        let hint = match self.used {
            MessageUse::WebSocket if !self.connected => Some("Connect to send messages"),
            MessageUse::Grpc(_) if by_hand && !self.connected => {
                Some("Start the call to send messages. In a collection run, all of them are sent")
            }
            _ if one && self.messages.len() > 1 => {
                Some("This method takes one message: the first is sent")
            }
            _ => None,
        };
        // One message needs no list, unless there are more to get rid of.
        let listed = !one || self.messages.len() > 1;
        v_flex()
            .id("messages")
            .gap_2()
            .when(listed, |el| el.child(self.render_list(cx)))
            .when(listed, |el| {
                el.child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .id("message-name")
                                .test_support()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&self.name).small()),
                        )
                        .when(websocket, |el| {
                            el.child(
                                div()
                                    .id("message-kind")
                                    .aria_label(label_of(&MESSAGE_KINDS, kind.id()))
                                    .test_support()
                                    .w(px(150.))
                                    .flex_none()
                                    .child(Select::new(&self.kind).small()),
                            )
                        })
                        .child(
                            div().id("message-delete").test_support().child(
                                icon_button("button", IconName::Delete, "Delete Message")
                                    .disabled(!has_message)
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.delete(window, cx)),
                                    ),
                            ),
                        )
                        .when(by_hand && !websocket, |el| {
                            el.child(
                                div().id("message-finish").test_support().child(
                                    Button::new("button")
                                        .small()
                                        .label("Finish")
                                        .tooltip("Tell the server there are no more messages")
                                        .disabled(!self.connected)
                                        .on_click(cx.listener(|_, _, _, cx| {
                                            cx.emit(MessagesEvent::Finish)
                                        })),
                                ),
                            )
                        })
                        .when(by_hand, |el| {
                            el.child(
                                div().id("message-send").test_support().child(
                                    Button::new("button")
                                        .primary()
                                        .small()
                                        .label("Send")
                                        .disabled(!can_send)
                                        .on_click(
                                            cx.listener(|_, _, _, cx| cx.emit(MessagesEvent::Send)),
                                        ),
                                ),
                            )
                        }),
                )
            })
            .child(
                div()
                    .id("message-editor")
                    .test_support()
                    .h(px(240.))
                    .child(Editor::new(&self.editor).h_full()),
            )
            .when_some(hint, |el, hint| {
                el.child(
                    div()
                        .id("message-hint")
                        .aria_label(hint)
                        .test_support()
                        .text_sm()
                        .text_color(muted)
                        .child(hint),
                )
            })
    }
}
