//! "Update from OpenAPI…": pick the source and spec, preview the sync off the
//! UI thread (R12), review what it adds, changes and removes, pick a side per
//! conflicting field and Keep / Delete per removed request, then Apply
//! through the model's disk queue (D1). Nothing is written before Apply.

use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::base::actions::{SelectDown, SelectUp};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IndexPath, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, KeyBinding, NoAction, ParentElement as _, PathPromptOptions, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, TestSupportExt as _,
    Window, div, prelude::FluentBuilder as _, px,
};
use zinne_core::collection::RelPath;
use zinne_openapi::{
    ApplySummary, ChangedOp, Choices, Field, FieldDiff, FieldOutcome, Pick, RemovedChoice, SyncPlan,
};
use zinne_workspace::workspace::{CollectionId, WorkspaceError};

use crate::dialogs::dialog_select;
use crate::model::WorkspaceModel;
use crate::ui::dialog::DialogSize;
use crate::ui::dialog::error_note;
use crate::ui::dialog::message_element;
use crate::ui::header::section_header;
use crate::ui::segmented::{segment, segmented};

const OPS_CONTEXT: &str = "SyncOps";
const DETAIL_CONTEXT: &str = "SyncDetail";

/// Up / Down move through the operation list while it has focus. In the
/// detail pane Enter is unbound, so it presses the focused pick button
/// instead of the dialog's Apply.
pub fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("up", SelectUp, Some(OPS_CONTEXT)),
        KeyBinding::new("down", SelectDown, Some(OPS_CONTEXT)),
        KeyBinding::new("enter", NoAction, Some(DETAIL_CONTEXT)),
    ]
}

/// `Updated from OpenAPI: <w> written, <d> deleted`.
pub fn updated_message(summary: &ApplySummary) -> String {
    format!(
        "Updated from OpenAPI: {} written, {} deleted",
        summary.written.len(),
        summary.deleted.len()
    )
}

/// The operation shown on the right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpRef {
    /// An index into [`SyncPlan::added`].
    Added(usize),
    /// An index into [`SyncPlan::changed`], listed under Changed or Conflicts.
    Changed(usize),
    /// An index into [`SyncPlan::removed`].
    Removed(usize),
}

/// Why the last Apply wrote nothing (or not everything).
enum Failure {
    /// Targets changed on disk since the preview (D1).
    Changed(Vec<RelPath>),
    /// Targets that can't be rewritten safely: the error's message and paths.
    Unreadable(String, Vec<RelPath>),
    Error(String),
}

struct Preview {
    /// Shared with a queued Apply rather than copied on the UI thread.
    plan: Arc<SyncPlan>,
    /// Targets open with unsaved edits (R13).
    dirty: Vec<RelPath>,
    selected: Option<OpRef>,
    applying: bool,
    failure: Option<Failure>,
}

enum Stage {
    /// Choosing the source and the spec.
    Source,
    Previewing,
    Preview(Box<Preview>),
    /// Nothing to apply; the spec's global auth may still have changed.
    UpToDate {
        auth_note: Option<String>,
    },
}

fn has_conflict(op: &ChangedOp) -> bool {
    op.diffs.iter().any(|d| d.outcome == FieldOutcome::Conflict)
}

/// The operation list's sections in display order: Added, Changed, Removed,
/// Conflicts. A conflicting change is listed only under Conflicts.
fn sections(plan: &SyncPlan) -> [Vec<OpRef>; 4] {
    let changed = |conflict: bool| {
        (0..plan.changed.len())
            .filter(|&ix| has_conflict(&plan.changed[ix]) == conflict)
            .map(OpRef::Changed)
            .collect()
    };
    [
        (0..plan.added.len()).map(OpRef::Added).collect(),
        changed(false),
        (0..plan.removed.len()).map(OpRef::Removed).collect(),
        changed(true),
    ]
}

