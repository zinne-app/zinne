//! "Import Postman Environment…": environment and globals files are read
//! off the UI thread, the dialog picks the open collection they go into and
//! which candidates stay secret (R19), and the import is queued through the
//! model's disk queue, so it lands in turn with every other write (D3, R21).
//! `EnvImport::prepare` only ever runs inside `background_spawn`;
//! `planned_names` reads nothing from the disk.

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::base::actions::Confirm;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::{ActiveTheme as _, IndexPath, WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, TestSupportExt as _, Window, div, prelude::FluentBuilder as _, px,
};
use rc_postman::{EnvImport, EnvImportSummary, PostmanError, SecretCandidate};
use rc_workspace::workspace::CollectionId;

use super::secrets::{SecretToggled, SecretsSection};
use crate::dialogs::info_note;
use crate::env::current_collection;
use crate::model::WorkspaceModel;
use crate::sidebar::message_element;

/// The id of the `Reading <file>…` notification.
pub(crate) struct ReadingPostmanEnv;

/// Shown when Import finds the chosen collection closed.
pub const COLLECTION_GONE: &str = "That collection is no longer open";

/// Read and map the environment and globals `paths` off the UI thread,
/// saying so meanwhile. The caller removes the [`ReadingPostmanEnv`]
/// notification when it resolves.
pub(crate) fn prepare(
    paths: Vec<PathBuf>,
    window: &mut Window,
    cx: &mut App,
) -> Task<Result<EnvImport, PostmanError>> {
    let shown = match paths.as_slice() {
        [one] => one.file_name().map_or_else(
            || one.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        ),
        many => format!("{} files", many.len()),
    };
    let note = info_note(format!("Reading {shown}…"))
        .id::<ReadingPostmanEnv>()
        .autohide(false);
    window.push_notification(note, cx);
    cx.background_spawn(async move { EnvImport::prepare(&paths) })
}

/// `Imported environments local-2, qa into <collection>` (`environment` for
/// one). A globals-only import names the variables it added instead.
pub fn env_imported_message(summary: &EnvImportSummary, collection: &str) -> String {
    let (what, names) = match (&summary.environments[..], &summary.added_vars[..]) {
        ([one], _) => ("environment", std::slice::from_ref(one)),
        ([], []) => return format!("Nothing new to import into {collection}"),
        ([], [one]) => ("variable", std::slice::from_ref(one)),
        ([], vars) => ("variables", vars),
        (envs, _) => ("environments", envs),
    };
    format!("Imported {what} {} into {collection}", names.join(", "))
}

/// The environment import dialog: the open collection to import into, the
/// names the environments will get there, and which secret candidates stay
/// secret.
pub struct EnvImportDialog {
    model: Entity<WorkspaceModel>,
    /// Shared with the queued import rather than copied on the UI thread.
    plan: Arc<EnvImport>,
    /// The open collections, in the select's order.
    collections: Vec<CollectionId>,
    select: Entity<SelectState<Vec<SharedString>>>,
    collection: CollectionId,
    /// What `apply` would name each new environment in `collection` now.
    planned: Vec<String>,
    secrets: Entity<SecretsSection>,
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl EnvImportDialog {
    /// Open the dialog over the current collection. `None` when no
    /// collection is open.
    pub(crate) fn open(
        plan: EnvImport,
        model: Entity<WorkspaceModel>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Entity<Self>> {
        let ws = &model.read(cx).ws;
        let (collections, labels): (Vec<CollectionId>, Vec<SharedString>) = ws
            .collections()
            .iter()
            .map(|o| (o.id, SharedString::from(o.collection.meta.name.clone())))
            .unzip();
        let current = current_collection(ws).or_else(|| collections.first().copied())?;
        let start = collections.iter().position(|c| *c == current).unwrap_or(0);
        let view = cx.new(|cx| {
            let select =
                cx.new(|cx| SelectState::new(labels, Some(IndexPath::new(start)), window, cx));
            let secrets = cx.new(|cx| SecretsSection::new(plan.secrets.clone(), cx));
            let subscriptions = vec![
                cx.subscribe(&secrets, |d: &mut Self, _, e: &SecretToggled, cx| {
                    d.set_secret(e.ix, e.secret, cx)
                }),
                cx.subscribe_in(&select, window, |d: &mut Self, select, event, _, cx| {
                    let SelectEvent::<Vec<SharedString>>::Confirm(_) = event;
                    let ix = select.read(cx).selected_index(cx).map(|ix| ix.row);
                    if let Some(&c) = ix.and_then(|ix| d.collections.get(ix)) {
                        d.set_collection(c, cx);
                    }
                }),
            ];
            let mut dialog = EnvImportDialog {
                model,
                plan: Arc::new(plan),
                collections,
                select,
                collection: current,
                planned: Vec::new(),
                secrets,
                error: None,
                _subscriptions: subscriptions,
            };
            dialog.replan(cx);
            dialog
        });
        let dialog_view = view.clone();
        let first = Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if first.replace(false) {
                let select = dialog_view.read(cx).select.clone();
                select.focus_handle(cx).focus(window, cx);
            }
            let on_ok = dialog_view.clone();
            dialog
                .title("Import Postman Environment")
                .w(px(560.))
                .child(dialog_view.clone())
                .footer(
                    DialogFooter::new()
                        .child(DialogClose::new().trigger(|b| b.label("Cancel")))
                        .child(
                            DialogAction::new().child(
                                div().id("env-import-confirm").test_support().child(
                                    Button::new("env-import-confirm-button")
                                        .primary()
                                        .label("Import"),
                                ),
                            ),
                        ),
                )
                .on_ok(move |_, _, cx| on_ok.update(cx, |d, cx| d.import(cx)))
        });
        Some(view)
    }

