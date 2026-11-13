//! The Environments dialog: the scope list on the left (see [`super::list`],
//! with its inline name field for Add, Rename and Duplicate) and, on the
//! right, the selected scope's variables: a row per variable, and
//! an add row at the bottom (with a Secret box for an environment; a name
//! already listed is refused). A value applies once typing pauses for
//! [`APPLY_DELAY`], or at once on Enter or when its field loses focus; the
//! add row adds its variable on Enter or when the row loses focus. Edits go
//! through the model's disk-op queue, so files are written off the UI thread.

use crate::ui::dialog::{DialogSize, done_action_footer};
use crate::ui::empty::empty_state;
use std::cell::Cell;
use std::time::Duration;

use gpui_kit::base::actions::Confirm;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, TestSupportExt as _, Window, div, prelude::FluentBuilder as _, px,
};
use zinne_workspace::env_edit::{EnvEdit, EnvRow, VarScope};
use zinne_workspace::sent_mask::MASK;
use zinne_workspace::workspace::{CollectionId, OpenCollection};

use crate::env::current_collection;
use crate::env::list::NameEdit;
use crate::model::{ModelEvent, WorkspaceModel};
use crate::request::kv_table::enabled_box;
use crate::ui::buttons::delete_button;
use crate::ui::dialog::error_note;
use crate::ui::dialog::message_element;

/// How long typing in a value field must pause before the value applies.
pub const APPLY_DELAY: Duration = Duration::from_millis(400);

/// A variable row as shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvRowView {
    pub name: String,
    /// The value in the workspace (not what is being typed).
    pub value: String,
    pub secret: bool,
    /// The value field shows dots.
    pub masked: bool,
    /// `overridden at runtime: <value>`, the value masked like the field.
    pub marker: Option<String>,
}

/// `Collection`, then each environment of `open`.
fn scopes_of(open: Option<&OpenCollection>) -> Vec<VarScope> {
    let envs = open.iter().flat_map(|o| &o.collection.environments);
    std::iter::once(VarScope::Collection)
        .chain(envs.map(|e| VarScope::Environment(e.name.clone())))
        .collect()
}

/// The marker text for a runtime override, masked unless `shown`.
pub fn runtime_marker(value: &str, shown: bool) -> String {
    let value = if shown { value } else { MASK };
    format!("overridden at runtime: {value}")
}

struct RowInput {
    name: String,
    value: Entity<InputState>,
    /// The user pressed the eye on this secret.
    revealed: bool,
    /// The value last queued, so Enter followed by a blur writes once.
    pending: Option<String>,
    /// Applies the value once typing pauses; replaced on each change, and
    /// dropped (so cancelled) when the value applies sooner.
    apply_later: Option<Task<()>>,
    _subscription: Subscription,
}

pub struct EnvEditor {
    pub(super) model: Entity<WorkspaceModel>,
    pub(super) c: CollectionId,
    pub(super) scopes: Vec<VarScope>,
    /// The selected scope, an index into `scopes`.
    pub(super) scope: usize,
    /// The list row under the mouse.
    pub(super) hovered: Option<usize>,
    /// The list row pressed since the mouse last entered it. Its name
    /// tooltip stays hidden, or it would show over the row's open menu.
    pub(super) pressed: Option<usize>,
    pub(super) list_focus: FocusHandle,
    /// The inline name field, while adding, renaming or duplicating.
    pub(super) name_edit: Option<NameEdit>,
    /// Why the last Add, Rename, Duplicate or Delete failed to write, shown
    /// at the top of the right pane.
    pub(super) op_error: Option<String>,
    /// While a row is dragged over the list: where it would land, as an
    /// index among the environments (the line is drawn above that one).
    pub(super) drop_slot: Option<usize>,
    /// The selected row's menu, opened from the keyboard.
    pub(super) key_menu: Option<(Entity<PopupMenu>, Subscription)>,
    /// The scope's variables in the workspace, and an input per row.
    data: Vec<EnvRow>,
    inputs: Vec<RowInput>,
    add_name: Entity<InputState>,
    add_value: Entity<InputState>,
    /// The add row's Secret box is ticked: the value goes straight to the
    /// secrets file, and its field shows dots.
    add_secret: bool,
    /// The collections revision and scope `data` was built from.
    built: Option<(u64, usize)>,
    _subscriptions: Vec<Subscription>,
}

