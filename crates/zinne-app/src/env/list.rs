//! The Environments dialog's left pane: `Collection`, a separator, then the
//! environments in order, with a dot on the active one and a ⋯ on the
//! selected or hovered environment. `＋ New Environment` is pinned below the
//! scrolling rows.
//!
//! Add, Rename and Duplicate share one inline name field in the list (spec
//! §5): Enter commits, and so does blur with a valid name; Esc cancels. A
//! refused name is noted under the field, which stays open, and so does a
//! failed write (noted at the top of the right pane).
//!
//! Each environment row has a menu, on right-click or its ⋯: Rename…,
//! Duplicate…, Set Active, Move Up, Move Down and Delete… (spec §4.2).
//! Delete asks first; a failed delete is noted like a failed write.
//!
//! With the list focused, its keys (spec §4.3) move the selection, rename,
//! delete, reorder and open the menu; they do nothing while the name field
//! inside the list is being typed in. Environment rows can also be dragged
//! up or down, with a line where they will land; `Collection` stays first.

use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::link::Link;
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::{
    Action, AnyElement, App, AppContext as _, Context, DismissEvent, DragMoveEvent, Entity,
    FocusHandle, Focusable as _, InteractiveElement as _, IntoElement, KeyBinding, MouseButton,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
    TestSupportExt as _, WeakEntity, Window, anchored, deferred, div, prelude::FluentBuilder as _,
    px,
};
use zinne_workspace::env_edit::{EnvEdit, EnvNameError, VarScope, duplicate_name};
use zinne_workspace::workspace::WorkspaceError;

use crate::actions::{
    EnvListDelete, EnvListDown, EnvListMenu, EnvListMoveDown, EnvListMoveUp, EnvListRename,
    EnvListUp,
};
use crate::env::editor::EnvEditor;
use crate::sidebar::DragPreview;
use crate::ui::buttons::icon_button;
use crate::ui::dialog::{DialogSize, confirm_footer, message_element};
use crate::ui::list_row::list_row;

/// The list's key context.
pub const CONTEXT: &str = "EnvList";

/// The list's keys (spec §4.3), bound in its key context only.
pub fn key_bindings() -> Vec<KeyBinding> {
    let (delete, move_up, move_down) = if cfg!(target_os = "macos") {
        ("cmd-backspace", "alt-cmd-up", "alt-cmd-down")
    } else {
        ("ctrl-delete", "ctrl-alt-up", "ctrl-alt-down")
    };
    vec![
        KeyBinding::new("up", EnvListUp, Some(CONTEXT)),
        KeyBinding::new("down", EnvListDown, Some(CONTEXT)),
        KeyBinding::new("f2", EnvListRename, Some(CONTEXT)),
        KeyBinding::new("enter", EnvListRename, Some(CONTEXT)),
        KeyBinding::new(delete, EnvListDelete, Some(CONTEXT)),
        KeyBinding::new(move_up, EnvListMoveUp, Some(CONTEXT)),
        KeyBinding::new(move_down, EnvListMoveDown, Some(CONTEXT)),
        KeyBinding::new("shift-f10", EnvListMenu, Some(CONTEXT)),
        KeyBinding::new("menu", EnvListMenu, Some(CONTEXT)),
    ]
}

/// An environment row being dragged.
#[derive(Clone)]
struct DraggedEnv(SharedString);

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

/// The confirmation for deleting `name`: what goes with it and, when it is
/// `active`, that requests then go out with no environment.
pub fn delete_env_prompt(name: &str, active: bool) -> String {
    let mut prompt = format!(
        "Delete the environment “{name}”? Its variables, local secrets and captured values \
         will be removed. Local secrets can't be recovered."
    );
    if active {
        prompt.push_str("\n\nRequests will be sent with no environment until you pick another.");
    }
    prompt
}

