//! Request tabs: the tab strip with its close prompt, the URL bar, and the
//! request editor's sub-tabs. Saving from the close prompt goes through
//! [`WorkspaceModel::queue_save`], which writes off the UI thread.

pub mod asserts;
pub mod auth;
pub mod body;
pub mod choice;
pub mod kv_table;
pub mod path_params;
pub mod scripts;
pub mod url_bar;

use std::collections::HashSet;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::tab::{Tab as SubTabItem, TabBar as SubTabBar};
use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, TestSupportExt as _, Window, div,
    prelude::FluentBuilder as _, px,
};
use zinne_core::inherit::{InheritedHeader, inherited_auth, inherited_headers, inherited_scripts};
use zinne_core::model::{KeyValue, Request};
use zinne_core::path_params::{path_param_names, path_param_rows};
use zinne_workspace::commands::CommandId;
use zinne_workspace::env_edit::EnvEdit;
use zinne_workspace::workspace::{CloseOutcome, Tab, TabId, Workspace, WorkspaceError};

use crate::actions::{CloseTab, CopyAsCurl};
use crate::dialogs::LOST_IF_NOT_SAVED;
use crate::model::{ModelEvent, WorkspaceModel};
use crate::ui::TabTitle;
use crate::ui::badge::method_badge;
use crate::ui::dialog::{DialogSize, error_note, info_note, message_element};
use crate::ui::empty::keystroke;
use crate::ui::header::section_header;
use asserts::{AssertsEditor, AssertsEvent};
use auth::AuthEditor;
use body::BodyEditor;
use kv_table::KvTable;
use path_params::PathParamsTable;
use scripts::ScriptsEditor;

/// Whether the tab shows as having unsaved edits; a runner tab never does.
fn shows_dirty(tab: &Tab) -> bool {
    tab.runner.is_none() && tab.is_dirty()
}

/// The tab's strip label: its title, `●` when it has unsaved edits, `⚠` when
/// its file changed on disk under them.
pub fn tab_label(tab: &Tab) -> String {
    let mut label = tab.title();
    if shows_dirty(tab) {
        label.push_str(" ●");
    }
    if tab.conflict.is_some() {
        label.push_str(" ⚠");
    }
    label
}

/// Activate the tab `delta` places after the active one, wrapping around.
pub fn cycle_tab(ws: &mut Workspace, delta: isize) {
    let tabs = ws.tabs();
    let Some(active) = ws.active_tab() else {
        return;
    };
    let Some(ix) = tabs.iter().position(|t| t.id == active) else {
        return;
    };
    let next = (ix as isize + delta).rem_euclid(tabs.len() as isize) as usize;
    let id = tabs[next].id;
    ws.activate_tab(id);
}

/// The tab strip. It also reports saves and runs that went wrong, as
/// notifications.
pub struct TabBar {
    model: Entity<WorkspaceModel>,
    /// Where the tab menu's actions go: the shell.
    action_context: FocusHandle,
    /// Tabs to close once their save lands.
    closing: HashSet<TabId>,
    /// The tab under the pointer: its close slot shows ✕.
    hovered: Option<TabId>,
    _subscriptions: Vec<Subscription>,
}

impl TabBar {
    pub fn new(
        model: Entity<WorkspaceModel>,
        action_context: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = vec![
            cx.observe(&model, |this, model, cx| {
                // A tab closed some other way no longer waits for its save.
                let ws = &model.read(cx).ws;
                this.closing.retain(|t| ws.tab(*t).is_some());
                cx.notify()
            }),
            cx.subscribe_in(&model, window, |this, _, event, window, cx| {
                this.on_model_event(event, window, cx)
            }),
        ];
        TabBar {
            model,
            action_context,
            closing: HashSet::new(),
            hovered: None,
            _subscriptions: subscriptions,
        }
    }