    /// The collection the environments go into.
    pub fn collection(&self) -> CollectionId {
        self.collection
    }

    /// The names the environments will be written as in that collection.
    pub fn planned_names(&self) -> &[String] {
        &self.planned
    }

    /// The secret candidates with the user's choices.
    pub fn secrets(&self) -> Vec<SecretCandidate> {
        self.plan.secrets.clone()
    }

    pub fn secrets_section(&self) -> &Entity<SecretsSection> {
        &self.secrets
    }

    /// Choose the open collection `c`, as picking it in the select does.
    pub fn select_collection(
        &mut self,
        c: CollectionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = self.collections.iter().position(|o| *o == c) else {
            return;
        };
        self.select.update(cx, |s, cx| {
            s.set_selected_index(Some(IndexPath::new(ix)), window, cx)
        });
        self.set_collection(c, cx);
    }

    fn set_collection(&mut self, c: CollectionId, cx: &mut Context<Self>) {
        self.collection = c;
        self.error = None;
        self.replan(cx);
    }

    fn set_secret(&mut self, ix: usize, secret: bool, cx: &mut Context<Self>) {
        // The plan is shared only once Import queued it and the dialog
        // closed, so this never copies it.
        Arc::make_mut(&mut self.plan).set_secret(ix, secret);
        // A global secret may need a new `default` environment (R19).
        self.replan(cx);
    }

    /// Work out the names against the chosen collection as loaded (in
    /// memory only). A closed collection keeps the names shown.
    fn replan(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = self.model.read(cx).ws.collection(self.collection) {
            self.planned = self.plan.planned_names(&open.collection);
        }
        cx.notify();
    }

    /// Queue the import and close the dialog; the model reports the result.
    /// A collection closed meanwhile keeps the dialog open with an error.
    fn import(&mut self, cx: &mut Context<Self>) -> bool {
        let c = self.collection;
        if self.model.read(cx).ws.collection(c).is_none() {
            self.error = Some(COLLECTION_GONE.into());
            cx.notify();
            return false;
        }
        let plan = Arc::clone(&self.plan);
        self.model
            .update(cx, |m, cx| m.queue_postman_env_import(c, plan, cx));
        true
    }
}

impl Render for EnvImportDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (danger, muted) = (theme.danger, theme.muted_foreground);
        let rows = self.planned.iter().enumerate().map(|(ix, name)| {
            let source = self.plan.environments.get(ix).map(|e| e.name.clone());
            let name = SharedString::from(name.clone());
            h_flex()
                .gap_2()
                .when_some(source, |el, source| {
                    el.child(div().text_color(muted).child(format!("{source} →")))
                })
                .child(
                    div()
                        .id(SharedString::from(format!("env-import-name-{ix}")))
                        .aria_label(name.clone())
                        .test_support()
                        .child(name),
                )
        });
        let globals = self.plan.globals.len();
        v_flex()
            .id("env-import-dialog")
            .test_support()
            .gap_2()
            .child("Collection")
            .child(
                // Enter on the closed select opens it, then gpui-kit lets the
                // Confirm through to the dialog: stop it here, so Enter never
                // imports from the select.
                div()
                    .on_action(|_: &Confirm, _, cx| cx.stop_propagation())
                    .child(
                        Select::new(&self.select)
                            .id("env-import-collection")
                            .accessibility_label("Collection"),
                    ),
            )
            .when(!self.planned.is_empty(), |el| {
                el.child("Environments").children(rows)
            })
            .when(globals > 0, |el| {
                el.child(div().text_sm().text_color(muted).child(message_element(
                    "env-import-globals",
                    format!("{globals} global variables; names the collection has are kept").into(),
                )))
            })
            .child(self.secrets.clone())
            .when_some(self.error.clone(), |el, error| {
                el.child(
                    div()
                        .text_sm()
                        .text_color(danger)
                        .child(message_element("env-import-error", error)),
                )
            })
    }
}