/// The sync screen of one collection.
pub struct SyncView {
    model: Entity<WorkspaceModel>,
    collection: CollectionId,
    /// The `[[openapi]]` names; the select shows only with several.
    sources: Vec<String>,
    source_select: Option<Entity<SelectState<Vec<SharedString>>>>,
    source: String,
    spec: PathBuf,
    stage: Stage,
    /// Bumped per preview, so one superseded meanwhile is ignored.
    preview_generation: u64,
    choices: Choices,
    report_open: bool,
    /// An error from the source step or the preview.
    error: Option<SharedString>,
    /// The operation list: a tab stop where Up / Down select.
    ops_focus: FocusHandle,
    ops_scroll: ScrollHandle,
    /// Focus the list on the next render (a preview just landed).
    focus_ops: bool,
    _subscriptions: Vec<Subscription>,
}

impl SyncView {
    /// Open the sync screen of collection `c` at its source step, its first
    /// source and that source's spec chosen.
    pub(crate) fn open(
        model: Entity<WorkspaceModel>,
        c: CollectionId,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        let ws = &model.read(cx).ws;
        let sources: Vec<String> = ws.openapi_sources(c).into_iter().map(|s| s.name).collect();
        let source = sources.first().cloned().unwrap_or_default();
        let spec = ws.openapi_source_path(c, &source).unwrap_or_default();
        let view = cx.new(|cx| {
            let mut subscriptions = Vec::new();
            let source_select = (sources.len() > 1).then(|| {
                let items = sources.iter().cloned().map(SharedString::from).collect();
                let select =
                    cx.new(|cx| SelectState::new(items, Some(IndexPath::default()), window, cx));
                subscriptions.push(cx.subscribe(&select, |v: &mut SyncView, _, event, cx| {
                    if let SelectEvent::<Vec<SharedString>>::Confirm(Some(name)) = event {
                        v.set_source(name.to_string(), cx);
                    }
                }));
                select
            });
            SyncView {
                model,
                collection: c,
                sources,
                source_select,
                source,
                spec,
                stage: Stage::Source,
                preview_generation: 0,
                choices: Choices::default(),
                report_open: false,
                error: None,
                ops_focus: cx.focus_handle().tab_stop(true),
                ops_scroll: ScrollHandle::new(),
                focus_ops: false,
                _subscriptions: subscriptions,
            }
        });
        let dialog_view = view.clone();
        window.open_dialog(cx, move |dialog, _, cx| {
            let on_ok = dialog_view.clone();
            let footer = DialogFooter::new()
                .child(DialogClose::new().trigger(|b| b.label("Cancel")))
                .children(dialog_view.read(cx).primary_button());
            dialog
                .title("Update from OpenAPI")
                .w(DialogSize::L.width())
                .child(dialog_view.clone())
                .footer(footer)
                .on_ok(move |_, _, cx| on_ok.update(cx, |v, cx| v.confirm(cx)))
        });
        view
    }

    pub fn collection(&self) -> CollectionId {
        self.collection
    }

    /// The previewed plan, once a preview with changes landed.
    pub fn plan(&self) -> Option<&SyncPlan> {
        match &self.stage {
            Stage::Preview(p) => Some(&p.plan),
            _ => None,
        }
    }

    /// Whether the operation list has keyboard focus.
    pub fn ops_focused(&self, window: &Window) -> bool {
        self.ops_focus.is_focused(window)
    }

    /// The picks made so far.
    pub fn choices(&self) -> &Choices {
        &self.choices
    }

    /// Whether an Apply of collection `c` is under way here.
    pub(crate) fn is_applying(&self, c: CollectionId) -> bool {
        c == self.collection && matches!(&self.stage, Stage::Preview(p) if p.applying)
    }

    fn preview_mut(&mut self) -> Option<&mut Preview> {
        match &mut self.stage {
            Stage::Preview(p) => Some(p),
            _ => None,
        }
    }

