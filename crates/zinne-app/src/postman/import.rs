//! Reading a Postman collection and the import dialog.
//! `PostmanImport::prepare` and `PostmanImport::write` only ever run inside
//! `background_spawn`.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _, IntoElement,
    KeyBinding, NoAction, ParentElement as _, PathPromptOptions, Render, SharedString, Styled as _,
    Subscription, Task, TestSupportExt as _, WeakEntity, Window, div, prelude::FluentBuilder as _,
};
use zinne_postman::{ImportResult, ImportSummary, PostmanError, PostmanImport, SecretCandidate};
use zinne_workspace::workspace::CollectionId;

use super::secrets::{SecretToggled, SecretsSection};
use crate::model::WorkspaceModel;
use crate::openapi::{default_destination, valid_folder_name};
use crate::report::ReportView;
use crate::shell::Shell;
use crate::ui::dialog::DialogSize;
use crate::ui::dialog::message_element;
use crate::ui::dialog::{error_note, info_note};

const BUTTONS_CONTEXT: &str = "PostmanButtons";

/// Around Choose… and Add environments… Enter is unbound, so it presses the
/// focused button instead of the dialog's Import.
pub fn key_bindings() -> Vec<KeyBinding> {
    vec![KeyBinding::new("enter", NoAction, Some(BUTTONS_CONTEXT))]
}

/// The id of the `Reading <file>…` notification.
pub(crate) struct ReadingPostman;

