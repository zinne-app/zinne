//! Dialog and notification pieces: the error and info notes, a labelled
//! message, the confirm footer and the three dialog widths.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::notification::{Notification, NotificationType};
use gpui_kit::{
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, div, px,
};

/// The three dialog widths: S for confirms, Save As and cURL; M for imports,
/// the palette and the finder; L for Environments, Cookies, Import Report
/// and Update from OpenAPI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogSize {
    S,
    M,
    L,
}

impl DialogSize {
    pub fn width(self) -> Pixels {
        match self {
            DialogSize::S => px(480.),
            DialogSize::M => px(640.),
            DialogSize::L => px(960.),
        }
    }
}

/// An error notification. Its message is an element with the id
/// `notification-message` and the message as its label.
pub fn error_note(message: impl Into<SharedString>) -> Notification {
    note(NotificationType::Error, message.into())
}

/// An info notification, its message shown like [`error_note`]'s.
pub fn info_note(message: impl Into<SharedString>) -> Notification {
    note(NotificationType::Info, message.into())
}

fn note(kind: NotificationType, message: SharedString) -> Notification {
    Notification::new().with_type(kind).content(move |_, _, _| {
        div()
            .id("notification-message")
            .aria_label(message.clone())
            .test_support()
            .text_sm()
            .child(message.clone())
            .into_any_element()
    })
}

/// A piece of dialog text with the id `id` and the text as its label.
pub fn message_element(id: &'static str, text: SharedString) -> impl IntoElement {
    div()
        .id(id)
        .aria_label(text.clone())
        .test_support()
        .child(text)
}

/// The footer of a dialog that only shows things: one Done (id
/// `dialog-done`) that closes it.
pub fn done_footer() -> DialogFooter {
    DialogFooter::new().child(
        div()
            .id("dialog-done")
            .test_support()
            .child(DialogClose::new().trigger(|b| b.label("Done"))),
    )
}

/// Done, for a dialog whose `on_ok` decides whether it closes yet.
pub fn done_action_footer() -> DialogFooter {
    DialogFooter::new().child(
        div()
            .id("dialog-done")
            .test_support()
            .child(DialogAction::new().child(Button::new("done").label("Done"))),
    )
}

/// Cancel, then a danger button `ok` that confirms.
pub fn confirm_footer(ok: &'static str) -> impl IntoElement {
    DialogFooter::new()
        .child(DialogClose::new().trigger(|b| b.label("Cancel")))
        .child(DialogAction::new().child(Button::new("confirm").danger().label(ok)))
}