impl EnvEditor {
    /// Open the editor in a dialog for the current collection, on its active
    /// environment. `None` when no collection is open.
    pub fn open(
        model: Entity<WorkspaceModel>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Entity<Self>> {
        let c = current_collection(&model.read(cx).ws)?;
        let editor = cx.new(|cx| EnvEditor::new(model, c, window, cx));
        let view = editor.clone();
        let first = Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if first.replace(false) {
                let editor = view.read(cx);
                let first = match &editor.name_edit {
                    Some(edit) => edit.input.focus_handle(cx),
                    None => editor.add_name.focus_handle(cx),
                };
                first.focus(window, cx);
            }
            dialog
                .title(message_element("env-title", "Environments".into()))
                .w(DialogSize::L.width())
                .child(view.clone())
                .footer(done_action_footer())
                // Done closes the dialog itself, once any name typed lands.
                .on_ok({
                    let view = view.clone();
                    move |_, window, cx| {
                        view.update(cx, |e, cx| e.done(window, cx));
                        false
                    }
                })
        });
        Some(editor)
    }

    fn new(
        model: Entity<WorkspaceModel>,
        c: CollectionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let add_name = cx.new(|cx| InputState::new(window, cx).placeholder("New variable"));
        let add_value = cx.new(|cx| InputState::new(window, cx).placeholder("Value"));
        let subscriptions = vec![
            cx.observe_in(&model, window, |this, _, window, cx| this.sync(window, cx)),
            cx.subscribe_in(&add_name, window, Self::on_add_event),
            cx.subscribe_in(&add_value, window, Self::on_add_event),
            cx.subscribe_in(&model, window, |this, _, event, window, cx| {
                if let ModelEvent::EnvEditFinished {
                    collection,
                    edit,
                    result,
                } = event
                    && *collection == this.c
                {
                    this.env_edit_finished(edit, result, window, cx);
                }
            }),
        ];
        let this = cx.entity().downgrade();
        model.update(cx, |m, _| m.env_dialog_opened(c, this.into()));
        let open = model.read(cx).ws.collection(c);
        let scopes = scopes_of(open);
        let active = open
            .and_then(|o| o.active_env.clone())
            .map(VarScope::Environment);
        let scope = scopes
            .iter()
            .position(|s| Some(s) == active.as_ref())
            .unwrap_or(0);
        let mut editor = EnvEditor {
            model,
            c,
            scopes,
            scope,
            hovered: None,
            pressed: None,
            list_focus: cx.focus_handle(),
            name_edit: None,
            op_error: None,
            drop_slot: None,
            key_menu: None,
            data: Vec::new(),
            inputs: Vec::new(),
            add_name,
            add_value,
            add_secret: false,
            built: None,
            _subscriptions: subscriptions,
        };
        editor.sync(window, cx);
        editor
    }

    /// `Collection`, then each environment.
    pub fn scopes(&self) -> &[VarScope] {
        &self.scopes
    }

    /// The scope shown.
    pub fn scope(&self) -> &VarScope {
        &self.scopes[self.scope]
    }

    /// The rows as shown, top to bottom.
    pub fn rows(&self, cx: &App) -> Vec<EnvRowView> {
        self.data
            .iter()
            .zip(&self.inputs)
            .map(|(row, input)| EnvRowView {
                name: row.name.clone(),
                value: row.value.clone(),
                secret: row.secret,
                masked: input.value.read(cx).presentation().is_masked(),
                marker: row
                    .runtime_override
                    .as_deref()
                    .map(|v| runtime_marker(v, !row.secret || input.revealed)),
            })
            .collect()
    }

    pub fn focus_value(&self, row: usize, window: &mut Window, cx: &mut App) {
        self.inputs[row].value.focus_handle(cx).focus(window, cx);
    }

    pub fn focus_add_name(&self, window: &mut Window, cx: &mut App) {
        self.add_name.focus_handle(cx).focus(window, cx);
    }

    /// The add row's name field has the focus.
    pub fn add_name_focused(&self, window: &Window, cx: &App) -> bool {
        self.add_name.focus_handle(cx).is_focused(window)
    }

    pub fn focus_add_value(&self, window: &mut Window, cx: &mut App) {
        self.add_value.focus_handle(cx).focus(window, cx);
    }

    /// The add row's value field shows dots (its Secret box is ticked).
    pub fn add_value_masked(&self, cx: &App) -> bool {
        self.add_value.read(cx).presentation().is_masked()
    }

    fn set_add_secret(&mut self, secret: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.add_secret = secret;
        self.add_value
            .update(cx, |s, cx| s.set_masked(secret, window, cx));
        cx.notify();
    }

    /// The environment shown, or `None` when it is the collection's scope.
    pub fn selected_env(&self) -> Option<String> {
        match self.scope() {
            VarScope::Collection => None,
            VarScope::Environment(env) => Some(env.clone()),
        }
    }

    /// Show `scope`'s variables; the active environment is unchanged. What
    /// was typed for the scope shown so far is applied to it first. False
    /// when `scope` is not listed, or the add row holds a name that is taken
    /// (its error is shown and the scope stays).
    pub fn select(
        &mut self,
        scope: &VarScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(ix) = self.scopes.iter().position(|s| s == scope) else {
            return false;
        };
        if ix == self.scope {
            return true;
        }
        let names: Vec<_> = self.inputs.iter().map(|i| i.name.clone()).collect();
        for name in names {
            self.apply_value(&name, cx);
        }
        if !self.add_variable(false, window, cx) {
            return false;
        }
        self.scope = ix;
        self.set_add_secret(false, window, cx);
        self.sync(window, cx);
        true
    }

    /// Show scope `ix` in place of one that is going away: none of its
    /// inputs carry over. The rows are rebuilt by the next `sync`.
    pub(super) fn replace_scope(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.scope = ix;
        self.inputs.clear();
        self.set_add_secret(false, window, cx);
    }

    /// Rebuild the rows when the collection or the scope changed. A row keeps
    /// its input while its variable exists, and a focused field is left
    /// alone, so typing is not disturbed.
    pub(super) fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ws = &self.model.read(cx).ws;
        let revision = ws.collections_revision();
        if self.built == Some((revision, self.scope)) {
            return;
        }
        let scope_changed = self.built.is_some_and(|(_, s)| s != self.scope);
        self.built = Some((revision, self.scope));
        let scopes = scopes_of(ws.collection(self.c));
        if scopes != self.scopes {
            // An environment went away or came: keep showing the same scope.
            let current = self.scope().clone();
            self.scope = scopes.iter().position(|s| *s == current).unwrap_or(0);
            self.scopes = scopes;
            self.drop_orphan_name_field();
        }
        let data = ws.env_rows(self.c, self.scope());
        let mut old = std::mem::take(&mut self.inputs);
        if scope_changed {
            old.clear();
        }
        for row in &data {
            let mut input = match old.iter().position(|i| i.name == row.name) {
                Some(ix) => old.remove(ix),
                None => self.new_input(&row.name, window, cx),
            };
            input.pending = None;
            let state = input.value.clone();
            let focused = state.focus_handle(cx).is_focused(window);
            let masked = row.secret && !input.revealed;
            state.update(cx, |s, cx| {
                if !focused && s.value() != row.value {
                    s.set_value(row.value.clone(), window, cx);
                }
                if s.presentation().is_masked() != masked {
                    s.set_masked(masked, window, cx);
                }
            });
            if !row.secret {
                input.revealed = false;
            }
            self.inputs.push(input);
        }
        self.data = data;
        cx.notify();
    }

    fn new_input(&self, name: &str, window: &mut Window, cx: &mut Context<Self>) -> RowInput {
        let value = cx.new(|cx| InputState::new(window, cx));
        let key = name.to_string();
        let subscription = cx.subscribe_in(&value, window, move |this, _, event, _, cx| {
            match event {
                InputEvent::Change => this.apply_value_later(&key, cx),
                InputEvent::Blur | InputEvent::PressEnter { .. } => this.apply_value(&key, cx),
                _ => {}
            }
        });
        RowInput {
            name: name.to_string(),
            value,
            revealed: false,
            pending: None,
            apply_later: None,
            _subscription: subscription,
        }
    }

    pub(super) fn queue(&self, edit: EnvEdit, cx: &mut Context<Self>) {
        let c = self.c;
        self.model.update(cx, |m, cx| m.queue_env_edit(c, edit, cx));
    }

    /// Apply the row's field once typing has paused for [`APPLY_DELAY`].
    fn apply_value_later(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(input) = self.inputs.iter_mut().find(|i| i.name == name) else {
            return;
        };
        let key = name.to_string();
        input.apply_later = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(APPLY_DELAY).await;
            this.update(cx, |this, cx| this.apply_value(&key, cx)).ok();
        }));
    }

    /// Write the row's field if it differs from the workspace.
    fn apply_value(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(ix) = self.inputs.iter().position(|i| i.name == name) else {
            return;
        };
        self.inputs[ix].apply_later = None;
        let value = self.inputs[ix].value.read(cx).value().to_string();
        if self.data.get(ix).is_none_or(|r| r.value == value)
            || self.inputs[ix].pending.as_ref() == Some(&value)
        {
            return;
        }
        self.inputs[ix].pending = Some(value.clone());
        let edit = EnvEdit::SetVar {
            scope: self.scope().clone(),
            name: name.to_string(),
            value,
        };
        self.queue(edit, cx);
    }

    /// Enter in either add field adds the variable; so does leaving the add
    /// row, but not moving between its two fields.
    fn on_add_event(
        &mut self,
        _: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let leaving = matches!(event, InputEvent::Blur)
            && ![&self.add_name, &self.add_value]
                .iter()
                .any(|i| i.focus_handle(cx).is_focused(window));
        let enter = matches!(event, InputEvent::PressEnter { .. });
        if leaving || enter {
            self.add_variable(enter, window, cx);
        }
    }

    /// Add the add row's variable to the scope shown, if a name is typed;
    /// with `refocus`, put the focus back in the name field. False when the
    /// name is taken.
    fn add_variable(&mut self, refocus: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let name = self.add_name.read(cx).value().trim().to_string();
        if name.is_empty() {
            return true;
        }
        // Never silently overwrite: the row above is where it is edited.
        if self.data.iter().any(|r| r.name == name) {
            window.push_notification(error_note(format!("{name} already exists")), cx);
            return false;
        }
        let value = self.add_value.read(cx).value().to_string();
        for input in [&self.add_name, &self.add_value] {
            input.update(cx, |s, cx| s.set_value("", window, cx));
        }
        if refocus {
            self.add_name.focus_handle(cx).focus(window, cx);
        }
        let edit = match self.selected_env() {
            Some(env) if self.add_secret => EnvEdit::AddSecret { env, name, value },
            _ => EnvEdit::SetVar {
                scope: self.scope().clone(),
                name,
                value,
            },
        };
        self.set_add_secret(false, window, cx);
        self.queue(edit, cx);
        true
    }

    fn toggle_reveal(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self.inputs.get_mut(ix) else {
            return;
        };
        input.revealed = !input.revealed;
        let masked = !input.revealed;
        input
            .value
            .update(cx, |s, cx| s.set_masked(masked, window, cx));
        cx.notify();
    }

    fn render_row(&self, ix: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let row = &self.data[ix];
        let input = &self.inputs[ix];
        let muted = cx.theme().muted_foreground;
        let name = row.name.clone();
        let env = self.selected_env();
        let secret_box = env.clone().map(|env| {
            let (name, secret) = (name.clone(), row.secret);
            enabled_box(
                "env-secret",
                ix,
                secret,
                cx.listener(move |this, _: &bool, _, cx| {
                    let edit = EnvEdit::SetSecret {
                        env: env.clone(),
                        name: name.clone(),
                        secret: !secret,
                    };
                    this.queue(edit, cx);
                }),
            )
        });
        let eye = row.secret.then(|| {
            div()
                .id(("env-eye", ix))
                .aria_label(if input.revealed {
                    "Hide value"
                } else {
                    "Show value"
                })
                .test_support()
                .flex_none()
                .cursor_pointer()
                .text_color(muted)
                .child(
                    Icon::new(if input.revealed {
                        IconName::EyeOff
                    } else {
                        IconName::Eye
                    })
                    .small(),
                )
                .on_click(
                    cx.listener(move |this, _, window, cx| this.toggle_reveal(ix, window, cx)),
                )
        });
        let marker = row.runtime_override.as_deref().map(|value| {
            let text = runtime_marker(value, !row.secret || input.revealed);
            let (env, name) = (env.clone(), name.clone());
            h_flex()
                .id(("env-runtime", ix))
                .aria_label(text.clone())
                .test_support()
                .gap_2()
                .pl(px(152.))
                .text_xs()
                .text_color(muted)
                .child(text)
                .child(
                    div().id(("env-runtime-clear", ix)).test_support().child(
                        Button::new("clear")
                            .label("Clear")
                            .ghost()
                            .small()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let edit = EnvEdit::ClearRuntimeVar {
                                    env: env.clone(),
                                    name: name.clone(),
                                };
                                this.queue(edit, cx);
                            })),
                    ),
                )
        });
        let delete = {
            let (scope, name) = (self.scope().clone(), name.clone());
            delete_button(
                "env-delete",
                ix,
                false,
                cx.listener(move |this, _, _, cx| {
                    let edit = EnvEdit::RemoveVar {
                        scope: scope.clone(),
                        name: name.clone(),
                    };
                    this.queue(edit, cx);
                }),
            )
        };
        v_flex()
            .gap_0p5()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .w(px(180.))
                            .flex_none()
                            .truncate()
                            .child(row.name.clone()),
                    )
                    .child(
                        div()
                            .id(("env-value", ix))
                            .aria_label(row.name.clone())
                            .test_support()
                            .flex_1()
                            .child(Input::new(&input.value).small()),
                    )
                    .children(eye)
                    .children(secret_box.map(|b| {
                        h_flex()
                            .gap_1()
                            .flex_none()
                            .child(b)
                            .child(div().text_xs().child("Secret"))
                    }))
                    .child(delete),
            )
            .children(marker)
    }
}

