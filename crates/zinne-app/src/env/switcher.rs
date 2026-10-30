//! The environment select at the top right: `No environment`, the current
//! collection's environments, then the `New Environment…` and
//! `Manage Environments…` actions.

use gpui_kit::base::actions::Confirm;
use gpui_kit::component::select::{Select, SelectEvent, SelectItem, SelectState};
use gpui_kit::component::{IndexPath, Sizable as _};
use gpui_kit::{
    Action, App, AppContext as _, Context, Entity, Focusable as _, IntoElement, Render,
    SharedString, Subscription, Window,
};
use zinne_workspace::workspace::CollectionId;

use crate::actions::{EditEnvironment, NewEnvironment};
use crate::env::current_collection;
use crate::model::WorkspaceModel;

pub const NO_ENVIRONMENT: &str = "No environment";
pub const NEW_ENVIRONMENT: &str = "New Environment…";
pub const MANAGE_ENVIRONMENTS: &str = "Manage Environments…";

/// A row of the select. Rows are told apart by position, not label, so an
/// environment may be called `No environment` or `New Environment…`.
#[derive(Clone, Debug, PartialEq)]
struct Row {
    ix: usize,
    label: SharedString,
}

impl SelectItem for Row {
    type Value = usize;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &usize {
        &self.ix
    }
}

pub struct EnvSwitcher {
    model: Entity<WorkspaceModel>,
    select: Entity<SelectState<Vec<Row>>>,
    /// The collection shown, and the choices listed for it: `No
    /// environment`, then its environments. The two actions follow them.
    shown: Option<CollectionId>,
    choices: Vec<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl EnvSwitcher {
    pub fn new(model: Entity<WorkspaceModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let choices = vec![SharedString::from(NO_ENVIRONMENT)];
        let select =
            cx.new(|cx| SelectState::new(rows(&choices), Some(IndexPath::default()), window, cx));
        let subscriptions = vec![
            cx.observe_in(&model, window, |this, _, window, cx| this.sync(window, cx)),
            cx.subscribe_in(&select, window, |this, _, event, window, cx| {
                let SelectEvent::Confirm(Some(ix)) = event else {
                    return;
                };
                this.confirm(*ix, window, cx);
            }),
        ];
        let mut switcher = EnvSwitcher {
            model,
            select,
            shown: None,
            choices,
            _subscriptions: subscriptions,
        };
        switcher.sync(window, cx);
        switcher
    }

    /// The choices, `No environment` first. The actions after them are not
    /// choices.
    pub fn items(&self, _: &App) -> Vec<String> {
        self.choices.iter().map(|s| s.to_string()).collect()
    }

    /// The choice shown.
    pub fn selected(&self, cx: &App) -> Option<String> {
        let ix = *self.select.read(cx).selected_value()?;
        self.choices.get(ix).map(|s| s.to_string())
    }

    /// Whether the select (or its open menu) has the focus.
    pub fn contains_focus(&self, window: &Window, cx: &App) -> bool {
        self.select.focus_handle(cx).contains_focused(window, cx)
    }

    /// Focus the select and open its menu.
    pub fn open(&self, window: &mut Window, cx: &mut App) {
        let handle = self.select.focus_handle(cx);
        handle.focus(window, cx);
        // Confirming a closed select opens it.
        handle.dispatch_action(&Confirm { secondary: false }, window, cx);
    }

    /// Row `ix` was picked: make its environment active, or run its action
    /// and show the active environment again.
    fn confirm(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.choices.len();
        if ix >= n {
            let action: Box<dyn Action> = if ix == n {
                Box::new(NewEnvironment)
            } else {
                Box::new(EditEnvironment)
            };
            window.dispatch_action(action, cx);
            self.show_active(true, window, cx);
            return;
        }
        let Some(c) = self.shown else {
            return;
        };
        let env = (ix > 0).then(|| self.choices[ix].to_string());
        self.model.update(cx, |m, cx| m.set_active_env(c, env, cx));
    }

    /// List the current collection's environments and show its active one.
    /// The select is only rewritten when what it shows changed.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ws = &self.model.read(cx).ws;
        let c = current_collection(ws);
        let open = c.and_then(|c| ws.collection(c));
        let mut choices = vec![SharedString::from(NO_ENVIRONMENT)];
        choices.extend(
            open.iter()
                .flat_map(|o| &o.collection.environments)
                .map(|e| SharedString::from(e.name.clone())),
        );
        let relisted = c != self.shown || choices != self.choices;
        if relisted {
            self.shown = c;
            self.choices = choices;
            let rows = rows(&self.choices);
            self.select
                .update(cx, |s, cx| s.set_items(rows, window, cx));
        }
        self.show_active(relisted, window, cx);
    }

    /// Select the active environment's row, if `force`d or another is
    /// selected.
    fn show_active(&mut self, force: bool, window: &mut Window, cx: &mut Context<Self>) {
        let ws = &self.model.read(cx).ws;
        let active = self
            .shown
            .and_then(|c| ws.collection(c))
            .and_then(|o| o.active_env.as_deref());
        // Choice 0 is `No environment`, which an environment may also be
        // called: look the name up among the environments only.
        let ix = active
            .and_then(|name| self.choices[1..].iter().position(|e| e == name))
            .map_or(0, |i| i + 1);
        if force || self.select.read(cx).selected_value() != Some(&ix) {
            self.select.update(cx, |s, cx| {
                s.set_selected_index(Some(IndexPath::default().row(ix)), window, cx)
            });
            cx.notify();
        }
    }
}

/// The select's rows for `choices`, then the two actions.
fn rows(choices: &[SharedString]) -> Vec<Row> {
    choices
        .iter()
        .cloned()
        .chain([NEW_ENVIRONMENT.into(), MANAGE_ENVIRONMENTS.into()])
        .enumerate()
        .map(|(ix, label)| Row { ix, label })
        .collect()
}

impl Render for EnvSwitcher {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Select::new(&self.select)
            .small()
            .accessibility_label("Environment")
            .menu_width(gpui_kit::px(200.))
            .disabled(self.shown.is_none())
    }
}
