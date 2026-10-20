//! The environment select at the top right: the current collection's
//! environments plus `No environment`.

use gpui_kit::base::actions::Confirm;
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::{IndexPath, Sizable as _};
use gpui_kit::{
    App, AppContext as _, Context, Entity, Focusable as _, IntoElement, Render, SharedString,
    Subscription, Window,
};
use zinne_workspace::workspace::CollectionId;

use crate::env::current_collection;
use crate::model::WorkspaceModel;

pub const NO_ENVIRONMENT: &str = "No environment";

pub struct EnvSwitcher {
    model: Entity<WorkspaceModel>,
    select: Entity<SelectState<Vec<SharedString>>>,
    /// The collection shown, and the choices listed for it.
    shown: Option<CollectionId>,
    items: Vec<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl EnvSwitcher {
    pub fn new(model: Entity<WorkspaceModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let items = vec![SharedString::from(NO_ENVIRONMENT)];
        let select =
            cx.new(|cx| SelectState::new(items.clone(), Some(IndexPath::default()), window, cx));
        let subscriptions = vec![
            cx.observe_in(&model, window, |this, _, window, cx| this.sync(window, cx)),
            cx.subscribe(&select, |this, _, event, cx| {
                let SelectEvent::Confirm(Some(name)) = event else {
                    return;
                };
                let Some(c) = this.shown else {
                    return;
                };
                let env = (name != NO_ENVIRONMENT).then(|| name.to_string());
                this.model.update(cx, |m, cx| {
                    m.ws.set_active_env(c, env);
                    cx.notify();
                });
            }),
        ];
        let mut switcher = EnvSwitcher {
            model,
            select,
            shown: None,
            items,
            _subscriptions: subscriptions,
        };
        switcher.sync(window, cx);
        switcher
    }

    /// The choices, `No environment` first.
    pub fn items(&self, _: &App) -> Vec<String> {
        self.items.iter().map(|s| s.to_string()).collect()
    }

    /// The choice shown.
    pub fn selected(&self, cx: &App) -> Option<String> {
        self.select.read(cx).selected_value().map(|s| s.to_string())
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

    /// List the current collection's environments and show its active one.
    /// The select is only rewritten when what it shows changed.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ws = &self.model.read(cx).ws;
        let c = current_collection(ws);
        let open = c.and_then(|c| ws.collection(c));
        let mut items = vec![SharedString::from(NO_ENVIRONMENT)];
        items.extend(
            open.iter()
                .flat_map(|o| &o.collection.environments)
                .map(|e| SharedString::from(e.name.clone())),
        );
        let active = SharedString::from(
            open.and_then(|o| o.active_env.clone())
                .unwrap_or_else(|| NO_ENVIRONMENT.to_string()),
        );
        let relisted = c != self.shown || items != self.items;
        if relisted {
            self.shown = c;
            self.items = items.clone();
            self.select
                .update(cx, |s, cx| s.set_items(items, window, cx));
        }
        if relisted || self.selected(cx).as_deref() != Some(active.as_ref()) {
            self.select
                .update(cx, |s, cx| s.set_selected_value(&active, window, cx));
            cx.notify();
        }
    }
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