    fn on_model_event(&mut self, event: &ModelEvent, window: &mut Window, cx: &mut Context<Self>) {
        let message = match event {
            ModelEvent::SaveFinished { tab, result } => {
                // A save requested by "Save" in the close prompt: close the
                // tab once it holds nothing unsaved.
                if self.closing.remove(tab) {
                    self.model.update(cx, |m, cx| {
                        if m.ws.tab(*tab).is_some_and(|t| !t.is_dirty()) {
                            m.ws.force_close_tab(*tab);
                            cx.notify();
                        }
                    });
                }
                match result {
                    Ok(()) => return,
                    Err(e) => format!("Couldn't save: {e}"),
                }
            }
            ModelEvent::RunFailed { message, .. } => format!("The request failed: {message}"),
            ModelEvent::RunnerFailed { message, .. } => format!("The run failed: {message}"),
            ModelEvent::EnvEditFinished {
                collection,
                edit,
                result: Err(e),
            } => {
                // The Environments dialog, while open, notes what went wrong
                // with its own operations: a refused name under its field, a
                // failed write at the top of its right pane.
                let noted = matches!(e, WorkspaceError::EnvName(_))
                    || matches!(
                        edit,
                        EnvEdit::AddEnvironment { .. }
                            | EnvEdit::RenameEnvironment { .. }
                            | EnvEdit::DuplicateEnvironment { .. }
                            | EnvEdit::DeleteEnvironment { .. }
                            | EnvEdit::MoveEnvironment { .. }
                            | EnvEdit::RemoveLeftovers { .. }
                    );
                if noted && self.model.read(cx).env_dialog_open(*collection) {
                    return;
                }
                format!("Couldn't change variables: {e}")
            }
            ModelEvent::RuntimeSaveFailed { error, .. } => {
                format!("Couldn't save runtime values: {error}")
            }
            ModelEvent::SettingsSaveFailed { error } => {
                format!("Couldn't save settings: {error}")
            }
            ModelEvent::HistorySaveFailed { error } => {
                format!("Couldn't save history: {error}")
            }
            ModelEvent::HistoryNote {
                message,
                error: false,
            } => return window.push_notification(info_note(message.clone()), cx),
            ModelEvent::HistoryNote { message, .. } => message.clone(),
            _ => return,
        };
        window.push_notification(error_note(message), cx);
    }

    /// Close the tab, asking first when it has unsaved edits: "Save" writes
    /// them and closes the tab once the save lands, "Don't Save" discards
    /// them, "Cancel" keeps the tab.
    pub fn close_tab(&mut self, tab: TabId, window: &mut Window, cx: &mut Context<Self>) {
        let outcome = self.model.update(cx, |m, cx| {
            let outcome = m.ws.close_tab(tab);
            cx.notify();
            outcome
        });
        if outcome == CloseOutcome::Closed {
            return;
        }
        let title = self
            .model
            .read(cx)
            .ws
            .tab(tab)
            .map(Tab::title)
            .unwrap_or_default();
        let heading: SharedString = format!("Save Changes to “{title}”?").into();
        let this = cx.entity();
        let model = self.model.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let (this, model) = (this.clone(), model.clone());
            dialog
                .w(DialogSize::S.width())
                .title(message_element("close-tab-title", heading.clone()))
                .child(message_element(
                    "close-tab-message",
                    LOST_IF_NOT_SAVED.into(),
                ))
                .footer(
                    DialogFooter::new()
                        .child(
                            div().id("close-discard").test_support().child(
                                Button::new("close-discard-button")
                                    .label("Don't Save")
                                    .on_click(move |_, window, cx| {
                                        model.update(cx, |m, cx| {
                                            m.ws.force_close_tab(tab);
                                            cx.notify();
                                        });
                                        window.close_dialog(cx);
                                    }),
                            ),
                        )
                        .child(div().flex_1())
                        .child(DialogClose::new().trigger(|b| b.label("Cancel")))
                        .child(
                            DialogAction::new().child(
                                div().id("close-save").test_support().child(
                                    Button::new("close-save-button").primary().label("Save"),
                                ),
                            ),
                        ),
                )
                .on_ok(move |_, _, cx| {
                    this.update(cx, |bar, cx| {
                        bar.closing.insert(tab);
                        bar.model.update(cx, |m, cx| m.queue_save(tab, cx));
                    });
                    true
                })
        });
    }
}