impl Render for EnvEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<_> = (0..self.data.len())
            .map(|ix| self.render_row(ix, cx))
            .collect();
        let env = self.selected_env();
        let add_secret = env.is_some().then(|| {
            let secret = self.add_secret;
            h_flex()
                .gap_1()
                .flex_none()
                .child(enabled_box(
                    "env-add-secret",
                    0,
                    secret,
                    cx.listener(move |this, _: &bool, window, cx| {
                        this.set_add_secret(!secret, window, cx)
                    }),
                ))
                .child(div().text_xs().child("Secret"))
        });
        let list = self.render_list(cx);
        let danger = cx.theme().danger;
        let op_error = self.op_error.clone().map(|error| {
            div()
                .text_sm()
                .text_color(danger)
                .child(message_element("env-op-error", error.into()))
        });
        let vars = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .gap_3()
            .p_3()
            .children(op_error)
            .child(
                v_flex()
                    .id("env-rows")
                    .flex_1()
                    .min_h_0()
                    .gap_1()
                    .overflow_y_scroll()
                    .when(rows.is_empty(), |el| {
                        el.child(empty_state(
                            "env-empty",
                            IconName::Inbox,
                            "No variables",
                            None,
                            cx,
                        ))
                    })
                    .children(rows),
            )
            .child(
                h_flex()
                    .id("env-add")
                    .gap_2()
                    .child(
                        div()
                            .w(px(180.))
                            .flex_none()
                            .child(Input::new(&self.add_name).small()),
                    )
                    .child(div().flex_1().child(Input::new(&self.add_value).small()))
                    .children(add_secret),
            )
            .child(
                h_flex().justify_end().child(
                    div().id("env-clear-runtime").test_support().child(
                        Button::new("clear-runtime")
                            .label("Clear Runtime Values")
                            .small()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.queue(EnvEdit::ClearRuntime { env: env.clone() }, cx);
                            })),
                    ),
                ),
            );
        h_flex()
            .id("env-editor")
            .test_support()
            // Enter in a field applies it; it must not also close the dialog.
            .on_action(|_: &Confirm, _, _| {})
            .h(px(480.))
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().radius)
            .overflow_hidden()
            .child(list)
            .child(vars)
    }
}
