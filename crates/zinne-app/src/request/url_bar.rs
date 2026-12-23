//! The URL bar of the active tab: method select, URL input, Send/Cancel, and
//! the variables strip with one chip per `{{var}}` in the URL. A cURL command
//! pasted into the URL field replaces the tab's draft (see `curl.rs`). The
//! field colours each `{{var}}` and `:param` the way its chip reads.

use std::collections::HashSet;
use std::ops::Range;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, TextDecoration};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::searchable_list::{
    SearchableListChange, SearchableListDelegate, SearchableListItem,
};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, IndexPath, Sizable as _, h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, Focusable as _, HighlightStyle, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, RenderOnce, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, TestSupportExt as _, Window,
    div, prelude::FluentBuilder as _, px,
};
use zinne_core::model::{KeyValue, Method};
use zinne_core::path_params::{path_param_refs, path_param_rows};
use zinne_core::vars::VarSource;
use zinne_runner::subscribes;
use zinne_workspace::commands::CommandId;
use zinne_workspace::env_edit::VarChip;
use zinne_workspace::sent_mask::MASK;
use zinne_workspace::websocket::WsStatus;
use zinne_workspace::workspace::{RunState, TabId};

use crate::curl::paste_into_tab;
use crate::model::WorkspaceModel;
use crate::ui::badge::method_badge;
use crate::ui::empty::keystroke;

/// A method in the select, drawn as its coloured badge.
#[derive(Clone, Debug, PartialEq)]
pub struct MethodName(SharedString);

impl SearchableListItem for MethodName {
    type Value = SharedString;

    fn title(&self) -> SharedString {
        self.0.clone()
    }

    fn display_title(&self) -> Option<AnyElement> {
        Some(MethodTitle(self.0.clone()).into_any_element())
    }

    fn render(&self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        method_badge(self.0.clone(), cx)
    }

    fn value(&self) -> &SharedString {
        &self.0
    }
}

/// The select's trigger: the badge, coloured when it renders, so it follows
/// the theme.
#[derive(IntoElement)]
struct MethodTitle(SharedString);

impl RenderOnce for MethodTitle {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        method_badge(self.0, cx)
    }
}

/// The method choices: the known methods, any custom one in use, and while
/// searching, the typed text as a custom method.
pub struct MethodList {
    names: Vec<MethodName>,
    matched: Vec<MethodName>,
}

impl MethodList {
    fn new(custom: Option<&str>) -> MethodList {
        let mut names: Vec<MethodName> = Method::KNOWN
            .iter()
            .map(|m| MethodName(m.as_str().to_string().into()))
            .collect();
        names.extend(custom.map(|c| MethodName(c.to_string().into())));
        MethodList {
            matched: names.clone(),
            names,
        }
    }
}

/// An HTTP token (RFC 9110), which is what a method name must be.
fn is_token(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c))
}

impl SearchableListDelegate for MethodList {
    type Item = MethodName;

    fn items_count(&self, _: usize) -> usize {
        self.matched.len()
    }

    fn item(&self, ix: IndexPath) -> Option<&MethodName> {
        self.matched.get(ix.row)
    }

    fn position<V>(&self, value: &V) -> Option<IndexPath>
    where
        Self::Item: SearchableListItem<Value = V>,
        V: PartialEq,
    {
        self.matched
            .iter()
            .position(|m| m.value() == value)
            .map(|ix| IndexPath::default().row(ix))
    }

    fn perform_search(&mut self, query: &str, _: &mut Window, _: &mut App) -> Task<()> {
        let typed = query.trim();
        let upper = typed.to_ascii_uppercase();
        self.matched = self
            .names
            .iter()
            .filter(|n| n.0.to_ascii_uppercase().contains(&upper))
            .cloned()
            .collect();
        // A known method is matched whatever its case; anything else is
        // offered as typed.
        let known = Method::KNOWN.iter().any(|m| m.as_str() == upper);
        if is_token(typed) && !known && !self.names.iter().any(|n| n.0 == typed) {
            self.matched.push(MethodName(typed.to_string().into()));
        }
        Task::ready(())
    }

    fn on_will_change(
        &mut self,
        selection: &mut Vec<(IndexPath, MethodName)>,
        changes: &[SearchableListChange],
    ) {
        // Single choice: the picked item replaces the selection. A typed
        // method becomes a regular entry, so it is still listed once the
        // search clears.
        selection.clear();
        for change in changes {
            if let SearchableListChange::Select { index } = change
                && let Some(item) = self.item(*index).cloned()
            {
                if !self.names.contains(&item) {
                    self.names.push(item.clone());
                }
                selection.push((*index, item));
            }
        }
    }
}