    /// Sync `name` instead, with its recorded spec; back to the source step.
    fn set_source(&mut self, name: String, cx: &mut Context<Self>) {
        if !self.sources.contains(&name) {
            return;
        }
        let ws = &self.model.read(cx).ws;
        self.spec = ws
            .openapi_source_path(self.collection, &name)
            .unwrap_or_default();
        self.source = name;
        self.back_to_source(cx);
    }

    /// Read `spec` instead; back to the source step.
    fn set_spec(&mut self, spec: PathBuf, cx: &mut Context<Self>) {
        self.spec = spec;
        self.back_to_source(cx);
    }

    /// Drop any plan (and the picks), and stop listening for a preview.
    fn back_to_source(&mut self, cx: &mut Context<Self>) {
        self.preview_generation += 1;
        self.stage = Stage::Source;
        self.choices = Choices::default();
        self.error = None;
        cx.notify();
    }

    /// Choose `source` and `spec` (test hook and source step).
    pub(crate) fn set_source_and_spec(
        &mut self,
        source: &str,
        spec: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self.sources.iter().position(|s| s == source)
            && let Some(select) = &self.source_select
        {
            let ix = Some(IndexPath::new(ix));
            select.update(cx, |s, cx| s.set_selected_index(ix, window, cx));
        }
        self.source = source.to_string();
        self.set_spec(spec, cx);
    }

