//! Request tabs: the tab strip with its close prompt, and the URL bar.
//! Saving from the close prompt goes through [`WorkspaceModel::queue_save`],
//! which writes off the UI thread.

pub mod url_bar;

use std::collections::HashSet;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex};
use gpui_kit::{
    Context, Entity, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, TestSupportExt as _,
    Window, div, prelude::FluentBuilder as _, px,
};
use rc_workspace::workspace::{CloseOutcome, Tab, TabId, Workspace};

use crate::model::{ModelEvent, WorkspaceModel};
use crate::sidebar::message_element;

/// The tab's strip label: its title, `●` when it has unsaved edits, `⚠` when
/// its file changed on disk under them.
pub fn tab_label(tab: &Tab) -> String {
    let mut label = tab.title();
    if tab.is_dirty() {
        label.push_str(" ●");
    }
    if tab.conflict.is_some() {
        label.push_str(" ⚠");
    }
    label
}

/// Activate the tab `delta` places after the active one, wrapping around.
pub fn cycle_tab(ws: &mut Workspace, delta: isize) {
    let tabs = ws.tabs();
    let Some(active) = ws.active_tab() else {
        return;
    };
    let Some(ix) = tabs.iter().position(|t| t.id == active) else {
        return;
    };
    let next = (ix as isize + delta).rem_euclid(tabs.len() as isize) as usize;
    let id = tabs[next].id;
    ws.activate_tab(id);
}

/// The tab strip. It also reports saves and runs that went wrong, as
/// notifications.
pub struct TabBar {
    model: Entity<WorkspaceModel>,
    /// Tabs to close once their save lands.
    closing: HashSet<TabId>,
    _subscriptions: Vec<Subscription>,
}

impl TabBar {
    pub fn new(model: Entity<WorkspaceModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe(&model, |this, model, cx| {
                // A tab closed some other way no longer waits for its save.
                let ws = &model.read(cx).ws;
                this.closing.retain(|t| ws.tab(*t).is_some());
                cx.notify()
            }),
            cx.subscribe_in(&model, window, |this, _, event, window, cx| {
                this.on_model_event(event, window, cx)
            }),
        ];
        TabBar {
            model,
            closing: HashSet::new(),
            _subscriptions: subscriptions,
        }
    }

    fn on_model_event(&mut self, event: &ModelEvent, window: &mut Window, cx: &mut Context<Self>) {
        let message = match event {
            ModelEvent::SaveFinished { tab, result } => {
                // A save requested by "Save" in the close prompt: close the
                // tab once it holds nothing unsaved.
                if self.closing.remove(tab) {
                    self.model.update(cx, |m, cx| {
                        if m.ws.tab(*tab).is_some_and(|t| !t.is_dirty()) {
                            m.ws.force_close_tab(*tab);
                            cx.notify();
                        }
                    });
                }
                match result {
                    Ok(()) => return,
                    Err(e) => format!("Could not save: {e}"),
                }
            }
            ModelEvent::RunFailed { message, .. } => format!("The request failed: {message}"),
            ModelEvent::RuntimeSaveFailed { error, .. } => {
                format!("Could not save runtime values: {error}")
            }
            _ => return,
        };
        window.push_notification(Notification::error(message), cx);
    }

    /// Close the tab, asking first when it has unsaved edits: "Save" writes
    /// them and closes the tab once the save lands, "Don't Save" discards
    /// them, "Cancel" keeps the tab.
    pub fn close_tab(&mut self, tab: TabId, window: &mut Window, cx: &mut Context<Self>) {
        let outcome = self.model.update(cx, |m, cx| {
            let outcome = m.ws.close_tab(tab);
            cx.notify();
            outcome
        });
        if outcome == CloseOutcome::Closed {
            return;
        }
        let title = self
            .model
            .read(cx)
            .ws
            .tab(tab)
            .map(Tab::title)
            .unwrap_or_default();
        let message: SharedString =
            format!("“{title}” has unsaved changes. Save them before closing?").into();
        let this = cx.entity();
        let model = self.model.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let (this, model) = (this.clone(), model.clone());
            dialog
                .title("Close Tab")
                .child(message_element("close-tab-message", message.clone()))
                .footer(
                    DialogFooter::new()
                        .child(DialogClose::new().trigger(|b| b.label("Cancel")))
                        .child(
                            div().id("close-discard").test_support().child(
                                Button::new("close-discard-button")
                                    .label("Don't Save")
                                    .on_click(move |_, window, cx| {
                                        model.update(cx, |m, cx| {
                                            m.ws.force_close_tab(tab);
                                            cx.notify();
                                        });
                                        window.close_dialog(cx);
                                    }),
                            ),
                        )
                        .child(
                            DialogAction::new().child(
                                div().id("close-save").test_support().child(
                                    Button::new("close-save-button").primary().label("Save"),
                                ),
                            ),
                        ),
                )
                .on_ok(move |_, _, cx| {
                    this.update(cx, |bar, cx| {
                        bar.closing.insert(tab);
                        bar.model.update(cx, |m, cx| m.queue_save(tab, cx));
                    });
                    true
                })
        });
    }
}

impl Render for TabBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ws = &self.model.read(cx).ws;
        let theme = cx.theme();
        let active = ws.active_tab();
        let tabs: Vec<_> = ws
            .tabs()
            .iter()
            .map(|t| {
                let id = t.id;
                let label: SharedString = tab_label(t).into();
                let selected = active == Some(id);
                div()
                    .id(("tab", id.0))
                    .aria_label(label.clone())
                    .test_support()
                    .flex_none()
                    .h_full()
                    .px_3()
                    .flex()
                    .items_center()
                    .max_w(px(220.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_sm()
                    .border_r_1()
                    .border_color(theme.border)
                    .when(selected, |el| {
                        el.bg(theme.tab_active)
                            .text_color(theme.tab_active_foreground)
                    })
                    .when(!selected, |el| el.text_color(theme.tab_foreground))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.model.update(cx, |m, cx| {
                            m.ws.activate_tab(id);
                            cx.notify();
                        });
                    }))
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |this, _, window, cx| this.close_tab(id, window, cx)),
                    )
            })
            .collect();
        h_flex()
            .id("tabs")
            .size_full()
            .overflow_x_scroll()
            .children(tabs)
    }
}