impl Render for TabBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ws = &self.model.read(cx).ws;
        let theme = cx.theme();
        let active = ws.active_tab();
        let tabs: Vec<_> = ws
            .tabs()
            .iter()
            .map(|t| {
                let id = t.id;
                let label: SharedString = tab_label(t).into();
                let selected = active == Some(id);
                let dirty = shows_dirty(t);
                let runner = t.runner.is_some();
                let hovered = self.hovered == Some(id);
                // The close slot: ● while dirty, ✕ under the pointer or on
                // the active tab, empty otherwise. It always closes.
                let close_label = if dirty {
                    "Unsaved changes. Close Tab"
                } else {
                    "Close Tab"
                };
                let slot: AnyElement = if dirty && !hovered {
                    div()
                        .text_color(theme.primary)
                        .child("●")
                        .into_any_element()
                } else if hovered || selected {
                    Button::new(("tab-close-button", id.0))
                        .icon(IconName::Close)
                        .ghost()
                        .xsmall()
                        // ⌘W closes from the keyboard; the ✕ is for the mouse.
                        .tab_stop(false)
                        .tooltip(match keystroke(CommandId::CloseTab) {
                            Some(key) => format!("{close_label} ({})", Kbd::format(&key)),
                            None => close_label.to_string(),
                        })
                        .accessibility_label(close_label)
                        .into_any_element()
                } else {
                    div().into_any_element()
                };
                h_flex()
                    .id(("tab", id.0))
                    .aria_label(label.clone())
                    .test_support()
                    .relative()
                    .flex_none()
                    .h_full()
                    .pl_3()
                    .pr_1()
                    .gap_1p5()
                    .items_center()
                    .max_w(px(240.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_sm()
                    .border_r_1()
                    .border_color(theme.border)
                    .when(selected, |el| {
                        el.bg(theme.tab_active)
                            .text_color(theme.tab_active_foreground)
                            .child(
                                div()
                                    .id("tab-accent")
                                    .test_support()
                                    .absolute()
                                    .top_0()
                                    .left_0()
                                    .right_0()
                                    .h(px(2.))
                                    .bg(theme.primary),
                            )
                    })
                    .when(!selected, |el| el.text_color(theme.tab_foreground))
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        let now = hovered.then_some(id);
                        if *hovered || this.hovered == Some(id) {
                            this.hovered = now;
                            cx.notify();
                        }
                    }))
                    .child(if runner {
                        div()
                            .id("runner-glyph")
                            .aria_label("▶")
                            .test_support()
                            .flex_none()
                            .text_xs()
                            .text_color(theme.primary)
                            .child("▶")
                            .into_any_element()
                    } else {
                        method_badge(t.draft.method.as_str().to_string(), cx).into_any_element()
                    })
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(SharedString::from(t.title())),
                    )
                    .when(t.conflict.is_some(), |el| {
                        el.child(div().text_color(theme.warning).child("⚠"))
                    })
                    .child(
                        div()
                            .id(("tab-close", id.0))
                            .aria_label(close_label)
                            .test_support()
                            .flex_none()
                            .w(px(20.))
                            .flex()
                            .justify_center()
                            .child(slot)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_tab(id, window, cx);
                            })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.model.update(cx, |m, cx| {
                            m.ws.activate_tab(id);
                            cx.notify();
                        });
                    }))
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |this, _, window, cx| this.close_tab(id, window, cx)),
                    )
                    // The menu acts on the active tab, so right-click
                    // activates it first (R21).
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, _, _, cx| {
                            this.model.update(cx, |m, cx| {
                                m.ws.activate_tab(id);
                                cx.notify();
                            });
                        }),
                    )
                    .context_menu({
                        let focus = self.action_context.clone();
                        // A runner tab has no request to copy.
                        move |menu, _, _| {
                            menu.action_context(focus.clone())
                                .when(!runner, |menu| {
                                    menu.menu("Copy as cURL", Box::new(CopyAsCurl))
                                })
                                .menu("Close Tab", Box::new(CloseTab))
                        }
                    })
            })
            .collect();
        h_flex()
            .id("tabs")
            .size_full()
            .overflow_x_scroll()
            .children(tabs)
    }
}

/// The request editor's sub-tabs, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubTab {
    Params,
    Headers,
    Body,
    Auth,
    Script,
    Asserts,
}

impl SubTab {
    pub const ALL: [SubTab; 6] = [
        SubTab::Params,
        SubTab::Headers,
        SubTab::Body,
        SubTab::Auth,
        SubTab::Script,
        SubTab::Asserts,
    ];