    /// Ask for the spec file.
    fn choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let spec = match picked.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                Ok(Err(e)) => {
                    let note = error_note(format!("Couldn't ask for a file: {e}"));
                    cx.update(|window, cx| window.push_notification(note, cx))
                        .ok();
                    None
                }
                // Cancelled.
                _ => None,
            };
            if let Some(spec) = spec {
                this.update(cx, |v, cx| v.set_spec(spec, cx)).ok();
            }
        })
        .detach();
    }

    /// Plan the sync off the UI thread (R12). It reads only the spec and
    /// the snapshot; nothing is written.
    pub fn preview(&mut self, cx: &mut Context<Self>) {
        let job = self.model.read(cx).ws.begin_openapi_preview(
            self.collection,
            &self.source,
            self.spec.clone(),
        );
        self.back_to_source(cx);
        let job = match job {
            Ok(job) => job,
            Err(e) => {
                self.error = Some(format!("Couldn't preview: {e}").into());
                return;
            }
        };
        self.stage = Stage::Previewing;
        let generation = self.preview_generation;
        let run = cx.background_spawn(async move { job.run() });
        cx.spawn(async move |this, cx| {
            let planned = run.await;
            this.update(cx, |v, cx| v.previewed(generation, planned, cx))
                .ok();
        })
        .detach();
    }

    fn previewed(
        &mut self,
        generation: u64,
        planned: Result<SyncPlan, WorkspaceError>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.preview_generation {
            return;
        }
        let ws = &self.model.read(cx).ws;
        self.stage = Stage::Source;
        if ws.collection(self.collection).is_none() {
            // Closed meanwhile: the plan is of nothing.
            self.error = Some("The collection was closed.".into());
        } else {
            match planned {
                Err(e) => self.error = Some(format!("Couldn't preview: {e}").into()),
                Ok(plan) if plan.is_empty() => {
                    self.stage = Stage::UpToDate {
                        auth_note: plan.auth_note,
                    }
                }
                Ok(plan) => {
                    let dirty = ws.dirty_paths(self.collection, &plan.target_paths());
                    let selected = default_selection(&plan);
                    self.stage = Stage::Preview(Box::new(Preview {
                        plan: Arc::new(plan),
                        dirty,
                        selected,
                        applying: false,
                        failure: None,
                    }));
                    self.focus_ops = true;
                }
            }
        }
        cx.notify();
    }

    /// Queue the Apply with the picks made. The result comes back as
    /// [`crate::model::ModelEvent::OpenApiApplied`], which the shell routes
    /// to [`SyncView::apply_failed`] or closes the screen on.
    pub fn apply(&mut self, cx: &mut Context<Self>) {
        let c = self.collection;
        let choices = self.choices.clone();
        let Some(p) = self.preview_mut() else {
            return;
        };
        if p.applying || p.failure.is_some() {
            return;
        }
        p.applying = true;
        let plan = Arc::clone(&p.plan);
        self.model
            .update(cx, |m, cx| m.queue_openapi_apply(c, plan, choices, cx));
        cx.notify();
    }

    /// The Apply failed: say why and offer Preview again. The model reloads
    /// the collection meanwhile (T15a).
    pub(crate) fn apply_failed(&mut self, e: &WorkspaceError, cx: &mut Context<Self>) {
        let Some(p) = self.preview_mut() else {
            return;
        };
        p.applying = false;
        p.failure = Some(match e {
            WorkspaceError::ApplyConflict(paths) => Failure::Changed(paths.clone()),
            WorkspaceError::ApplyUnreadable(paths) => {
                Failure::Unreadable(e.to_string(), paths.clone())
            }
            e => Failure::Error(format!("Couldn't update from OpenAPI: {e}")),
        });
        cx.notify();
    }

    /// The dialog's primary action (also Enter). Returns whether to close.
    fn confirm(&mut self, cx: &mut Context<Self>) -> bool {
        match &self.stage {
            Stage::Source => self.preview(cx),
            Stage::Preview(_) => self.apply(cx),
            Stage::Previewing => {}
            Stage::UpToDate { .. } => return true,
        }
        false
    }

    fn primary_button(&self) -> Option<AnyElement> {
        let (id, label, disabled) = match &self.stage {
            Stage::Source => ("sync-preview", "Preview", false),
            Stage::Previewing => ("sync-preview", "Preview", true),
            Stage::Preview(p) => ("sync-apply", "Apply", p.applying || p.failure.is_some()),
            Stage::UpToDate { .. } => return None,
        };
        let button = Button::new(SharedString::from(format!("{id}-button")))
            .primary()
            .label(label)
            .disabled(disabled);
        Some(
            DialogAction::new()
                .child(div().id(id).aria_label(label).test_support().child(button))
                .into_any_element(),
        )
    }

    fn select(&mut self, op: OpRef, cx: &mut Context<Self>) {
        if let Some(p) = self.preview_mut() {
            p.selected = Some(op);
            cx.notify();
        }
    }

    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.step(-1, cx);
    }

    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.step(1, cx);
    }

    /// Select the operation `delta` rows away in the list, and scroll to it.
    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(p) = self.preview_mut() else {
            return;
        };
        // (child index in the list, op): each section starts with its heading.
        let mut rows = Vec::new();
        let mut child = 0;
        for section in sections(&p.plan) {
            child += 1;
            for op in section {
                rows.push((child, op));
                child += 1;
            }
        }
        let current = rows.iter().position(|(_, op)| Some(*op) == p.selected);
        let next = match current {
            Some(ix) => ix
                .saturating_add_signed(delta)
                .min(rows.len().saturating_sub(1)),
            None => 0,
        };
        if let Some(&(child, op)) = rows.get(next) {
            p.selected = Some(op);
            self.ops_scroll.scroll_to_item(child);
            cx.notify();
        }
    }

    fn pick(&mut self, op: usize, field: Field, pick: Pick, cx: &mut Context<Self>) {
        let Some(path) = self
            .plan()
            .and_then(|p| p.changed.get(op))
            .map(|c| c.path.clone())
        else {
            return;
        };
        self.choices.conflicts.insert((path, field), pick);
        cx.notify();
    }

    fn pick_removed(&mut self, ix: usize, choice: RemovedChoice, cx: &mut Context<Self>) {
        let Some(path) = self
            .plan()
            .and_then(|p| p.removed.get(ix))
            .map(|r| r.path.clone())
        else {
            return;
        };
        self.choices.removed.insert(path, choice);
        cx.notify();
    }

    fn render_source(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let spec: SharedString = self.spec.display().to_string().into();
        v_flex()
            .gap_2()
            .when_some(self.source_select.clone(), |el, select| {
                el.child("Source").child(
                    div()
                        .id("sync-source")
                        .aria_label(SharedString::from(self.source.clone()))
                        .test_support()
                        .child(dialog_select(
                            Select::new(&select).accessibility_label("Source"),
                        )),
                )
            })
            .child("Spec")
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(message_element("sync-spec", spec)),
                    )
                    .child(
                        div().id("sync-choose").test_support().child(
                            Button::new("sync-choose-button")
                                .label("Choose…")
                                .on_click(cx.listener(|v, _, window, cx| v.choose(window, cx))),
                        ),
                    ),
            )
    }

    fn render_preview(&self, p: &Preview, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let focused = self.ops_focus.is_focused(window);
        let theme = cx.theme();
        let (muted, border, danger) = (theme.muted_foreground, theme.border, theme.danger);
        let plan = &p.plan;
        let mut header = v_flex().gap_1().text_sm();
        if let Some(note) = &plan.auth_note {
            header = header.child(message_element("sync-auth-note", note.clone().into()));
        }
        if !plan.new_environments.is_empty() {
            let names: Vec<&str> = plan
                .new_environments
                .iter()
                .map(|e| e.name.as_str())
                .collect();
            let text = format!("New environments: {}", names.join(", "));
            header = header.child(message_element("sync-new-environments", text.into()));
        }
        if !plan.new_secret_vars.is_empty() {
            let text = format!("New secret variables: {}", plan.new_secret_vars.join(", "));
            header = header.child(message_element("sync-new-secrets", text.into()));
        }
        if !p.dirty.is_empty() {
            let text = format!("Open with unsaved edits: {}", path_list(&p.dirty));
            header = header.child(message_element("sync-dirty", text.into()));
        }
        v_flex()
            .gap_2()
            .child(header)
            .child(
                h_flex()
                    .items_start()
                    .gap_3()
                    .h(px(420.))
                    .child(
                        v_flex()
                            .id("sync-ops")
                            .key_context(OPS_CONTEXT)
                            .track_focus(&self.ops_focus)
                            .on_action(cx.listener(Self::select_up))
                            .on_action(cx.listener(Self::select_down))
                            .track_scroll(&self.ops_scroll)
                            .w(px(320.))
                            .flex_none()
                            .h_full()
                            .overflow_y_scroll()
                            .pr_2()
                            .border_r_1()
                            .border_color(border)
                            .children(self.render_sections(p, focused, cx)),
                    )
                    .child(
                        v_flex()
                            .id("sync-detail")
                            .key_context(DETAIL_CONTEXT)
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_y_scroll()
                            .gap_2()
                            .children(p.selected.map(|op| self.render_detail(plan, op, cx))),
                    ),
            )
            .child(self.render_report(plan, muted, cx))
            .when(p.applying, |el| {
                el.child(
                    h_flex()
                        .gap_2()
                        .child(Spinner::new().small())
                        .child(message_element("sync-applying", "Applying…".into())),
                )
            })
            .children(p.failure.as_ref().map(|f| render_failure(f, danger, cx)))
            .into_any_element()
    }

    /// The list's rows; with `focused`, the selected row is outlined too.
    fn render_sections(
        &self,
        p: &Preview,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let plan = &p.plan;
        let row = |id: String, op: OpRef, path: &RelPath, name: &str, cx: &mut Context<Self>| {
            let text: SharedString = format!("{} · {}", path.as_str(), name).into();
            let selected = p.selected == Some(op);
            let theme = cx.theme();
            let (hover, active, ring) = (theme.list_hover, theme.list_active, theme.ring);
            div()
                .id(SharedString::from(id))
                .aria_label(text.clone())
                .test_support()
                .px_2()
                .py_1()
                .rounded_md()
                .border_1()
                .border_color(gpui_kit::transparent_black())
                .text_sm()
                .truncate()
                .cursor_pointer()
                .when(selected, |el| el.bg(active))
                .when(selected && focused, |el| el.border_color(ring))
                .hover(move |s| s.bg(hover))
                .on_click(cx.listener(move |v, _, _, cx| v.select(op, cx)))
                .child(text)
                .into_any_element()
        };
        // The count sits in the header's meta slot and is read as `Added, 2`.
        let heading = |id: &'static str, title: &'static str, n: usize, cx: &App| {
            section_header(id, title, Some(n.to_string().into()), cx)
                .aria_label(SharedString::from(format!("{title}, {n}")))
                .into_any_element()
        };
        let titles = [
            ("sync-section-added", "Added", "added"),
            ("sync-section-changed", "Changed", "changed"),
            ("sync-section-removed", "Removed", "removed"),
            ("sync-section-conflicts", "Conflicts", "conflict"),
        ];
        let mut out = Vec::new();
        for ((id, title, kind), ops) in titles.into_iter().zip(sections(plan)) {
            out.push(heading(id, title, ops.len(), cx));
            for op in ops {
                let (ix, path, name) = match op {
                    OpRef::Added(ix) => (ix, &plan.added[ix].path, &plan.added[ix].request.name),
                    OpRef::Changed(ix) => (ix, &plan.changed[ix].path, &plan.changed[ix].ours.name),
                    OpRef::Removed(ix) => {
                        (ix, &plan.removed[ix].path, &plan.removed[ix].request.name)
                    }
                };
                out.push(row(format!("sync-op-{kind}-{ix}"), op, path, name, cx));
            }
        }
        out
    }

    fn render_detail(&self, plan: &SyncPlan, op: OpRef, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        match op {
            OpRef::Added(ix) => {
                let Some(a) = plan.added.get(ix) else {
                    return div().into_any_element();
                };
                v_flex()
                    .gap_2()
                    .child(detail_title(&a.path, &a.request.name))
                    .child(div().text_sm().text_color(muted).child("New in the spec"))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(message_element(
                                "sync-added-method",
                                a.request.method.as_str().to_string().into(),
                            ))
                            .child(mono(cx).child(message_element(
                                "sync-added-url",
                                a.request.url.clone().into(),
                            ))),
                    )
                    .into_any_element()
            }
            OpRef::Removed(ix) => {
                let Some(r) = plan.removed.get(ix) else {
                    return div().into_any_element();
                };
                let choice = self
                    .choices
                    .removed
                    .get(&r.path)
                    .copied()
                    .unwrap_or_default();
                let toggle = |which: RemovedChoice, id: &str, label: &'static str| {
                    toggle_button(
                        format!("removed-{ix}-{id}"),
                        label,
                        choice == which,
                        cx.listener(move |v, _, _, cx| v.pick_removed(ix, which, cx)),
                        cx,
                    )
                };
                v_flex()
                    .gap_2()
                    .child(detail_title(&r.path, &r.request.name))
                    .child(div().text_sm().text_color(muted).child(
                        "Gone from the spec. Keep leaves the file without its link to the spec.",
                    ))
                    .child(
                        h_flex().child(
                            segmented(("removed-group", ix), cx)
                                .child(toggle(RemovedChoice::Keep, "keep", "Keep"))
                                .child(toggle(RemovedChoice::Delete, "delete", "Delete")),
                        ),
                    )
                    .into_any_element()
            }
            OpRef::Changed(ix) => {
                let Some(c) = plan.changed.get(ix) else {
                    return div().into_any_element();
                };
                let diffs: Vec<AnyElement> = c
                    .diffs
                    .iter()
                    .enumerate()
                    .map(|(d, diff)| self.render_diff(ix, d, &c.path, diff, cx))
                    .collect();
                v_flex()
                    .gap_2()
                    .child(detail_title(&c.path, &c.ours.name))
                    .children(c.tag_note.clone().map(|note| {
                        div()
                            .text_sm()
                            .text_color(muted)
                            .child(message_element("sync-tag-note", note.into()))
                    }))
                    .children(diffs)
                    .into_any_element()
            }
        }
    }

    fn render_diff(
        &self,
        op: usize,
        d: usize,
        path: &RelPath,
        diff: &FieldDiff,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let border = cx.theme().border;
        let id = |part: &str| format!("diff-{op}-{d}-{part}");
        let value = |part: &str, heading: &'static str, v: &Option<String>, cx: &App| {
            let text: SharedString = v.clone().unwrap_or_else(|| "(none)".into()).into();
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(heading),
                )
                .child(
                    mono(cx).child(
                        div()
                            .id(SharedString::from(id(part)))
                            .aria_label(text.clone())
                            .test_support()
                            .child(text),
                    ),
                )
        };
        let outcome = match diff.outcome {
            FieldOutcome::TakeTheirs => "From the spec",
            FieldOutcome::KeepOurs => "Kept mine",
            FieldOutcome::Conflict => "Conflict",
        };
        let toggle = (diff.outcome == FieldOutcome::Conflict).then(|| {
            let current = self
                .choices
                .conflicts
                .get(&(path.clone(), diff.field.clone()))
                .copied()
                .unwrap_or_default();
            let button = |pick: Pick, suffix: &str, label: &'static str| {
                let field = diff.field.clone();
                toggle_button(
                    format!("pick-{op}-{d}-{suffix}"),
                    label,
                    current == pick,
                    cx.listener(move |v, _, _, cx| v.pick(op, field.clone(), pick, cx)),
                    cx,
                )
            };
            segmented(SharedString::from(format!("pick-{op}-{d}-group")), cx)
                .child(button(Pick::Mine, "mine", "Keep Mine"))
                .child(button(Pick::Spec, "spec", "Take Spec"))
        });
        v_flex()
            .gap_1()
            .py_2()
            .border_t_1()
            .border_color(border)
            .child(
                div()
                    .id(SharedString::from(id("field")))
                    .aria_label(SharedString::from(diff.field.label()))
                    .test_support()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child(diff.field.label()),
            )
            .child(
                h_flex()
                    .items_start()
                    .gap_2()
                    .child(value("base", "Base", &diff.base, cx))
                    .child(value("mine", "Mine", &diff.ours, cx))
                    .child(value("spec", "Spec", &diff.theirs, cx)),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .id(SharedString::from(id("outcome")))
                            .aria_label(outcome)
                            .test_support()
                            .text_sm()
                            .child(outcome),
                    )
                    .children(toggle),
            )
            .into_any_element()
    }

    fn render_report(
        &self,
        plan: &SyncPlan,
        muted: gpui_kit::Hsla,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let title: SharedString = format!("Report ({})", plan.report.len()).into();
        let open = self.report_open;
        v_flex()
            .gap_1()
            .child(
                div()
                    .id("sync-report-toggle")
                    .aria_label(title.clone())
                    .test_support()
                    .text_sm()
                    .cursor_pointer()
                    .child(format!("{} {title}", if open { "▾" } else { "▸" }))
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.report_open = !v.report_open;
                        cx.notify();
                    })),
            )
            .when(open, |el| {
                el.child(
                    v_flex()
                        .id("sync-report")
                        .max_h(px(120.))
                        .overflow_y_scroll()
                        .text_sm()
                        .text_color(muted)
                        .children(plan.report.iter().enumerate().map(|(ix, item)| {
                            let text: SharedString =
                                format!("{}: {}", item.kind.label(), item.message).into();
                            div()
                                .id(SharedString::from(format!("sync-report-{ix}")))
                                .aria_label(text.clone())
                                .test_support()
                                .child(text)
                        })),
                )
            })
    }
}