/// How a chip renders: its text, its tooltip, and whether it is unresolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChipView {
    pub label: SharedString,
    pub tooltip: SharedString,
    pub unresolved: bool,
    pub secret: bool,
}

/// The tooltip name of a variable layer; `env` is the active environment.
pub fn source_label(source: VarSource, env: Option<&str>) -> String {
    match source {
        VarSource::RuntimeEnv => match env {
            Some(env) => format!("runtime ({env})"),
            None => "runtime".to_string(),
        },
        VarSource::RuntimeCollection => "runtime (collection)".to_string(),
        VarSource::Secret => "secret".to_string(),
        VarSource::Environment => "environment".to_string(),
        VarSource::Collection => "collection".to_string(),
        VarSource::Dynamic => "dynamic".to_string(),
        VarSource::Local => "script (this run)".to_string(),
        VarSource::Data => "data file".to_string(),
    }
}

/// `name = value`, the value masked for a secret unless `revealed`;
/// `name (unresolved)` when no layer defines it.
pub fn chip_view(chip: &VarChip, env: Option<&str>, revealed: bool) -> ChipView {
    let (label, tooltip, unresolved) = match (&chip.value, chip.source) {
        (Some(value), Some(source)) => {
            let value = if chip.secret && !revealed {
                MASK
            } else {
                value
            };
            (
                format!("{} = {value}", chip.name),
                source_label(source, env),
                false,
            )
        }
        _ => (
            format!("{} (unresolved)", chip.name),
            "unresolved".to_string(),
            true,
        ),
    };
    ChipView {
        label: label.into(),
        tooltip: tooltip.into(),
        unresolved,
        secret: chip.secret,
    }
}

/// `:name = <raw value>`, or `:name (empty)` in the danger colour (R3).
pub fn path_chip_view(row: &KeyValue) -> ChipView {
    let empty = row.value.is_empty();
    let label = if empty {
        format!(":{} (empty)", row.name)
    } else {
        format!(":{} = {}", row.name, row.value)
    };
    ChipView {
        label: label.into(),
        tooltip: "path param".into(),
        unresolved: empty,
        secret: false,
    }
}

/// The chip's text colour: the theme's danger colour when unresolved.
pub fn chip_color(view: &ChipView, cx: &App) -> Hsla {
    if view.unresolved {
        cx.theme().danger
    } else {
        cx.theme().secondary_foreground
    }
}

/// The colour of a `{{var}}` or `:param` in the URL field: the danger colour
/// when unresolved or empty, else the primary colour.
pub fn highlight_color(unresolved: bool, cx: &App) -> Hsla {
    if unresolved {
        cx.theme().danger
    } else {
        cx.theme().primary
    }
}

pub struct UrlBar {
    model: Entity<WorkspaceModel>,
    method: Entity<SelectState<MethodList>>,
    url: Entity<InputState>,
    /// The tab the fields show.
    shown: Option<TabId>,
    chips: Vec<VarChip>,
    /// Secret variables whose value the user revealed in this tab.
    revealed: HashSet<String>,
    _subscriptions: Vec<Subscription>,
}

impl UrlBar {
    pub fn new(model: Entity<WorkspaceModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let url = cx.new(|cx| InputState::new(window, cx).placeholder("Enter a URL"));
        let method = cx.new(|cx| {
            SelectState::new(
                MethodList::new(None),
                Some(IndexPath::default()),
                window,
                cx,
            )
            .searchable(true)
        });
        let subscriptions = vec![
            cx.observe_in(&model, window, |this, _, window, cx| this.sync(window, cx)),
            cx.subscribe_in(&url, window, |this, _, event, _, cx| {
                if let InputEvent::Change = event {
                    this.url_changed(cx);
                }
            }),
            cx.subscribe_in(&method, window, |this, _, event, _, cx| {
                let SelectEvent::Confirm(Some(name)) = event else {
                    return;
                };
                if let Some(tab) = this.shown {
                    let method = Method::from_name(name);
                    this.model.update(cx, |m, cx| {
                        m.ws.update_draft(tab, |r| r.method = method);
                        cx.notify();
                    });
                }
            }),
        ];
        let mut bar = UrlBar {
            model,
            method,
            url,
            shown: None,
            chips: Vec::new(),
            revealed: HashSet::new(),
            _subscriptions: subscriptions,
        };
        bar.sync(window, cx);
        bar
    }

    /// The text in the URL field.
    pub fn url_text(&self, cx: &App) -> String {
        self.url.read(cx).value().to_string()
    }

    /// The method the select shows.
    pub fn method_text(&self, cx: &App) -> Option<String> {
        self.method.read(cx).selected_value().map(|v| v.to_string())
    }