/// Read and map the collection `file` off the UI thread, saying so
/// meanwhile. The caller removes the [`ReadingPostman`] notification when it
/// resolves.
pub(crate) fn prepare(
    file: PathBuf,
    window: &mut Window,
    cx: &mut App,
) -> Task<Result<PostmanImport, PostmanError>> {
    let shown = file.file_name().map_or_else(
        || file.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    let note = info_note(format!("Reading {shown}…"))
        .id::<ReadingPostman>()
        .autohide(false);
    window.push_notification(note, cx);
    cx.background_spawn(async move { PostmanImport::prepare(&file, &[]) })
}

/// `"<N> requests in <M> folders · <K> environments"`.
pub fn postman_summary(s: ImportSummary) -> String {
    format!(
        "{} requests in {} folders · {} environments",
        s.requests, s.folders, s.environments
    )
}

/// `Imported <N> requests`, or `Imported 1 request` (Plan 2 R18).
pub fn imported_message(requests: usize) -> String {
    if requests == 1 {
        "Imported 1 request".to_string()
    } else {
        format!("Imported {requests} requests")
    }
}

/// Keep the user's choices in `new` for the candidates that still exist,
/// matched by scope and name.
fn keep_choices(old: &[SecretCandidate], new: &mut PostmanImport) {
    for ix in 0..new.secrets.len() {
        let c = &new.secrets[ix];
        if let Some(o) = old.iter().find(|o| o.scope == c.scope && o.name == c.name) {
            new.set_secret(ix, o.secret);
        }
    }
}

/// The Postman import dialog: what the collection holds, the destination
/// parent folder, the new collection's folder name, extra environment and
/// globals files, and which secret candidates stay secret (R19).
pub struct PostmanImportDialog {
    model: Entity<WorkspaceModel>,
    shell: WeakEntity<Shell>,
    /// Shared with a running write rather than copied on the UI thread.
    import: Arc<PostmanImport>,
    /// The environment and globals files added, in order.
    extra: Vec<PathBuf>,
    parent: PathBuf,
    name: Entity<InputState>,
    secrets: Entity<SecretsSection>,
    error: Option<SharedString>,
    /// Preparing again with added files.
    preparing: bool,
    importing: bool,
    _subscription: Subscription,
}

impl PostmanImportDialog {
    pub(crate) fn open(
        import: PostmanImport,
        model: Entity<WorkspaceModel>,
        shell: WeakEntity<Shell>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        let parent = default_destination(&model.read(cx).ws, &import.source);
        let folder = import.folder_name().to_string();
        let view = cx.new(|cx| {
            let secrets = cx.new(|cx| SecretsSection::new(import.secrets.clone(), cx));
            let subscription = cx.subscribe(&secrets, |d: &mut Self, _, e: &SecretToggled, cx| {
                d.set_secret(e.ix, e.secret, cx)
            });
            PostmanImportDialog {
                model,
                shell,
                import: Arc::new(import),
                extra: Vec::new(),
                parent,
                name: cx.new(|cx| InputState::new(window, cx).default_value(folder)),
                secrets,
                error: None,
                preparing: false,
                importing: false,
                _subscription: subscription,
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
                .title("Import Postman Collection")
                .w(DialogSize::M.width())
                .child(dialog_view.clone())
                .footer(
                    DialogFooter::new()
                        .child(DialogClose::new().trigger(|b| b.label("Cancel")))
                        .child(
                            DialogAction::new().child(
                                div().id("postman-import-confirm").test_support().child(
                                    Button::new("postman-import-confirm-button")
                                        .primary()
                                        .label("Import"),
                                ),
                            ),
                        ),
                )
                // The dialog closes once the import is written and opened.
                .on_ok(move |_, window, cx| {
                    on_ok.update(cx, |d, cx| d.import(window, cx));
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

    /// The new collection's folder name as typed.
    pub fn folder_name(&self, cx: &App) -> String {
        self.name.read(cx).value().trim().to_string()
    }

    /// The secret candidates with the user's choices.
    pub fn secrets(&self) -> Vec<SecretCandidate> {
        self.import.secrets.clone()
    }

    pub fn secrets_section(&self) -> &Entity<SecretsSection> {
        &self.secrets
    }

    fn set_secret(&mut self, ix: usize, secret: bool, cx: &mut Context<Self>) {
        // The section is disabled while a write holds the import, so this
        // never copies it.
        Arc::make_mut(&mut self.import).set_secret(ix, secret);
        cx.notify();
    }

    /// Prepare the collection again with `files` added, off the UI thread.
    /// The user's secret choices are kept for candidates that still exist;
    /// a file that can't be read is shown as an error and nothing changes.
    pub fn add_files(&mut self, files: Vec<PathBuf>, cx: &mut Context<Self>) {
        if files.is_empty() || self.preparing || self.importing {
            return;
        }
        let mut extra = self.extra.clone();
        extra.extend(files);
        let source = self.import.source.clone();
        let paths = extra.clone();
        let prepared = cx.background_spawn(async move { PostmanImport::prepare(&source, &paths) });
        self.preparing = true;
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let prepared = prepared.await;
            this.update(cx, |d, cx| {
                d.preparing = false;
                match prepared {
                    Ok(mut new) => {
                        // The choices as they are now, toggled meanwhile too.
                        keep_choices(&d.import.secrets, &mut new);
                        let candidates = new.secrets.clone();
                        d.import = Arc::new(new);
                        d.extra = extra;
                        d.secrets
                            .update(cx, |s, cx| s.set_candidates(candidates, cx));
                    }
                    Err(e) => d.error = Some(format!("Couldn't import: {e}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Ask for environment and globals files, then add them.
    fn choose_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Add".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let files = match picked.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Err(e)) => {
                    let note = error_note(format!("Couldn't ask for files: {e}"));
                    cx.update(|window, cx| window.push_notification(note, cx))
                        .ok();
                    return;
                }
                // Cancelled.
                _ => return,
            };
            this.update(cx, |d, cx| d.add_files(files, cx)).ok();
        })
        .detach();
    }

    /// Ask for the destination parent folder.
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

    fn set_importing(&mut self, importing: bool, cx: &mut Context<Self>) {
        self.importing = importing;
        self.secrets
            .update(cx, |s, cx| s.set_disabled(importing, cx));
        cx.notify();
    }

    /// Write the collection off the UI thread, then open it. An error shows
    /// in the dialog, which stays open; an existing folder is refused and
    /// nothing is written.
    fn import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.importing || self.preparing {
            return;
        }
        let name = self.folder_name(cx);
        if !valid_folder_name(&name) {
            self.error = Some("Enter a folder name, without slashes".into());
            cx.notify();
            return;
        }
        let dest = self.parent.join(&name);
        let import = self.import.clone();
        let write = cx.background_spawn(async move { import.write(&dest) });
        self.error = None;
        self.set_importing(true, cx);
        let (model, shell) = (self.model.clone(), self.shell.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result = match write.await {
                Ok(result) => result,
                Err(e) => {
                    let message = format!("Couldn't import: {e}");
                    let shown = this.update(cx, |d, cx| {
                        d.error = Some(message.clone().into());
                        d.set_importing(false, cx);
                    });
                    // Cancelled meanwhile: the dialog is gone, so say it here.
                    if shown.is_err() {
                        cx.update(|window, cx| window.push_notification(error_note(message), cx))
                            .ok();
                    }
                    return;
                }
            };
            let Ok(open) = cx.update(|_, cx| {
                model.update(cx, |m, cx| m.open_in_background(result.root.clone(), cx))
            }) else {
                return;
            };
            let opened = open.await;
            cx.update(|window, cx| {
                // Unless it was cancelled meanwhile.
                if this.upgrade().is_some() {
                    window.close_dialog(cx);
                }
                match opened {
                    Ok(Some(c)) => imported(&shell, model, result, c, window, cx),
                    Ok(None) => {
                        let message = format!("Couldn't open {}", result.root.display());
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

/// The new collection `c` is open: show its report, or just say how many
/// requests came in when there is nothing to report.
fn imported(
    shell: &WeakEntity<Shell>,
    model: Entity<WorkspaceModel>,
    result: ImportResult,
    c: CollectionId,
    window: &mut Window,
    cx: &mut App,
) {
    if result.report.is_empty() {
        let note = info_note(imported_message(result.requests));
        return window.push_notification(note, cx);
    }
    let view = ReportView::open(model, c, result.report, window, cx);
    shell
        .update(cx, |shell, _| shell.set_report_view(&view))
        .ok();
}

impl Render for PostmanImportDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (danger, muted) = (theme.danger, theme.muted_foreground);
        let import = &self.import;
        let parent: SharedString = self.parent.display().to_string().into();
        let added: Vec<String> = self
            .extra
            .iter()
            .map(|p| {
                p.file_name()
                    .map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into())
            })
            .collect();
        v_flex()
            .id("postman-import-dialog")
            .test_support()
            .gap_2()
            .child(message_element(
                "postman-title",
                import.collection.name.clone().into(),
            ))
            .child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child(message_element(
                        "postman-summary",
                        postman_summary(import.summary()).into(),
                    ))
                    .child(message_element(
                        "postman-report-count",
                        format!("{} items in the report", import.report.len()).into(),
                    )),
            )
            .child("Destination")
            .child(
                h_flex()
                    .key_context(BUTTONS_CONTEXT)
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(message_element("postman-destination", parent)),
                    )
                    .child(
                        div().id("postman-choose").test_support().child(
                            Button::new("postman-choose-button")
                                .label("Choose…")
                                .on_click(cx.listener(|d, _, window, cx| d.choose(window, cx))),
                        ),
                    ),
            )
            .child("Folder name")
            .child(Input::new(&self.name))
            .child(
                h_flex()
                    .key_context(BUTTONS_CONTEXT)
                    .gap_2()
                    .child(
                        div().id("postman-add-envs").test_support().child(
                            Button::new("postman-add-envs-button")
                                .label("Add Environments…")
                                .disabled(self.preparing || self.importing)
                                .on_click(
                                    cx.listener(|d, _, window, cx| d.choose_files(window, cx)),
                                ),
                        ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .text_color(muted)
                            .when(self.preparing, |el| {
                                el.child(message_element("postman-preparing", "Reading…".into()))
                            })
                            .when(!self.preparing && !added.is_empty(), |el| {
                                el.child(message_element("postman-added", added.join(", ").into()))
                            }),
                    ),
            )
            .child(self.secrets.clone())
            .when_some(self.error.clone(), |el, error| {
                el.child(
                    div()
                        .text_sm()
                        .text_color(danger)
                        .child(message_element("postman-import-error", error)),
                )
            })
    }
}