/// What an environment row's menu needs to know about the row.
#[derive(Clone)]
struct RowMenu {
    editor: WeakEntity<EnvEditor>,
    /// The list, where the menu's keys are bound.
    focus: FocusHandle,
    env: String,
    active: bool,
    first: bool,
    last: bool,
}

impl RowMenu {
    /// An item running `run` on the row's environment, showing `action`'s key.
    fn item(
        &self,
        label: &'static str,
        action: Option<Box<dyn Action>>,
        run: fn(&mut EnvEditor, &str, &mut Window, &mut Context<EnvEditor>),
    ) -> PopupMenuItem {
        let (editor, env) = (self.editor.clone(), self.env.clone());
        PopupMenuItem::new(label)
            .when_some(action, PopupMenuItem::action)
            .on_click(move |_, window, cx| {
                editor.update(cx, |e, cx| run(e, &env, window, cx)).ok();
            })
    }

    fn build(&self, menu: PopupMenu) -> PopupMenu {
        menu.action_context(self.focus.clone())
            .item(self.item(
                "Rename…",
                Some(Box::new(EnvListRename)),
                EnvEditor::start_rename,
            ))
            .item(self.item("Duplicate…", None, EnvEditor::start_duplicate))
            .when(!self.active, |menu| {
                menu.item(self.item("Set Active", None, |e, env, _, cx| e.set_active(env, cx)))
            })
            .separator()
            .item(
                self.item("Move Up", Some(Box::new(EnvListMoveUp)), |e, env, _, cx| {
                    e.move_env(env, true, cx)
                })
                .disabled(self.first),
            )
            .item(
                self.item(
                    "Move Down",
                    Some(Box::new(EnvListMoveDown)),
                    |e, env, _, cx| e.move_env(env, false, cx),
                )
                .disabled(self.last),
            )
            .separator()
            .item(self.item(
                "Delete…",
                Some(Box::new(EnvListDelete)),
                EnvEditor::confirm_delete,
            ))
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
    /// Done was clicked: the dialog closes once the name lands.
    close_when_done: bool,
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

    /// Make `env` the collection's active environment (and remember it).
    pub fn set_active(&mut self, env: &str, cx: &mut Context<Self>) {
        if self.has_env(env) {
            let c = self.c;
            let env = Some(env.to_string());
            self.model.update(cx, |m, cx| m.set_active_env(c, env, cx));
        }
    }

    /// Move `env` past the environment above it in the list (`up`) or below
    /// it; nothing at either end.
    pub fn move_env(&mut self, env: &str, up: bool, cx: &mut Context<Self>) {
        let envs: Vec<&str> = self.env_names().collect();
        let Some(ix) = envs.iter().position(|e| *e == env) else {
            return;
        };
        let neighbour = if up { ix.checked_sub(1) } else { Some(ix + 1) };
        let Some(neighbour) = neighbour.and_then(|n| envs.get(n)) else {
            return;
        };
        // The order also holds environments that failed to load: taking the
        // neighbour's place there puts `env` just past it either way.
        let Some(open) = self.model.read(cx).ws.collection(self.c) else {
            return;
        };
        let order = open.collection.environment_order();
        let Some(to_index) = order.iter().position(|n| n == neighbour) else {
            return;
        };
        let name = env.to_string();
        self.queue(EnvEdit::MoveEnvironment { name, to_index }, cx);
    }

    /// Move `env` to `to_index` among the listed environments, counted
    /// without it: first, or just past the one listed before that place.
    /// Environments that failed to load aren't listed, so the place is found
    /// by name in the order that holds them.
    pub fn drop_env(&mut self, env: &str, to_index: usize, cx: &mut Context<Self>) {
        if !self.has_env(env) {
            return;
        }
        let others: Vec<&str> = self.env_names().filter(|e| *e != env).collect();
        let Some(open) = self.model.read(cx).ws.collection(self.c) else {
            return;
        };
        let mut order = open.collection.environment_order();
        order.retain(|n| n != env);
        let to_index = match to_index.min(others.len()).checked_sub(1) {
            None => 0,
            Some(prev) => match order.iter().position(|n| n == others[prev]) {
                Some(ix) => ix + 1,
                None => return,
            },
        };
        let name = env.to_string();
        self.queue(EnvEdit::MoveEnvironment { name, to_index }, cx);
    }

    /// The listed environments, in order.
    fn env_names(&self) -> impl Iterator<Item = &str> {
        self.scopes.iter().filter_map(|s| match s {
            VarScope::Environment(e) => Some(e.as_str()),
            VarScope::Collection => None,
        })
    }

    /// The selected environment, for the list's keys: none unless the list
    /// itself has the focus, so they do nothing while the name field (or a
    /// menu) inside it is in use.
    fn keyed_env(&self, window: &Window) -> Option<String> {
        if !self.list_focus.is_focused(window) {
            return None;
        }
        match self.scope() {
            VarScope::Environment(env) => Some(env.clone()),
            VarScope::Collection => None,
        }
    }

    /// Select the row above (`up`) or below the selected one.
    fn step_selection(&mut self, up: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.list_focus.is_focused(window) {
            return;
        }
        let ix = if up {
            self.scope.checked_sub(1)
        } else {
            Some(self.scope + 1)
        };
        if let Some(scope) = ix.and_then(|ix| self.scopes.get(ix)).cloned() {
            self.select(&scope, window, cx);
        }
    }

    /// The menu of environment row `ix`; `Collection` has none.
    fn row_menu(&self, ix: usize, active: bool, cx: &Context<Self>) -> Option<RowMenu> {
        let VarScope::Environment(env) = self.scopes.get(ix)? else {
            return None;
        };
        Some(RowMenu {
            editor: cx.entity().downgrade(),
            focus: self.list_focus.clone(),
            env: env.clone(),
            active,
            first: ix == 1,
            last: ix + 1 == self.scopes.len(),
        })
    }

    /// Open the selected environment's menu under its row (Shift+F10 or the
    /// Menu key).
    fn open_key_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(env) = self.keyed_env(window) else {
            return;
        };
        let active = self
            .model
            .read(cx)
            .ws
            .collection(self.c)
            .is_some_and(|o| o.active_env.as_deref() == Some(env.as_str()));
        let Some(menu) = self.row_menu(self.scope, active, cx) else {
            return;
        };
        let menu = PopupMenu::build(window, cx, move |m, _, _| menu.build(m));
        menu.focus_handle(cx).focus(window, cx);
        let dismissed = cx.subscribe_in(&menu, window, |this, _, _: &DismissEvent, _, cx| {
            this.key_menu = None;
            cx.notify();
        });
        self.key_menu = Some((menu, dismissed));
        cx.notify();
    }