    /// The sub-tab's name and the count of enabled entries. Params counts
    /// the URL's path params too (R8).
    pub fn title(self, request: &Request) -> TabTitle {
        let enabled = |kvs: &[KeyValue]| kvs.iter().filter(|kv| kv.enabled).count();
        let (name, count) = match self {
            SubTab::Params => (
                "Params",
                enabled(&request.params) + path_param_names(&request.url).len(),
            ),
            SubTab::Headers => ("Headers", enabled(&request.headers)),
            SubTab::Body => ("Body", 0),
            SubTab::Auth => ("Auth", 0),
            SubTab::Script => ("Scripts", 0),
            SubTab::Asserts => (
                "Asserts & Captures",
                request.asserts.iter().filter(|a| a.enabled).count()
                    + request.captures.iter().filter(|c| c.enabled).count(),
            ),
        };
        TabTitle::counted(name, count)
    }

    /// What the sub-tab reads as, e.g. `Headers, 3`.
    pub fn label(self, request: &Request) -> String {
        self.title(request).aria()
    }
}

/// The label of an inherited header's level: `Inherited from <folder>` or
/// `Inherited from collection`.
pub fn inherited_label(header: &InheritedHeader) -> String {
    format!("Inherited from {}", header.level.label())
}

/// The active tab's request below the URL bar: Params, Headers, Body, Auth,
/// Script, and Asserts & Captures. Each sub-tab's editor keeps its own
/// inputs; they are refilled from the draft only when the tab changes or the
/// draft changes elsewhere (a reload, "Take disk"), so typing never rebuilds
/// them.
pub struct RequestEditor {
    model: Entity<WorkspaceModel>,
    active: SubTab,
    /// The tab the editors show.
    shown: Option<TabId>,
    /// The tab and collections revision the inherited values were read at.
    inherited_at: Option<(TabId, u64)>,
    inherited: Vec<InheritedHeader>,
    params: Entity<KvTable>,
    path_params: Entity<PathParamsTable>,
    headers: Entity<KvTable>,
    body: Entity<BodyEditor>,
    auth: Entity<AuthEditor>,
    scripts: Entity<ScriptsEditor>,
    asserts: Entity<AssertsEditor>,
    _subscriptions: Vec<Subscription>,
}

impl RequestEditor {
    pub fn new(model: Entity<WorkspaceModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let params = cx.new(|cx| KvTable::new("params-table", ("Name", "Value"), window, cx));
        let path_params = cx.new(|_| PathParamsTable::new());
        let headers = cx.new(|cx| KvTable::new("headers-table", ("Name", "Value"), window, cx));
        let body = cx.new(|cx| BodyEditor::new(window, cx));
        let auth = cx.new(|cx| AuthEditor::new(window, cx));
        let scripts = cx.new(|cx| ScriptsEditor::new(window, cx));
        let asserts = cx.new(|cx| AssertsEditor::new(window, cx));
        let subscriptions = vec![
            cx.observe_in(&model, window, |this, _, window, cx| this.sync(window, cx)),
            cx.subscribe(&params, |this, _, v: &Vec<KeyValue>, cx| {
                let v = v.clone();
                this.edit(cx, |r| r.params = v)
            }),
            // The table holds the URL's rows, so stale names are dropped (P2).
            cx.subscribe(&path_params, |this, _, v: &Vec<KeyValue>, cx| {
                let v = v.clone();
                this.edit(cx, |r| r.path_params = v)
            }),
            cx.subscribe(&headers, |this, _, v: &Vec<KeyValue>, cx| {
                let v = v.clone();
                this.edit(cx, |r| r.headers = v)
            }),
            cx.subscribe(&body, |this, _, b, cx| {
                let b = b.clone();
                this.edit(cx, |r| r.body = b)
            }),
            cx.subscribe(&auth, |this, _, a, cx| {
                let a = a.clone();
                this.edit(cx, |r| r.auth = a)
            }),
            cx.subscribe(&scripts, |this, _, s, cx| {
                let s = s.clone();
                this.edit(cx, |r| r.scripts = s)
            }),
            cx.subscribe(&asserts, |this, _, event, cx| match event {
                AssertsEvent::Asserts(a) => {
                    let a = a.clone();
                    this.edit(cx, |r| r.asserts = a)
                }
                AssertsEvent::Captures(c) => {
                    let c = c.clone();
                    this.edit(cx, |r| r.captures = c)
                }
            }),
        ];
        let mut editor = RequestEditor {
            model,
            active: SubTab::Params,
            shown: None,
            inherited_at: None,
            inherited: Vec::new(),
            params,
            path_params,
            headers,
            body,
            auth,
            scripts,
            asserts,
            _subscriptions: subscriptions,
        };
        editor.sync(window, cx);
        editor
    }

