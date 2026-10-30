//! Saving and quitting: the Save As dialog, the prompt for unsaved changes
//! on quit, and the error notifications they (and the tab strip) show.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::base::actions::Confirm;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::notification::{Notification, NotificationType};
use gpui_kit::component::select::{Select, SelectState};
use gpui_kit::component::{IndexPath, WindowExt as _, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Div, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, TestSupportExt as _, Window, div, px,
};
use zinne_core::collection::{Folder, Node, RelPath};
use zinne_core::fsops::slugify;
use zinne_workspace::workspace::{TabId, WorkspaceError};

use crate::model::{WorkspaceModel, parent_of};
use crate::sidebar::message_element;

/// A select inside a dialog. Enter on the closed select opens it, then
/// gpui-kit lets the Confirm through to the dialog: stop it here, so Enter
/// on the select never confirms the dialog.
pub(crate) fn dialog_select(select: impl IntoElement) -> Div {
    div()
        .on_action(|_: &Confirm, _, cx| cx.stop_propagation())
        .child(select)
}

/// An error notification. Its message is an element with the id
/// `notification-message` and the message as its label.
pub fn error_note(message: impl Into<SharedString>) -> Notification {
    note(NotificationType::Error, message.into())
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

/// An info notification, its message shown like [`error_note`]'s.
pub fn info_note(message: impl Into<SharedString>) -> Notification {
    note(NotificationType::Info, message.into())
}

/// Every folder of the tree, depth first in tree order, the root first.
fn folders_of(folder: &Folder, out: &mut Vec<RelPath>) {
    out.push(folder.path.clone());
    for node in &folder.children {
        if let Node::Folder(f) = node {
            folders_of(f, out);
        }
    }
}

/// How a folder is listed: `/` for the collection root.
fn folder_label(path: &RelPath) -> SharedString {
    if path.is_root() {
        "/".into()
    } else {
        path.as_str().to_string().into()
    }
}

/// Save As: where in the collection (a folder) and under what name. The
/// file is `slugify(name).toml` in that folder.
pub struct SaveAsDialog {
    model: Entity<WorkspaceModel>,
    tab: TabId,
    folders: Vec<RelPath>,
    folder: Entity<SelectState<Vec<SharedString>>>,
    name: Entity<InputState>,
}

impl SaveAsDialog {
    /// Open the dialog for `tab`, starting in its folder with its name.
    /// `None` when the tab or its collection is gone.
    pub fn open(
        model: Entity<WorkspaceModel>,
        tab: TabId,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Entity<Self>> {
        let ws = &model.read(cx).ws;
        let t = ws.tab(tab)?;
        let mut folders = Vec::new();
        folders_of(&ws.collection(t.collection)?.collection.tree, &mut folders);
        let current = match (&t.location, &t.folder) {
            (Some(l), _) => parent_of(l),
            (None, Some(f)) => f.clone(),
            (None, None) => RelPath::root(),
        };
        let start = folders.iter().position(|f| *f == current).unwrap_or(0);
        let title = t.title();
        let view = cx.new(|cx| {
            let labels = folders.iter().map(folder_label).collect();
            let folder =
                cx.new(|cx| SelectState::new(labels, Some(IndexPath::new(start)), window, cx));
            let name = cx.new(|cx| InputState::new(window, cx).default_value(title));
            SaveAsDialog {
                model,
                tab,
                folders,
                folder,
                name,
            }
        });
        let dialog_view = view.clone();
        let first = Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if first.replace(false) {
                let name = dialog_view.read(cx).name.clone();
                name.focus_handle(cx).focus(window, cx);
            }
            let on_ok = dialog_view.clone();
            dialog
                .title("Save As")
                .w(px(480.))
                .child(dialog_view.clone())
                .footer(
                    DialogFooter::new()
                        .child(DialogClose::new().trigger(|b| b.label("Cancel")))
                        .child(
                            DialogAction::new().child(
                                div().id("save-as-save").test_support().child(
                                    Button::new("save-as-save-button").primary().label("Save"),
                                ),
                            ),
                        ),
                )
                .on_ok(move |_, _, cx| on_ok.update(cx, |d, cx| d.confirm(cx)))
        });
        Some(view)
    }

    /// The folders offered, `/` for the collection root.
    pub fn folders(&self) -> Vec<String> {
        self.folders
            .iter()
            .map(|f| folder_label(f).to_string())
            .collect()
    }

    /// The label of the folder now chosen.
    pub fn selected_folder(&self, cx: &App) -> String {
        let ix = self
            .folder
            .read(cx)
            .selected_index(cx)
            .map_or(0, |ix| ix.row);
        self.folders
            .get(ix)
            .map_or_else(|| folder_label(&RelPath::root()), folder_label)
            .to_string()
    }

    /// Pick the folder listed as `label`.
    pub fn select_folder(&mut self, label: &str, window: &mut Window, cx: &mut Context<Self>) {
        let label = SharedString::from(label.to_string());
        self.folder
            .update(cx, |s, cx| s.set_selected_value(&label, window, cx));
    }

    pub fn focus_name(&self, window: &mut Window, cx: &mut App) {
        self.name.focus_handle(cx).focus(window, cx);
    }

    /// Queue the save under the chosen folder and name. An empty name keeps
    /// the dialog open.
    fn confirm(&mut self, cx: &mut Context<Self>) -> bool {
        let name = self.name.read(cx).value().trim().to_string();
        if name.is_empty() {
            return false;
        }
        let ix = self
            .folder
            .read(cx)
            .selected_index(cx)
            .map_or(0, |ix| ix.row);
        let folder = self.folders.get(ix).cloned().unwrap_or_else(RelPath::root);
        let path = folder.join(&format!("{}.toml", slugify(&name)));
        let tab = self.tab;
        self.model.update(cx, |m, cx| {
            m.ws.update_draft(tab, |r| r.name = name);
            m.queue_save_as(tab, path, cx);
            cx.notify();
        });
        true
    }
}

