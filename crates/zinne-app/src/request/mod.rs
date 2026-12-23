//! Request tabs: the tab strip with its close prompt, the URL bar, and the
//! request editor's sub-tabs. Saving from the close prompt goes through
//! [`WorkspaceModel::queue_save`], which writes off the UI thread.

pub mod asserts;
pub mod auth;
pub mod body;
pub mod choice;
pub mod graphql;
pub mod graphql_assist;
pub mod graphql_schema;
pub mod grpc;
pub mod header;
pub mod kv_table;
pub mod messages;
pub mod path_params;
pub mod schema_browser;
pub mod scripts;
pub mod url_bar;

use std::collections::HashSet;
use std::time::Duration;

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
use tokio::task::AbortHandle;
use zinne_core::inherit::{InheritedHeader, inherited_auth, inherited_headers, inherited_scripts};
use zinne_core::model::{Auth, Body, KeyValue, Method, Request};
use zinne_core::path_params::{path_param_names, path_param_rows};
use zinne_runner::{
    AutoHeader, TokenStatus, automatic_headers, grpc_headers, subscribes, subscription_header,
    token_generation, websocket_headers,
};
use zinne_workspace::commands::CommandId;
use zinne_workspace::env_edit::EnvEdit;
use zinne_workspace::websocket::{WsStatus, stays_open};
use zinne_workspace::workspace::{CloseOutcome, Tab, TabId, Workspace, WorkspaceError};

use crate::actions::{CloseTab, CopyAsCurl};
use crate::dialogs::LOST_IF_NOT_SAVED;
use crate::model::{ModelEvent, RunnerGlobal, WorkspaceModel};
use crate::ui::TabTitle;
use crate::ui::badge::method_badge;
use crate::ui::dialog::{DialogSize, error_note, info_note, message_element};
use crate::ui::empty::keystroke;
use crate::ui::header::section_header;
use asserts::{AssertsEditor, AssertsEvent};
use auth::{AuthEditor, TokenAction, token_status_text};
use body::BodyEditor;
use grpc::{GrpcEditor, GrpcEvent};
use kv_table::KvTable;
use messages::{MessageUse, MessagesEditor, MessagesEvent};
use path_params::PathParamsTable;
use scripts::ScriptsEditor;

