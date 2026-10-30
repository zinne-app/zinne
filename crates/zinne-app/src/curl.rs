//! cURL in the app: the "New Request from cURL…" dialog, a command pasted
//! into the URL bar, and "Copy as cURL" with its once-per-session prompt
//! before secret values are copied (D2, D3, R19). None of it touches disk.

use std::cell::Cell;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, v_flex};
use gpui_kit::{
    App, AppContext as _, ClipboardItem, Context, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, Styled as _, TestSupportExt as _,
    Window, div, prelude::FluentBuilder as _,
};
use zinne_curl::{CurlError, looks_like_curl, notice_summary};
use zinne_workspace::curl::CurlCopy;
use zinne_workspace::workspace::TabId;

use crate::env::current_collection;
use crate::model::WorkspaceModel;
use crate::ui::dialog::DialogSize;
use crate::ui::dialog::message_element;
use crate::ui::dialog::{error_note, info_note};

/// How a command that doesn't parse is reported.
fn invalid(e: &CurlError) -> String {
    format!("Not a valid cURL command: {e}")
}

/// "New Request from cURL…": a box to paste a command into. Create opens it
/// as a new unsaved draft tab in the current collection.
pub struct CurlDialog {
    model: Entity<WorkspaceModel>,
    input: Entity<TextareaState>,
    error: Option<SharedString>,
}

impl CurlDialog {
    /// Open the dialog. `None` when no collection is open.
    pub fn open(
        model: Entity<WorkspaceModel>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Entity<Self>> {
        current_collection(&model.read(cx).ws)?;
        let view = cx.new(|cx| CurlDialog {
            model,
            input: cx.new(|cx| {
                // Enter creates (the dialog's confirm); Shift-Enter adds a line.
                TextareaState::new(window, cx)
                    .rows(8)
                    .submit_on_enter(true)
                    .placeholder("Paste a cURL command")
            }),
            error: None,
        });
        let dialog_view = view.clone();
        let first = Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if first.replace(false) {
                let input = dialog_view.read(cx).input.clone();
                input.focus_handle(cx).focus(window, cx);
            }
            let on_ok = dialog_view.clone();
            dialog
                .title("New Request from cURL")
                .w(DialogSize::S.width())
                .child(dialog_view.clone())
                .footer(
                    DialogFooter::new()
                        .child(DialogClose::new().trigger(|b| b.label("Cancel")))
                        .child(
                            DialogAction::new().child(
                                div().id("curl-create").test_support().child(
                                    Button::new("curl-create-button").primary().label("Create"),
                                ),
                            ),
                        ),
                )
                .on_ok(move |_, window, cx| on_ok.update(cx, |d, cx| d.create(window, cx)))
        });
        Some(view)
    }

    /// The command typed so far.
    pub fn value(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    /// Open the command as a new draft tab; a parse error keeps the dialog
    /// open and shows under the box.
    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let command = self.input.read(cx).value();
        let created = self.model.update(cx, |m, cx| {
            let c = current_collection(&m.ws)?;
            let created = m.ws.new_draft_from_curl(c, &command);
            cx.notify();
            Some(created)
        });
        match created {
            Some(Err(e)) => {
                self.error = Some(invalid(&e).into());
                cx.notify();
                false
            }
            Some(Ok((_, notices))) => {
                if let Some(summary) = notice_summary(&notices) {
                    window.push_notification(info_note(summary), cx);
                }
                true
            }
            // The collection closed meanwhile.
            None => true,
        }
    }
}

impl Render for CurlDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let danger = cx.theme().danger;
        v_flex()
            .id("curl-dialog")
            .test_support()
            .gap_2()
            .child(Textarea::new(&self.input))
            .when_some(self.error.clone(), |el, error| {
                el.child(
                    div()
                        .text_sm()
                        .text_color(danger)
                        .child(message_element("curl-error", error)),
                )
            })
    }
}

/// The URL bar's paste hook: a cURL command replaces the tab's draft (D2)
/// instead of being inserted. Returns whether the paste was taken.
pub(crate) fn paste_into_tab(
    model: &Entity<WorkspaceModel>,
    tab: TabId,
    item: &ClipboardItem,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let Some(text) = item.text().filter(|t| looks_like_curl(t)) else {
        return false;
    };
    let replaced = model.update(cx, |m, cx| {
        let replaced = m.ws.replace_draft_from_curl(tab, &text);
        cx.notify();
        replaced
    });
    match replaced {
        Err(e) => window.push_notification(error_note(invalid(&e)), cx),
        Ok(notices) => {
            if let Some(summary) = notice_summary(&notices) {
                window.push_notification(info_note(summary), cx);
            }
        }
    }
    true
}

/// `Copied as cURL`, plus `· Unresolved: a, b` when variables were left
/// unresolved.
pub fn copied_message(unresolved: &[String]) -> String {
    if unresolved.is_empty() {
        "Copied as cURL".to_string()
    } else {
        format!("Copied as cURL · Unresolved: {}", unresolved.join(", "))
    }
}

fn write_copy(copy: &CurlCopy, window: &mut Window, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(copy.text.clone()));
    window.push_notification(info_note(copied_message(&copy.unresolved)), cx);
}

/// Copy the tab's request as a cURL command. When it holds secret values
/// in plain text, ask first, once per session (R19).
pub(crate) fn copy_as_curl(
    model: &Entity<WorkspaceModel>,
    tab: TabId,
    window: &mut Window,
    cx: &mut App,
) {
    let m = model.read(cx);
    let Some(copy) = m.ws.copy_as_curl(tab) else {
        return;
    };
    if !copy.has_secret || m.secret_copy_confirmed {
        return write_copy(&copy, window, cx);
    }
    // A prompt (or another dialog) is already up: don't stack a second one.
    if window.has_active_dialog(cx) {
        return;
    }
    let model = model.clone();
    let message: SharedString = "This copies secret values in plain text.".into();
    window.open_dialog(cx, move |dialog, _, _| {
        let (model, copy) = (model.clone(), copy.clone());
        dialog
            .w(DialogSize::S.width())
            .title(message_element(
                "copy-secret-title",
                "Copy Secret Values?".into(),
            ))
            .child(message_element("copy-secret-message", message.clone()))
            .footer(
                DialogFooter::new()
                    .child(DialogClose::new().trigger(|b| b.label("Cancel")))
                    .child(
                        DialogAction::new().child(
                            div().id("copy-secret-confirm").test_support().child(
                                Button::new("copy-secret-confirm-button")
                                    .primary()
                                    .label("Copy"),
                            ),
                        ),
                    ),
            )
            .on_ok(move |_, window, cx| {
                model.update(cx, |m, _| m.secret_copy_confirmed = true);
                write_copy(&copy, window, cx);
                true
            })
    });
}