impl Render for SaveAsDialog {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("save-as")
            .test_support()
            .gap_2()
            .child("Folder")
            .child(dialog_select(
                Select::new(&self.folder).accessibility_label("Folder"),
            ))
            .child("Name")
            .child(Input::new(&self.name))
    }
}

/// The second sentence of every unsaved-changes prompt.
pub(crate) const LOST_IF_NOT_SAVED: &str = "Your changes will be lost if you don't save them.";

/// `1 request has unsaved changes.`, `2 requests have unsaved changes.`
pub fn unsaved_requests(count: usize) -> String {
    match count {
        1 => "1 request has unsaved changes.".to_string(),
        n => format!("{n} requests have unsaved changes."),
    }
}

/// Ask what to do with `count` unsaved changes before quitting: Save All
/// (also Enter), Don't Save, or Cancel (also Escape). `on_closed` runs
/// however the prompt goes away.
pub(crate) fn open_quit_dialog(
    count: usize,
    on_save_all: impl Fn(&mut Window, &mut App) + 'static,
    on_discard: impl Fn(&mut Window, &mut App) + 'static,
    on_closed: impl Fn(&mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let message: SharedString = format!("{} {LOST_IF_NOT_SAVED}", unsaved_requests(count)).into();
    let on_save_all = Rc::new(on_save_all);
    let on_discard = Rc::new(on_discard);
    let on_closed = Rc::new(on_closed);
    window.open_dialog(cx, move |dialog, _, _| {
        let (on_save_all, on_discard) = (on_save_all.clone(), on_discard.clone());
        let (closed_by_discard, on_closed) = (on_closed.clone(), on_closed.clone());
        dialog
            .title(message_element(
                "quit-title",
                "Save Changes Before Quitting?".into(),
            ))
            .child(message_element("quit-message", message.clone()))
            .footer(
                DialogFooter::new()
                    .child(
                        div().id("quit-discard").test_support().child(
                            Button::new("quit-discard-button")
                                .label("Don't Save")
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    closed_by_discard(cx);
                                    on_discard(window, cx);
                                }),
                        ),
                    )
                    .child(div().flex_1())
                    .child(DialogClose::new().trigger(|b| b.label("Cancel")))
                    .child(
                        DialogAction::new().child(
                            div().id("quit-save-all").test_support().child(
                                Button::new("quit-save-all-button")
                                    .primary()
                                    .label("Save All"),
                            ),
                        ),
                    ),
            )
            .on_ok(move |_, window, cx| {
                on_save_all(window, cx);
                true
            })
            .on_close(move |_, _, cx| on_closed(cx))
    });
}

/// The saves Save All is waiting for before quitting.
pub(crate) struct PendingQuit {
    waiting: HashSet<TabId>,
}

impl PendingQuit {
    pub(crate) fn new(tabs: impl IntoIterator<Item = TabId>) -> Self {
        PendingQuit {
            waiting: tabs.into_iter().collect(),
        }
    }

    /// A save finished: `Some(true)` when it was the last and all went
    /// through, `Some(false)` when it failed, `None` while others are left
    /// (or it wasn't one of ours).
    pub(crate) fn finished(
        &mut self,
        tab: TabId,
        result: &Result<(), WorkspaceError>,
    ) -> Option<bool> {
        if !self.waiting.remove(&tab) {
            return None;
        }
        // A stale save did write; only its collection is reloaded.
        if !matches!(result, Ok(()) | Err(WorkspaceError::StaleSave)) {
            return Some(false);
        }
        self.waiting.is_empty().then_some(true)
    }

    /// Stop waiting for tabs that closed (their save never starts): `Some(true)`
    /// when nothing is left to wait for.
    pub(crate) fn forget_closed(&mut self, open: impl Fn(TabId) -> bool) -> Option<bool> {
        let before = self.waiting.len();
        self.waiting.retain(|t| open(*t));
        (self.waiting.len() < before && self.waiting.is_empty()).then_some(true)
    }
}

/// Quit: save the settings off the UI thread, let the disk work in flight
/// land (see [`WorkspaceModel::quit_when_idle`]), then exit.
pub(crate) fn finish_quit(model: &Entity<WorkspaceModel>, cx: &mut App) {
    model.update(cx, |m, cx| m.quit_when_idle(cx));
}
