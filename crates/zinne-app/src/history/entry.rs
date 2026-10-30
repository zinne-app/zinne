//! The read-only history tab's editor area: the request as it was sent, a
//! note when the stored body was cut, and "Open as Draft". The response is
//! in the dock, which shows the tab's stored result like a live one.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window, div, prelude::FluentBuilder as _,
};
use zinne_history::StoredSend;
use zinne_http::{PreparedBody, PreparedPartKind, PreparedRequest};

use crate::model::WorkspaceModel;

/// The note under a truncated response.
pub const TRUNCATED_NOTE: &str = "Response body truncated to 1 MB in history.";

/// Shown when the entry's collection folder is gone.
pub fn missing_folder_note(root: &Path) -> String {
    format!("The collection folder {} no longer exists.", root.display())
}

/// `{n} bytes (binary)` for a body that isn't text.
pub fn body_text(sent: &PreparedRequest) -> String {
    match &sent.body {
        PreparedBody::None => "No body".to_string(),
        PreparedBody::Bytes(bytes) => match std::str::from_utf8(bytes) {
            Ok(text) => text.to_string(),
            Err(_) => format!("{} bytes (binary)", bytes.len()),
        },
        PreparedBody::Multipart(parts) => parts
            .iter()
            .map(|p| match &p.kind {
                PreparedPartKind::Text(t) => format!("{}: {t}", p.name),
                PreparedPartKind::File { path } => format!("{}: @{}", p.name, path.display()),
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// What the tab shows, worked out once per entry from the stored send.
#[derive(Clone)]
struct Shown {
    method_url: SharedString,
    headers: Vec<SharedString>,
    body: SharedString,
    truncated: bool,
}

impl Shown {
    fn of(send: &StoredSend) -> Shown {
        match &send.result.sent {
            Some(sent) => Shown {
                method_url: format!("{} {}", sent.method, sent.url).into(),
                headers: sent
                    .headers
                    .iter()
                    .map(|(k, v)| format!("{k}: {v}").into())
                    .collect(),
                body: body_text(sent).into(),
                truncated: send.meta.truncated,
            },
            None => Shown {
                method_url: format!("{} {}", send.meta.method, send.meta.url).into(),
                headers: Vec::new(),
                body: "No body".into(),
                truncated: send.meta.truncated,
            },
        }
    }
}

pub struct HistoryEntryView {
    model: Entity<WorkspaceModel>,
    /// Whether each shown entry's collection folder exists, checked once off
    /// the UI thread when its tab first shows. Unknown counts as existing.
    root_exists: HashMap<i64, bool>,
    /// The texts of each entry shown, formatted once.
    shown: HashMap<i64, Arc<Shown>>,
    _subscription: gpui_kit::Subscription,
}

impl HistoryEntryView {
    pub fn new(model: Entity<WorkspaceModel>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&model, |this, _, cx| this.check_root(cx));
        let mut view = HistoryEntryView {
            model,
            root_exists: HashMap::new(),
            shown: HashMap::new(),
            _subscription: subscription,
        };
        view.check_root(cx);
        view
    }

    /// Whether the active history tab's collection folder was found to exist;
    /// `None` until the check lands.
    pub fn root_exists(&self, id: i64) -> Option<bool> {
        self.root_exists.get(&id).copied()
    }

    fn check_root(&mut self, cx: &mut Context<Self>) {
        let ws = &self.model.read(cx).ws;
        let Some((id, send)) = ws
            .active_tab()
            .and_then(|t| ws.tab(t))
            .and_then(|t| t.history_entry.clone())
        else {
            return;
        };
        if self.root_exists.contains_key(&id) {
            return;
        }
        // Not known yet: treated as present until the answer lands.
        self.root_exists.insert(id, true);
        let root = send.meta.collection_root.clone();
        cx.spawn(async move |this, cx| {
            let exists = cx.background_spawn(async move { root.is_dir() }).await;
            this.update(cx, |this, cx| {
                this.root_exists.insert(id, exists);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl Render for HistoryEntryView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ws = &self.model.read(cx).ws;
        let Some((tab, id, send)) = ws.active_tab().and_then(|t| {
            let (id, send) = ws.tab(t)?.history_entry.clone()?;
            Some((t, id, send))
        }) else {
            return div().into_any_element();
        };
        let shown = Arc::clone(
            self.shown
                .entry(id)
                .or_insert_with(|| Arc::new(Shown::of(&send))),
        );
        let exists = self.root_exists.get(&id).copied().unwrap_or(true);
        let (muted, danger, border, mono) = {
            let theme = cx.theme();
            (
                theme.muted_foreground,
                theme.danger,
                theme.border,
                theme.mono_font_family.clone(),
            )
        };
        let draft: AnyElement = {
            let button = Button::new("entry-open-draft-button")
                .label("Open as Draft")
                .small()
                .disabled(!exists)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.model.update(cx, |m, cx| m.open_as_draft(tab, cx));
                }));
            h_flex()
                .gap_3()
                .items_center()
                .child(div().id("entry-open-draft").test_support().child(button))
                .child(
                    div()
                        .id("entry-draft-note")
                        .test_support()
                        .text_sm()
                        .text_color(danger)
                        .when_some(
                            (!exists).then(|| missing_folder_note(&send.meta.collection_root)),
                            |el, note| el.aria_label(note.clone()).child(note),
                        ),
                )
                .into_any_element()
        };
        v_flex()
            .id("history-entry")
            .test_support()
            .size_full()
            .overflow_y_scroll()
            .gap_2()
            .p_3()
            .child(draft)
            .child(
                div()
                    .id("entry-method-url")
                    .aria_label(shown.method_url.clone())
                    .test_support()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .font_family(mono.clone())
                    .child(shown.method_url.clone()),
            )
            .child(
                v_flex()
                    .gap_0p5()
                    .text_sm()
                    .font_family(mono.clone())
                    .children(shown.headers.iter().enumerate().map(|(ix, h)| {
                        div()
                            .id(("entry-header", ix))
                            .aria_label(h.clone())
                            .test_support()
                            .child(h.clone())
                    })),
            )
            .child(
                div()
                    .id("entry-body")
                    .aria_label(shown.body.clone())
                    .test_support()
                    .p_2()
                    .border_1()
                    .border_color(border)
                    .rounded_md()
                    .text_sm()
                    .font_family(mono)
                    .child(shown.body.clone()),
            )
            .when(shown.truncated, |el| {
                el.child(
                    div()
                        .id("entry-truncated")
                        .aria_label(TRUNCATED_NOTE)
                        .test_support()
                        .text_sm()
                        .text_color(muted)
                        .child(TRUNCATED_NOTE),
                )
            })
            .into_any_element()
    }
}