/// The tab's strip label: its title, `●` when it has unsaved edits, `⚠` when
/// its file changed on disk under them.
pub fn tab_label(tab: &Tab) -> String {
    let mut label = tab.title();
    if tab.is_dirty() {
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
            ModelEvent::MessageNotSent { message, .. } => {
                format!("The message wasn't sent: {message}")
            }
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
                let dirty = t.is_dirty();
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
            SubTab::Body if matches!(request.method, Method::WebSocket | Method::Grpc) => {
                ("Messages", request.messages.len())
            }
            SubTab::Body => ("Body", 0),
            SubTab::Auth => ("Auth", 0),
            SubTab::Script => ("Scripts", 0),
            SubTab::Asserts => (
                "Asserts",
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

/// The width of the key/value table's enabled checkbox, so read-only rows
/// line up with its columns.
const KV_BOX_WIDTH: f32 = 16.;

/// What an automatic header row reads as, e.g.
/// `User-Agent: Zinne/0.6.0 (Zinne default)`, with `, overridden` when a
/// header of the request's own replaces it.
pub fn automatic_label(h: &AutoHeader) -> String {
    let overridden = if h.overridden { ", overridden" } else { "" };
    format!("{}: {} ({}{overridden})", h.name, h.value, h.source.label())
}

/// How often the OAuth 2.0 token status is checked for changes made
/// elsewhere (a send fetching, refreshing or dropping a token) and, while a
/// token has an expiry, re-read so "expires in" stays current.
const TOKEN_STATUS_TICK: Duration = Duration::from_secs(1);

/// A Get new token in flight. Dropping it aborts the task, which cancels a
/// pending browser sign-in.
struct TokenFetch {
    tab: TabId,
    /// Tells this fetch's result from a later one's.
    seq: u64,
    abort: AbortHandle,
}

impl Drop for TokenFetch {
    fn drop(&mut self) {
        self.abort.abort();
    }
}

/// A failed Get new token's message, shown in place of the status line
/// until the status changes.
struct TokenError {
    tab: TabId,
    message: String,
    /// The status line text when the fetch failed.
    status: String,
}

/// The active tab's request below the URL bar: Params, Headers, Body, Auth,
/// Script, and Asserts. Each sub-tab's editor keeps its own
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
    /// The auth a request set to inherit gets, read with `inherited`.
    inherited_auth: Option<Auth>,
    params: Entity<KvTable>,
    path_params: Entity<PathParamsTable>,
    headers: Entity<KvTable>,
    body: Entity<BodyEditor>,
    /// In place of the body for a WebSocket or a gRPC call.
    messages: Entity<MessagesEditor>,
    /// Above the messages of a gRPC call.
    grpc: Entity<GrpcEditor>,
    auth: Entity<AuthEditor>,
    scripts: Entity<ScriptsEditor>,
    asserts: Entity<AssertsEditor>,
    /// The OAuth 2.0 token status last read for the shown tab.
    token_status: Option<TokenStatus>,
    /// The token cache generation that status was read at.
    token_generation: u64,
    token_fetch: Option<TokenFetch>,
    token_fetch_seq: u64,
    token_error: Option<TokenError>,
    _subscriptions: Vec<Subscription>,
}

impl RequestEditor {
    pub fn new(model: Entity<WorkspaceModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let params = cx.new(|cx| KvTable::new("params-table", ("Name", "Value"), window, cx));
        let path_params = cx.new(|_| PathParamsTable::new());
        let headers = cx.new(|cx| KvTable::new("headers-table", ("Name", "Value"), window, cx));
        let body = cx.new(|cx| BodyEditor::new(model.clone(), window, cx));
        let messages = cx.new(|cx| MessagesEditor::new(window, cx));
        let grpc = cx.new(|cx| GrpcEditor::new(model.clone(), window, cx));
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
            cx.subscribe(&messages, |this, _, event, cx| {
                let Some(tab) = this.shown else {
                    return;
                };
                match event {
                    MessagesEvent::Changed(messages) => {
                        let messages = messages.clone();
                        this.edit(cx, |r| r.messages = messages)
                    }
                    MessagesEvent::Select(ix) => this.model.update(cx, |m, cx| {
                        m.ws.ws_select(tab, *ix);
                        cx.notify();
                    }),
                    MessagesEvent::Send => this.model.update(cx, |m, cx| m.send_message(tab, cx)),
                    MessagesEvent::Finish => {
                        this.model.update(cx, |m, cx| m.finish_messages(tab, cx))
                    }
                }
            }),
            cx.subscribe_in(&grpc, window, |this, _, event, window, cx| match event {
                GrpcEvent::Changed(grpc) => {
                    let grpc = grpc.clone();
                    this.edit(cx, |r| r.grpc = grpc)
                }
                GrpcEvent::Example {
                    json,
                    only_untouched,
                } => {
                    let (json, only) = (json.clone(), *only_untouched);
                    this.messages
                        .update(cx, |m, cx| m.use_example(json, only, window, cx))
                }
            }),
            cx.subscribe(&auth, |this, _, a: &Auth, cx| {
                let a = a.clone();
                this.edit(cx, |r| r.auth = a)
            }),
            cx.subscribe(&auth, |this, _, action: &TokenAction, cx| match action {
                TokenAction::Get => this.get_token(cx),
                TokenAction::Clear => this.clear_token(cx),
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
            inherited_auth: None,
            params,
            path_params,
            headers,
            body,
            messages,
            grpc,
            auth,
            scripts,
            asserts,
            token_status: None,
            token_generation: 0,
            token_fetch: None,
            token_fetch_seq: 0,
            token_error: None,
            _subscriptions: subscriptions,
        };
        editor.sync(window, cx);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TOKEN_STATUS_TICK).await;
                if this
                    .update(cx, |this, cx| this.tick_token_status(cx))
                    .is_err()
                {
                    return;
                }
            }
        })
        .detach();
        editor
    }

    /// Re-read the token status when the cache changed, or while the token
    /// has an expiry.
    fn tick_token_status(&mut self, cx: &mut Context<Self>) {
        let expiring = matches!(
            self.token_status,
            Some(TokenStatus::Held {
                expires_in: Some(_),
                ..
            })
        );
        if expiring || token_generation() != self.token_generation {
            self.refresh_token_status(cx);
        }
    }

    /// Read the shown tab's OAuth 2.0 token status and show it in the auth
    /// editor (or a failed fetch's message, until the status changes).
    fn refresh_token_status(&mut self, cx: &mut Context<Self>) {
        self.token_generation = token_generation();
        let status = self
            .shown
            .and_then(|t| self.model.read(cx).ws.oauth_status(t));
        let text = status.as_ref().map(token_status_text);
        if let Some(e) = &self.token_error
            && (Some(e.tab) != self.shown || text.as_ref() != Some(&e.status))
        {
            self.token_error = None;
        }
        let line = match &self.token_error {
            Some(e) => Some(e.message.clone()),
            None => text,
        };
        self.token_status = status;
        self.auth.update(cx, |a, cx| a.set_token_status(line, cx));
    }

    /// Get new token: run the shown tab's grant now on the [`RunnerGlobal`]
    /// runtime. Replaces (aborts) a fetch already running.
    fn get_token(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.shown else {
            return;
        };
        self.token_error = None;
        let Some(rt) = cx.try_global::<RunnerGlobal>().map(|r| r.0.handle()) else {
            self.token_error = Some(TokenError {
                tab,
                message: "the HTTP runtime is not running".to_string(),
                status: self
                    .token_status
                    .as_ref()
                    .map_or_else(String::new, token_status_text),
            });
            self.refresh_token_status(cx);
            return;
        };
        let Some(join) = self.model.read(cx).ws.oauth_fetch(tab, &rt) else {
            self.refresh_token_status(cx);
            return;
        };
        self.token_fetch_seq += 1;
        let seq = self.token_fetch_seq;
        self.token_fetch = Some(TokenFetch {
            tab,
            seq,
            abort: join.abort_handle(),
        });
        cx.spawn(async move |this, cx| {
            let joined = join.await;
            this.update(cx, |this, cx| {
                if this.token_fetch.as_ref().is_some_and(|f| f.seq == seq) {
                    this.token_fetch = None;
                }
                // An aborted fetch was cleared or replaced: nothing to say.
                if let Ok(Err(e)) = joined {
                    let status = this
                        .model
                        .read(cx)
                        .ws
                        .oauth_status(tab)
                        .as_ref()
                        .map_or_else(String::new, token_status_text);
                    this.token_error = Some(TokenError {
                        tab,
                        message: e.to_string(),
                        status,
                    });
                }
                this.refresh_token_status(cx);
            })
            .ok();
        })
        .detach();
        self.refresh_token_status(cx);
    }

    /// Clear token: cancel a running fetch and drop the shown tab's tokens.
    fn clear_token(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.shown else {
            return;
        };
        self.token_fetch = None;
        self.token_error = None;
        self.model.read(cx).ws.oauth_clear(tab);
        self.refresh_token_status(cx);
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

    pub fn messages(&self) -> &Entity<MessagesEditor> {
        &self.messages
    }

    pub fn grpc(&self) -> &Entity<GrpcEditor> {
        &self.grpc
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

    /// The headers the shown request sends that aren't in its own table:
    /// inherited, from its auth and body, and the default `User-Agent`.
    pub fn automatic_rows(&self, cx: &App) -> Vec<AutoHeader> {
        let ws = &self.model.read(cx).ws;
        let Some(tab) = self.shown.and_then(|t| ws.tab(t)) else {
            return Vec::new();
        };
        let d = &tab.draft;
        let auth = match &d.auth {
            Auth::Inherit => self.inherited_auth.as_ref().unwrap_or(&Auth::None),
            own => own,
        };
        if d.method == Method::Grpc {
            let mut rows = automatic_headers(&d.headers, &self.inherited, auth, &Body::None);
            let timeout = d.settings.timeout_ms.map(Duration::from_millis);
            let own = grpc_headers(&d.headers, &mut rows, timeout);
            rows.extend(own);
            return rows;
        }
        if !stays_open(d) {
            return automatic_headers(&d.headers, &self.inherited, auth, &d.body);
        }
        let mut rows = automatic_headers(&d.headers, &self.inherited, auth, &Body::None);
        rows.extend(websocket_headers());
        // An own header of the same name replaces it, inherited or not.
        if subscribes(d) {
            let offer = subscription_header();
            let same = |name: &str| name.eq_ignore_ascii_case(&offer.name);
            let own = d.headers.iter().any(|h| h.enabled && same(&h.name));
            if !own && !rows.iter().any(|r| same(&r.name)) {
                rows.push(offer);
            }
        }
        rows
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
        // A closed tab's sign-in is cancelled.
        if self
            .token_fetch
            .as_ref()
            .is_some_and(|f| ws.tab(f.tab).is_none())
        {
            self.token_fetch = None;
        }
        let Some(tab) = ws.active_tab().and_then(|t| ws.tab(t)) else {
            self.shown = None;
            self.refresh_token_status(cx);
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
        // A message deleted elsewhere (a reload) leaves the last one shown.
        let at = tab.ws.selected.min(d.messages.len().saturating_sub(1));
        let shown = self.messages.read(cx);
        let messages = differs(shown.messages() == d.messages && shown.selected() == at)
            .map(|_| (d.messages.clone(), at));
        let moved = (at != tab.ws.selected).then_some((tab.id, at));
        let open = matches!(tab.ws.status(), WsStatus::Open { .. });
        let connected = open && tab.ws.takes_messages();
        let used = match d.method {
            Method::Grpc => MessageUse::Grpc(tab.ws.call),
            _ => MessageUse::WebSocket,
        };
        let grpc = differs(*self.grpc.read(cx).grpc() == d.grpc).map(|_| d.grpc.clone());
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
        if let Some(v) = grpc {
            self.grpc.update(cx, |e, cx| e.set(&v, window, cx));
        }
        self.messages.update(cx, |e, cx| {
            e.set_use(used, cx);
            if let Some((messages, at)) = messages {
                e.set(&messages, at, window, cx);
            }
            e.set_connected(connected, cx);
        });
        if let Some((tab, at)) = moved {
            self.model.update(cx, |m, _| m.ws.ws_select(tab, at));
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
            self.inherited_auth = auth.as_ref().map(|(a, _)| a.clone());
            self.auth.update(cx, |e, cx| e.set_inherited(auth, cx));
            self.body.update(cx, |e, cx| e.set_root(root, cx));
            self.scripts
                .update(cx, |e, cx| e.set_inherited(scripts, cx));
        }
        // The draft, the environment or the tab may have changed what the
        // status is read for.
        self.refresh_token_status(cx);
        cx.notify();
    }

    /// "Sent automatically": read-only rows, struck through when a header
    /// of the request's own replaces them.
    fn render_automatic(&self, cx: &App) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let rows = self
            .automatic_rows(cx)
            .into_iter()
            .enumerate()
            .map(|(ix, h)| {
                let label = automatic_label(&h);
                let mut from = h.source.label();
                if h.overridden {
                    from.push_str(" · Overridden");
                }
                let text = |s: String| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .px_2()
                        .truncate()
                        .when(h.overridden, |d| d.line_through())
                        .child(s)
                };
                // The key/value table's columns: checkbox, name, value,
                // remove button; the source is a second line under the name,
                // so a narrow panel never squeezes the value.
                h_flex()
                    .id(("auto-header", ix))
                    .aria_label(label)
                    .test_support()
                    .gap_2()
                    .text_sm()
                    .text_color(muted)
                    .child(div().flex_none().w(px(KV_BOX_WIDTH)))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(text(h.name.clone()))
                            .child(div().px_2().text_xs().truncate().child(from)),
                    )
                    .child(text(h.value.clone()))
                    .child(div().flex_none().w(px(24.)))
            });
        v_flex()
            .id("auto-headers")
            .gap_1()
            .child(section_header(
                "auto-headers-heading",
                "Sent automatically",
                None,
                cx,
            ))
            .children(rows)
    }

    /// The query table, below a Path section when the URL has path params.
    fn render_params(&self, cx: &App) -> AnyElement {
        if self.method(cx) == Some(&Method::Grpc) {
            let note = "A gRPC call has no query, so these aren't sent";
            return v_flex()
                .gap_2()
                .child(
                    div()
                        .id("params-note")
                        .aria_label(note)
                        .test_support()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(note),
                )
                .child(self.path_params.clone())
                .child(self.params.clone())
                .into_any_element();
        }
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

    /// The shown request's method.
    fn method<'a>(&self, cx: &'a App) -> Option<&'a Method> {
        let tab = self.model.read(cx).ws.tab(self.shown?)?;
        Some(&tab.draft.method)
    }

    fn render_content(&self, cx: &App) -> AnyElement {
        match self.active {
            SubTab::Params => self.render_params(cx),
            SubTab::Headers => v_flex()
                .gap_2()
                .child(self.headers.clone())
                .child(self.render_automatic(cx))
                .into_any_element(),
            SubTab::Body if self.method(cx) == Some(&Method::WebSocket) => {
                self.messages.clone().into_any_element()
            }
            SubTab::Body if self.method(cx) == Some(&Method::Grpc) => v_flex()
                .gap_3()
                .child(self.grpc.clone())
                .child(self.messages.clone())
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
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_2()
                    .child(self.render_content(cx)),
            )
    }
}
