//! The import report: one row per item that was skipped or approximated,
//! with an Open button for the request it is about.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogClose, DialogFooter};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window, div, px,
};
use rc_openapi::{ReportEntry, ReportKind};
use rc_workspace::workspace::CollectionId;

use crate::model::WorkspaceModel;

/// How a report item's kind is shown.
pub fn kind_label(kind: ReportKind) -> &'static str {
    match kind {
        ReportKind::RemoteRef => "Remote $ref",
        ReportKind::BrokenRef => "Broken $ref",
        ReportKind::OAuth2 => "OAuth2",
        ReportKind::OpenIdConnect => "OpenID Connect",
        ReportKind::ApiKeyInCookie => "API key in cookie",
        ReportKind::CookieParam => "Cookie parameter",
        ReportKind::Callbacks => "Callbacks",
        ReportKind::Webhooks => "Webhooks",
        ReportKind::NoSample => "No sample",
        ReportKind::ExternalExample => "External example",
        ReportKind::NoServers => "No servers",
        ReportKind::RelativeServer => "Relative server",
    }
}

/// The `Import report` dialog of the collection `c` just imported.
pub struct ReportView {
    model: Entity<WorkspaceModel>,
    collection: CollectionId,
    entries: Vec<ReportEntry>,
}

impl ReportView {
    pub(crate) fn open(
        model: Entity<WorkspaceModel>,
        collection: CollectionId,
        entries: Vec<ReportEntry>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        let view = cx.new(|_| ReportView {
            model,
            collection,
            entries,
        });
        let dialog_view = view.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title("Import report")
                .w(px(720.))
                .child(dialog_view.clone())
                .footer(DialogFooter::new().child(DialogClose::new().trigger(|b| b.label("Close"))))
        });
        view
    }

    pub fn entries(&self) -> &[ReportEntry] {
        &self.entries
    }

    pub fn collection(&self) -> CollectionId {
        self.collection
    }

    /// Open entry `ix`'s request in the new collection and close the report.
    fn open_request(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.entries.get(ix).and_then(|e| e.request.clone()) else {
            return;
        };
        let c = self.collection;
        self.model.update(cx, |m, cx| {
            m.ws.open_request(c, &path);
            cx.notify();
        });
        window.close_dialog(cx);
    }
}

/// A labelled element with a per-row id, e.g. `report-message-3`.
fn cell(prefix: &str, ix: usize, text: SharedString) -> impl IntoElement {
    div()
        .id(SharedString::from(format!("{prefix}-{ix}")))
        .aria_label(text.clone())
        .test_support()
        .child(text)
}

impl Render for ReportView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, border) = (theme.muted_foreground, theme.border);
        let rows = self.entries.iter().enumerate().map(|(ix, entry)| {
            let item = &entry.item;
            let open = entry.request.as_ref().map(|_| {
                div()
                    .id(SharedString::from(format!("report-open-{ix}")))
                    .aria_label("Open")
                    .test_support()
                    .flex_none()
                    .child(
                        Button::new(SharedString::from(format!("report-open-button-{ix}")))
                            .small()
                            .ghost()
                            .label("Open")
                            .on_click(
                                cx.listener(move |v, _, window, cx| v.open_request(ix, window, cx)),
                            ),
                    )
            });
            h_flex()
                .gap_3()
                .py_1()
                .border_b_1()
                .border_color(border)
                .child(
                    div()
                        .w(px(130.))
                        .flex_none()
                        .text_sm()
                        .text_color(muted)
                        .child(cell("report-kind", ix, kind_label(item.kind).into())),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(cell("report-message", ix, item.message.clone().into()))
                        .children(item.operation.clone().map(|op| {
                            div().text_sm().text_color(muted).child(cell(
                                "report-operation",
                                ix,
                                op.into(),
                            ))
                        })),
                )
                .children(open)
        });
        v_flex()
            .id("import-report")
            .test_support()
            .max_h(px(420.))
            .overflow_y_scroll()
            .children(rows)
    }
}