    /// A dragged row is over row `ix`: it would land above the environment
    /// there (top half) or below it; over `Collection`, first.
    fn drag_over(&mut self, ix: usize, event: &DragMoveEvent<DraggedEnv>, cx: &mut Context<Self>) {
        if !event.bounds.contains(&event.event.position) {
            return;
        }
        let below = event.event.position.y - event.bounds.top() > event.bounds.size.height / 2.;
        let slot = match ix.checked_sub(1) {
            None => 0,
            Some(env_ix) => env_ix + usize::from(below),
        };
        if self.drop_slot != Some(slot) {
            self.drop_slot = Some(slot);
            cx.notify();
        }
    }

    /// The dragged row was dropped where the line was.
    fn drop_dragged(&mut self, dragged: &DraggedEnv, cx: &mut Context<Self>) {
        let Some(slot) = self.drop_slot.take() else {
            return;
        };
        cx.notify();
        let Some(from) = self.env_names().position(|e| e == dragged.0.as_ref()) else {
            return;
        };
        // The slot counts the dragged row itself; `drop_env` doesn't.
        let to_index = if from < slot { slot - 1 } else { slot };
        if to_index != from {
            self.drop_env(&dragged.0, to_index, cx);
        }
    }

    /// Ask whether to delete `env`, in a dialog over this one; on Delete, it
    /// is deleted.
    pub fn confirm_delete(&mut self, env: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.has_env(env) {
            return;
        }
        let active = self
            .model
            .read(cx)
            .ws
            .collection(self.c)
            .is_some_and(|o| o.active_env.as_deref() == Some(env));
        let message: SharedString = delete_env_prompt(env, active).into();
        let editor = cx.entity().downgrade();
        let env = env.to_string();
        window.open_dialog(cx, move |dialog, _, _| {
            let (editor, env) = (editor.clone(), env.clone());
            dialog
                .w(DialogSize::S.width())
                .title("Delete")
                .child(message_element("env-delete-message", message.clone()))
                .footer(confirm_footer("Delete"))
                .on_ok(move |_, _, cx| {
                    editor
                        .update(cx, |e, cx| {
                            e.op_error = None;
                            let name = env.clone();
                            e.queue(EnvEdit::DeleteEnvironment { name }, cx);
                        })
                        .ok();
                    true
                })
        });
    }