/// The first conflict, else the first operation listed.
fn default_selection(plan: &SyncPlan) -> Option<OpRef> {
    let conflict = plan.changed.iter().position(has_conflict);
    conflict
        .map(OpRef::Changed)
        .or_else(|| (!plan.added.is_empty()).then_some(OpRef::Added(0)))
        .or_else(|| (!plan.changed.is_empty()).then_some(OpRef::Changed(0)))
        .or_else(|| (!plan.removed.is_empty()).then_some(OpRef::Removed(0)))
}

fn path_list(paths: &[RelPath]) -> String {
    paths
        .iter()
        .map(RelPath::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

fn detail_title(path: &RelPath, name: &str) -> impl IntoElement {
    v_flex()
        .child(
            div()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .child(name.to_string()),
        )
        .child(div().text_sm().child(message_element(
            "sync-detail-path",
            path.as_str().to_string().into(),
        )))
}

/// A monospace block.
fn mono(cx: &App) -> gpui_kit::Div {
    let theme = cx.theme();
    div()
        .px_2()
        .py_1()
        .rounded_md()
        .bg(theme.muted)
        .text_sm()
        .font_family(theme.mono_font_family.clone())
}

/// One side of a two-option toggle; the chosen one is highlighted.
fn toggle_button(
    id: String,
    label: &'static str,
    chosen: bool,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    div()
        .id(SharedString::from(id.clone()))
        .aria_label(label)
        .test_support()
        .child(
            segment(
                SharedString::from(format!("{id}-button")),
                label,
                chosen,
                cx,
            )
            .on_click(on_click),
        )
}

fn render_failure(f: &Failure, danger: gpui_kit::Hsla, cx: &mut Context<SyncView>) -> AnyElement {
    let (id, message, paths): (&'static str, SharedString, &[RelPath]) = match f {
        Failure::Changed(paths) => (
            "sync-apply-conflict",
            "These files changed on disk since the preview. Nothing was written:".into(),
            paths,
        ),
        Failure::Unreadable(message, paths) => {
            ("sync-apply-unreadable", message.clone().into(), paths)
        }
        Failure::Error(message) => ("sync-error", message.clone().into(), &[]),
    };
    v_flex()
        .gap_1()
        .text_sm()
        .child(div().text_color(danger).child(message_element(id, message)))
        .children(paths.iter().enumerate().map(|(ix, path)| {
            let text: SharedString = path.as_str().to_string().into();
            div()
                .id(SharedString::from(format!("sync-conflict-path-{ix}")))
                .aria_label(text.clone())
                .test_support()
                .pl_2()
                .child(text)
        }))
        .child(
            div()
                .id("sync-preview-again")
                .aria_label("Preview Again")
                .test_support()
                .child(
                    Button::new("sync-preview-again-button")
                        .small()
                        .label("Preview Again")
                        .on_click(cx.listener(|v, _, _, cx| v.preview(cx))),
                ),
        )
        .into_any_element()
}

impl Render for SyncView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_ops) {
            window.focus(&self.ops_focus, cx);
        }
        let theme = cx.theme();
        let (danger, muted) = (theme.danger, theme.muted_foreground);
        let body = match &self.stage {
            Stage::Source => None,
            Stage::Previewing => Some(
                h_flex()
                    .gap_2()
                    .text_color(muted)
                    .child(Spinner::new().small())
                    .child(message_element("sync-previewing", "Previewing…".into()))
                    .into_any_element(),
            ),
            Stage::UpToDate { auth_note } => Some(
                v_flex()
                    .gap_1()
                    .child(message_element(
                        "sync-up-to-date",
                        "Already up to date".into(),
                    ))
                    .when_some(auth_note.clone(), |el, note| {
                        el.child(message_element("sync-auth-note", note.into()))
                    })
                    .into_any_element(),
            ),
            Stage::Preview(p) => Some(self.render_preview(p, window, cx)),
        };
        v_flex()
            .id("sync-view")
            .test_support()
            .gap_3()
            .child(self.render_source(cx))
            .when_some(self.error.clone(), |el, error| {
                el.child(
                    div()
                        .text_sm()
                        .text_color(danger)
                        .child(message_element("sync-error", error)),
                )
            })
            .children(body)
    }
}