    /// The chips as rendered, left to right.
    pub fn chip_views(&self, cx: &App) -> Vec<ChipView> {
        let ws = &self.model.read(cx).ws;
        let env = self
            .shown
            .and_then(|t| ws.tab(t))
            .and_then(|t| ws.collection(t.collection))
            .and_then(|c| c.active_env.as_deref());
        self.chips
            .iter()
            .map(|chip| chip_view(chip, env, self.revealed.contains(&chip.name)))
            .collect()
    }

    /// One chip per path param of the URL, after the variable chips: its
    /// raw value, never interpolated, so a `{{secret}}` stays a name.
    pub fn path_chip_views(&self, cx: &App) -> Vec<ChipView> {
        let ws = &self.model.read(cx).ws;
        let Some(draft) = self.shown.and_then(|t| ws.tab(t)).map(|t| &t.draft) else {
            return Vec::new();
        };
        path_param_rows(&draft.url, &draft.path_params)
            .iter()
            .map(path_chip_view)
            .collect()
    }

    /// Each `{{var}}` and path `:param` of the URL, left to right, with
    /// whether it is unresolved (a param: whether its value is empty).
    pub fn url_highlights(&self, cx: &App) -> Vec<(Range<usize>, bool)> {
        let ws = &self.model.read(cx).ws;
        let Some(draft) = self.shown.and_then(|t| ws.tab(t)).map(|t| &t.draft) else {
            return Vec::new();
        };
        let rows = path_param_rows(&draft.url, &draft.path_params);
        let params = path_param_refs(&draft.url).into_iter().map(|r| {
            let empty = rows
                .iter()
                .any(|kv| kv.name == r.name && kv.value.is_empty());
            (r.range, empty)
        });
        let vars = self
            .chips
            .iter()
            .map(|c| (c.range.clone(), c.value.is_none()));
        let mut spans: Vec<_> = params.chain(vars).collect();
        spans.sort_by_key(|(r, _)| r.start);
        spans
    }

    /// Whether the URL input holds focus.
    pub fn url_focused(&self, window: &Window, cx: &App) -> bool {
        self.url.focus_handle(cx).contains_focused(window, cx)
    }

    pub fn focus_url(&self, window: &mut Window, cx: &mut App) {
        self.url.focus_handle(cx).focus(window, cx);
    }

    /// Show the active tab's request. The fields are only rewritten when the
    /// tab changed or its draft changed elsewhere (a reload, "Take disk"),
    /// never while they already match, so typing is not disturbed.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ws = &self.model.read(cx).ws;
        let Some(tab) = ws.active_tab().and_then(|t| ws.tab(t)) else {
            self.shown = None;
            self.chips.clear();
            self.url
                .update(cx, |s, cx| s.set_text_decorations(Vec::new(), cx));
            return;
        };
        let (id, url, method) = (tab.id, tab.draft.url.clone(), tab.draft.method.clone());
        self.chips = ws.var_chips(id, &url);
        let switched = self.shown != Some(id);
        if switched {
            self.shown = Some(id);
            self.revealed.clear();
        }
        if switched || self.url.read(cx).value() != url {
            self.url.update(cx, |s, cx| s.set_value(url, window, cx));
        }
        let decorations = self
            .url_highlights(cx)
            .into_iter()
            .map(|(range, unresolved)| {
                let style = HighlightStyle {
                    color: Some(highlight_color(unresolved, cx)),
                    ..Default::default()
                };
                TextDecoration::new(range, style)
            })
            .collect();
        self.url
            .update(cx, |s, cx| s.set_text_decorations(decorations, cx));
        if switched || self.method_text(cx).as_deref() != Some(method.as_str()) {
            let custom = matches!(method, Method::Custom(_)).then_some(method.as_str());
            let list = MethodList::new(custom);
            let name = SharedString::from(method.as_str().to_string());
            self.method.update(cx, |s, cx| {
                s.set_items(list, window, cx);
                s.set_selected_value(&name, window, cx);
            });
        }
        cx.notify();
    }

    fn url_changed(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.shown else {
            return;
        };
        let url = self.url_text(cx);
        self.model.update(cx, |m, cx| {
            m.ws.set_draft_url(tab, url);
            cx.notify();
        });
    }

    fn toggle_reveal(&mut self, name: &str, cx: &mut Context<Self>) {
        if !self.revealed.remove(name) {
            self.revealed.insert(name.to_string());
        }
        cx.notify();
    }

    fn render_chips(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (bg, muted) = (theme.secondary, theme.muted_foreground);
        let chips =
            self.chip_views(cx)
                .into_iter()
                .zip(&self.chips)
                .enumerate()
                .map(|(ix, (view, chip))| {
                    let color = chip_color(&view, cx);
                    let revealed = self.revealed.contains(&chip.name);
                    let name = chip.name.clone();
                    let tooltip = view.tooltip.clone();
                    h_flex()
                        .id(("chip", ix))
                        .aria_label(view.label.clone())
                        .test_support()
                        .gap_1()
                        .px_1p5()
                        .rounded_sm()
                        .bg(bg)
                        .text_xs()
                        .text_color(color)
                        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                        .child(view.label.clone())
                        .when(view.secret, |el| {
                            let label = if revealed { "Hide value" } else { "Show value" };
                            el.child(
                                div()
                                    .id(("chip-eye", ix))
                                    .aria_label(label)
                                    .test_support()
                                    .cursor_pointer()
                                    .text_color(muted)
                                    .child(
                                        Icon::new(if revealed {
                                            IconName::EyeOff
                                        } else {
                                            IconName::Eye
                                        })
                                        .xsmall(),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_reveal(&name, cx)
                                    })),
                            )
                        })
                })
                .collect::<Vec<_>>();
        let path_chips = self
            .path_chip_views(cx)
            .into_iter()
            .enumerate()
            .map(|(ix, view)| {
                let color = chip_color(&view, cx);
                let tooltip = view.tooltip.clone();
                h_flex()
                    .id(("path-chip", ix))
                    .aria_label(view.label.clone())
                    .test_support()
                    .px_1p5()
                    .rounded_sm()
                    .bg(bg)
                    .text_xs()
                    .text_color(color)
                    .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                    .child(view.label)
            })
            .collect::<Vec<_>>();
        h_flex()
            .id("var-chips")
            .flex_wrap()
            .gap_1()
            .px_2()
            .children(chips)
            .children(path_chips)
    }
}

