//! "New Collection…": a dialog asking for a name and a parent folder, then an
//! empty collection written there and opened.

use std::cell::Cell;
use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, PathPromptOptions, Render, SharedString, Styled as _, TestSupportExt as _,
    Window, div, prelude::FluentBuilder as _,
};
use zinne_core::collection::create_collection;
use zinne_workspace::workspace::Workspace;

use crate::env::current_collection;
use crate::model::WorkspaceModel;
use crate::openapi::valid_folder_name;
use crate::ui::dialog::{DialogSize, error_note, message_element};

const DEFAULT_NAME: &str = "New Collection";

/// Where a new collection goes by default: next to the current collection,
/// else in the home folder.
fn default_destination(ws: &Workspace) -> PathBuf {
    current_collection(ws)
        .and_then(|c| ws.collection(c))
        .and_then(|o| o.collection.root.parent().map(Path::to_path_buf))
        .or_else(dirs::home_dir)
        .unwrap_or_default()
}

/// The New Collection dialog: the parent folder and the collection's name,
/// which is also its folder's name.
pub struct NewCollectionDialog {
    model: Entity<WorkspaceModel>,
    parent: PathBuf,
    name: Entity<InputState>,
    error: Option<SharedString>,
    creating: bool,
}

impl NewCollectionDialog {
    pub(crate) fn open(
        model: Entity<WorkspaceModel>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        let parent = default_destination(&model.read(cx).ws);
        let view = cx.new(|cx| NewCollectionDialog {
            model,
            parent,
            name: cx.new(|cx| InputState::new(window, cx).default_value(DEFAULT_NAME)),
            error: None,
            creating: false,
        });
        let dialog_view = view.clone();
        let first = Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if first.replace(false) {
                let name = dialog_view.read(cx).name.clone();
                name.update(cx, |s, cx| {
                    s.focus(window, cx);
                    s.select_all(window, cx);
                });
            }
            let on_ok = dialog_view.clone();
            dialog
                .title("New Collection")
                .w(DialogSize::M.width())
                .child(dialog_view.clone())
                .footer(
                    DialogFooter::new()
                        .child(DialogClose::new().trigger(|b| b.label("Cancel")))
                        .child(
                            DialogAction::new().child(
                                div().id("new-collection-confirm").test_support().child(
                                    Button::new("new-collection-confirm-button")
                                        .primary()
                                        .label("Create"),
                                ),
                            ),
                        ),
                )
                // The dialog closes once the collection is written and opened.
                .on_ok(move |_, window, cx| {
                    on_ok.update(cx, |d, cx| d.create(window, cx));
                    false
                })
        });
        view
    }

    /// The folder the new collection is created in.
    pub fn destination(&self) -> &Path {
        &self.parent
    }

    pub fn set_destination(&mut self, parent: PathBuf, cx: &mut Context<Self>) {
        self.parent = parent;
        self.error = None;
        cx.notify();
    }

    /// The collection's name as typed.
    pub fn name(&self, cx: &App) -> String {
        self.name.read(cx).value().trim().to_string()
    }

    pub fn set_name(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let name = name.to_string();
        self.name.update(cx, |s, cx| s.set_value(name, window, cx));
    }

    /// Ask for the parent folder.
    fn choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let parent = match picked.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                Ok(Err(e)) => {
                    let note = error_note(format!("Couldn't ask for a folder: {e}"));
                    cx.update(|window, cx| window.push_notification(note, cx))
                        .ok();
                    None
                }
                // Cancelled.
                _ => None,
            };
            if let Some(parent) = parent {
                this.update(cx, |d, cx| d.set_destination(parent, cx)).ok();
            }
        })
        .detach();
    }

    /// Write the collection off the UI thread, then open it. An error shows
    /// in the dialog, which stays open; an existing folder is refused and
    /// nothing is written.
    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.creating {
            return;
        }
        let name = self.name(cx);
        if !valid_folder_name(&name) {
            self.error = Some("Enter a folder name, without slashes".into());
            cx.notify();
            return;
        }
        let dest = self.parent.join(&name);
        let write = cx.background_spawn(async move { create_collection(&dest, &name) });
        self.creating = true;
        self.error = None;
        cx.notify();
        let model = self.model.clone();
        cx.spawn_in(window, async move |this, cx| {
            let root = match write.await {
                Ok(root) => root,
                Err(e) => {
                    let message = format!("Couldn't create the collection: {e}");
                    let shown = this.update(cx, |d, cx| {
                        d.creating = false;
                        d.error = Some(message.clone().into());
                        cx.notify();
                    });
                    // Cancelled meanwhile: the dialog is gone, so say it here.
                    if shown.is_err() {
                        cx.update(|window, cx| window.push_notification(error_note(message), cx))
                            .ok();
                    }
                    return;
                }
            };
            let Ok(open) =
                cx.update(|_, cx| model.update(cx, |m, cx| m.open_in_background(root.clone(), cx)))
            else {
                return;
            };
            let opened = open.await;
            cx.update(|window, cx| {
                // Unless it was cancelled meanwhile.
                if this.upgrade().is_some() {
                    window.close_dialog(cx);
                }
                match opened {
                    Ok(Some(_)) => {}
                    Ok(None) => {
                        let message = format!("Couldn't open {}", root.display());
                        window.push_notification(error_note(message), cx);
                    }
                    Err(e) => window.push_notification(error_note(e.to_string()), cx),
                }
            })
            .ok();
        })
        .detach();
    }
}

impl Render for NewCollectionDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let danger = cx.theme().danger;
        let parent: SharedString = self.parent.display().to_string().into();
        v_flex()
            .id("new-collection-dialog")
            .test_support()
            .gap_2()
            .child("Name")
            .child(Input::new(&self.name))
            .child("Location")
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(message_element("new-collection-destination", parent)),
                    )
                    .child(
                        div().id("new-collection-choose").test_support().child(
                            Button::new("new-collection-choose-button")
                                .label("Choose…")
                                .on_click(cx.listener(|d, _, window, cx| d.choose(window, cx))),
                        ),
                    ),
            )
            .when_some(self.error.clone(), |el, error| {
                el.child(
                    div()
                        .text_sm()
                        .text_color(danger)
                        .child(message_element("new-collection-error", error)),
                )
            })
    }
}