    /// A delete finished: select the next environment, else the previous
    /// one, else `Collection`, if the deleted one was selected; or note why
    /// it failed.
    fn env_deleted(
        &mut self,
        name: &str,
        result: &Result<(), WorkspaceError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(()) => {
                self.op_error = None;
                // The model's change arrives before `sync` sees it, so the
                // deleted environment is still listed here.
                if matches!(self.scope(), VarScope::Environment(e) if e == name) {
                    let next = self.scope + 1;
                    let ix = if next < self.scopes.len() {
                        next
                    } else {
                        self.scope - 1
                    };
                    self.replace_scope(ix, window, cx);
                }
                self.sync(window, cx);
            }
            Err(e) => self.op_error = Some(e.to_string()),
        }
        cx.notify();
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
            close_when_done: false,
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

    /// Done was clicked: close the dialog. A name in the field is committed
    /// first, as on blur (spec §5), and the dialog closes once it lands; a
    /// refused name keeps the field, and the dialog, open.
    pub(super) fn done(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.blur_name(window, cx);
        match &mut self.name_edit {
            Some(edit) => edit.close_when_done = edit.committing.is_some(),
            None => window.close_dialog(cx),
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
    /// close the field and select the result, or show why it failed. A
    /// delete or move from the list is followed up, or noted, the same way.
    pub(super) fn env_edit_finished(
        &mut self,
        done: &EnvEdit,
        result: &Result<(), WorkspaceError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match done {
            EnvEdit::DeleteEnvironment { name } => {
                return self.env_deleted(name, result, window, cx);
            }
            EnvEdit::MoveEnvironment { .. } => {
                self.op_error = result.as_ref().err().map(ToString::to_string);
                return cx.notify();
            }
            _ => {}
        }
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
        let close_dialog = std::mem::take(&mut edit.close_when_done);
        match result {
            Ok(()) => {
                self.name_edit = None;
                self.op_error = None;
                if close_dialog {
                    return window.close_dialog(cx);
                }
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
            .on_action(
                cx.listener(|this, _: &EnvListUp, window, cx| {
                    this.step_selection(true, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &EnvListDown, window, cx| {
                this.step_selection(false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &EnvListRename, window, cx| {
                if let Some(env) = this.keyed_env(window) {
                    this.start_rename(&env, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &EnvListDelete, window, cx| {
                if let Some(env) = this.keyed_env(window) {
                    this.confirm_delete(&env, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &EnvListMoveUp, window, cx| {
                if let Some(env) = this.keyed_env(window) {
                    this.move_env(&env, true, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &EnvListMoveDown, window, cx| {
                if let Some(env) = this.keyed_env(window) {
                    this.move_env(&env, false, cx);
                }
            }))
            .on_action(
                cx.listener(|this, _: &EnvListMenu, window, cx| this.open_key_menu(window, cx)),
            )
            // A drag that leaves the list must not leave a line behind.
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<DraggedEnv>, _, cx| {
                    if !event.bounds.contains(&event.event.position)
                        && this.drop_slot.take().is_some()
                    {
                        cx.notify();
                    }
                }),
            )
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

    /// Select row `ix` and focus the list, unless the selection can't move.
    fn click_row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.pressed != Some(ix) {
            self.pressed = Some(ix);
            cx.notify();
        }
        if let Some(scope) = self.scopes.get(ix).cloned()
            && self.select(&scope, window, cx)
        {
            self.list_focus.focus(window, cx);
        }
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
        let menu = self.row_menu(ix, row.active, cx);
        // The line goes above the environment the dragged row would land
        // before, or below the last one.
        let line = self
            .drop_slot
            .filter(|_| cx.has_active_drag())
            .and_then(|slot| {
                if slot + 1 == ix {
                    Some(true)
                } else if is_env && slot == ix && ix + 1 == self.scopes.len() {
                    Some(false)
                } else {
                    None
                }
            });
        let line = line.map(|above| {
            div()
                .absolute()
                .left_1p5()
                .right_1p5()
                .h(px(2.))
                .rounded(px(1.))
                .bg(theme.primary)
                .map(|el| if above { el.top_0() } else { el.bottom_0() })
        });
        let key_menu = self
            .key_menu
            .as_ref()
            .filter(|_| row.selected)
            .map(|(menu, _)| {
                div().absolute().top_full().left(px(16.)).child(
                    deferred(
                        anchored()
                            .snap_to_window_with_margin(px(8.))
                            .child(menu.clone()),
                    )
                    .with_priority(1),
                )
            });
        let more = menu
            .clone()
            .filter(|_| row.selected || self.hovered == Some(ix))
            .map(|menu| {
                div()
                    .id(("env-row-more", ix))
                    .aria_label("Environment Actions")
                    .test_support()
                    .flex_none()
                    .child(
                        icon_button("more", IconName::Ellipsis, "Environment Actions")
                            .dropdown_menu(move |m, _, _| menu.build(m)),
                    )
            });
        let label: SharedString = if row.active {
            format!("{name}, active").into()
        } else {
            name.clone()
        };
        let el = list_row(("env-row", ix), row.selected, cx)
            .aria_label(label)
            .w_full()
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered || this.hovered == Some(ix) {
                    this.hovered = hovered.then_some(ix);
                    cx.notify();
                }
                if !*hovered && this.pressed == Some(ix) {
                    this.pressed = None;
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| this.click_row(ix, window, cx)),
            )
            .on_drag_move(
                cx.listener(move |this, event: &DragMoveEvent<DraggedEnv>, _, cx| {
                    this.drag_over(ix, event, cx)
                }),
            )
            .on_drop(
                cx.listener(|this, dragged: &DraggedEnv, _, cx| this.drop_dragged(dragged, cx)),
            )
            .children(line)
            .children(key_menu)
            .child(dot)
            // On the name, not the row, and not once the row is pressed:
            // either way it would show on top of the row's open menu.
            .child(
                div()
                    .id(("env-row-name", ix))
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .text_color(label_color)
                    .text_ellipsis()
                    .when(is_env && self.pressed != Some(ix), |el| {
                        let name = name.clone();
                        el.tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx))
                    })
                    .child(name.clone()),
            )
            .children(more);
        let Some(menu) = menu else {
            return el.into_any_element();
        };
        // Mouse-down has selected the row by the time a drag starts.
        let el = el.on_drag(DraggedEnv(name), |d, _, _, cx| {
            cx.new(|_| DragPreview(d.0.clone()))
        });
        // Right-click selects the row, then opens its menu.
        el.on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, _, window, cx| this.click_row(ix, window, cx)),
        )
        .context_menu(move |m, _, _| menu.build(m))
        .into_any_element()
    }
}