    pub fn params(&self) -> &Entity<KvTable> {
        &self.params
    }

    pub fn path_params(&self) -> &Entity<PathParamsTable> {
        &self.path_params
    }

    pub fn headers(&self) -> &Entity<KvTable> {
        &self.headers
    }

    pub fn body(&self) -> &Entity<BodyEditor> {
        &self.body
    }

    pub fn auth(&self) -> &Entity<AuthEditor> {
        &self.auth
    }

    pub fn scripts(&self) -> &Entity<ScriptsEditor> {
        &self.scripts
    }

    pub fn asserts(&self) -> &Entity<AssertsEditor> {
        &self.asserts
    }

    pub fn select(&mut self, tab: SubTab, cx: &mut Context<Self>) {
        self.active = tab;
        cx.notify();
    }

    /// The sub-tab labels, in order.
    pub fn subtab_labels(&self, cx: &App) -> Vec<String> {
        let ws = &self.model.read(cx).ws;
        let Some(tab) = self.shown.and_then(|t| ws.tab(t)) else {
            return Vec::new();
        };
        SubTab::ALL.iter().map(|s| s.label(&tab.draft)).collect()
    }

    /// The sub-tabs' names and counts, in order.
    fn subtab_titles(&self, cx: &App) -> Vec<TabTitle> {
        let ws = &self.model.read(cx).ws;
        let Some(tab) = self.shown.and_then(|t| ws.tab(t)) else {
            return Vec::new();
        };
        SubTab::ALL.iter().map(|s| s.title(&tab.draft)).collect()
    }

    /// The headers the request inherits: name, value and where from.
    pub fn inherited_rows(&self) -> Vec<(String, String, String)> {
        self.inherited
            .iter()
            .map(|h| {
                (
                    h.header.name.clone(),
                    h.header.value.clone(),
                    inherited_label(h),
                )
            })
            .collect()
    }