impl Render for UrlBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ws = &self.model.read(cx).ws;
        let tab = self.shown;
        let running = tab
            .and_then(|t| ws.tab(t))
            .is_some_and(|t| matches!(t.run, RunState::Running { .. }));
        let by_hand = tab
            .and_then(|t| ws.tab(t)?.ws.call)
            .is_some_and(|kind| kind.client_streams());
        let label = match tab.and_then(|t| ws.tab(t)).map(|t| &t.draft) {
            Some(r) if r.method == Method::WebSocket => "Connect",
            Some(r) if subscribes(r) => "Subscribe",
            // Its messages are sent once it has begun.
            Some(r) if r.method == Method::Grpc && by_hand => "Start",
            _ => "Send",
        };
        let status = tab.and_then(|t| ws.tab(t)).map(|t| t.ws.status());
        // Also while an event stream runs.
        let connected = !matches!(status, None | Some(WsStatus::Closed));
        let has_chips = !self.chips.is_empty() || !self.path_chip_views(cx).is_empty();
        let model = self.model.clone();
        let paste_model = self.model.clone();
        let url = Input::new(&self.url).on_paste(move |item, window, cx| {
            tab.is_some_and(|tab| paste_into_tab(&paste_model, tab, item, window, cx))
        });
        let action = if running && !connected {
            div().id("cancel").test_support().child(
                Button::new("cancel-button")
                    .label("Cancel")
                    .on_click(move |_, _, cx| {
                        if let Some(tab) = tab {
                            model.update(cx, |m, cx| {
                                m.ws.cancel_run(tab);
                                cx.notify();
                            });
                        }
                    }),
            )
        } else if connected {
            div().id("disconnect").test_support().child(
                Button::new("disconnect-button")
                    .label("Disconnect")
                    .disabled(status == Some(WsStatus::Closing))
                    .on_click(move |_, _, cx| {
                        if let Some(tab) = tab {
                            model.update(cx, |m, cx| m.disconnect(tab, cx));
                        }
                    }),
            )
        } else {
            div().id("send").test_support().child(
                Button::new("send-button")
                    .primary()
                    .label(label)
                    .accessibility_label(label)
                    .children(keystroke(CommandId::Send).map(|key| {
                        div()
                            .id("send-key")
                            .aria_label(SharedString::from(Kbd::format(&key)))
                            .test_support()
                            .ml_1()
                            .opacity(0.7)
                            .text_xs()
                            .child(Kbd::format(&key))
                    }))
                    .on_click(move |_, _, cx| {
                        if let Some(tab) = tab {
                            model.update(cx, |m, cx| m.send(tab, cx));
                        }
                    }),
            )
        };
        v_flex()
            .id("url-bar")
            .gap_1()
            .py_2()
            .child(
                h_flex()
                    .gap_2()
                    .px_2()
                    .child(
                        div()
                            .id("method-select")
                            .test_support()
                            .w(px(96.))
                            .flex_none()
                            .child(Select::new(&self.method).menu_width(px(160.))),
                    )
                    .child(div().id("url").flex_1().child(url))
                    .child(action),
            )
            .when(has_chips, |el| el.child(self.render_chips(cx)))
    }
}
