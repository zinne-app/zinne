//! The Environments dialog's left pane: `Collection`, a separator, then the
//! environments in order, with a dot on the active one and a ⋯ on the
//! selected or hovered environment. `＋ New Environment` is pinned below the
//! scrolling rows.
//!
//! Add, Rename and Duplicate share one inline name field in the list (spec
//! §5): Enter commits, and so does blur with a valid name; Esc cancels. A
//! refused name is noted under the field, which stays open, and so does a
//! failed write (noted at the top of the right pane).

use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::link::Link;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, TestSupportExt as _, Window, div, prelude::FluentBuilder as _, px,
};
use zinne_workspace::env_edit::{EnvEdit, EnvNameError, VarScope, duplicate_name};
use zinne_workspace::workspace::WorkspaceError;

use crate::env::editor::EnvEditor;
use crate::ui::buttons::icon_button;
use crate::ui::list_row::list_row;

/// The list's key context.
pub const CONTEXT: &str = "EnvList";

/// A row of the list as shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvListRow {
    pub scope: VarScope,
    /// The collection's active environment (the dot).
    pub active: bool,
    /// Its variables are the ones on the right.
    pub selected: bool,
}

/// What the inline name field is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NameField {
    /// A new environment, at the end of the list.
    Add,
    /// Renaming this environment: its row becomes the field.
    Rename(String),
    /// A copy of this environment, right after it.
    Duplicate(String),
}

impl NameField {
    /// The field's accessible label.
    fn label(&self) -> &'static str {
        match self {
            NameField::Rename(_) => "Rename environment",
            NameField::Add | NameField::Duplicate(_) => "New environment name",
        }
    }
}

/// The inline name field while it is open.
pub(super) struct NameEdit {
    field: NameField,
    pub(super) input: Entity<InputState>,
    /// Why the name was refused, shown under the field.
    error: Option<EnvNameError>,
    /// The edit committed, until its result comes back.
    committing: Option<EnvEdit>,
    _subscription: Subscription,
}