    /// Change the shown tab's draft.
    fn edit(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Request)) {
        let Some(tab) = self.shown else {
            return;
        };
        self.model.update(cx, |m, cx| {
            m.ws.update_draft(tab, f);
            cx.notify();
        });
    }

    /// Show the active tab's request. A sub-tab's editor is refilled only
    /// when the tab changed or the draft no longer matches what it holds.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let ws = &model.ws;
        let Some(tab) = ws.active_tab().and_then(|t| ws.tab(t)) else {
            self.shown = None;
            return;
        };
        let switched = self.shown != Some(tab.id);
        let d = &tab.draft;
        let differs = |same: bool| (switched || !same).then_some(());
        let params = differs(self.params.read(cx).entries() == d.params).map(|_| d.params.clone());
        // The URL decides which path params exist (R5).
        let path_rows = path_param_rows(&d.url, &d.path_params);
        let path_params = differs(self.path_params.read(cx).rows() == path_rows).map(|_| path_rows);
        let headers =
            differs(self.headers.read(cx).entries() == d.headers).map(|_| d.headers.clone());
        let body = differs(*self.body.read(cx).body() == d.body).map(|_| d.body.clone());
        let auth = differs(*self.auth.read(cx).auth() == d.auth).map(|_| d.auth.clone());
        let scripts =
            differs(*self.scripts.read(cx).scripts() == d.scripts).map(|_| d.scripts.clone());
        let asserts = differs(
            self.asserts.read(cx).asserts() == d.asserts
                && self.asserts.read(cx).captures(cx) == d.captures,
        )
        .map(|_| (d.asserts.clone(), d.captures.clone()));
        // Inherited values change only with the collection or the tab.
        let at = (tab.id, ws.collections_revision());
        // `Some(None)` when the tab's collection is gone.
        let inherited = (self.inherited_at != Some(at)).then(|| {
            ws.collection(tab.collection).map(|c| {
                let location = tab.effective_location();
                (
                    inherited_headers(&c.collection, &location),
                    inherited_auth(&c.collection, &location),
                    c.collection.root.clone(),
                    inherited_scripts(&c.collection, &location),
                )
            })
        });
        self.shown = Some(tab.id);

        if let Some(v) = params {
            self.params
                .update(cx, |t, cx| t.set_entries(&v, window, cx));
        }
        if let Some(v) = path_params {
            self.path_params
                .update(cx, |t, cx| t.set_rows(&v, window, cx));
        }
        if let Some(v) = headers {
            self.headers
                .update(cx, |t, cx| t.set_entries(&v, window, cx));
        }
        if let Some(v) = body {
            self.body.update(cx, |e, cx| e.set_body(&v, window, cx));
        }
        if let Some(v) = auth {
            self.auth.update(cx, |e, cx| e.set_auth(&v, window, cx));
        }
        if let Some(v) = scripts {
            self.scripts
                .update(cx, |e, cx| e.set_scripts(&v, window, cx));
        }
        if let Some((a, c)) = asserts {
            self.asserts.update(cx, |e, cx| e.set(&a, &c, window, cx));
        }
        if let Some(found) = inherited {
            let (headers, auth, root, scripts) = match found {
                Some((headers, auth, root, scripts)) => (headers, Some(auth), Some(root), scripts),
                None => (Vec::new(), None, None, Vec::new()),
            };
            self.inherited_at = Some(at);
            self.inherited = headers;
            self.auth.update(cx, |e, cx| e.set_inherited(auth, cx));
            self.body.update(cx, |e, cx| e.set_root(root, cx));
            self.scripts
                .update(cx, |e, cx| e.set_inherited(scripts, cx));
        }
        cx.notify();
    }

    fn render_inherited(&self, cx: &App) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let rows = self.inherited.iter().enumerate().map(|(ix, h)| {
            let from = inherited_label(h);
            let label = format!("{}: {} ({from})", h.header.name, h.header.value);
            h_flex()
                .id(("inherited-header", ix))
                .aria_label(label)
                .test_support()
                .gap_2()
                .text_sm()
                .text_color(muted)
                .child(div().flex_1().child(h.header.name.clone()))
                .child(div().flex_1().child(h.header.value.clone()))
                .child(div().flex_none().text_xs().child(from))
        });
        v_flex().id("inherited-headers").gap_1().children(rows)
    }

    /// The query table, below a Path section when the URL has path params.
    fn render_params(&self, cx: &App) -> AnyElement {
        if self.path_params.read(cx).rows().is_empty() {
            return self.params.clone().into_any_element();
        }
        v_flex()
            .gap_1()
            .child(section_header("path-heading", "Path Parameters", None, cx))
            .child(self.path_params.clone())
            .child(section_header(
                "query-heading",
                "Query Parameters",
                None,
                cx,
            ))
            .child(self.params.clone())
            .into_any_element()
    }

    fn render_content(&self, cx: &App) -> AnyElement {
        match self.active {
            SubTab::Params => self.render_params(cx),
            SubTab::Headers => v_flex()
                .gap_2()
                .child(self.render_inherited(cx))
                .child(self.headers.clone())
                .into_any_element(),
            SubTab::Body => self.body.clone().into_any_element(),
            SubTab::Auth => self.auth.clone().into_any_element(),
            SubTab::Script => self.scripts.clone().into_any_element(),
            SubTab::Asserts => self.asserts.clone().into_any_element(),
        }
    }
}

impl Render for RequestEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = SubTab::ALL
            .iter()
            .position(|t| *t == self.active)
            .unwrap_or(0);
        let tabs: Vec<_> = self
            .subtab_titles(cx)
            .into_iter()
            .enumerate()
            .map(|(ix, title)| {
                SubTabItem::new()
                    .label(title.name)
                    .aria_label(title.aria())
                    .when_some(title.pill(ix == selected, cx), |t, pill| t.suffix(pill))
            })
            .collect();
        v_flex()
            .id("request-subtabs")
            .size_full()
            .child(
                SubTabBar::new("subtabs")
                    .underline()
                    .px_2()
                    .selected_index(selected)
                    .on_click(
                        cx.listener(|this, ix: &usize, _, cx| this.select(SubTab::ALL[*ix], cx)),
                    )
                    .children(tabs),
            )
            .child(
                div()
                    .id("subtab-content")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_2()
                    .child(self.render_content(cx)),
            )
    }
}
