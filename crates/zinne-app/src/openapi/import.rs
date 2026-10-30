//! Reading a spec and the import dialog. `ImportPlan::prepare` and
//! `ImportPlan::write` only ever run inside `background_spawn`.

use std::cell::Cell;
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _, IntoElement,
    ParentElement as _, PathPromptOptions, Render, SharedString, Styled as _, Task,
    TestSupportExt as _, WeakEntity, Window, div, prelude::FluentBuilder as _,
};
use zinne_openapi::{Generated, ImportPlan, ImportResult, OpenApiError};
use zinne_workspace::workspace::{CollectionId, Workspace};

use crate::env::current_collection;
use crate::model::WorkspaceModel;
use crate::report::ReportView;
use crate::shell::Shell;
use crate::ui::dialog::DialogSize;
use crate::ui::dialog::message_element;
use crate::ui::dialog::{error_note, info_note};

/// The id of the `Reading <file>…` notification.
pub(crate) struct ReadingSpec;

/// Read and generate `spec` off the UI thread, saying so meanwhile. The
/// caller removes the [`ReadingSpec`] notification when it resolves.
pub(crate) fn prepare(
    spec: PathBuf,
    window: &mut Window,
    cx: &mut App,
) -> Task<Result<ImportPlan, OpenApiError>> {
    let shown = spec.file_name().map_or_else(
        || spec.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    let note = info_note(format!("Reading {shown}…"))
        .id::<ReadingSpec>()
        .autohide(false);
    window.push_notification(note, cx);
    cx.background_spawn(async move { ImportPlan::prepare(&spec) })
}

/// `"<N> requests in <M> folders · <K> environments"`.
pub fn import_summary(g: &Generated) -> String {
    let folders: HashSet<_> = g
        .operations
        .iter()
        .filter(|o| !o.folder.is_root())
        .map(|o| &o.folder)
        .collect();
    format!(
        "{} requests in {} folders · {} environments",
        g.operations.len(),
        folders.len(),
        g.environments.len()
    )
}

/// Where the new collection goes by default: next to the current
/// collection, else next to the spec (R20).
pub(crate) fn default_destination(ws: &Workspace, spec: &Path) -> PathBuf {
    current_collection(ws)
        .and_then(|c| ws.collection(c))
        .and_then(|o| o.collection.root.parent())
        .or_else(|| spec.parent())
        .map(Path::to_path_buf)
        .unwrap_or_default()
}

/// A single plain path component: no separators, no `.` or `..`.
pub(crate) fn valid_folder_name(name: &str) -> bool {
    let mut parts = Path::new(name).components();
    matches!(parts.next(), Some(Component::Normal(_))) && parts.next().is_none()
}

/// The import dialog: what the spec holds, the destination parent folder
/// and the new collection's folder name.
pub struct ImportDialog {
    model: Entity<WorkspaceModel>,
    shell: WeakEntity<Shell>,
    plan: Arc<ImportPlan>,
    parent: PathBuf,
    name: Entity<InputState>,
    error: Option<SharedString>,
    importing: bool,
}

impl ImportDialog {
    pub(crate) fn open(
        plan: ImportPlan,
        model: Entity<WorkspaceModel>,
        shell: WeakEntity<Shell>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        let parent = default_destination(&model.read(cx).ws, &plan.spec_path);
        let folder = plan.folder_name().to_string();
        let view = cx.new(|cx| ImportDialog {
            model,
            shell,
            plan: Arc::new(plan),
            parent,
            name: cx.new(|cx| InputState::new(window, cx).default_value(folder)),
            error: None,
            importing: false,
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
                .title("Import OpenAPI")
                .w(DialogSize::M.width())
                .child(dialog_view.clone())
                .footer(
                    DialogFooter::new()
                        .child(DialogClose::new().trigger(|b| b.label("Cancel")))
                        .child(
                            DialogAction::new().child(
                                div().id("import-confirm").test_support().child(
                                    Button::new("import-confirm-button")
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

    /// Write the collection off the UI thread, then open it. An error shows
    /// in the dialog, which stays open; an existing folder is refused and
    /// nothing is written (R20).
    fn import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.importing {
            return;
        }
        let name = self.folder_name(cx);
        if !valid_folder_name(&name) {
            self.error = Some("Enter a folder name, without slashes".into());
            cx.notify();
            return;
        }
        let dest = self.parent.join(&name);
        let plan = self.plan.clone();
        let write = cx.background_spawn(async move { plan.write(&dest) });
        self.importing = true;
        self.error = None;
        cx.notify();
        let (model, shell) = (self.model.clone(), self.shell.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result = match write.await {
                Ok(result) => result,
                Err(e) => {
                    let message = format!("Couldn't import: {e}");
                    let shown = this.update(cx, |d, cx| {
                        d.importing = false;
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
        let note = info_note(format!("Imported {} requests", result.requests));
        return window.push_notification(note, cx);
    }
    let view = ReportView::open(model, c, result.report, window, cx);
    shell
        .update(cx, |shell, _| shell.set_report_view(&view))
        .ok();
}

impl Render for ImportDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (danger, muted) = (theme.danger, theme.muted_foreground);
        let g = &self.plan.generated;
        let parent: SharedString = self.parent.display().to_string().into();
        v_flex()
            .id("import-dialog")
            .test_support()
            .gap_2()
            .child(message_element("import-title", g.title.clone().into()))
            .child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child(message_element("import-summary", import_summary(g).into()))
                    .child(message_element(
                        "import-report-count",
                        format!("{} items in the report", g.report.len()).into(),
                    )),
            )
            .child("Destination")
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(message_element("import-destination", parent)),
                    )
                    .child(
                        div().id("import-choose").test_support().child(
                            Button::new("import-choose-button")
                                .label("Choose…")
                                .on_click(cx.listener(|d, _, window, cx| d.choose(window, cx))),
                        ),
                    ),
            )
            .child("Folder name")
            .child(Input::new(&self.name))
            .when_some(self.error.clone(), |el, error| {
                el.child(
                    div()
                        .text_sm()
                        .text_color(danger)
                        .child(message_element("import-error", error)),
                )
            })
    }
}