impl EnvEditor {
    /// Open the name field for a new environment at the end of the list.
    pub fn start_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_name_edit(NameField::Add, String::new(), window, cx);
    }

    /// Turn `env`'s row into the name field, prefilled with its name.
    pub fn start_rename(&mut self, env: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_env(env) {
            let field = NameField::Rename(env.to_string());
            self.start_name_edit(field, env.to_string(), window, cx);
        }
    }

    /// Open the name field for a copy of `env` right after it, prefilled
    /// with `<env> copy` (or the first free `<env> copy N`).
    pub fn start_duplicate(&mut self, env: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.has_env(env) {
            return;
        }
        let Some(open) = self.model.read(cx).ws.collection(self.c) else {
            return;
        };
        let name = duplicate_name(&open.collection, env);
        self.start_name_edit(NameField::Duplicate(env.to_string()), name, window, cx);
    }

    /// What the name field is open for, if it is.
    pub fn name_field(&self) -> Option<NameField> {
        self.name_edit.as_ref().map(|e| e.field.clone())
    }

    /// The note under the name field, if the name was refused.
    pub fn name_error(&self) -> Option<String> {
        let error = self.name_edit.as_ref()?.error.as_ref()?;
        Some(error.to_string())
    }

    /// The name field's input, while it is open.
    pub fn name_input(&self) -> Option<Entity<InputState>> {
        self.name_edit.as_ref().map(|e| e.input.clone())
    }

    /// Close a Rename or Duplicate field whose environment went away (a
    /// reload), rather than leave it open with no row to show it in.
    pub(super) fn drop_orphan_name_field(&mut self) {
        let source = match self.name_edit.as_ref().map(|e| &e.field) {
            Some(NameField::Rename(env) | NameField::Duplicate(env)) => env.clone(),
            _ => return,
        };
        if !self.has_env(&source) {
            self.name_edit = None;
        }
    }

    fn has_env(&self, env: &str) -> bool {
        self.scopes
            .iter()
            .any(|s| matches!(s, VarScope::Environment(e) if e == env))
    }

    /// Open the name field holding `text`, all of it selected and focused,
    /// in place of any field already open.
    fn start_name_edit(
        &mut self,
        field: NameField,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let placeholder = if field == NameField::Add {
            "Environment name"
        } else {
            ""
        };
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(text)
        });
        input.update(cx, |state, cx| {
            state.focus(window, cx);
            state.select_all(window, cx);
        });
        let subscription =
            cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } => this.commit_name(window, cx),
                InputEvent::Blur => this.blur_name(window, cx),
                _ => {}
            });
        self.op_error = None;
        self.name_edit = Some(NameEdit {
            field,
            input,
            error: None,
            committing: None,
            _subscription: subscription,
        });
        cx.notify();
    }

    /// Focus left the field: an empty Add or an unchanged Rename just
    /// closes; anything else commits, and stays open if refused.
    fn blur_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = &self.name_edit else {
            return;
        };
        if edit.committing.is_some() {
            return;
        }
        let input = edit.input.read(cx).value();
        let name = input.trim();
        let unchanged = match &edit.field {
            NameField::Add => name.is_empty(),
            NameField::Rename(env) => name == env,
            NameField::Duplicate(_) => false,
        };
        if unchanged {
            self.close_name(false, window, cx);
        } else {
            self.commit_name(window, cx);
        }
    }

    /// Queue the field's edit, with the name trimmed; it is checked when
    /// planned, so a refusal comes back at once. Renaming to the same name
    /// just closes the field.
    fn commit_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = &mut self.name_edit else {
            return;
        };
        if edit.committing.is_some() {
            return;
        }
        let name = edit.input.read(cx).value().trim().to_string();
        let op = match &edit.field {
            NameField::Add => EnvEdit::AddEnvironment { name },
            NameField::Rename(from) if *from == name => return self.close_name(true, window, cx),
            NameField::Rename(from) => EnvEdit::RenameEnvironment {
                from: from.clone(),
                to: name,
            },
            NameField::Duplicate(from) => EnvEdit::DuplicateEnvironment {
                from: from.clone(),
                to: name,
            },
        };
        edit.committing = Some(op.clone());
        self.queue(op, cx);
    }

    /// Drop the name field and its errors; `refocus` returns focus to the
    /// list (on Esc, not when focus already moved elsewhere).
    fn close_name(&mut self, refocus: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.name_edit.take().is_none() {
            return;
        }
        self.op_error = None;
        if refocus {
            self.list_focus.focus(window, cx);
        }
        cx.notify();
    }

    /// Delete the leftover files the field's name is blocked by.
    fn remove_leftovers(&mut self, cx: &mut Context<Self>) {
        if let Some(EnvNameError::Leftovers(name)) =
            self.name_edit.as_ref().and_then(|e| e.error.clone())
        {
            self.queue(EnvEdit::RemoveLeftovers { name }, cx);
        }
    }

    /// A queued edit of this collection finished: if it was the name field's,
    /// close the field and select the result, or show why it failed.
    pub(super) fn env_edit_finished(
        &mut self,
        done: &EnvEdit,
        result: &Result<(), WorkspaceError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(edit) = &mut self.name_edit else {
            return;
        };
        if let EnvEdit::RemoveLeftovers { name } = done {
            if edit.error != Some(EnvNameError::Leftovers(name.clone())) {
                return;
            }
            match result {
                Ok(()) => {
                    // Ready for Enter again.
                    edit.error = None;
                    self.op_error = None;
                    edit.input.focus_handle(cx).focus(window, cx);
                }
                Err(e) => self.op_error = Some(e.to_string()),
            }
            return cx.notify();
        }
        if edit.committing.as_ref() != Some(done) {
            return;
        }
        edit.committing = None;
        match result {
            Ok(()) => {
                self.name_edit = None;
                self.op_error = None;
                self.show_named(done, window, cx);
            }
            Err(WorkspaceError::EnvName(error)) => {
                edit.error = Some(error.clone());
                self.op_error = None;
            }
            Err(e) => {
                edit.error = None;
                self.op_error = Some(e.to_string());
            }
        }
        cx.notify();
    }

    /// After a committed name: select a new environment and focus its
    /// "New variable" field; a renamed one stays selected if it was.
    fn show_named(&mut self, done: &EnvEdit, window: &mut Window, cx: &mut Context<Self>) {
        match done {
            EnvEdit::RenameEnvironment { from, to } => {
                // The model's change arrives before `sync` sees it: rename the
                // scope in place so the selection follows.
                for scope in &mut self.scopes {
                    if matches!(scope, VarScope::Environment(e) if e == from) {
                        *scope = VarScope::Environment(to.clone());
                    }
                }
                self.sync(window, cx);
                self.list_focus.focus(window, cx);
            }
            EnvEdit::AddEnvironment { name } | EnvEdit::DuplicateEnvironment { to: name, .. } => {
                self.sync(window, cx);
                if self.select(&VarScope::Environment(name.clone()), window, cx) {
                    self.focus_add_name(window, cx);
                }
            }
            _ => {}
        }
    }

    /// The list's rows, top to bottom.
    pub fn list_rows(&self, cx: &App) -> Vec<EnvListRow> {
        let active = self
            .model
            .read(cx)
            .ws
            .collection(self.c)
            .and_then(|o| o.active_env.as_deref());
        self.scopes
            .iter()
            .enumerate()
            .map(|(ix, scope)| EnvListRow {
                scope: scope.clone(),
                active: matches!(scope, VarScope::Environment(e) if Some(e.as_str()) == active),
                selected: ix == self.scope,
            })
            .collect()
    }

    pub(super) fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (border, muted, hover) = (theme.border, theme.muted_foreground, theme.secondary);
        let (bg, fg) = (theme.sidebar, theme.sidebar_foreground);
        let field = self.name_field();
        let env_is =
            |scope: &VarScope, name: &str| matches!(scope, VarScope::Environment(e) if e == name);
        let mut rows: Vec<AnyElement> = Vec::new();
        for (ix, row) in self.list_rows(cx).into_iter().enumerate() {
            match &field {
                Some(NameField::Rename(env)) if env_is(&row.scope, env) => {
                    rows.push(self.render_name_field(cx));
                }
                Some(NameField::Duplicate(env)) if env_is(&row.scope, env) => {
                    rows.push(self.render_list_row(ix, row, cx));
                    rows.push(self.render_name_field(cx));
                }
                _ => rows.push(self.render_list_row(ix, row, cx)),
            }
            if ix == 0 {
                rows.push(div().h(px(1.)).mx_1().my_1().bg(border).into_any_element());
            }
        }
        if field == Some(NameField::Add) {
            rows.push(self.render_name_field(cx));
        } else if self.scopes.len() == 1 {
            rows.push(
                div()
                    .id("env-list-empty")
                    .aria_label("No environments yet")
                    .test_support()
                    .px_2()
                    .py_1()
                    .text_sm()
                    .italic()
                    .text_color(muted)
                    .child("No environments yet")
                    .into_any_element(),
            );
        }
        let add = h_flex()
            .id("env-add-env")
            .aria_label("New Environment")
            .test_support()
            .flex_none()
            .h(px(32.))
            .px_3()
            .gap_1p5()
            .border_t_1()
            .border_color(border)
            .text_sm()
            .cursor_pointer()
            .hover(move |s| s.bg(hover.opacity(0.55)))
            .on_click(cx.listener(|this, _, window, cx| this.start_add(window, cx)))
            .child(Icon::new(IconName::Plus).small().text_color(muted))
            .child("New Environment");
        v_flex()
            .id("env-list")
            .key_context(CONTEXT)
            .aria_label("Environments")
            .test_support()
            .track_focus(&self.list_focus)
            .w(px(200.))
            .flex_none()
            .h_full()
            .bg(bg)
            .text_color(fg)
            .border_r_1()
            .border_color(border)
            .child(
                v_flex()
                    .id("env-list-rows")
                    .flex_1()
                    .min_h_0()
                    .py_1()
                    .overflow_y_scroll()
                    .children(rows),
            )
            .child(add)
    }

    /// The open name field, and the note under it when the name was refused.
    fn render_name_field(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(edit) = &self.name_edit else {
            return div().into_any_element();
        };
        let danger = cx.theme().danger;
        let label = edit.field.label();
        let field =
            h_flex()
                .px_2()
                .py_0p5()
                .gap_1p5()
                .child(div().size(px(7.)).flex_none())
                .child(
                    div()
                        .id("env-name-input")
                        .aria_label(label)
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .on_action(cx.listener(|this, _: &Escape, window, cx| {
                            this.close_name(true, window, cx)
                        }))
                        .child(Input::new(&edit.input).small().aria_label(label)),
                );
        let note = edit.error.as_ref().map(|error| {
            let message: SharedString = error.to_string().into();
            let leftovers = matches!(error, EnvNameError::Leftovers(_)).then(|| {
                div()
                    .id("env-remove-leftovers")
                    .aria_label("Remove leftovers")
                    .test_support()
                    .child(
                        Link::new("remove-leftovers")
                            .child("Remove leftovers")
                            .on_click(cx.listener(|this, _, _, cx| this.remove_leftovers(cx))),
                    )
            });
            v_flex()
                .px_2()
                .pb_1()
                .text_xs()
                .text_color(danger)
                .child(
                    div()
                        .id("env-name-error")
                        .aria_label(message.clone())
                        .test_support()
                        .child(message),
                )
                .children(leftovers)
        });
        v_flex().child(field).children(note).into_any_element()
    }

    fn render_list_row(&self, ix: usize, row: EnvListRow, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let name: SharedString = match &row.scope {
            VarScope::Collection => "Collection".into(),
            VarScope::Environment(env) => env.clone().into(),
        };
        let is_env = matches!(row.scope, VarScope::Environment(_));
        let label_color = if row.selected {
            theme.sidebar_accent_foreground
        } else {
            theme.sidebar_foreground
        };
        let dot = div()
            .size(px(7.))
            .flex_none()
            .rounded_full()
            .when(row.active, |el| el.bg(theme.success));
        let more = (is_env && (row.selected || self.hovered == Some(ix))).then(|| {
            div()
                .id(("env-row-more", ix))
                .aria_label("Environment Actions")
                .test_support()
                .flex_none()
                .child(icon_button(
                    "more",
                    IconName::Ellipsis,
                    "Environment Actions",
                ))
        });
        list_row(("env-row", ix), row.selected, cx)
            .aria_label(name.clone())
            .w_full()
            .when(is_env, |el| {
                let name = name.clone();
                el.tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx))
            })
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered || this.hovered == Some(ix) {
                    this.hovered = hovered.then_some(ix);
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    if let Some(scope) = this.scopes.get(ix).cloned()
                        && this.select(&scope, window, cx)
                    {
                        this.list_focus.focus(window, cx);
                    }
                }),
            )
            .child(dot)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .text_color(label_color)
                    .text_ellipsis()
                    .child(name),
            )
            .children(more)
            .into_any_element()
    }
}
